import Foundation

@MainActor
struct ScreenTimeClient: AppleScreenTimeAutomating {
    typealias Failure = AppleScreenTimeAutomationError
    var connect: () async -> NSXPCConnection? = {
        guard let name = BrowserWorkerClient.installedMachServices().first,
            let endpoint = await BrowserWorkerClient(machServiceName: name)?.screenTimeEndpoint()
        else { return nil }
        let connection = NSXPCConnection(listenerEndpoint: endpoint)
        connection.setCodeSigningRequirement(BrowserWorkerIdentity.workerRequirement)
        return connection
    }

    private func call(_ request: ScreenTimeRequest) async throws -> ScreenTimeReply {
        guard let connection = await connect(), let data = try? JSONEncoder().encode(request) else {
            throw Failure.unavailable
        }
        connection.remoteObjectInterface = NSXPCInterface(with: ScreenTimeXPC.self)
        // Keep the app's cross-copy lock until the worker replies or the connection drops.
        let response: Data? = await withCheckedContinuation { continuation in
            let completion = BrowserWorkerCallCompletion(continuation, connection: connection)
            connection.activate()
            guard
                let proxy = connection.remoteObjectProxyWithErrorHandler({ _ in completion.finish(nil) })
                    as? ScreenTimeXPC
            else {
                completion.finish(nil)
                return
            }
            proxy.perform(data as NSData) { completion.finish($0 as Data) }
            if case .appUpdate = request {
                DispatchQueue.global().asyncAfter(deadline: .now() + 12) { completion.finish(nil) }
            }
        }
        guard let response, let reply = try? JSONDecoder().decode(ScreenTimeReply.self, from: response)
        else { throw Failure.unavailable }
        if case .failure(let error) = reply { throw error }
        return reply
    }

    // Renew the worker's one-minute quiet period without running any automation.
    func appUpdateInProgress() async -> Bool {
        guard case .done = try? await call(.appUpdate) else { return false }
        return true
    }

    func inspectCode() async throws -> Bool {
        guard case .codePresent(let value) = try await call(.inspectCode) else { throw Failure.unavailable }
        return value
    }

    func enableSharing(passcode: String?) async throws {
        guard case .done = try await call(.enableSharing(passcode)) else { throw Failure.unavailable }
    }

    func inspect(checkAdultFilter: Bool, checkAdultApps: Bool, passcode: String?) async throws
        -> AppleScreenTimeInspection
    {
        guard case .inspection(let value) = try await call(.inspect(checkAdultFilter, checkAdultApps, passcode)) else {
            throw Failure.unavailable
        }
        return value
    }

    func install(
        passcode: String, replacing existingPasscode: String?, enableAdultFilter: Bool,
        appAgeRestriction: AppleAppAgeRestriction?, repairing: Bool
    ) async throws {
        guard
            case .done = try await call(
                .install(passcode, existingPasscode, enableAdultFilter, appAgeRestriction, repairing))
        else { throw Failure.unavailable }
    }

    func verify(
        passcode: String, requiresAdultFilter: Bool, appAgeRestriction: AppleAppAgeRestriction?, requiresSharing: Bool
    ) async throws -> AppleScreenTimeInspection {
        guard
            case .inspection(let value) = try await call(
                .verify(passcode, requiresAdultFilter, appAgeRestriction, requiresSharing))
        else { throw Failure.unavailable }
        return value
    }

    func release(passcode: String, restoreUnrestricted: Bool, appAgeRestriction: AppleAppAgeRestriction?) async throws {
        guard case .done = try await call(.release(passcode, restoreUnrestricted, appAgeRestriction)) else {
            throw Failure.unavailable
        }
    }

    func restoreAppAge(passcode: String, restriction: AppleAppAgeRestriction) async throws -> AppleAppAgeRating {
        guard case .rating(let value) = try await call(.restoreAppAge(passcode, restriction)) else {
            throw Failure.unavailable
        }
        return value
    }

    func inspectWebsites(passcode: String) async throws -> AppleScreenTimeWebsites {
        guard case .websites(let value) = try await call(.inspectWebsites(passcode)) else { throw Failure.unavailable }
        return value
    }

    func updateWebsites(
        passcode: String, addRestricted: [String], removeRestricted: [String], addAllowed: [String],
        removeAllowed: [String]
    ) async throws -> AppleScreenTimeWebsites {
        guard
            case .websites(let value) = try await call(
                .updateWebsites(passcode, addRestricted, removeRestricted, addAllowed, removeAllowed))
        else { throw Failure.unavailable }
        return value
    }
}
