import Foundation

enum SetupState: Equatable {
    case checking
    case incomplete
    case ready
}

enum BrowserPermissionState: Equatable, Sendable {
    case unavailable
    case unknown
    case denied
    case granted
}

struct BrowserSetupState: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let isInstalled: Bool
    let permission: BrowserPermissionState

    var isReady: Bool {
        !isInstalled || permission == .granted
    }
}

struct SetupAccessState: Equatable, Sendable {
    let browsers: [BrowserSetupState]
    let startsAtLogin: Bool
}

enum SetupReadiness {
    static func ready(serviceReady: Bool, access: SetupAccessState) -> Bool {
        serviceReady && access.startsAtLogin && access.browsers.allSatisfy(\.isReady)
    }
}

/// A closed browser can be checked on launch. An update needs proof of access now.
enum WorkerPermission: String {
    case accessibility = "Accessibility"

    static func requirements(in info: [String: Any]) throws -> [Self] {
        guard let names = info["HardPauseRequiredPermissions"] as? [String] else {
            throw InvalidRequirements()
        }
        return try names.map {
            guard let permission = Self(rawValue: $0) else { throw InvalidRequirements() }
            return permission
        }
    }

    struct InvalidRequirements: LocalizedError {
        var errorDescription: String? { "Hard Pause could not verify the access this update needs." }
    }

    func confirmed(by report: BrowserWorkerReadiness?) -> Bool {
        guard let report, report.isFresh() else { return false }
        switch self {
        case .accessibility:
            return report.browserAccess.contains {
                $0.identifier == BrowserWorkerIdentity.accessEntry && $0.permission == "granted"
            }
        }
    }
}
