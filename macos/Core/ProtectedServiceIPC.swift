import Foundation

enum ProtectedServiceContract {
    static let machServiceName = "org.hardpause.service"
    static let serviceVersion = "19"
    // Enable only after a native launchd/PF/hosts handoff and rollback proof.
    static let liveServiceHandoffEnabled = true
    static let safeUpdateSourceVersions: Set<String> = [
        "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17", "18",
    ]
    /// A Darwin notification with no data. It only tells the browser worker to check now.
    static let screenTimeChangedNotification = "org.hardpause.service.screen-time-changed"
    static let rulesChangedNotification = "org.hardpause.service.rules-changed"
    static let standbyMachServiceName = "org.hardpause.service.standby"
    static let updateMachServiceName = "org.hardpause.service.updates"
    static let maximumPayloadBytes = 1_048_576
    static let supportDirectory = "/Library/Application Support/HardPause"
    static let enrollmentPath = "\(supportDirectory)/enrollment-v1.json"
    static let statePath = "\(supportDirectory)/state-v2.json"
    static let appleLockdownStatePath = "\(supportDirectory)/apple-lockdown-state-v1.json"
    /// The key of this Mac and its paired devices.
    static let syncPath = "\(supportDirectory)/devices-v1.json"
    static let backupDirectory = "\(supportDirectory)/backups"

    static func supportsSafeUpdate(from installedVersion: String) -> Bool {
        installedVersion == serviceVersion || safeUpdateSourceVersions.contains(installedVersion)
    }
}

@objc protocol ProtectedServiceUpdateXPC {
    func installationStatus(withReply reply: @escaping (NSData) -> Void)
    func requestUpdate(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func currentAppleProtection(withReply reply: @escaping (NSData) -> Void)
    func inspectWebsiteSync(withReply reply: @escaping (NSData) -> Void)
    func claimWebsiteSync(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func completeWebsiteSync(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
}

/// Append-only across releases. Never remove or retype a field in this reply.
/// Older services omit restart evidence. Missing evidence never authorizes a restart.
struct ProtectedServiceUpdateInstallationStatus: Codable, Equatable, Sendable {
    let installedAppBuild: UInt64
    let serviceVersion: String
    let releaseBuild: String?
    let safeToRestartApp: Bool?

    init(installedAppBuild: UInt64, protection: ProtectionStatus) {
        self.installedAppBuild = installedAppBuild
        serviceVersion = protection.serviceVersion
        releaseBuild = protection.releaseBuild
        safeToRestartApp = protection.isEnforcing && protection.issues.isEmpty
    }

    func readyForRestart(build: UInt64) -> Bool {
        installedAppBuild == build && releaseBuild == String(build) && safeToRestartApp == true
    }
}

struct ProtectedServiceUpdateInstallationReply: Codable, Equatable, Sendable {
    let status: ProtectedServiceUpdateInstallationStatus?
    let error: ProtectedServiceErrorPayload?
}

struct ProtectedServiceUpdateRequest: Codable, Equatable, Sendable {
    let bundlePath: String
}

struct ProtectedServiceUpdateReply: Codable, Equatable, Sendable {
    let ticket: UUID?
    let error: ProtectedServiceErrorPayload?

    static func accepted(_ ticket: UUID) -> Self { Self(ticket: ticket, error: nil) }

    static func failure(_ message: String, ticket: UUID? = nil) -> Self {
        Self(ticket: ticket, error: ProtectedServiceErrorPayload(code: "update_unavailable", message: message))
    }
}

@objc protocol ProtectedServiceXPC {
    func list(withReply reply: @escaping (NSData) -> Void)
    func create(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func update(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func delete(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func activate(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func requestBreak(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func cancelBreak(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func requestEnd(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func prepareUpdate(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func cancelUpdate(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func finalizeInactiveMigration(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func beginLiveUpdate(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func inspectLiveUpdate(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func cancelLiveUpdate(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func finalizeLiveUpdate(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func appleLockdownStatus(withReply reply: @escaping (NSData) -> Void)
    func beginAppleAppAgeRestoration(withReply reply: @escaping (NSData) -> Void)
    func completeAppleAppAgeRestoration(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func beginAppleLockdownSetup(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func resumeAppleLockdownSetup(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func completeAppleLockdownSetup(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func confirmAppleLockdownSetupNotApplied(
        _ request: NSData,
        withReply reply: @escaping (NSData) -> Void
    )
    func requestAppleLockdownEnd(withReply reply: @escaping (NSData) -> Void)
    func beginAppleLockdownRelease(withReply reply: @escaping (NSData) -> Void)
    func completeAppleLockdownRelease(
        _ request: NSData,
        withReply reply: @escaping (NSData) -> Void
    )
    func restoreAppleLockdown(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func lastAppleLockdownCode(withReply reply: @escaping (NSData) -> Void)
    func sync(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
}

@objc protocol ProtectedStandbyXPC {
    func list(withReply reply: @escaping (NSData) -> Void)
    func readiness(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
    func retire(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
}

struct ProtectedLiveUpdateBeginRequest: Codable, Equatable, Sendable {
    let token: UUID
    let successorPath: String
}

struct ProtectedLiveUpdateRequest: Codable, Equatable, Sendable {
    let token: UUID
}

enum ProtectedLiveUpdatePhase: String, Codable, Sendable {
    case idle
    case frozen
    case standbyReady = "standby_ready"
    case cancelled
    case finalized
}

struct ProtectedLiveUpdateStatus: Codable, Equatable, Sendable {
    let phase: ProtectedLiveUpdatePhase
    let generation: UUID?
    let stateDigest: String
    let appleStateDigest: String
    let successorDigest: String?
    var runningServiceDigest: String? = nil
    let isEnforcing: Bool
    let issues: [ProtectionIssue]
}

struct ProtectedLiveUpdateReply: Codable, Equatable, Sendable {
    let status: ProtectedLiveUpdateStatus?
    let error: ProtectedServiceErrorPayload?

    static func success(_ status: ProtectedLiveUpdateStatus) -> Self {
        Self(status: status, error: nil)
    }

    static func failure(code: String, message: String) -> Self {
        Self(status: nil, error: ProtectedServiceErrorPayload(code: code, message: message))
    }
}

struct ProtectedCreateRequest: Codable, Equatable, Sendable {
    let draft: ProtectedBlockDraft
}

struct ProtectedUpdateRequest: Codable, Equatable, Sendable {
    let id: UUID
    let expectedRevision: Int
    let draft: ProtectedBlockDraft
}

struct ProtectedRevisionRequest: Codable, Equatable, Sendable {
    let id: UUID
    let expectedRevision: Int
}

struct ProtectedBlockRequest: Codable, Equatable, Sendable {
    let id: UUID
}

struct ProtectedServiceErrorPayload: Codable, Equatable, Sendable {
    let code: String
    let message: String
}

extension ProtectedServiceErrorPayload {
    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        code = try values.decodeIfPresent(String.self, forKey: .code) ?? "unknown"
        message =
            try values.decodeIfPresent(String.self, forKey: .message) ?? "Protection could not complete the request."
    }
}

struct ProtectedServiceReply: Codable, Equatable, Sendable {
    let snapshot: ProtectedServiceSnapshot?
    let error: ProtectedServiceErrorPayload?

    static func success(_ snapshot: ProtectedServiceSnapshot) -> ProtectedServiceReply {
        ProtectedServiceReply(snapshot: snapshot, error: nil)
    }

    static func failure(code: String, message: String) -> ProtectedServiceReply {
        ProtectedServiceReply(
            snapshot: nil,
            error: ProtectedServiceErrorPayload(code: code, message: message)
        )
    }
}

struct ProtectedServiceEnrollment: Codable, Equatable, Sendable {
    let schemaVersion: Int
    let enrolledUID: UInt32
    let approvedClientRequirements: [String]

    init(
        enrolledUID: UInt32,
        approvedClientRequirements: [String]
    ) {
        schemaVersion = 1
        self.enrolledUID = enrolledUID
        self.approvedClientRequirements = approvedClientRequirements
    }

    func validate() throws {
        guard schemaVersion == 1 else {
            throw ProtectedServiceCodecError.invalid("The enrollment format is not supported.")
        }
        guard enrolledUID > 0 else {
            throw ProtectedServiceCodecError.invalid("The enrolled user must not be root.")
        }
        guard (1...8).contains(approvedClientRequirements.count),
            Set(approvedClientRequirements).count == approvedClientRequirements.count,
            approvedClientRequirements.allSatisfy({
                !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    && $0.count <= ProtectedBlockLimits.maximumRequirementLength
            })
        else {
            throw ProtectedServiceCodecError.invalid("The approved client requirements are invalid.")
        }
    }
}

extension CodingUserInfoKey {
    static let serviceIPC = CodingUserInfoKey(rawValue: "org.hardpause.service.ipc")!
}

enum ProtectedServiceCodec {
    static func encode<T: Encodable>(_ value: T) throws -> NSData {
        let encoder = JSONEncoder()
        encoder.userInfo[.serviceIPC] = true
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(value)
        guard data.count <= ProtectedServiceContract.maximumPayloadBytes else {
            throw ProtectedServiceCodecError.payloadTooLarge
        }
        return data as NSData
    }

    static func decode<T: Decodable>(_ type: T.Type, from payload: NSData) throws -> T {
        guard payload.length <= ProtectedServiceContract.maximumPayloadBytes else {
            throw ProtectedServiceCodecError.payloadTooLarge
        }
        let decoder = JSONDecoder()
        decoder.userInfo[.serviceIPC] = true
        return try decoder.decode(type, from: payload as Data)
    }
}

enum ProtectedServiceCodecError: LocalizedError, Equatable {
    case payloadTooLarge
    case invalid(String)

    var errorDescription: String? {
        switch self {
        case .payloadTooLarge: return "The service request is too large."
        case .invalid(let message): return message
        }
    }
}
