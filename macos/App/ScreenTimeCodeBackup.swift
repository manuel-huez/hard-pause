import Foundation
import Security

/// The Mac's private Screen Time code, saved in iCloud Keychain.
/// A restore adds protection with the saved wait.
struct ScreenTimeCodeBackup: Codable, Equatable, Sendable, CustomStringConvertible, CustomDebugStringConvertible {
    let backupID: UUID
    let passcode: String
    /// The longest plan wait seen while this code was active. A restore must wait this long.
    var restoreDelay: TimeInterval
    let enablesAdultFilter: Bool
    let filterWasAlreadyEnabled: Bool
    var released: Bool

    var description: String { "ScreenTimeCodeBackup(backupID: \(backupID), passcode: <redacted>)" }
    var debugDescription: String { description }
}

protocol ScreenTimeCodeBackupStoring: Sendable {
    func read() throws -> ScreenTimeCodeBackup?
    /// Replaces the synced backup. The backup is never deleted.
    func save(_ backup: ScreenTimeCodeBackup) throws
    /// The backup whose code this device set or restored. It is kept on this device only.
    var ownedBackupID: UUID? { get }
    func setOwnedBackupID(_ id: UUID)
}

enum ScreenTimeCodeBackupError: LocalizedError, Equatable {
    case unavailable(OSStatus)
    case invalid

    var errorDescription: String? {
        switch self {
        case .unavailable(errSecMissingEntitlement):
            "This build of Hard Pause cannot use iCloud Keychain."
        case .unavailable(errSecInteractionNotAllowed):
            "Unlock this device to use the iCloud Keychain backup."
        case .unavailable(let status):
            "iCloud Keychain is unavailable (\(status))."
        case .invalid:
            "The iCloud Keychain backup is invalid."
        }
    }
}

struct KeychainScreenTimeCodeBackupStore: ScreenTimeCodeBackupStoring {
    private static let service = "org.hardpause.screen-time-code-backup"
    private static let backupAccount = "backup"
    private static let ownedBackupKey = "ScreenTimeCodeBackup.ownedBackupID"

    func read() throws -> ScreenTimeCodeBackup? {
        guard let data = try readData() else { return nil }
        guard let backup = try? JSONDecoder().decode(ScreenTimeCodeBackup.self, from: data),
            backup.passcode.utf8.count == 4, backup.passcode.utf8.allSatisfy({ (48...57).contains($0) }),
            backup.restoreDelay.isFinite, backup.restoreDelay >= 0
        else { throw ScreenTimeCodeBackupError.invalid }
        return backup
    }

    func save(_ backup: ScreenTimeCodeBackup) throws {
        try write(JSONEncoder().encode(backup))
    }

    var ownedBackupID: UUID? {
        UserDefaults.standard.string(forKey: Self.ownedBackupKey).flatMap(UUID.init(uuidString:))
    }

    func setOwnedBackupID(_ id: UUID) {
        UserDefaults.standard.set(id.uuidString, forKey: Self.ownedBackupKey)
    }

    private func query() -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.service,
            kSecAttrAccount as String: Self.backupAccount,
            kSecAttrSynchronizable as String: true,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }

    private func readData() throws -> Data? {
        var query = query()
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        query[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = result as? Data else {
            throw ScreenTimeCodeBackupError.unavailable(status)
        }
        return data
    }

    private func write(_ data: Data) throws {
        let match = query()
        var status = SecItemUpdate(match as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if status == errSecItemNotFound {
            var item = match
            item[kSecValueData as String] = data
            item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlock
            item[kSecAttrLabel as String] = "Hard Pause Screen Time code backup"
            status = SecItemAdd(item as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw ScreenTimeCodeBackupError.unavailable(status) }
    }
}
