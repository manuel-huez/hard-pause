import Foundation

enum ScreenTimeReminderAction {
    case finishUpdate, restore

    init(appBuild: String?, workerBuild: String) {
        if let app = appBuild.flatMap(UInt64.init), let worker = UInt64(workerBuild), app < worker {
            self = .finishUpdate
        } else {
            self = .restore
        }
    }

    var title: String { self == .finishUpdate ? "Finish the app update first" : "Restore now" }
    var url: URL {
        URL(string: self == .finishUpdate ? "hardpause://check-for-updates" : "hardpause://restore-screen-time")!
    }
}

struct AppleScreenTimeInspection: Equatable, Codable {
    let hasPasscode: Bool
    let adultFilterEnabled: Bool
    var appAgeRating: AppleAppAgeRating? = nil
    var shareAcrossDevicesEnabled: Bool? = nil
}

struct AppleScreenTimeWebsites: Equatable, Codable {
    let restricted: Set<String>
    let allowed: Set<String>
    let restrictedEntries: [String]
    let allowedEntries: [String]

    func matches(_ targets: AppleWebsiteSyncTargets) -> Bool {
        restricted == Set(targets.restricted) && allowed == Set(targets.allowed)
            && restrictedEntries.count == targets.restricted.count && allowedEntries.count == targets.allowed.count
    }
}

enum AppleScreenTimeAutomationError: LocalizedError, Codable {
    case unavailable
    case accessibilityRequired
    case unsupportedScreen
    case protectionMissing
    case missingControl(String)
    case installationNotStarted(String)
    case unsupportedPasscodeFlow
    case existingPasscodeRequired
    case verificationRequired
    case appRestrictionNotVerified
    case webFilterNotVerified
    case websiteSyncUnavailable
    case websiteEntryFailed(phase: String, reason: String)
    case contentRestrictionsRequired
    case unsupportedWebsitePolicy
    case personalSettingsRequired
    case settingsNotResponding
    case operationInProgress
    case sharingRequired
    case unsupportedAppAgeRating

    var errorDescription: String? {
        switch self {
        case .sharingRequired:
            return
                "Turn on Share Across Devices in Screen Time and confirm Apple's settings warning, then try setup again."
        case .unsupportedAppAgeRating:
            return
                "The previous app age setting could not be read in Screen Time."
        case .operationInProgress:
            return "Screen Time is in use by another Hard Pause operation. Wait for it to finish, then try again."
        case .unavailable:
            return "Hard Pause Browser Protection is unavailable. Check protection on Home."
        case .accessibilityRequired:
            return "Allow Hard Pause Browser Protection in Accessibility."
        case .missingControl(let name):
            return "Could not identify the Screen Time control “\(name)”. Keep System Settings open and try again."
        case .installationNotStarted(let reason):
            return reason
        case .protectionMissing:
            return "Screen Time protection was removed outside Hard Pause."
        case .unsupportedScreen:
            return
                "Screen Time controls were not recognized. Keep System Settings open and try again. Any saved code is retained."
        case .unsupportedPasscodeFlow:
            return
                "Hard Pause cannot find a usable Screen Time passcode control on this macOS version. Automatic setup is unavailable here. Your plans stay active."
        case .existingPasscodeRequired:
            return
                "Enter the current four-digit Screen Time code to replace it. Hard Pause will not remove an unknown code."
        case .verificationRequired:
            return
                "Screen Time did not confirm the code entry. The saved code was kept. Close the code prompt and try again."
        case .appRestrictionNotVerified:
            return "The Screen Time app age setting was not confirmed. Try again."
        case .webFilterNotVerified:
            return "Apple's adult website filter was not applied. Keep System Settings open and continue setup."
        case .websiteEntryFailed(let phase, let reason):
            return "Could not add the Screen Time website while \(phase). \(reason)"
        case .websiteSyncUnavailable:
            return
                "Screen Time website sync could not be verified. Check Content & Privacy in System Settings, then retry."
        case .contentRestrictionsRequired:
            return
                "For website restrictions, turn on Content & Privacy in Screen Time first. Review Apple's settings before you turn it on. You can also set up Hard Pause without these restrictions."
        case .unsupportedWebsitePolicy:
            return
                "Screen Time uses an allowed websites only policy. Hard Pause cannot sync website rules with this policy. You can set up Hard Pause without website sync."
        case .settingsNotResponding:
            return "System Settings did not respond. Wait until it is ready, then try again."
        case .personalSettingsRequired:
            return
                "Hard Pause cannot confirm whose Screen Time settings are selected in this family layout. Automatic setup is unavailable here."
        }
    }
}

/// No screenshots, clipboard, AppleScript, command arguments or logs carry credentials.
/// This adapter deliberately stops on unknown UI instead of guessing coordinates or localized labels.
@MainActor
protocol AppleScreenTimeAutomating {
    func inspectCode() async throws -> Bool
    func enableSharing(passcode: String?) async throws
    func inspect(checkAdultFilter: Bool, checkAdultApps: Bool, passcode: String?) async throws
        -> AppleScreenTimeInspection
    func install(
        passcode: String, replacing existingPasscode: String?, enableAdultFilter: Bool,
        appAgeRestriction: AppleAppAgeRestriction?, repairing: Bool
    ) async throws
    func verify(
        passcode: String, requiresAdultFilter: Bool, appAgeRestriction: AppleAppAgeRestriction?, requiresSharing: Bool
    ) async throws -> AppleScreenTimeInspection
    func release(passcode: String, restoreUnrestricted: Bool, appAgeRestriction: AppleAppAgeRestriction?) async throws
    func restoreAppAge(passcode: String, restriction: AppleAppAgeRestriction) async throws -> AppleAppAgeRating
    func inspectWebsites(passcode: String) async throws -> AppleScreenTimeWebsites
    func updateWebsites(
        passcode: String, addRestricted: [String], removeRestricted: [String],
        addAllowed: [String], removeAllowed: [String]
    ) async throws -> AppleScreenTimeWebsites
}

extension AppleScreenTimeAutomating {
    func restoreAppAge(passcode: String, restriction: AppleAppAgeRestriction) async throws -> AppleAppAgeRating {
        throw AppleScreenTimeAutomationError.appRestrictionNotVerified
    }

    func inspectWebsites(passcode: String) async throws -> AppleScreenTimeWebsites {
        throw AppleScreenTimeAutomationError.websiteSyncUnavailable
    }

    func updateWebsites(
        passcode: String, addRestricted: [String], removeRestricted: [String],
        addAllowed: [String], removeAllowed: [String]
    ) async throws -> AppleScreenTimeWebsites {
        throw AppleScreenTimeAutomationError.websiteSyncUnavailable
    }
}

enum ScreenTimeCode {
    nonisolated static func validCode(_ value: String) -> Bool {
        value.utf8.count == 4 && value.utf8.allSatisfy { (48...57).contains($0) }
    }
}

@objc protocol ScreenTimeXPC {
    func perform(_ request: NSData, withReply reply: @escaping (NSData) -> Void)
}

// Only the app has the operation lock and service credentials. Never include a code in a reply.
enum ScreenTimeRequest: Codable {
    case appUpdate
    case inspectCode
    case enableSharing(String?)
    case inspect(Bool, Bool, String?)
    case install(String, String?, Bool, AppleAppAgeRestriction?, Bool)
    case verify(String, Bool, AppleAppAgeRestriction?, Bool)
    case release(String, Bool, AppleAppAgeRestriction?)
    case restoreAppAge(String, AppleAppAgeRestriction)
    case inspectWebsites(String)
    case updateWebsites(String, [String], [String], [String], [String])
}

enum ScreenTimeReply: Codable {
    case done
    case codePresent(Bool)
    case inspection(AppleScreenTimeInspection)
    case websites(AppleScreenTimeWebsites)
    case rating(AppleAppAgeRating)
    case failure(AppleScreenTimeAutomationError)
}

/// The app and its worker share the user's log directory and serialize Screen Time operations.
struct ScreenTimeDiagnostics {
    var directory = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Hard Pause")

    private func reports() throws -> [URL] {
        try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
            .filter { $0.lastPathComponent.wholeMatch(of: #/screen-time-[0-9]{16}\.txt/#) != nil }
            .sorted { $0.lastPathComponent > $1.lastPathComponent }
    }

    func latest(since date: Date) -> URL? {
        guard let report = try? reports().first,
            let created = try? report.resourceValues(forKeys: [.creationDateKey]).creationDate, created >= date
        else { return nil }
        return report
    }

    func save(_ snapshot: String) throws {
        try FileManager.default.createDirectory(
            at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let timestamp = Int64(Date().timeIntervalSince1970 * 1_000_000)
        let file = directory.appendingPathComponent("screen-time-\(timestamp).txt")
        let descriptor = open(file.path, O_WRONLY | O_CREAT | O_EXCL, 0o600)
        guard descriptor >= 0 else { throw CocoaError(.fileWriteUnknown) }
        let handle = FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
        do {
            try handle.write(contentsOf: Data(snapshot.utf8))
            try handle.close()
        } catch {
            try? FileManager.default.removeItem(at: file)
            throw error
        }
        for old in try reports().dropFirst(5) {
            // Unlink only a file, never a directory with a matching name.
            _ = unlink(old.path)
        }
    }
}
