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
    func read() throws -> [ScreenTimeCodeBackup]
    /// Writes only the account for this backup. Backups are never deleted.
    func save(_ backup: ScreenTimeCodeBackup) throws
    /// The backup whose code this device set or restored. It is kept on this device only.
    var ownedBackupID: UUID? { get }
    func setOwnedBackupID(_ id: UUID)
}

enum ScreenTimeCodeBackupError: LocalizedError, Equatable {
    case unavailable(OSStatus)
    case invalid
    case multipleBackups
    case setupFailed

    var errorDescription: String? {
        switch self {
        case .unavailable(errSecMissingEntitlement):
            "This build of Hard Pause cannot use iCloud Keychain."
        case .unavailable(errSecInteractionNotAllowed):
            "Unlock this device to use the iCloud Keychain backup."
        case .unavailable(let status):
            "iCloud Keychain is unavailable (\(status))."
        case .multipleBackups:
            "More than one Screen Time code is saved in iCloud Keychain. Hard Pause cannot tell which one to restore."
        case .setupFailed:
            "Could not save the Screen Time code to iCloud Keychain. Nothing was changed."
        case .invalid:
            "The iCloud Keychain backup is invalid."
        }
    }
}

extension ScreenTimeCodeBackupStoring {
    func ownedBackup() throws -> ScreenTimeCodeBackup? {
        guard let ownedBackupID else { return nil }
        return try read().first { $0.backupID == ownedBackupID }
    }

    func restorableBackup() throws -> ScreenTimeCodeBackup? {
        let candidates = try read().filter { !$0.released }
        guard candidates.count <= 1 else { throw ScreenTimeCodeBackupError.multipleBackups }
        return candidates.first
    }
}

struct KeychainScreenTimeCodeBackupStore: ScreenTimeCodeBackupStoring {
    private static let service = "org.hardpause.screen-time-code-backup"
    private static let ownedBackupKey = "ScreenTimeCodeBackup.ownedBackupID"

    static func account(for id: UUID) -> String { "backup-\(id.uuidString)" }

    func read() throws -> [ScreenTimeCodeBackup] {
        // Password queries cannot combine kSecMatchLimitAll with kSecReturnData.
        var query = query()
        query[kSecMatchLimit as String] = kSecMatchLimitAll
        query[kSecReturnAttributes as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound { return [] }
        guard status == errSecSuccess else { throw ScreenTimeCodeBackupError.unavailable(status) }
        guard let items = result as? [[String: Any]] else { throw ScreenTimeCodeBackupError.invalid }
        let accounts = try items.map { item in
            guard let account = item[kSecAttrAccount as String] as? String else {
                throw ScreenTimeCodeBackupError.invalid
            }
            return account
        }
        return try Self.backups(accounts: accounts, read: readData)
    }

    static func backups(accounts: [String], read: (String) throws -> Data?) throws -> [ScreenTimeCodeBackup] {
        var backups: [UUID: ScreenTimeCodeBackup] = [:]
        for account in accounts where account == "backup" || account.hasPrefix("backup-") {
            guard let data = try read(account),
                let backup = try? JSONDecoder().decode(ScreenTimeCodeBackup.self, from: data),
                ScreenTimeCode.validCode(backup.passcode), backup.restoreDelay.isFinite, backup.restoreDelay >= 0,
                account == "backup" || account == Self.account(for: backup.backupID)
            else { throw ScreenTimeCodeBackupError.invalid }
            // A later delay or release update shadows the read-only original item.
            if account != "backup" || backups[backup.backupID] == nil { backups[backup.backupID] = backup }
        }
        return Array(backups.values)
    }

    func save(_ backup: ScreenTimeCodeBackup) throws {
        let account = Self.account(for: backup.backupID)
        var match = query()
        match[kSecAttrAccount as String] = account
        let data = try JSONEncoder().encode(backup)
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
            kSecAttrSynchronizable as String: true,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }

    private func readData(account: String) throws -> Data? {
        var query = query()
        query[kSecAttrAccount as String] = account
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
}
