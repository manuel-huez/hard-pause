import Foundation

// Requests and status of device sync. The shared code in `core/engine/src/sync.rs` owns
// this format.

enum DeviceSyncRequest: Encodable, Equatable, Sendable {
    /// `looking` lets other devices find this one for a few seconds.
    case status(looking: Bool)
    case beginPairing(id: String)
    case confirmPairing
    case cancelPairing
    case removeDevice(id: String)

    private enum CodingKeys: String, CodingKey { case op, request }
    private struct Device: Encodable { let id: String }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .status(let looking):
            try container.encode("syncStatus", forKey: .op)
            try container.encode(["looking": looking], forKey: .request)
        case .beginPairing(let id):
            try container.encode("beginPairing", forKey: .op)
            try container.encode(Device(id: id), forKey: .request)
        case .confirmPairing:
            try container.encode("confirmPairing", forKey: .op)
        case .cancelPairing:
            try container.encode("cancelPairing", forKey: .op)
        case .removeDevice(let id):
            try container.encode("removeDevice", forKey: .op)
            try container.encode(Device(id: id), forKey: .request)
        }
    }
}

struct SyncDevice: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let name: String
    /// `mac` or `windows`.
    let platform: String
}

struct SyncPeer: Decodable, Equatable, Identifiable, Sendable {
    enum State: String, Decodable, Sendable { case synced, syncing, away }

    let id: String
    let name: String
    let platform: String
    let state: State
    /// Unix seconds.
    let lastSyncedAt: TimeInterval?
    /// Plans that also wait for their end on that device.
    let waitingBlockIDs: [UUID]

    var device: SyncDevice { SyncDevice(id: id, name: name, platform: platform) }
}

struct SyncPairing: Decodable, Equatable, Sendable {
    /// `confirmed` here; the other device must still confirm.
    enum Stage: String, Decodable, Sendable { case connecting, compare, confirmed, failed }

    let device: SyncDevice
    let stage: Stage
    let code: String?
    let message: String?
}

struct DeviceSyncStatus: Decodable, Equatable, Sendable {
    let device: SyncDevice
    let peers: [SyncPeer]
    /// Devices on this network that can be paired.
    let nearby: [SyncDevice]
    let pairing: SyncPairing?
    let issue: String?
}

struct DeviceSyncReply: Decodable, Sendable {
    let sync: DeviceSyncStatus?
    let error: ProtectedServiceErrorPayload?
}
