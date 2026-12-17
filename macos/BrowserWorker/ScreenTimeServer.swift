import Foundation

/// Screen Time automation needs System Settings to keep focus. The reminder stays hidden while it runs.
@MainActor
final class ScreenTimeAutomationActivity {
    static let shared = ScreenTimeAutomationActivity()
    private(set) var isRunning = false
    private(set) var endedAt: Date?
    private var count = 0

    /// The app runs one restore as several requests. Treat short gaps between them as running.
    var isBusy: Bool { isRunning || endedAt.map { Date().timeIntervalSince($0) < 60 } == true }
    var changed: (Bool) -> Void = { _ in }

    func begin() {
        count += 1
        guard count == 1 else { return }
        isRunning = true
        changed(true)
    }

    func end() {
        count = max(0, count - 1)
        if count == 0 {
            isRunning = false
            endedAt = Date()
            changed(false)
        }
    }
}

/// The shared listener also accepts peer workers. This endpoint accepts only the signed app.
final class ScreenTimeServer: NSObject, NSXPCListenerDelegate, ScreenTimeXPC {
    let listener = NSXPCListener.anonymous()

    override init() {
        super.init()
        listener.delegate = self
        listener.resume()
    }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        connection.setCodeSigningRequirement(BrowserWorkerIdentity.appRequirement)
        connection.exportedInterface = NSXPCInterface(with: ScreenTimeXPC.self)
        connection.exportedObject = self
        connection.activate()
        return true
    }

    func perform(_ request: NSData, withReply reply: @escaping (NSData) -> Void) {
        Task { @MainActor in
            ScreenTimeAutomationActivity.shared.begin()
            defer { ScreenTimeAutomationActivity.shared.end() }
            let response: ScreenTimeReply
            do {
                let operation = try JSONDecoder().decode(ScreenTimeRequest.self, from: request as Data)
                response = try await operation.run(using: AppleScreenTimeAutomation())
            } catch let error as AppleScreenTimeAutomationError {
                response = .failure(error)
            } catch {
                response = .failure(.unavailable)
            }
            reply((try? JSONEncoder().encode(response)) as NSData? ?? NSData())
        }
    }
}

extension ScreenTimeRequest {
    @MainActor func run(using automation: any AppleScreenTimeAutomating) async throws -> ScreenTimeReply {
        switch self {
        case .appUpdate:
            return .done
        case .inspectCode:
            return .codePresent(try await automation.inspectCode())
        case .enableSharing(let code):
            try await automation.enableSharing(passcode: code)
        case .inspect(let filter, let apps, let code):
            return .inspection(
                try await automation.inspect(checkAdultFilter: filter, checkAdultApps: apps, passcode: code))
        case .install(let code, let old, let filter, let age, let repairing):
            try await automation.install(
                passcode: code, replacing: old, enableAdultFilter: filter, appAgeRestriction: age, repairing: repairing)
        case .verify(let code, let filter, let age, let sharing):
            return .inspection(
                try await automation.verify(
                    passcode: code, requiresAdultFilter: filter, appAgeRestriction: age, requiresSharing: sharing))
        case .release(let code, let restore, let age):
            try await automation.release(passcode: code, restoreUnrestricted: restore, appAgeRestriction: age)
        case .restoreAppAge(let code, let age):
            return .rating(try await automation.restoreAppAge(passcode: code, restriction: age))
        case .inspectWebsites(let code):
            return .websites(try await automation.inspectWebsites(passcode: code))
        case .updateWebsites(let code, let add, let remove, let allow, let disallow):
            return .websites(
                try await automation.updateWebsites(
                    passcode: code, addRestricted: add, removeRestricted: remove, addAllowed: allow,
                    removeAllowed: disallow))
        }
        return .done
    }
}
