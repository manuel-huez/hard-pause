import Foundation

final class ProtectedServiceEngine: @unchecked Sendable {
    private let stateStore: ProtectedStateStoring
    private let enforcer: ProtectionEnforcing
    private let clock: ServiceClock
    private let rulesChanged: () -> Void
    private let lock = NSLock()
    private let timerQueue = DispatchQueue(label: "org.hardpause.service.timer", qos: .utility)
    private var timer: DispatchSourceTimer?

    private var state: ProtectedState
    private var pendingRestrictions: EffectiveRestrictions?
    private var pendingCommitCandidate: ProtectedState?
    private var journalCleanupPending = false
    private var enforcementIssues: [ProtectionIssue] = []
    private var runtimeIssues: [ProtectionIssue] = []
    private var lastAppliedAt: Date?
    private var lastCheckpointContinuous: TimeInterval
    private var lastRetryContinuous: TimeInterval
    private var needsEnforcementRetry = false
    private var preloadedDigest: String?
    private var readOnlyUntilFinalize: Bool { preloadedDigest != nil }

    private let checkpointInterval: TimeInterval = 30
    private let enforcementRetryInterval: TimeInterval = 5

    init(
        stateStore: ProtectedStateStoring,
        enforcer: ProtectionEnforcing,
        clock: ServiceClock = SystemServiceClock(),
        preloadedState: StoredProtectedState? = nil,
        rulesChanged: @escaping () -> Void = {}
    ) throws {
        self.stateStore = stateStore
        self.enforcer = enforcer
        self.clock = clock
        self.rulesChanged = rulesChanged
        state = try preloadedState?.state ?? stateStore.load()
        preloadedDigest = preloadedState?.digest
        let reading = clock.read()
        lastCheckpointContinuous = reading.continuousTime
        lastRetryContinuous = reading.continuousTime
        if preloadedState == nil && state.liveUpdateGate == nil {
            do {
                try reconcileLocked(at: reading, forceCheckpoint: true)
            } catch {
                recordRuntimeIssue(
                    code: "state_checkpoint_failed",
                    message: error.localizedDescription,
                    blockIDs: currentRestrictions().contributingBlockIDs
                )
            }
        }
        applyCurrentRestrictionsLocked(at: reading.wallTime)
    }

    deinit { timer?.cancel() }

    func start() {
        lock.lock()
        defer { lock.unlock() }
        guard timer == nil else { return }
        let source = DispatchSource.makeTimerSource(queue: timerQueue)
        source.schedule(deadline: .now() + 1, repeating: 1, leeway: .milliseconds(100))
        source.setEventHandler { [weak self] in self?.tick() }
        timer = source
        source.resume()
    }

    func stop() {
        lock.lock()
        let source = timer
        timer = nil
        lock.unlock()
        source?.cancel()
    }

    func list() -> ProtectedServiceSnapshot {
        withLock {
            let reading = refreshLocked()
            return snapshotLocked(at: reading.wallTime)
        }
    }

    func protectionStatus() -> ProtectionStatus {
        withLock {
            _ = refreshLocked()
            return protectionStatusLocked()
        }
    }

    private func refreshLocked() -> ClockReading {
        let reading = clock.read()
        do {
            if state.liveUpdateGate == nil && !readOnlyUntilFinalize {
                try resumePendingCommitLocked(at: reading)
                try reconcileLocked(at: reading, forceCheckpoint: false)
            }
        } catch {
            recordRuntimeIssue(
                code: "state_checkpoint_failed",
                message: error.localizedDescription,
                blockIDs: currentRestrictions().contributingBlockIDs
            )
        }
        return reading
    }

    func create(_ request: ProtectedCreateRequest) throws -> ProtectedServiceSnapshot {
        try mutate { state, _ in _ = try state.create(request.draft) }
    }

    func update(_ request: ProtectedUpdateRequest) throws -> ProtectedServiceSnapshot {
        try mutate { state, _ in
            try state.update(
                id: request.id,
                expectedRevision: request.expectedRevision,
                draft: request.draft
            )
        }
    }

    func delete(_ request: ProtectedRevisionRequest) throws -> ProtectedServiceSnapshot {
        try mutate { state, _ in
            try state.delete(id: request.id, expectedRevision: request.expectedRevision)
        }
    }

    func activate(
        _ request: ProtectedRevisionRequest,
        appleLockdownActive: Bool = false
    ) throws -> ProtectedServiceSnapshot {
        try mutate { state, reading in
            if state.blocks.first(where: { $0.id == request.id })?.draft.protectionMode
                == .lockdown,
                !appleLockdownActive
            {
                throw AppleLockdownError.protectionNotActive
            }
            try state.activate(
                id: request.id,
                expectedRevision: request.expectedRevision,
                at: reading
            )
        }
    }

    func requestBreak(_ request: ProtectedBlockRequest) throws -> ProtectedServiceSnapshot {
        try mutate { state, reading in
            try state.request(.breakAccess, id: request.id, at: reading)
        }
    }

    func cancelBreak(_ request: ProtectedBlockRequest) throws -> ProtectedServiceSnapshot {
        try mutate { state, reading in
            try state.cancelBreakRequest(id: request.id, at: reading)
        }
    }

    func requestEnd(_ request: ProtectedBlockRequest) throws -> ProtectedServiceSnapshot {
        try mutate { state, reading in
            try state.request(.fullUnlock, id: request.id, at: reading)
        }
    }

    func prepareUpdate(_ request: ProtectedBlockRequest) throws -> ProtectedServiceSnapshot {
        try withLock {
            guard !readOnlyUntilFinalize else { throw ProtectedStateError.updateUnavailable }
            let reading = clock.read()
            guard state.liveUpdateGate == nil else {
                throw ProtectedStateError.updateInProgress
            }
            try resumePendingCommitLocked(at: reading)
            try reconcileLocked(at: reading, forceCheckpoint: false)
            if state.updateGateToken == request.id {
                return snapshotLocked(at: reading.wallTime)
            }
            guard state.updateGateToken == nil else {
                throw ProtectedStateError.updateInProgress
            }
            let snapshot = snapshotLocked(at: reading.wallTime)
            guard state.blocks.allSatisfy({ $0.activation == nil }),
                state.effectiveRestrictions().contributingBlockIDs.isEmpty,
                pendingRestrictions == nil,
                pendingCommitCandidate == nil,
                !journalCleanupPending,
                snapshot.protection.isEnforcing,
                snapshot.protection.lastAppliedAt != nil,
                snapshot.protection.issues.isEmpty
            else {
                throw ProtectedStateError.updateUnavailable
            }
            var candidate = state
            try candidate.prepareUpdate(token: request.id)
            try commitLocked(
                candidate,
                at: reading,
                saveRequired: true,
                durableIntentRequiredBeforeTightening: true
            )
            return snapshotLocked(at: reading.wallTime)
        }
    }

    func cancelUpdate(_ request: ProtectedBlockRequest) throws -> ProtectedServiceSnapshot {
        try withLock {
            guard !readOnlyUntilFinalize else { throw ProtectedStateError.updateUnavailable }
            let reading = clock.read()
            guard state.liveUpdateGate == nil else {
                throw ProtectedStateError.updateInProgress
            }
            try resumePendingCommitLocked(at: reading)
            guard state.updateGateToken != nil else {
                return snapshotLocked(at: reading.wallTime)
            }
            var candidate = state
            try candidate.cancelUpdate(token: request.id)
            try commitLocked(
                candidate,
                at: reading,
                saveRequired: true,
                durableIntentRequiredBeforeTightening: true
            )
            return snapshotLocked(at: reading.wallTime)
        }
    }

    /// Commits what `change` returns for the current state, such as a sync merge.
    func synchronize(_ change: (ProtectedState, ClockReading) -> ProtectedState?) throws {
        try withLock {
            guard state.updateGateToken == nil, state.liveUpdateGate == nil, !readOnlyUntilFinalize
            else { return }
            let reading = clock.read()
            try resumePendingCommitLocked(at: reading)
            try reconcileLocked(at: reading, forceCheckpoint: false)
            guard let merged = change(state, reading) else { return }
            var candidate = state
            candidate.adopt(merged)
            try commitLocked(
                candidate,
                at: reading,
                saveRequired: true,
                durableIntentRequiredBeforeTightening: true
            )
        }
    }

    func tickForTesting() { tick() }

    func liveUpdateGate() -> ProtectedLiveUpdateGate? { withLock { state.liveUpdateGate } }

    func currentStateDigest() throws -> String {
        try withLock { try ServiceStateDigest.hash(state) }
    }

    func finalizeInactiveMigration(
        token: UUID,
        allowsActiveLegacyMigration: Bool = false
    ) throws -> ProtectedServiceSnapshot {
        try withLock {
            guard readOnlyUntilFinalize,
                state.liveUpdateGate == nil,
                allowsActiveLegacyMigration || state.blocks.allSatisfy({ $0.activation == nil }),
                !allowsActiveLegacyMigration
                    || (enforcementIssues.isEmpty && lastAppliedAt != nil)
            else { throw ProtectedStateError.updateUnavailable }
            var candidate = state
            candidate.completeInactiveMigration(token: token)
            try stateStore.save(candidate)
            state = candidate
            preloadedDigest = nil
            return snapshotLocked(at: clock.read().wallTime)
        }
    }

    func beginLiveUpdate(_ gate: ProtectedLiveUpdateGate) throws {
        try withLock {
            guard !readOnlyUntilFinalize else { throw ProtectedStateError.updateUnavailable }
            if let existing = state.liveUpdateGate {
                guard existing == gate else { throw ProtectedStateError.updateInProgress }
                return
            }
            let reading = clock.read()
            try resumePendingCommitLocked(at: reading)
            try reconcileLocked(at: reading, forceCheckpoint: true)
            let health = snapshotLocked(at: reading.wallTime).protection
            guard state.updateGateToken == nil,
                pendingRestrictions == nil,
                pendingCommitCandidate == nil,
                !journalCleanupPending,
                health.isEnforcing,
                health.lastAppliedAt != nil,
                health.issues.isEmpty
            else { throw ProtectedStateError.updateUnavailable }
            var candidate = state
            try candidate.beginLiveUpdate(gate)
            try commitLocked(
                candidate,
                at: reading,
                saveRequired: true,
                durableIntentRequiredBeforeTightening: true
            )
            applyCurrentRestrictionsLocked(at: reading.wallTime)
            let status = snapshotLocked(at: reading.wallTime).protection
            guard status.isEnforcing, status.lastAppliedAt != nil else {
                throw ProtectedStateError.updateUnavailable
            }
        }
    }

    func endLiveUpdate(token: UUID, finalized: Bool) throws -> ProtectedServiceSnapshot {
        try withLock {
            guard state.liveUpdateGate?.token == token else {
                throw ProtectedStateError.updateNotOwned
            }
            let reading = clock.read()
            var candidate = state
            try candidate.endLiveUpdate(token: token, finalized: finalized)
            _ = candidate.advance(to: reading)
            try commitLocked(
                candidate,
                at: reading,
                saveRequired: true,
                durableIntentRequiredBeforeTightening: false
            )
            preloadedDigest = nil
            applyCurrentRestrictionsLocked(at: reading.wallTime)
            return snapshotLocked(at: reading.wallTime)
        }
    }

    func liveUpdateStatus(
        appleStateDigest: String,
        phase: ProtectedLiveUpdatePhase = .frozen,
        runningServiceDigest: String? = nil
    ) throws -> ProtectedLiveUpdateStatus {
        try withLock {
            let protection = snapshotLocked(at: clock.read().wallTime).protection
            if phase == .idle {
                guard state.liveUpdateGate == nil, state.updateGateToken == nil, !readOnlyUntilFinalize else {
                    throw ProtectedStateError.updateInProgress
                }
                return ProtectedLiveUpdateStatus(
                    phase: .idle,
                    generation: nil,
                    stateDigest: try ServiceStateDigest.hash(state),
                    appleStateDigest: appleStateDigest,
                    successorDigest: nil,
                    runningServiceDigest: runningServiceDigest,
                    isEnforcing: protection.isEnforcing && protection.lastAppliedAt != nil,
                    issues: protection.issues
                )
            }
            guard let gate = state.liveUpdateGate else {
                throw ProtectedStateError.updateUnavailable
            }
            return ProtectedLiveUpdateStatus(
                phase: phase,
                generation: gate.generation,
                stateDigest: try preloadedDigest ?? ServiceStateDigest.hash(state),
                appleStateDigest: appleStateDigest,
                successorDigest: gate.successorDigest,
                isEnforcing: protection.isEnforcing && protection.lastAppliedAt != nil,
                issues: protection.issues
            )
        }
    }

    private func mutate(
        _ operation: (inout ProtectedState, ClockReading) throws -> Void
    ) throws -> ProtectedServiceSnapshot {
        try withLock {
            let reading = clock.read()
            try resumePendingCommitLocked(at: reading)
            guard state.updateGateToken == nil,
                state.liveUpdateGate == nil,
                !readOnlyUntilFinalize
            else {
                throw ProtectedStateError.updateInProgress
            }
            try reconcileLocked(at: reading, forceCheckpoint: false)
            var candidate = state
            try operation(&candidate, reading)
            try commitLocked(
                candidate,
                at: reading,
                saveRequired: true,
                durableIntentRequiredBeforeTightening: true
            )
            return snapshotLocked(at: reading.wallTime)
        }
    }

    private func tick() {
        withLock {
            let reading = refreshLocked()
            if needsEnforcementRetry,
                reading.continuousTime - lastRetryContinuous >= enforcementRetryInterval
            {
                applyCurrentRestrictionsLocked(at: reading.wallTime)
                lastRetryContinuous = reading.continuousTime
            }
        }
    }

    private func reconcileLocked(at reading: ClockReading, forceCheckpoint: Bool) throws {
        guard state.blocks.contains(where: { $0.activation != nil }) else { return }
        let oldKinds = phaseKinds(in: state)
        var candidate = state
        _ = candidate.advance(to: reading)
        let newKinds = phaseKinds(in: candidate)
        let restrictionsChanged = candidate.effectiveRestrictions() != state.effectiveRestrictions()
        let phaseChanged = oldKinds != newKinds
        let checkpointDue =
            forceCheckpoint
            || reading.continuousTime < lastCheckpointContinuous
            || reading.continuousTime - lastCheckpointContinuous >= checkpointInterval
        if restrictionsChanged || phaseChanged || checkpointDue {
            try commitLocked(
                candidate,
                at: reading,
                saveRequired: true,
                durableIntentRequiredBeforeTightening: false
            )
        } else {
            state = candidate
        }
    }

    private func commitLocked(
        _ candidate: ProtectedState,
        at reading: ClockReading,
        saveRequired: Bool,
        durableIntentRequiredBeforeTightening: Bool
    ) throws {
        let oldRestrictions = state.effectiveRestrictions()
        let candidateRestrictions = candidate.effectiveRestrictions()
        let stagedRestrictions = oldRestrictions.union(candidateRestrictions)
        let plan = PauseCoreTransactionPlan(
            requiresSchedulePrerequisite: false,
            hasTightening: stagedRestrictions != oldRestrictions,
            intentFailurePolicy: durableIntentRequiredBeforeTightening ? .stop : .continueForSafety,
            savesCandidate: saveRequired,
            hasRelaxation: candidateRestrictions != stagedRestrictions
        )
        let stages = try plan.orderedStages
        let needsPrecommitApply = stages.contains(.applyTightening)
        var intentWasSaved = false

        if needsPrecommitApply {
            do {
                try stateStore.savePendingCandidate(candidate)
                intentWasSaved = true
            } catch {
                recordRuntimeIssue(
                    code: "state_write_failed",
                    message: error.localizedDescription,
                    blockIDs: stagedRestrictions.contributingBlockIDs
                )
                if plan.intentFailurePolicy == .stop { throw error }
            }
            do {
                try applyLocked(stagedRestrictions, at: reading.wallTime)
                clearRuntimeIssues(codes: ["enforcement_apply_failed"])
            } catch {
                pendingRestrictions = stagedRestrictions
                if intentWasSaved { pendingCommitCandidate = candidate }
                recordRuntimeIssue(
                    code: "enforcement_apply_failed",
                    message: error.localizedDescription,
                    blockIDs: stagedRestrictions.contributingBlockIDs
                )
                needsEnforcementRetry = true
                throw error
            }
        }

        do {
            if stages.contains(.saveCandidate) { try stateStore.save(candidate) }
        } catch {
            pendingRestrictions = stagedRestrictions
            if intentWasSaved { pendingCommitCandidate = candidate }
            recordRuntimeIssue(
                code: "state_write_failed",
                message: error.localizedDescription,
                blockIDs: stagedRestrictions.contributingBlockIDs
            )
            throw error
        }

        // A block that starts, ends, or changes moves browser rules, even when hosts entries stay the same.
        let browserRulesChanged =
            phaseKinds(in: state) != phaseKinds(in: candidate)
            || state.blocks.map(\.draft) != candidate.blocks.map(\.draft)
        state = candidate
        if browserRulesChanged { rulesChanged() }
        pendingCommitCandidate = nil
        pendingRestrictions = nil
        lastCheckpointContinuous = reading.continuousTime
        clearRuntimeIssues(codes: ["state_write_failed", "state_checkpoint_failed"])
        if intentWasSaved {
            do {
                try stateStore.clearPendingCandidate()
                journalCleanupPending = false
                clearRuntimeIssues(codes: ["transition_journal_cleanup_failed"])
            } catch {
                journalCleanupPending = true
                recordRuntimeIssue(
                    code: "transition_journal_cleanup_failed",
                    message: error.localizedDescription,
                    blockIDs: candidateRestrictions.contributingBlockIDs
                )
                throw error
            }
        }
        if stages.contains(.applyRelaxation) {
            do {
                try applyLocked(candidateRestrictions, at: reading.wallTime)
                clearRuntimeIssues(codes: ["enforcement_relaxation_failed"])
            } catch {
                recordRuntimeIssue(
                    code: "enforcement_relaxation_failed",
                    message: error.localizedDescription,
                    blockIDs: candidateRestrictions.contributingBlockIDs
                )
                needsEnforcementRetry = true
            }
        }
    }

    private func resumePendingCommitLocked(at reading: ClockReading) throws {
        if journalCleanupPending {
            do {
                try stateStore.clearPendingCandidate()
                journalCleanupPending = false
                clearRuntimeIssues(codes: ["transition_journal_cleanup_failed"])
            } catch {
                recordRuntimeIssue(
                    code: "transition_journal_cleanup_failed",
                    message: error.localizedDescription,
                    blockIDs: state.effectiveRestrictions().contributingBlockIDs
                )
                throw error
            }
        }
        guard var pendingCommitCandidate else { return }
        _ = pendingCommitCandidate.advance(to: reading)
        self.pendingCommitCandidate = pendingCommitCandidate
        try commitLocked(
            pendingCommitCandidate,
            at: reading,
            saveRequired: true,
            durableIntentRequiredBeforeTightening: true
        )
    }

    private func applyCurrentRestrictionsLocked(at date: Date) {
        let restrictions = currentRestrictions()
        do {
            try applyLocked(restrictions, at: date)
            clearRuntimeIssues(codes: ["enforcement_apply_failed"])
        } catch {
            recordRuntimeIssue(
                code: "enforcement_apply_failed",
                message: error.localizedDescription,
                blockIDs: restrictions.contributingBlockIDs
            )
            needsEnforcementRetry = true
        }
    }

    /// Someone with administrator access can edit the hosts file at any time; put the entries back.
    /// A live update owns enforcement until it ends.
    func repairHosts() {
        withLock {
            guard state.liveUpdateGate == nil && !readOnlyUntilFinalize else { return }
            let restrictions = currentRestrictions()
            do {
                try enforcer.repairHosts(restrictions)
            } catch {
                recordRuntimeIssue(
                    code: "enforcement_apply_failed",
                    message: error.localizedDescription,
                    blockIDs: restrictions.contributingBlockIDs
                )
                needsEnforcementRetry = true
            }
        }
    }

    private func applyLocked(_ restrictions: EffectiveRestrictions, at date: Date) throws {
        enforcementIssues = try enforcer.apply(restrictions)
        lastAppliedAt = date
        needsEnforcementRetry = !enforcementIssues.isEmpty
    }

    private func recordRuntimeIssue(code: String, message: String, blockIDs: [UUID]) {
        runtimeIssues.removeAll { $0.code == code }
        runtimeIssues.insert(
            ProtectionIssue(code: code, message: message, blockIDs: blockIDs),
            at: 0
        )
        runtimeIssues = Array(runtimeIssues.prefix(16))
    }

    private func clearRuntimeIssues(codes: Set<String>) {
        runtimeIssues.removeAll { codes.contains($0.code) }
    }

    private func currentRestrictions() -> EffectiveRestrictions {
        pendingRestrictions
            ?? (state.liveUpdateGate == nil
                ? state.effectiveRestrictions() : state.conservativeUpdateRestrictions())
    }

    private func snapshotLocked(at date: Date) -> ProtectedServiceSnapshot {
        state.snapshot(at: date, protection: protectionStatusLocked())
    }

    private func protectionStatusLocked() -> ProtectionStatus {
        let issues = Array((runtimeIssues + enforcementIssues).prefix(16))
        return ProtectionStatus(
            serviceVersion: ProtectedServiceContract.serviceVersion,
            isEnforcing: issues.isEmpty,
            lastAppliedAt: lastAppliedAt,
            issues: issues,
            releaseVersion: ReleaseVersion.version,
            releaseBuild: ReleaseVersion.build
        )
    }

    private func phaseKinds(in state: ProtectedState) -> [UUID: Int] {
        Dictionary(
            uniqueKeysWithValues: state.blocks.map { block in
                let kind: Int
                switch block.activation?.phase() ?? .inactive {
                case .inactive: kind = 0
                case .active: kind = 1
                case .waitingForBreak: kind = 2
                case .waitingForFullUnlock: kind = 3
                case .breakActive: kind = 4
                }
                return (block.id, kind)
            }
        )
    }

    private func withLock<T>(_ operation: () throws -> T) rethrows -> T {
        lock.lock()
        defer { lock.unlock() }
        return try operation()
    }
}

final class ProtectedStandbyEngine: @unchecked Sendable {
    private let stateStore: ProtectedStateStoring
    private let enforcer: ProtectionEnforcing
    private let clock: ServiceClock
    private let state: ProtectedState
    private let gate: ProtectedLiveUpdateGate
    private let appleStateDigest: String
    private let stateDigest: String
    private let lock = NSLock()
    private var enforcementIssues: [ProtectionIssue] = []
    private var lastAppliedAt: Date?
    private var retired = false

    init(
        stateStore: ProtectedStateStoring,
        stored: StoredProtectedState,
        appleStateDigest: String,
        token: UUID,
        runningDigest: String,
        enforcer: ProtectionEnforcing,
        clock: ServiceClock = SystemServiceClock()
    ) throws {
        let state = stored.state
        guard let gate = state.liveUpdateGate,
            gate.token == token,
            gate.successorDigest == runningDigest
        else { throw ProtectedStateError.updateNotOwned }
        self.stateStore = stateStore
        self.state = state
        stateDigest = stored.digest
        self.gate = gate
        self.appleStateDigest = appleStateDigest
        self.enforcer = enforcer
        self.clock = clock
        enforcementIssues = try enforcer.apply(state.conservativeUpdateRestrictions())
        lastAppliedAt = clock.read().wallTime
    }

    func readiness(token: UUID) throws -> ProtectedLiveUpdateStatus {
        lock.lock()
        defer { lock.unlock() }
        guard gate.token == token, !retired else { throw ProtectedStateError.updateNotOwned }
        return ProtectedLiveUpdateStatus(
            phase: .standbyReady,
            generation: gate.generation,
            stateDigest: stateDigest,
            appleStateDigest: appleStateDigest,
            successorDigest: gate.successorDigest,
            isEnforcing: enforcementIssues.isEmpty && lastAppliedAt != nil,
            issues: enforcementIssues
        )
    }

    func list() -> ProtectedServiceSnapshot {
        lock.lock()
        defer { lock.unlock() }
        return state.snapshot(
            at: clock.read().wallTime,
            protection: ProtectionStatus(
                serviceVersion: ProtectedServiceContract.serviceVersion,
                isEnforcing: !retired && enforcementIssues.isEmpty && lastAppliedAt != nil,
                lastAppliedAt: lastAppliedAt,
                issues: enforcementIssues,
                releaseVersion: ReleaseVersion.version,
                releaseBuild: ReleaseVersion.build
            )
        )
    }

    func retire(token: UUID) throws -> ProtectedLiveUpdateStatus {
        lock.lock()
        defer { lock.unlock() }
        guard gate.token == token, !retired else { throw ProtectedStateError.updateNotOwned }
        let current = try stateStore.loadReadOnly(requireCurrentFormat: true)
        guard let completion = current.lastLiveUpdateCompletion,
            current.liveUpdateGate == nil,
            completion.token == gate.token,
            completion.generation == gate.generation,
            completion.successorDigest == gate.successorDigest,
            completion.phase == .finalized || completion.phase == .cancelled
        else { throw ProtectedStateError.updateUnavailable }
        do {
            enforcementIssues = try enforcer.apply(EffectiveRestrictions(blockedDomains: [], contributingBlockIDs: []))
        } catch {
            enforcementIssues = [
                ProtectionIssue(
                    code: "standby_retirement_failed",
                    message: error.localizedDescription,
                    blockIDs: state.conservativeUpdateRestrictions().contributingBlockIDs
                )
            ]
            throw error
        }
        guard enforcementIssues.isEmpty else { throw ProtectedStateError.updateUnavailable }
        retired = true
        return ProtectedLiveUpdateStatus(
            phase: completion.phase,
            generation: gate.generation,
            stateDigest: try ServiceStateDigest.hash(current),
            appleStateDigest: appleStateDigest,
            successorDigest: gate.successorDigest,
            isEnforcing: false,
            issues: []
        )
    }
}
