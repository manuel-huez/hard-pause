import Darwin
import Foundation

/// A live, signed XPC reply is required before the app delegates browser checks.
@MainActor
final class BrowserWorkerClient {
    let machServiceName: String

    init() { machServiceName = BrowserWorkerIdentity.machService }

    init?(machServiceName: String) {
        guard BrowserWorkerIdentity.acceptsMachService(machServiceName) else { return nil }
        self.machServiceName = machServiceName
    }

    /// Root-owned LaunchAgent files name candidates; only signed XPC replies establish trust.
    static func installedMachServices() -> [String] {
        let directory = "/Library/LaunchAgents"
        guard let names = try? FileManager.default.contentsOfDirectory(atPath: directory) else { return [] }
        var labels: [String] = []
        for name in names where name.hasSuffix(".plist") {
            let label = String(name.dropLast(6))
            guard BrowserWorkerIdentity.acceptsMachService(label) else { continue }
            let path = directory + "/" + name
            var metadata = stat()
            guard lstat(path, &metadata) == 0,
                metadata.st_uid == 0, metadata.st_gid == 0,
                metadata.st_mode & 0o170000 == 0o100000,
                metadata.st_mode & 0o777 == 0o644,
                metadata.st_size <= 16_384,
                let data = try? Data(contentsOf: URL(fileURLWithPath: path)),
                let plist = try? PropertyListSerialization.propertyList(from: data, format: nil)
                    as? [String: Any],
                plist["Label"] as? String == label,
                let machServices = plist["MachServices"] as? [String: Any],
                machServices[label] != nil
            else { continue }
            labels.append(label)
        }
        return labels.sorted { version($0) > version($1) }
    }

    private static func version(_ name: String) -> Int {
        Int(name.dropFirst(BrowserWorkerIdentity.machService.count + 2)) ?? 0
    }

    func readiness() async -> BrowserWorkerReadiness? {
        let reply: BrowserWorkerReply? = await call { $0.readiness($1, withReply: $2) }
        guard let reply, reply.readiness.isFresh() else { return nil }
        return reply.readiness
    }

    func requestPermission(for identifier: String) async -> BrowserWorkerReadiness? {
        guard identifier == BrowserWorkerIdentity.accessEntry else {
            return nil
        }
        let reply: BrowserWorkerReply? = await call {
            $0.requestPermission(identifier as NSString, challenge: $1, withReply: $2)
        }
        guard let reply, reply.readiness.isFresh() else { return nil }
        return reply.readiness
    }

    func migratePausePages(to newPage: URL) async -> Bool {
        guard BrowserWorkerIdentity.isLocalPausePage(newPage) else { return false }
        let reply: BrowserWorkerMigrationReply? = await call {
            $0.migratePausePages(newPage.absoluteString as NSString, challenge: $1, withReply: $2)
        }
        return reply?.migrated == true
    }

    private func call<Reply: BrowserWorkerChallengeReply>(
        _ send: @escaping (BrowserWorkerXPC, NSString, @escaping (NSData) -> Void) -> Void
    ) async -> Reply? {
        let challenge = UUID().uuidString
        let response: Data? = await sendToWorker { proxy, finish in
            send(proxy, challenge as NSString) { finish($0 as Data) }
        }
        guard let response,
            let reply = try? JSONDecoder().decode(Reply.self, from: response),
            reply.challenge == challenge
        else { return nil }
        return reply
    }

    func screenTimeEndpoint() async -> NSXPCListenerEndpoint? {
        await sendToWorker { proxy, finish in proxy.screenTimeEndpoint(withReply: finish) }
    }

    private func sendToWorker<Value>(
        _ send: (BrowserWorkerXPC, @escaping (Value) -> Void) -> Void
    ) async -> Value? {
        let connection = NSXPCConnection(machServiceName: machServiceName)
        connection.remoteObjectInterface = NSXPCInterface(with: BrowserWorkerXPC.self)
        connection.setCodeSigningRequirement(BrowserWorkerIdentity.workerRequirement)
        return await withCheckedContinuation { continuation in
            let completion = BrowserWorkerCallCompletion(continuation, connection: connection)
            connection.activate()
            if let proxy = connection.remoteObjectProxyWithErrorHandler({ _ in completion.finish(nil) })
                as? BrowserWorkerXPC
            {
                send(proxy) { completion.finish($0) }
            } else {
                completion.finish(nil)
            }
            // Only discovery and browser probes time out. Automation uses its own connection.
            DispatchQueue.global().asyncAfter(deadline: .now() + 12) { completion.finish(nil) }
        }
    }

}

final class BrowserWorkerCallCompletion<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<Value?, Never>?
    private var connection: NSXPCConnection?

    init(_ continuation: CheckedContinuation<Value?, Never>, connection: NSXPCConnection) {
        self.continuation = continuation
        self.connection = connection
        connection.interruptionHandler = { self.finish(nil) }
        connection.invalidationHandler = { self.finish(nil) }
    }

    func finish(_ data: Value?) {
        lock.lock()
        let pending = continuation
        continuation = nil
        let activeConnection = connection
        connection = nil
        lock.unlock()
        activeConnection?.invalidate()
        pending?.resume(returning: data)
    }
}
