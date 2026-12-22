import Foundation

enum ProtectedBlockLimits {
    static let maximumBlocks = 128
    static let maximumDeletedBlocks = 256
    /// Activation and request IDs kept per block, for each list.
    static let maximumRememberedIDs = 32
    static let maximumRequirementLength = 16_384
    static let serviceStatusReplyReserve = 64 * 1_024
    static let minimumDelay: TimeInterval = 60
    static let maximumDelay: TimeInterval = 366 * 24 * 60 * 60
}

struct ProtectedRules: Codable, Equatable, Sendable {
    let blockedDomains: [String]
    let allowedDomains: [String]
    let blockedAdultDomains: [String]
    let adultRulesVersion: Int?
    let blockedURLPatterns: [String]
    let blocksAdultWebsites: Bool

    var blocksStarterAdultSites: Bool { !blockedAdultDomains.isEmpty }
    var allBlockedDomains: [String] { blockedDomains + blockedAdultDomains }

    func includesAllRules(in previous: ProtectedRules) -> Bool {
        ProtectedPolicy.includesAllRules(self, in: previous)
    }

    func adding(
        domains: [String] = [],
        urlPatterns: [String] = [],
        adultWebsites: Bool = false
    ) -> ProtectedRules {
        ProtectedPolicy.addRules(
            self, domains: domains, urlPatterns: urlPatterns,
            adultWebsites: adultWebsites
        )
    }

    init(
        blockedDomains: [String],
        allowedDomains: [String] = [],
        blocksStarterAdultSites: Bool,
        blockedURLPatterns: [String] = [],
        blocksAdultWebsites: Bool = false
    ) {
        self = ProtectedPolicy.normalizeRules(
            ProtectedRules(
                blockedDomains: blockedDomains,
                allowedDomains: allowedDomains,
                blockedAdultDomains: blocksStarterAdultSites ? StarterAdultRules.domains : [],
                adultRulesVersion: blocksStarterAdultSites ? StarterAdultRules.version : nil,
                blockedURLPatterns: blockedURLPatterns,
                blocksAdultWebsites: blocksAdultWebsites
            ))
    }

    init(
        blockedDomains: [String],
        allowedDomains: [String] = [],
        blockedAdultDomains: [String],
        adultRulesVersion: Int?,
        blockedURLPatterns: [String] = [],
        blocksAdultWebsites: Bool = false
    ) {
        self.blocksAdultWebsites = blocksAdultWebsites
        self.blockedDomains = blockedDomains
        self.allowedDomains = allowedDomains
        self.blockedAdultDomains = blockedAdultDomains
        self.adultRulesVersion = adultRulesVersion
        self.blockedURLPatterns = blockedURLPatterns
    }

    private enum CodingKeys: String, CodingKey {
        case blockedDomains
        case blockedApplications
        case allowedDomains
        case blockedAdultDomains
        case adultRulesVersion
        case blockedURLPatterns
        case blocksAdultWebsites
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            blockedDomains: try container.decode([String].self, forKey: .blockedDomains),
            allowedDomains: try container.decodeIfPresent([String].self, forKey: .allowedDomains) ?? [],
            blockedAdultDomains: try container.decode([String].self, forKey: .blockedAdultDomains),
            adultRulesVersion: try container.decodeIfPresent(Int.self, forKey: .adultRulesVersion),
            blockedURLPatterns: decoder.userInfo[.serviceIPC] != nil
                ? try container.decode([String].self, forKey: .blockedURLPatterns)
                : try container.decodeIfPresent([String].self, forKey: .blockedURLPatterns) ?? [],
            blocksAdultWebsites: container.contains(.blocksAdultWebsites)
                ? try container.decode(Bool.self, forKey: .blocksAdultWebsites) : false
        )
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        // Removed in 0.2.27. The 0.2.26 app still requires this array during handoff.
        if encoder.userInfo[.serviceIPC] != nil {
            try container.encode([String](), forKey: .blockedApplications)
        }
        try container.encode(blockedDomains, forKey: .blockedDomains)
        if !allowedDomains.isEmpty { try container.encode(allowedDomains, forKey: .allowedDomains) }
        try container.encode(blockedAdultDomains, forKey: .blockedAdultDomains)
        try container.encodeIfPresent(adultRulesVersion, forKey: .adultRulesVersion)
        try container.encode(blockedURLPatterns, forKey: .blockedURLPatterns)
        if blocksAdultWebsites { try container.encode(true, forKey: .blocksAdultWebsites) }
    }

    func validateForPersistence() throws {
        try ProtectedPolicy.validateRules(self)
    }
}

struct ProtectedBlockDraft: Codable, Equatable, Sendable {
    let name: String
    let rules: ProtectedRules
    let protectionMode: ProtectionMode
    let breakDelay: TimeInterval
    let fullUnlockDelay: TimeInterval
    let breakDuration: TimeInterval
    let elapsedDuration: TimeInterval?

    private enum CodingKeys: String, CodingKey {
        case name
        case rules
        case protectionMode
        case breakDelay
        case fullUnlockDelay
        case breakDuration
        case elapsedDuration
    }

    init(
        name: String,
        rules: ProtectedRules,
        protectionMode: ProtectionMode = .softLock,
        breakDelay: TimeInterval,
        fullUnlockDelay: TimeInterval,
        breakDuration: TimeInterval,
        elapsedDuration: TimeInterval?
    ) {
        self.name = name
        self.rules = rules
        self.protectionMode = protectionMode
        self.breakDelay = breakDelay
        self.fullUnlockDelay = fullUnlockDelay
        self.breakDuration = breakDuration
        self.elapsedDuration = elapsedDuration
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        name = try container.decode(String.self, forKey: .name)
        rules = try container.decode(ProtectedRules.self, forKey: .rules)
        if decoder.userInfo[.serviceIPC] != nil || container.contains(.protectionMode) {
            protectionMode = try container.decode(ProtectionMode.self, forKey: .protectionMode)
        } else {
            protectionMode = .softLock
        }
        breakDelay = try container.decode(TimeInterval.self, forKey: .breakDelay)
        fullUnlockDelay = try container.decode(TimeInterval.self, forKey: .fullUnlockDelay)
        breakDuration = try container.decode(TimeInterval.self, forKey: .breakDuration)
        elapsedDuration = try container.decodeIfPresent(TimeInterval.self, forKey: .elapsedDuration)
    }

    func validatedForMutation() throws -> ProtectedBlockDraft {
        let cleanName = try ProtectedPolicy.validateDraft(self, mutation: true)
        return ProtectedBlockDraft(
            name: cleanName,
            rules: rules,
            protectionMode: protectionMode,
            breakDelay: breakDelay,
            fullUnlockDelay: fullUnlockDelay,
            breakDuration: breakDuration,
            elapsedDuration: elapsedDuration
        )
    }

    func validateForPersistence() throws {
        _ = try ProtectedPolicy.validateDraft(self, mutation: false)
    }
}

enum ProtectedRequestKind: String, Codable, Equatable, Sendable {
    case breakAccess
    case fullUnlock
}

/// Signed proof from time servers. Only the shared sync code creates and checks it.
struct ProtectedTimeStamp: Codable, Equatable, Sendable {
    struct Proof: Codable, Equatable, Sendable {
        let server: String
        let response: String
    }
    let proofs: [Proof]
}

/// Links protected time to signed internet time. Only the shared sync code changes it.
struct ProtectedSignedAnchor: Codable, Equatable, Sendable {
    let elapsed: TimeInterval
    let unix: TimeInterval
}

struct ProtectedPendingRequest: Codable, Equatable, Sendable {
    let kind: ProtectedRequestKind
    let requestedAtElapsed: TimeInterval
    let requestedAtWallTime: Date
    /// Names the request on every synced device. Missing in state from before sync.
    let id: UUID?
    private(set) var stamp: ProtectedTimeStamp?

    init(
        kind: ProtectedRequestKind,
        requestedAtElapsed: TimeInterval,
        requestedAtWallTime: Date,
        id: UUID? = UUID()
    ) {
        self.kind = kind
        self.requestedAtElapsed = requestedAtElapsed
        self.requestedAtWallTime = requestedAtWallTime
        self.id = id
    }
}

extension Optional where Wrapped == [UUID] {
    /// Adds `id` as the newest one and drops the oldest over the limit.
    fileprivate mutating func remember(_ id: UUID?) {
        guard let id else { return }
        let others = (self ?? []).filter { $0 != id }
        self = Array((others + [id]).suffix(ProtectedBlockLimits.maximumRememberedIDs))
    }
}

struct ProtectedActivation: Codable, Equatable, Sendable {
    private(set) var frozenDraft: ProtectedBlockDraft
    let activatedAt: Date
    private(set) var accumulatedElapsed: TimeInterval
    private(set) var anchorContinuousTime: TimeInterval?
    private(set) var anchorBootIdentifier: String?
    private(set) var pendingRequest: ProtectedPendingRequest?
    private(set) var breakEndsAtElapsed: TimeInterval?
    /// Names the activation on every synced device. Missing in state from before sync.
    let id: UUID?
    private(set) var stamp: ProtectedTimeStamp?
    private(set) var signedAnchor: ProtectedSignedAnchor?
    /// Requests this device already took, newest last, so that none runs twice.
    private(set) var requestIDs: [UUID]?
    /// Break requests the user cancelled, newest last.
    private(set) var cancelledRequestIDs: [UUID]?

    init(draft: ProtectedBlockDraft, reading: ClockReading) {
        frozenDraft = draft
        activatedAt = reading.wallTime
        accumulatedElapsed = 0
        anchorContinuousTime = reading.continuousTime
        anchorBootIdentifier = reading.bootIdentifier
        pendingRequest = nil
        breakEndsAtElapsed = nil
        id = UUID()
    }

    mutating func addRules(from draft: ProtectedBlockDraft) {
        frozenDraft = draft
    }

    mutating func request(_ kind: ProtectedRequestKind, at reading: ClockReading) throws {
        guard advance(to: reading) else { throw ProtectedStateError.inactive }
        if kind == .breakAccess, !frozenDraft.protectionMode.allowsBreaks {
            throw ProtectedStateError.invalid("Hard Pause plans do not allow breaks.")
        }
        var lifecycle = coreLifecycleState
        do {
            switch kind {
            case .breakAccess:
                try PauseCoreLifecycle.requestBreak(
                    &lifecycle,
                    at: accumulatedElapsed,
                    delay: frozenDraft.breakDelay,
                    duration: frozenDraft.breakDuration
                )
            case .fullUnlock:
                try PauseCoreLifecycle.requestFullUnlock(
                    &lifecycle,
                    at: accumulatedElapsed,
                    delay: frozenDraft.fullUnlockDelay
                )
            }
        } catch let error as PauseCoreLifecycleError {
            throw protectedStateError(for: error)
        }
        let request = ProtectedPendingRequest(
            kind: kind,
            requestedAtElapsed: accumulatedElapsed,
            requestedAtWallTime: reading.wallTime
        )
        pendingRequest = request
        requestIDs.remember(request.id)
    }

    mutating func cancelBreakRequest(at reading: ClockReading) throws {
        guard advance(to: reading) else { throw ProtectedStateError.inactive }
        var lifecycle = coreLifecycleState
        do {
            try PauseCoreLifecycle.cancelBreak(&lifecycle)
        } catch let error as PauseCoreLifecycleError {
            throw protectedStateError(for: error)
        }
        cancelledRequestIDs.remember(pendingRequest?.id)
        pendingRequest = nil
    }

    @discardableResult
    mutating func advance(to reading: ClockReading) -> Bool {
        accrue(to: reading)
        var lifecycle = coreLifecycleState
        PauseCoreLifecycle.reconcile(&lifecycle, at: accumulatedElapsed)
        pendingRequest = lifecycle.pendingRequest == nil ? nil : pendingRequest
        breakEndsAtElapsed = lifecycle.breakEndsAt
        return lifecycle.isActive
    }

    func phase() -> ProtectedBlockPhase {
        switch PauseCoreLifecycle.phase(of: coreLifecycleState, at: accumulatedElapsed) {
        case .inactive:
            return .inactive
        case .active(let naturalEndRemaining):
            return .active(naturalEndRemaining: naturalEndRemaining)
        case .waitingForBreak(let remaining, let naturalEndRemaining):
            return .waitingForBreak(
                remaining: remaining,
                naturalEndRemaining: naturalEndRemaining
            )
        case .waitingForFullUnlock(let remaining, let naturalEndRemaining):
            return .waitingForFullUnlock(
                remaining: remaining,
                naturalEndRemaining: naturalEndRemaining
            )
        case .breakActive(let remaining, let fullUnlockRemaining, let naturalEndRemaining):
            return .breakActive(
                remaining: remaining,
                fullUnlockRemaining: fullUnlockRemaining,
                naturalEndRemaining: naturalEndRemaining
            )
        }
    }

    func validateForPersistence() throws {
        try frozenDraft.validateForPersistence()
        guard activatedAt.timeIntervalSinceReferenceDate.isFinite,
            accumulatedElapsed.isFinite,
            accumulatedElapsed >= 0
        else {
            throw ProtectedStateError.invalid("An active block has an invalid elapsed time.")
        }
        if let anchorContinuousTime {
            guard anchorContinuousTime.isFinite, anchorContinuousTime >= 0 else {
                throw ProtectedStateError.invalid("An active block has an invalid clock checkpoint.")
            }
        }
        if let anchorBootIdentifier, anchorBootIdentifier.count > 256 {
            throw ProtectedStateError.invalid("An active block has an invalid boot identifier.")
        }
        if let pendingRequest {
            guard pendingRequest.requestedAtElapsed.isFinite,
                pendingRequest.requestedAtElapsed >= 0,
                pendingRequest.requestedAtElapsed <= accumulatedElapsed,
                pendingRequest.requestedAtWallTime.timeIntervalSinceReferenceDate.isFinite
            else {
                throw ProtectedStateError.invalid("An active block has an invalid request.")
            }
            if !frozenDraft.protectionMode.allowsBreaks, pendingRequest.kind == .breakAccess {
                throw ProtectedStateError.invalid("A Hard Pause plan contains a pending break request.")
            }
        }
        if let breakEndsAtElapsed {
            guard breakEndsAtElapsed.isFinite, breakEndsAtElapsed >= 0 else {
                throw ProtectedStateError.invalid("An active block has an invalid break.")
            }
            guard frozenDraft.protectionMode.allowsBreaks else {
                throw ProtectedStateError.invalid("A Hard Pause plan contains an active break.")
            }
        }
    }

    private mutating func accrue(to reading: ClockReading) {
        let projection = PauseCoreClock.project(
            checkpoint: PauseCoreClockCheckpoint(
                logicalTime: accumulatedElapsed,
                elapsedSinceBoot: anchorContinuousTime,
                bootIdentifier: anchorBootIdentifier
            ),
            reading: PauseCoreClockReading(
                elapsedSinceBoot: reading.continuousTime,
                bootIdentifier: reading.bootIdentifier
            )
        )
        accumulatedElapsed = projection.logicalTime
        anchorBootIdentifier = reading.bootIdentifier
        anchorContinuousTime = reading.continuousTime
    }

    private var coreLifecycleState: PauseCoreLifecycleState {
        let corePending = pendingRequest.map { request in
            let delay =
                request.kind == .breakAccess ? frozenDraft.breakDelay : frozenDraft.fullUnlockDelay
            let readyAt = request.requestedAtElapsed + delay
            return PauseCorePendingRequest(
                kind: request.kind == .breakAccess ? .breakAccess : .fullUnlock,
                readyAt: readyAt,
                breakEndsAt: request.kind == .breakAccess
                    ? readyAt + frozenDraft.breakDuration
                    : nil
            )
        }
        return PauseCoreLifecycleState(
            isActive: true,
            naturalEndAt: frozenDraft.elapsedDuration,
            pendingRequest: corePending,
            breakEndsAt: breakEndsAtElapsed
        )
    }

    private func protectedStateError(for error: PauseCoreLifecycleError) -> ProtectedStateError {
        switch error {
        case .inactive:
            return .inactive
        case .pendingRequestExists:
            return .pendingRequestExists
        case .breakAlreadyActive:
            return .breakAlreadyActive
        case .noPendingBreakRequest:
            return .noPendingBreakRequest
        case .coreUnavailable:
            return .invalid("The protection core is unavailable.")
        }
    }
}

enum ProtectedBlockPhase: Codable, Equatable, Sendable {
    case inactive
    case active(naturalEndRemaining: TimeInterval?)
    case waitingForBreak(remaining: TimeInterval, naturalEndRemaining: TimeInterval?)
    case waitingForFullUnlock(remaining: TimeInterval, naturalEndRemaining: TimeInterval?)
    case breakActive(
        remaining: TimeInterval,
        fullUnlockRemaining: TimeInterval?,
        naturalEndRemaining: TimeInterval?
    )

    var canCancelBreak: Bool {
        if case .waitingForBreak = self { return true }
        return false
    }
}

struct ProtectedBlockRecord: Codable, Equatable, Identifiable, Sendable {
    let id: UUID
    private(set) var revision: Int
    private(set) var draft: ProtectedBlockDraft
    private(set) var activation: ProtectedActivation?
    /// Activations that ended here, newest last. A device that is behind cannot start them again.
    private(set) var endedActivationIDs: [UUID]?

    init(id: UUID = UUID(), revision: Int = 1, draft: ProtectedBlockDraft) {
        self.id = id
        self.revision = revision
        self.draft = draft
        activation = nil
    }

    mutating func update(_ draft: ProtectedBlockDraft) throws {
        let validated = try draft.validatedForMutation()
        if var activation {
            guard validated.name == self.draft.name,
                validated.protectionMode == self.draft.protectionMode,
                validated.breakDelay == self.draft.breakDelay,
                validated.fullUnlockDelay == self.draft.fullUnlockDelay,
                validated.breakDuration == self.draft.breakDuration,
                validated.elapsedDuration == self.draft.elapsedDuration,
                validated.rules.includesAllRules(in: self.draft.rules)
            else { throw ProtectedStateError.activeBlockIsImmutable }
            activation.addRules(from: validated)
            self.activation = activation
        }
        self.draft = validated
        revision += 1
    }

    mutating func activate(at reading: ClockReading) throws {
        guard activation == nil else { throw ProtectedStateError.activeBlockIsImmutable }
        let validated = try draft.validatedForMutation()
        draft = validated
        activation = ProtectedActivation(draft: validated, reading: reading)
        revision += 1
    }

    mutating func request(_ kind: ProtectedRequestKind, at reading: ClockReading) throws {
        guard var activation else { throw ProtectedStateError.inactive }
        do {
            try activation.request(kind, at: reading)
        } catch ProtectedStateError.inactive {
            end()
            throw ProtectedStateError.inactive
        }
        self.activation = activation
        revision += 1
    }

    mutating func cancelBreakRequest(at reading: ClockReading) throws {
        guard var activation else { throw ProtectedStateError.inactive }
        do {
            try activation.cancelBreakRequest(at: reading)
        } catch ProtectedStateError.inactive {
            end()
            throw ProtectedStateError.inactive
        }
        self.activation = activation
        revision += 1
    }

    @discardableResult
    mutating func advance(to reading: ClockReading) -> Bool {
        guard var activation else { return false }
        if activation.advance(to: reading) {
            self.activation = activation
            return true
        }
        end()
        return false
    }

    private mutating func end() {
        endedActivationIDs.remember(activation?.id)
        activation = nil
        revision += 1
    }

    func validateForPersistence() throws {
        guard revision >= 1 else { throw ProtectedStateError.invalid("A block revision is invalid.") }
        try draft.validateForPersistence()
        try activation?.validateForPersistence()
        if let activation, activation.frozenDraft != draft {
            throw ProtectedStateError.invalid("An active block does not match its fixed draft.")
        }
    }
}

/// A deleted block, kept so that a synced device that is behind does not bring it back.
struct ProtectedDeletedBlock: Codable, Equatable, Sendable {
    let id: UUID
    let revision: Int
    let endedActivationIDs: [UUID]?
}

struct ProtectedLiveUpdateGate: Codable, Equatable, Sendable {
    let token: UUID
    let generation: UUID
    let successorDigest: String

    func validate() throws {
        guard successorDigest.utf8.count == 64,
            successorDigest.utf8.allSatisfy({
                (48...57).contains($0) || (97...102).contains($0)
            })
        else {
            throw ProtectedStateError.invalid("The update successor digest is invalid.")
        }
    }
}

struct ProtectedLiveUpdateCompletion: Codable, Equatable, Sendable {
    let token: UUID
    let generation: UUID
    let successorDigest: String
    let phase: ProtectedLiveUpdatePhase
}

struct ProtectedState: Codable, Equatable, Sendable {
    static let currentSchemaVersion = 2

    private struct RestrictionInput: Encodable {
        struct Block: Encodable {
            struct Activation: Encodable {
                let accumulatedElapsed: TimeInterval
                let breakEndsAtElapsed: TimeInterval?
                let rules: ProtectedRules
            }

            let id: UUID
            let activation: Activation?
        }

        let blocks: [Block]
        let includingBreaks: Bool
    }

    let schemaVersion: Int
    private(set) var blocks: [ProtectedBlockRecord]
    private(set) var deletedBlocks: [ProtectedDeletedBlock]
    private(set) var updateGateToken: UUID?
    private(set) var liveUpdateGate: ProtectedLiveUpdateGate?
    private(set) var lastLiveUpdateCompletion: ProtectedLiveUpdateCompletion?
    private(set) var lastInactiveMigrationToken: UUID?

    private enum CodingKeys: String, CodingKey {
        case schemaVersion
        case blocks
        case deletedBlocks
        case updateGateToken
        case liveUpdateGate
        case lastLiveUpdateCompletion
        case lastInactiveMigrationToken
    }

    init(blocks: [ProtectedBlockRecord] = []) {
        schemaVersion = Self.currentSchemaVersion
        self.blocks = blocks
        deletedBlocks = []
        updateGateToken = nil
        liveUpdateGate = nil
        lastLiveUpdateCompletion = nil
        lastInactiveMigrationToken = nil
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        schemaVersion = try container.decode(Int.self, forKey: .schemaVersion)
        blocks = try container.decode([ProtectedBlockRecord].self, forKey: .blocks)
        deletedBlocks =
            try container.decodeIfPresent([ProtectedDeletedBlock].self, forKey: .deletedBlocks) ?? []
        updateGateToken = try container.decodeIfPresent(UUID.self, forKey: .updateGateToken)
        liveUpdateGate = try container.decodeIfPresent(ProtectedLiveUpdateGate.self, forKey: .liveUpdateGate)
        lastLiveUpdateCompletion = try container.decodeIfPresent(
            ProtectedLiveUpdateCompletion.self, forKey: .lastLiveUpdateCompletion
        )
        lastInactiveMigrationToken = try container.decodeIfPresent(
            UUID.self, forKey: .lastInactiveMigrationToken
        )
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(schemaVersion, forKey: .schemaVersion)
        try container.encode(blocks, forKey: .blocks)
        if !deletedBlocks.isEmpty { try container.encode(deletedBlocks, forKey: .deletedBlocks) }
        try container.encodeIfPresent(updateGateToken, forKey: .updateGateToken)
        try container.encodeIfPresent(liveUpdateGate, forKey: .liveUpdateGate)
        try container.encodeIfPresent(lastLiveUpdateCompletion, forKey: .lastLiveUpdateCompletion)
        try container.encodeIfPresent(lastInactiveMigrationToken, forKey: .lastInactiveMigrationToken)
    }

    mutating func prepareUpdate(token: UUID) throws {
        guard liveUpdateGate == nil else {
            throw ProtectedStateError.updateInProgress
        }
        if let updateGateToken {
            guard updateGateToken == token else { throw ProtectedStateError.updateInProgress }
            return
        }
        updateGateToken = token
    }

    mutating func cancelUpdate(token: UUID) throws {
        guard let updateGateToken else { return }
        guard updateGateToken == token else { throw ProtectedStateError.updateNotOwned }
        self.updateGateToken = nil
    }

    mutating func beginLiveUpdate(_ gate: ProtectedLiveUpdateGate) throws {
        guard updateGateToken == nil, liveUpdateGate == nil else {
            throw ProtectedStateError.updateInProgress
        }
        liveUpdateGate = gate
    }

    mutating func endLiveUpdate(token: UUID, finalized: Bool) throws {
        guard let liveUpdateGate else { throw ProtectedStateError.updateUnavailable }
        guard liveUpdateGate.token == token else { throw ProtectedStateError.updateNotOwned }
        lastLiveUpdateCompletion = ProtectedLiveUpdateCompletion(
            token: liveUpdateGate.token,
            generation: liveUpdateGate.generation,
            successorDigest: liveUpdateGate.successorDigest,
            phase: finalized ? .finalized : .cancelled
        )
        self.liveUpdateGate = nil
    }

    mutating func completeInactiveMigration(token: UUID) {
        lastInactiveMigrationToken = token
    }

    mutating func create(_ draft: ProtectedBlockDraft) throws -> ProtectedBlockRecord {
        guard blocks.count < ProtectedBlockLimits.maximumBlocks else {
            throw ProtectedStateError.blockLimitReached
        }
        let record = ProtectedBlockRecord(draft: try draft.validatedForMutation())
        var candidate = self
        candidate.blocks.append(record)
        try candidate.validateReplySize()
        self = candidate
        return record
    }

    mutating func update(id: UUID, expectedRevision: Int, draft: ProtectedBlockDraft) throws {
        let index = try checkedIndex(id: id, expectedRevision: expectedRevision)
        var candidate = self
        try candidate.blocks[index].update(draft)
        try candidate.validateReplySize()
        self = candidate
    }

    mutating func delete(id: UUID, expectedRevision: Int) throws {
        let index = try checkedIndex(id: id, expectedRevision: expectedRevision)
        guard blocks[index].activation == nil else { throw ProtectedStateError.activeBlockIsImmutable }
        let block = blocks.remove(at: index)
        let deleted = ProtectedDeletedBlock(
            id: block.id,
            revision: block.revision + 1,
            endedActivationIDs: block.endedActivationIDs
        )
        deletedBlocks = (deletedBlocks + [deleted]).suffix(ProtectedBlockLimits.maximumDeletedBlocks)
    }

    /// Takes the blocks of a sync merge. The merge only tightens active blocks.
    mutating func adopt(_ merged: ProtectedState) {
        blocks = merged.blocks
        deletedBlocks = merged.deletedBlocks
    }

    mutating func activate(id: UUID, expectedRevision: Int, at reading: ClockReading) throws {
        let index = try checkedIndex(id: id, expectedRevision: expectedRevision)
        var candidate = self
        try candidate.blocks[index].activate(at: reading)
        try candidate.validateReplySize()
        self = candidate
    }

    mutating func request(_ kind: ProtectedRequestKind, id: UUID, at reading: ClockReading) throws {
        guard let index = blocks.firstIndex(where: { $0.id == id }) else {
            throw ProtectedStateError.blockNotFound
        }
        try blocks[index].request(kind, at: reading)
    }

    mutating func cancelBreakRequest(id: UUID, at reading: ClockReading) throws {
        guard let index = blocks.firstIndex(where: { $0.id == id }) else {
            throw ProtectedStateError.blockNotFound
        }
        try blocks[index].cancelBreakRequest(at: reading)
    }

    @discardableResult
    mutating func advance(to reading: ClockReading) -> Set<UUID> {
        var ended = Set<UUID>()
        for index in blocks.indices where blocks[index].activation != nil {
            if !blocks[index].advance(to: reading) { ended.insert(blocks[index].id) }
        }
        return ended
    }

    func effectiveRestrictions() -> EffectiveRestrictions {
        restrictions(includingBreaks: false)
    }

    func conservativeUpdateRestrictions() -> EffectiveRestrictions {
        restrictions(includingBreaks: true)
    }

    private func restrictions(includingBreaks: Bool) -> EffectiveRestrictions {
        let input = RestrictionInput(
            blocks: blocks.map { block in
                RestrictionInput.Block(
                    id: block.id,
                    activation: block.activation.map {
                        RestrictionInput.Block.Activation(
                            accumulatedElapsed: $0.accumulatedElapsed,
                            breakEndsAtElapsed: $0.breakEndsAtElapsed,
                            rules: $0.frozenDraft.rules
                        )
                    }
                )
            },
            includingBreaks: includingBreaks
        )
        if let result: EffectiveRestrictions = try? RustCoreBridge.call("restrictions.compose", input) {
            return EffectiveRestrictions(
                blockedDomains: result.blockedDomains.sorted(),
                contributingBlockIDs: result.contributingBlockIDs.sorted { $0.uuidString < $1.uuidString },
                blockedURLPatterns: result.blockedURLPatterns.sorted()
            )
        }

        // A core failure must keep every active block's rules in force, including breaks.
        var domains = Set<String>()
        var urlPatterns = Set<String>()
        var contributingBlocks = Set<UUID>()
        for block in blocks {
            guard let activation = block.activation else { continue }
            contributingBlocks.insert(block.id)
            let rules = activation.frozenDraft.rules
            domains.formUnion(Set(rules.allBlockedDomains).subtracting(rules.allowedDomains))
            urlPatterns.formUnion(activation.frozenDraft.rules.blockedURLPatterns)
        }
        return EffectiveRestrictions(
            blockedDomains: domains.sorted(),
            contributingBlockIDs: contributingBlocks.sorted { $0.uuidString < $1.uuidString },
            blockedURLPatterns: urlPatterns.sorted()
        )
    }

    func snapshot(at date: Date, protection: ProtectionStatus) -> ProtectedServiceSnapshot {
        ProtectedServiceSnapshot(
            generatedAt: date,
            blocks: blocks.map {
                let phase: ProtectedBlockPhase
                if let activation = $0.activation {
                    phase =
                        liveUpdateGate == nil
                        ? activation.phase() : .active(naturalEndRemaining: nil)
                } else {
                    phase = .inactive
                }
                return ProtectedBlockSnapshot(
                    id: $0.id,
                    revision: $0.revision,
                    draft: $0.draft,
                    phase: phase
                )
            },
            effectiveRestrictions: liveUpdateGate == nil
                ? effectiveRestrictions() : conservativeUpdateRestrictions(),
            protection: protection
        )
    }

    func validateForPersistence() throws {
        guard schemaVersion == Self.currentSchemaVersion else {
            throw ProtectedStateError.invalid("The protected state format is not supported.")
        }
        let gateCount = [updateGateToken != nil, liveUpdateGate != nil]
            .filter { $0 }.count
        if gateCount > 1 {
            throw ProtectedStateError.invalid("Multiple update gates cannot be active.")
        }
        try liveUpdateGate?.validate()
        if let lastLiveUpdateCompletion {
            guard
                lastLiveUpdateCompletion.phase == .finalized
                    || lastLiveUpdateCompletion.phase == .cancelled
            else {
                throw ProtectedStateError.invalid("The update completion phase is invalid.")
            }
            try ProtectedLiveUpdateGate(
                token: UUID(),
                generation: lastLiveUpdateCompletion.generation,
                successorDigest: lastLiveUpdateCompletion.successorDigest
            ).validate()
        }
        guard blocks.count <= ProtectedBlockLimits.maximumBlocks,
            Set(blocks.map(\.id)).count == blocks.count
        else {
            throw ProtectedStateError.invalid("The protected state contains too many or duplicate blocks.")
        }
        guard deletedBlocks.count <= ProtectedBlockLimits.maximumDeletedBlocks else {
            throw ProtectedStateError.invalid("The protected state contains too many deleted blocks.")
        }
        for block in blocks { try block.validateForPersistence() }
        let encodedState = try JSONEncoder().encode(self)
        guard encodedState.count <= ProtectedServiceContract.maximumPayloadBytes else {
            throw ProtectedStateError.aggregateLimitReached
        }
        try validateReplySize()
    }

    private func checkedIndex(id: UUID, expectedRevision: Int) throws -> Int {
        guard let index = blocks.firstIndex(where: { $0.id == id }) else {
            throw ProtectedStateError.blockNotFound
        }
        guard blocks[index].revision == expectedRevision else {
            throw ProtectedStateError.revisionConflict
        }
        return index
    }

    private func validateReplySize() throws {
        let reply = ProtectedServiceReply.success(
            snapshot(at: Date(timeIntervalSinceReferenceDate: 0), protection: .unavailable)
        )
        let data = try JSONEncoder().encode(reply)
        let policyLimit =
            ProtectedServiceContract.maximumPayloadBytes
            - ProtectedBlockLimits.serviceStatusReplyReserve
        guard data.count <= policyLimit else {
            throw ProtectedStateError.aggregateLimitReached
        }
    }
}

struct EffectiveRestrictions: Codable, Equatable, Sendable {
    let blockedDomains: [String]
    let contributingBlockIDs: [UUID]
    let blockedURLPatterns: [String]

    init(
        blockedDomains: [String],
        contributingBlockIDs: [UUID],
        blockedURLPatterns: [String] = []
    ) {
        self.blockedDomains = blockedDomains
        self.contributingBlockIDs = contributingBlockIDs
        self.blockedURLPatterns = blockedURLPatterns
    }

    private enum CodingKeys: String, CodingKey {
        case blockedDomains
        case blockedApplications
        case contributingBlockIDs
        case blockedURLPatterns
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            blockedDomains: try container.decode([String].self, forKey: .blockedDomains),
            contributingBlockIDs: try container.decode([UUID].self, forKey: .contributingBlockIDs),
            blockedURLPatterns: decoder.userInfo[.serviceIPC] != nil
                ? try container.decode([String].self, forKey: .blockedURLPatterns)
                : try container.decodeIfPresent([String].self, forKey: .blockedURLPatterns) ?? []
        )
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        // Removed in 0.2.27. The 0.2.26 app still requires this array during handoff.
        if encoder.userInfo[.serviceIPC] != nil {
            try container.encode([String](), forKey: .blockedApplications)
        }
        try container.encode(blockedDomains, forKey: .blockedDomains)
        try container.encode(contributingBlockIDs, forKey: .contributingBlockIDs)
        try container.encode(blockedURLPatterns, forKey: .blockedURLPatterns)
    }
}

struct ProtectedBlockSnapshot: Codable, Equatable, Identifiable, Sendable {
    let id: UUID
    let revision: Int
    let draft: ProtectedBlockDraft
    let phase: ProtectedBlockPhase
}

struct ProtectionIssue: Codable, Equatable, Identifiable, Sendable {
    let code: String
    let message: String
    let blockIDs: [UUID]

    var id: String { "\(code):\(blockIDs.map(\.uuidString).joined(separator: ","))" }
}

extension ProtectionIssue {
    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        code = try values.decodeIfPresent(String.self, forKey: .code) ?? "unknown"
        message = try values.decodeIfPresent(String.self, forKey: .message) ?? "Protection needs attention."
        blockIDs = try values.decodeIfPresent([UUID].self, forKey: .blockIDs) ?? []
    }
}

struct ProtectionStatus: Codable, Equatable, Sendable {
    let serviceVersion: String
    let releaseVersion: String?
    let releaseBuild: String?
    let isEnforcing: Bool
    let lastAppliedAt: Date?
    let issues: [ProtectionIssue]

    init(
        serviceVersion: String,
        isEnforcing: Bool,
        lastAppliedAt: Date?,
        issues: [ProtectionIssue],
        releaseVersion: String? = nil,
        releaseBuild: String? = nil
    ) {
        self.serviceVersion = serviceVersion.utf8Prefix(maxBytes: 64)
        self.releaseVersion = releaseVersion?.utf8Prefix(maxBytes: 64)
        self.releaseBuild = releaseBuild?.utf8Prefix(maxBytes: 64)
        self.isEnforcing = isEnforcing
        self.lastAppliedAt = lastAppliedAt
        self.issues = issues.prefix(16).map {
            ProtectionIssue(
                code: $0.code.utf8Prefix(maxBytes: 64),
                message: $0.message.utf8Prefix(maxBytes: 256),
                blockIDs: Array($0.blockIDs.prefix(8))
            )
        }
    }

    static let unavailable = ProtectionStatus(
        serviceVersion: "unavailable",
        isEnforcing: false,
        lastAppliedAt: nil,
        issues: []
    )
}

extension String {
    fileprivate func utf8Prefix(maxBytes: Int) -> String {
        guard utf8.count > maxBytes else { return self }
        let bytes = Array(utf8.prefix(maxBytes))
        for count in stride(from: bytes.count, through: 0, by: -1) {
            if let value = String(bytes: bytes.prefix(count), encoding: .utf8) {
                return value
            }
        }
        return ""
    }
}

struct ProtectedServiceSnapshot: Codable, Equatable, Sendable {
    let generatedAt: Date?
    let blocks: [ProtectedBlockSnapshot]
    let effectiveRestrictions: EffectiveRestrictions
    let protection: ProtectionStatus
}

enum ProtectedStateError: LocalizedError, Equatable {
    case invalid(String)
    case blockNotFound
    case revisionConflict
    case activeBlockIsImmutable
    case inactive
    case pendingRequestExists
    case noPendingBreakRequest
    case breakAlreadyActive
    case blockLimitReached
    case aggregateLimitReached
    case updateUnavailable
    case updateInProgress
    case updateNotOwned

    var errorDescription: String? {
        switch self {
        case .invalid(let message): return message
        case .blockNotFound: return "The block no longer exists."
        case .revisionConflict: return "The block changed. Reload it and try again."
        case .activeBlockIsImmutable:
            return "An active block can only gain rules. It cannot be weakened or deleted."
        case .inactive: return "The block is not active."
        case .pendingRequestExists: return "A request is already waiting and cannot be replaced."
        case .noPendingBreakRequest: return "There is no pending break request to cancel."
        case .breakAlreadyActive: return "This block is already on a break."
        case .blockLimitReached: return "Hard Pause supports up to 128 saved blocks."
        case .aggregateLimitReached:
            return "The saved blocks contain too many rules for the protection service."
        case .updateUnavailable:
            return "The service is not healthy and inactive, so it cannot prepare for an update."
        case .updateInProgress: return "Another Hard Pause update is already in progress."
        case .updateNotOwned: return "This update request does not own the service update gate."
        }
    }
}
