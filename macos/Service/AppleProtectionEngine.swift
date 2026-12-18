import Darwin
import Foundation

enum AppleWebsiteSyncProcess {
    static func currentWriter() throws -> AppleWebsiteSyncWriter {
        guard let connection = NSXPCConnection.current(),
            let writer = fingerprint(processID: connection.processIdentifier)
        else { throw AppleLockdownError.websiteSyncWriterUnavailable }
        return writer
    }

    static func isRunning(_ writer: AppleWebsiteSyncWriter) throws -> Bool {
        if let current = fingerprint(processID: writer.processID) { return current == writer }
        if kill(writer.processID, 0) == -1, errno == ESRCH { return false }
        throw AppleLockdownError.websiteSyncWriterUnavailable
    }

    private static func fingerprint(processID: Int32) -> AppleWebsiteSyncWriter? {
        guard processID > 0 else { return nil }
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout.size(ofValue: info))
        guard proc_pidinfo(processID, PROC_PIDTBSDINFO, 0, &info, size) == size,
            info.pbi_start_tvsec > 0
        else { return nil }
        return AppleWebsiteSyncWriter(
            processID: processID, startedAtSeconds: info.pbi_start_tvsec,
            startedAtMicroseconds: info.pbi_start_tvusec)
    }
}

final class AppleLockdownEngine: @unchecked Sendable {
    private let stateStore: AppleLockdownStateStoring
    private let credentialVault: AppleLockdownCredentialVault
    private let passcodeGenerator: AppleLockdownPasscodeGenerating
    private let clock: ServiceClock
    private let websiteSyncWriterIsRunning: (AppleWebsiteSyncWriter) throws -> Bool
    private let lock = NSLock()
    private let timerQueue = DispatchQueue(
        label: "org.hardpause.service.apple-protection",
        qos: .utility
    )
    private var timer: DispatchSourceTimer?
    private var state: AppleLockdownState
    private var frozenForLiveUpdate: Bool
    private var filter: ManagedWebFilter?
    private let driftChanged: () -> Void

    init(
        stateStore: AppleLockdownStateStoring,
        credentialVault: AppleLockdownCredentialVault,
        passcodeGenerator: AppleLockdownPasscodeGenerating = SecureAppleLockdownPasscodeGenerator(),
        clock: ServiceClock = SystemServiceClock(),
        preloadedState: AppleLockdownState? = nil,
        driftChanged: @escaping () -> Void = {},
        websiteSyncWriterIsRunning: @escaping (AppleWebsiteSyncWriter) throws -> Bool = AppleWebsiteSyncProcess
            .isRunning
    ) throws {
        self.stateStore = stateStore
        self.credentialVault = credentialVault
        self.passcodeGenerator = passcodeGenerator
        self.clock = clock
        self.driftChanged = driftChanged
        self.websiteSyncWriterIsRunning = websiteSyncWriterIsRunning
        state = try preloadedState ?? stateStore.load()
        frozenForLiveUpdate = preloadedState != nil
    }

    deinit { timer?.cancel() }

    func start() {
        withLock {
            guard timer == nil else { return }
            let source = DispatchSource.makeTimerSource(queue: timerQueue)
            source.schedule(deadline: .now() + 30, repeating: 30, leeway: .seconds(1))
            source.setEventHandler { [weak self] in self?.checkpoint() }
            timer = source
            source.resume()
        }
    }

    func stop() {
        lock.lock()
        let source = timer
        timer = nil
        lock.unlock()
        source?.cancel()
    }

    func status() throws -> AppleLockdownSnapshot {
        try withLock {
            if !frozenForLiveUpdate { try reconcileLocked(at: clock.read()) }
            if state.phase == .inactive, try credentialVault.containsAnyCredential() {
                throw AppleLockdownError.stateUnavailable
            }
            var snapshot = state.snapshot()
            snapshot.screenTimeDrift = drift
            return snapshot
        }
    }

    func refreshWebFilter(read: () throws -> Data) {
        do {
            let filter = try ManagedWebFilter(data: read())
            withLock { self.filter = filter }
        } catch CocoaError.fileReadNoSuchFile {
            withLock { filter = ManagedWebFilter() }
        } catch {
            // An unreadable or partially written preference is not proof of a change.
        }
    }

    private var drift: Bool? {
        let snapshot = state.snapshot()
        guard snapshot.expectsScreenTime, snapshot.enablesAdultFilter else { return nil }
        return filter.map { !$0.covers(snapshot.confirmedWebsiteTargets) }
    }

    func beginSetup(
        _ request: AppleLockdownSetupRequest
    ) throws -> AppleLockdownCredentialOperation {
        try withLock {
            try requireNotFrozen()
            guard request.appAgeRestriction == nil else {
                throw AppleLockdownError.invalidRequest(
                    "Hard Pause no longer sets an app age limit. Update the app and retry.")
            }
            guard try !credentialVault.containsAnyCredential() else {
                throw AppleLockdownError.stateUnavailable
            }
            if state.phase == .provisioningSetup {
                throw AppleLockdownError.setupAlreadyPending
            }
            var candidate = state
            try candidate.beginSetup(request)
            try stateStore.save(candidate)
            state = candidate
            return try prepareSetupCredentialLocked()
        }
    }

    func resumeSetup(
        _ request: AppleLockdownOperationRequest
    ) throws -> AppleLockdownCredentialOperation {
        try withLock {
            try requireNotFrozen()
            guard state.operationID == request.operationID else {
                throw AppleLockdownError.operationMismatch
            }
            if state.phase == .provisioningSetup {
                return try prepareSetupCredentialLocked()
            }
            guard state.phase == .pendingSetup, let credentialID = state.credentialID else {
                throw AppleLockdownError.setupNotPending
            }
            let passcode = try credentialVault.read(credentialID: credentialID)
            return AppleLockdownCredentialOperation(
                operationID: request.operationID,
                passcode: passcode,
                snapshot: state.snapshot()
            )
        }
    }

    func completeSetup(
        _ request: AppleLockdownOperationRequest, hasActivePlans: Bool = false
    ) throws -> AppleLockdownSnapshot {
        try withLock {
            try requireNotFrozen()
            var candidate = state
            try candidate.clearAppAgeRestriction(verified: request.verifiedAppRating, hasActivePlans: hasActivePlans)
            if state.configuration?.shareAcrossDevicesVerified == true,
                request.shareAcrossDevicesVerified != true
            {
                throw AppleLockdownError.invalidRequest("Share Across Devices was not verified.")
            }
            try candidate.completeSetup(operationID: request.operationID)
            guard let credentialID = state.credentialID else {
                throw AppleLockdownError.credentialUnavailable
            }
            _ = try credentialVault.read(credentialID: credentialID)
            try stateStore.save(candidate)
            state = candidate
            return state.snapshot()
        }
    }

    func beginAppAgeRestoration(writer: AppleWebsiteSyncWriter) throws -> AppleLockdownCredentialOperation {
        try withLock {
            try requireNotFrozen()
            guard state.pendingWebsiteSync == nil else { throw AppleLockdownError.websiteSyncPending }
            if let permit = state.pendingAppAgeRestoration, permit.writer != writer,
                try websiteSyncWriterIsRunning(permit.writer)
            {
                throw AppleLockdownError.websiteSyncOwnedByAnotherApp
            }
            guard let credentialID = state.credentialID else { throw AppleLockdownError.credentialUnavailable }
            let passcode = try credentialVault.read(credentialID: credentialID)
            var candidate = state
            let operationID = try candidate.prepareAppAgeRestoration(writer: writer)
            try stateStore.save(candidate)
            state = candidate
            return AppleLockdownCredentialOperation(
                operationID: operationID, passcode: passcode, snapshot: state.snapshot())
        }
    }

    func completeAppAgeRestoration(
        _ request: AppleLockdownOperationRequest, writer: AppleWebsiteSyncWriter, hasActivePlans: Bool = false
    ) throws -> AppleLockdownSnapshot {
        try withLock {
            try requireNotFrozen()
            var candidate = state
            try candidate.completeAppAgeRestoration(request, writer: writer, hasActivePlans: hasActivePlans)
            try stateStore.save(candidate)
            state = candidate
            return state.snapshot()
        }
    }

    /// Only the signed app can request the current credential for backup and repair.
    func currentProtection() throws -> AppleLockdownCredentialOperation {
        try withLock {
            try requireNotFrozen()
            let snapshot = state.snapshot()
            guard snapshot.expectsScreenTime,
                let credentialID = state.credentialID
            else { throw AppleLockdownError.protectionNotActive }
            return AppleLockdownCredentialOperation(
                operationID: UUID(), passcode: try credentialVault.read(credentialID: credentialID), snapshot: snapshot)
        }
    }

    func websiteSyncOperation(targets: AppleWebsiteSyncTargets) throws -> AppleWebsiteSyncOperation {
        try withLock {
            try requireNotFrozen()
            return websiteSyncOperationLocked(passcode: try websiteSyncCredentialLocked(), targets: targets)
        }
    }

    func prepareWebsiteSync(
        _ claim: AppleWebsiteSyncClaim, targets: AppleWebsiteSyncTargets, writer: AppleWebsiteSyncWriter
    ) throws -> AppleWebsiteSyncOperation {
        try withLock {
            try requireNotFrozen()
            let passcode = try websiteSyncCredentialLocked()
            if let permit = state.pendingWebsiteSync, permit.writer != writer,
                try websiteSyncWriterIsRunning(permit.writer)
            {
                throw AppleLockdownError.websiteSyncOwnedByAnotherApp
            }
            var candidate = state
            try candidate.prepareWebsiteSync(claim, targets: targets, writer: writer)
            try stateStore.save(candidate)
            state = candidate
            return websiteSyncOperationLocked(passcode: passcode, targets: targets)
        }
    }

    func completeWebsiteSync(_ completion: AppleWebsiteSyncCompletion, writer: AppleWebsiteSyncWriter) throws {
        try withLock {
            try requireNotFrozen()
            var candidate = state
            try candidate.completeWebsiteSync(completion, writer: writer)
            try stateStore.save(candidate)
            state = candidate
        }
    }

    func requireNoWebsiteSync() throws {
        try withLock { try requireNoWebsiteSyncLocked() }
    }

    private func requireNoWebsiteSyncLocked() throws {
        guard state.pendingAppAgeRestoration == nil else { throw AppleLockdownError.appAgeRestorationPending }
        guard state.pendingWebsiteSync == nil else { throw AppleLockdownError.websiteSyncPending }
    }

    private func websiteSyncCredentialLocked() throws -> String {
        guard state.pendingAppAgeRestoration == nil else { throw AppleLockdownError.appAgeRestorationPending }
        guard [.active, .waitingForFullUnlock, .releaseInProgress].contains(state.phase),
            state.configuration?.enablesAdultFilter == true,
            let credentialID = state.credentialID
        else { throw AppleLockdownError.protectionNotActive }
        return try credentialVault.read(credentialID: credentialID)
    }

    private func websiteSyncOperationLocked(
        passcode: String, targets: AppleWebsiteSyncTargets
    ) -> AppleWebsiteSyncOperation {
        let captured = state.pendingWebsiteSync?.targets ?? targets
        return AppleWebsiteSyncOperation(
            operationID: state.pendingWebsiteSync?.operationID,
            passcode: passcode,
            activeDomains: captured.restricted, activeAllowedDomains: captured.allowed,
            mirroredDomains: state.mirroredDomains ?? [], mirroredAllowedDomains: state.mirroredAllowedDomains ?? [])
    }

    func confirmSetupNotApplied(
        _ request: AppleLockdownOperationRequest
    ) throws -> AppleLockdownSnapshot {
        throw AppleLockdownError.setupCancellationUnavailable
    }

    func requestEnd(allowUnusedZeroDelayRemoval: Bool = false) throws -> AppleLockdownSnapshot {
        try withLock {
            try requireNotFrozen()
            guard state.configuration?.fullUnlockDelay != 0 || allowUnusedZeroDelayRemoval else {
                throw AppleLockdownError.invalidRequest("Screen Time protection ends with its plans.")
            }
            var candidate = state
            try candidate.requestEnd(at: clock.read())
            try stateStore.save(candidate)
            state = candidate
            return state.snapshot()
        }
    }

    func reconcilePlanUse(hasDependentPlans: Bool) throws {
        try withLock {
            try requireNotFrozen()
            var candidate = state
            try candidate.reconcilePlanUse(hasDependentPlans: hasDependentPlans, at: clock.read())
            guard candidate != state else { return }
            try stateStore.save(candidate)
            state = candidate
        }
    }

    func beginRelease(
        normalProtectionIsInactiveAndHealthy: Bool
    ) throws -> AppleLockdownCredentialOperation {
        try withLock {
            try requireNotFrozen()
            guard state.pendingAppAgeRestoration == nil else { throw AppleLockdownError.appAgeRestorationPending }
            if state.phase != .releaseInProgress { try requireNoWebsiteSyncLocked() }
            guard normalProtectionIsInactiveAndHealthy else {
                throw AppleLockdownError.normalProtectionActiveOrUnhealthy
            }
            var candidate = state
            candidate.advance(to: clock.read())
            let operationID = try candidate.beginRelease()
            if candidate != state {
                try stateStore.save(candidate)
                state = candidate
            }
            guard let credentialID = state.credentialID else {
                throw AppleLockdownError.credentialUnavailable
            }
            let passcode = try credentialVault.read(credentialID: credentialID)
            return AppleLockdownCredentialOperation(
                operationID: operationID,
                passcode: passcode,
                snapshot: state.snapshot()
            )
        }
    }

    func completeRelease(
        _ request: AppleLockdownOperationRequest
    ) throws -> AppleLockdownSnapshot {
        try withLock {
            try requireNotFrozen()
            var candidate = state
            try requireNoWebsiteSyncLocked()
            try candidate.beginReleaseCompletion(operationID: request.operationID)
            try stateStore.save(candidate)
            state = candidate
            try finishCredentialCleanupLocked()
            return state.snapshot()
        }
    }

    /// Adds protection on this Mac for a code that another device already set; it never removes protection.
    func restore(_ request: AppleLockdownRestoreRequest) throws -> AppleLockdownSnapshot {
        try withLock {
            try requireNotFrozen()
            guard state.phase == .inactive, try !credentialVault.containsAnyCredential() else {
                throw AppleLockdownError.setupAlreadyPending
            }
            try request.validate()
            var candidate = state
            try candidate.restore(request.setup)
            guard let credentialID = candidate.credentialID else { throw AppleLockdownError.stateUnavailable }
            try credentialVault.save(passcode: request.passcode, credentialID: credentialID)
            do {
                guard try credentialVault.read(credentialID: credentialID) == request.passcode else {
                    throw AppleLockdownError.credentialStoreFailed
                }
                try stateStore.save(candidate)
            } catch {
                // The synced backup still holds this code, so the unused local copy can go.
                try? credentialVault.delete(credentialID: credentialID)
                throw error
            }
            state = candidate
            return state.snapshot()
        }
    }

    func lastReleasedCode() throws -> String? {
        try withLock {
            guard state.phase == .inactive else { throw AppleLockdownError.protectionNotActive }
            return try credentialVault.readLastReleased()
        }
    }

    func requireSafeMaintenance() throws {
        try withLock {
            guard !state.preventsMaintenance else {
                throw AppleLockdownError.releaseInProgress
            }
            guard try !credentialVault.containsAnyCredential() else {
                throw AppleLockdownError.stateUnavailable
            }
        }
    }

    func activationReadiness() -> (allowsLockdown: Bool, blocksAnyActivation: Bool) {
        withLock {
            let endingWithPlans =
                state.configuration?.fullUnlockDelay == 0
                && state.phase == .waitingForFullUnlock
            let allowsLockdown =
                state.phase == .active
                || (state.phase == .waitingForFullUnlock && !endingWithPlans)
            let blocksAnyActivation =
                state.phase == .releaseInProgress
                || state.phase == .completingRelease
                || endingWithPlans
                || state.pendingWebsiteSync != nil
                || state.pendingAppAgeRestoration != nil
            return (allowsLockdown, blocksAnyActivation)
        }
    }

    /// An unfinished website sync stays in the handed-off state and resumes after the update.
    /// Refusing here would block the update that fixes a failing sync.
    func freezeForLiveUpdate() throws -> String {
        try withLock {
            guard state.pendingAppAgeRestoration == nil else { throw AppleLockdownError.appAgeRestorationPending }
            if !frozenForLiveUpdate {
                switch state.phase {
                case .inactive, .active, .waitingForFullUnlock: break
                default: throw AppleLockdownError.releaseInProgress
                }
                try reconcileLocked(at: clock.read())
                frozenForLiveUpdate = true
            }
            return try ServiceStateDigest.hash(state)
        }
    }

    func checkpointForLiveUpdateFinalization() throws {
        try withLock {
            guard frozenForLiveUpdate else { throw AppleLockdownError.unavailable }
            try reconcileLocked(at: clock.read())
        }
    }

    func commitInactiveMigration() throws {
        try withLock {
            guard frozenForLiveUpdate, !state.preventsMaintenance else {
                throw AppleLockdownError.releaseInProgress
            }
            try stateStore.save(state)
        }
    }

    func unfreezeAfterLiveUpdate() {
        withLock { frozenForLiveUpdate = false }
    }

    func stateDigest(requiringUnfrozen: Bool = false) throws -> String {
        try withLock {
            if requiringUnfrozen { try requireNotFrozen() }
            return try ServiceStateDigest.hash(state)
        }
    }

    private func requireNotFrozen() throws {
        guard !frozenForLiveUpdate else { throw ProtectedStateError.updateInProgress }
    }

    private func prepareSetupCredentialLocked() throws -> AppleLockdownCredentialOperation {
        guard state.phase == .provisioningSetup,
            let credentialID = state.credentialID,
            let operationID = state.operationID
        else {
            throw AppleLockdownError.setupNotPending
        }

        let passcode: String
        do {
            passcode = try credentialVault.read(credentialID: credentialID)
        } catch AppleLockdownError.credentialUnavailable {
            let generated = try passcodeGenerator.generate()
            try credentialVault.save(passcode: generated, credentialID: credentialID)
            let readBack = try credentialVault.read(credentialID: credentialID)
            guard generated == readBack else {
                throw AppleLockdownError.credentialStoreFailed
            }
            passcode = readBack
        }

        var candidate = state
        try candidate.markSetupCredentialReady()
        try stateStore.save(candidate)
        state = candidate
        return AppleLockdownCredentialOperation(
            operationID: operationID,
            passcode: passcode,
            snapshot: state.snapshot()
        )
    }

    private func finishCredentialCleanupLocked() throws {
        guard let credentialID = state.credentialID else {
            throw AppleLockdownError.stateUnavailable
        }
        // Keep the removed code for any device that still shows the old passcode.
        do {
            try credentialVault.saveLastReleased(passcode: try credentialVault.read(credentialID: credentialID))
        } catch {
            // An interrupted cleanup can already have moved and removed the code.
            guard try !credentialVault.containsAnyCredential() else { throw error }
        }
        try credentialVault.delete(credentialID: credentialID)
        var candidate = state
        try candidate.completeCredentialCleanup()
        try stateStore.save(candidate)
        state = candidate
    }

    private func reconcileLocked(at reading: ClockReading) throws {
        switch state.phase {
        case .waitingForFullUnlock:
            var candidate = state
            candidate.advance(to: reading)
            try stateStore.save(candidate)
            state = candidate
        case .completingRelease:
            try finishCredentialCleanupLocked()
        default:
            break
        }
    }

    private func checkpoint() {
        withLock {
            if !frozenForLiveUpdate { try? reconcileLocked(at: clock.read()) }
        }
    }

    private func withLock<T>(_ operation: () throws -> T) rethrows -> T {
        lock.lock()
        let before = drift
        defer {
            let changed = before != drift
            lock.unlock()
            if changed { driftChanged() }
        }
        return try operation()
    }
}

/// Cached hint from Apple's ParentalControlsContentFilter payload. Only AX can confirm the code.
private struct ManagedWebFilter {
    var enabled = false
    var denied = Set<String>()
    var allowed = Set<String>()

    init() {}

    init(data: Data) throws {
        guard let values = try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any]
        else { throw CocoaError(.propertyListReadCorrupt) }
        enabled = values["restrictWeb"] as? Bool == true && values["useContentFilter"] as? Bool == true
        func sites(_ current: String, _ previous: String) -> [String] {
            (values[current] ?? values[previous]) as? [String] ?? []
        }
        let additional = (values["siteAllowList"] ?? values["siteWhitelist"]) as? [[String: Any]] ?? []
        denied = Set(sites("filterDenyList", "filterBlacklist").compactMap(URLPatternRule.exactDomain))
        allowed = Set(
            (sites("filterAllowList", "filterWhitelist") + additional.compactMap { $0["address"] as? String })
                .compactMap(URLPatternRule.exactDomain))
    }

    func covers(_ targets: AppleWebsiteSyncTargets?) -> Bool {
        enabled && denied.isSuperset(of: targets?.restricted ?? []) && allowed.isSuperset(of: targets?.allowed ?? [])
    }
}
