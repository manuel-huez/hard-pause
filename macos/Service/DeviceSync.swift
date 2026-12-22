import Foundation

/// Runs the shared sync node of `core/sync` for this Mac. The node owns the network and the
/// merge rules. The engine commits what it returns.
final class DeviceSync: @unchecked Sendable {
    private struct Start: Encodable {
        let name: String
        let platform = "mac"
        let saved: String?
    }

    private struct Exchange: Encodable {
        let state: ProtectedState
        let wallTime: Date
        let continuousTime: TimeInterval
        let bootIdentifier: String?
    }

    private struct Changes: Decodable {
        let state: ProtectedState?
        let save: String?
    }

    static let unavailableReply = Data(
        #"{"error":{"code":"sync_failed","message":"Sync is not available on this device."}}"#.utf8)

    private let node: OpaquePointer
    private let fileURL: URL
    private let engine: ProtectedServiceEngine
    private let appleLockdown: AppleLockdownEngine
    private let coordinator: ProtectedServiceCoordinator
    private let queue = DispatchQueue(label: "org.hardpause.service.sync", qos: .utility)
    private var timer: DispatchSourceTimer?

    init?(
        engine: ProtectedServiceEngine,
        appleLockdown: AppleLockdownEngine,
        coordinator: ProtectedServiceCoordinator,
        fileURL: URL = URL(fileURLWithPath: ProtectedServiceContract.syncPath)
    ) {
        do {
            let saved =
                FileManager.default.fileExists(atPath: fileURL.path)
                ? try String(contentsOf: fileURL, encoding: .utf8) : nil
            let name = Host.current().localizedName ?? "Mac"
            let input = try JSONEncoder().encode(Start(name: name, saved: saved))
            let node = input.withUnsafeBytes { bytes in
                hp_sync_start(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count)
            }
            guard let node else {
                NSLog("Hard Pause device sync is off: the sync code did not start")
                return nil
            }
            self.node = node
        } catch {
            NSLog("Hard Pause device sync is off: %@", error.localizedDescription)
            return nil
        }
        self.fileURL = fileURL
        self.engine = engine
        self.appleLockdown = appleLockdown
        self.coordinator = coordinator
    }

    func start() {
        let source = DispatchSource.makeTimerSource(queue: queue)
        source.schedule(deadline: .now() + 1, repeating: 1, leeway: .milliseconds(100))
        source.setEventHandler { [weak self] in self?.synchronize() }
        timer = source
        source.resume()
    }

    /// Shares the state with paired devices, and takes their changes and signed time.
    func synchronize() {
        var save: String?
        do {
            try coordinator.perform {
                // No plan may start while Screen Time protection is released or written.
                guard !appleLockdown.activationReadiness().blocksAnyActivation else { return }
                try engine.synchronize { state, reading in
                    let input = Exchange(
                        state: state, wallTime: reading.wallTime,
                        continuousTime: reading.continuousTime, bootIdentifier: reading.bootIdentifier)
                    guard let data = try? JSONEncoder().encode(input),
                        let output = call(hp_sync_exchange, data),
                        let changes = try? JSONDecoder().decode(Changes.self, from: output)
                    else {
                        NSLog("Hard Pause device sync could not read the protected state")
                        return nil
                    }
                    save = changes.save
                    return changes.state
                }
            }
        } catch {
            NSLog("Hard Pause synced changes were not saved: %@", error.localizedDescription)
        }
        guard let save else { return }
        do {
            // The support folder is open only to root.
            try Data(save.utf8).write(to: fileURL, options: .atomic)
            guard chmod(fileURL.path, 0o600) == 0 else { throw POSIXError(.EPERM) }
            hp_sync_saved(node)
        } catch {
            NSLog("Hard Pause paired devices were not saved: %@", error.localizedDescription)
        }
    }

    func reply(to request: Data) -> Data {
        guard request.count <= ProtectedServiceContract.maximumPayloadBytes else {
            return Self.unavailableReply
        }
        return call(hp_sync_handle, request) ?? Self.unavailableReply
    }

    private func call(
        _ function: (OpaquePointer?, UnsafePointer<UInt8>?, Int, UnsafeMutablePointer<HpCoreBuffer>?) -> Int32,
        _ input: Data
    ) -> Data? {
        var output = HpCoreBuffer(ptr: nil, len: 0)
        let status = input.withUnsafeBytes { bytes in
            function(node, bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, &output)
        }
        guard status == 0, let pointer = output.ptr else { return nil }
        defer { hp_core_free(output) }
        return Data(bytes: pointer, count: output.len)
    }
}
