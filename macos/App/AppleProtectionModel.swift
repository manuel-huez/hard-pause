import AppKit
import Combine
import Darwin
import Foundation

enum ProLicense {
    // Keep Pro enabled until paid license validation is available.
    static let isActive = true
}

struct AppleWebsiteOverwrite: Equatable, Identifiable {
    let restricted: [String]
    let allowed: [String]

    var id: String { (restricted + ["|"] + allowed).joined(separator: "\n") }
}

/// Credentials are transient local variables, never published view state.
@MainActor
final class AppleProtectionModel: ObservableObject {
    enum AutomationRequest: Int {
        case removeCode, repairProtection, restoreAppAge, syncWebsites, inspectCode, setup, restoreBackup

        var successLabel: String {
            switch self {
            case .removeCode: "The Screen Time code was removed."
            case .restoreAppAge: "The app age setting was restored."
            case .syncWebsites: "Screen Time website limits are up to date."
            case .inspectCode: "Screen Time settings were checked."
            case .setup: "The private Screen Time code is set."
            case .repairProtection, .restoreBackup: "Screen Time protection was restored."
            }
        }
    }

    enum AutomationResult: Equatable {
        case success(String)
        case failure(String)
    }

    @Published private(set) var automationResult: AutomationResult?

    func dismissAutomationResult() {
        automationResult = nil
    }

    private func failAutomation(_ request: AutomationRequest, message: String) {
        automationRequest = request
        showsAutomationConfirmation = false
        diagnosticURL = ScreenTimeDiagnostics().latest(since: automationStarted)
        automationResult = .failure(message)
    }

    func retryAutomation() async {
        guard case .failure = automationResult, !isBusy else { return }
        automationResult = nil
        await confirmAutomation()
    }

    @Published private(set) var automationRequest: AutomationRequest?
    @Published private(set) var showsAutomationConfirmation = false
    private var requestedWebsiteTargets: AppleWebsiteSyncTargets?

    func requestAutomation(
        _ request: AutomationRequest, automatically: Bool = false, targets: AppleWebsiteSyncTargets? = nil
    ) {
        guard !isBusy else { return }
        if automatically && (automationResult != nil || needsRestore && request != .removeCode) { return }
        if automatically, let pending = automationRequest {
            if pending.rawValue < request.rawValue { return }
            if pending == .syncWebsites, request == .syncWebsites, requestedWebsiteTargets == nil {
                requestedWebsiteTargets = targets
                return
            }
            if pending == request, request != .syncWebsites || requestedWebsiteTargets == targets { return }
        }
        automationRequest = request
        requestedWebsiteTargets = targets
        showsAutomationConfirmation = true
    }

    func deferAutomation() { showsAutomationConfirmation = false }
    func showAutomationConfirmation() { showsAutomationConfirmation = automationRequest != nil }

    func clearWebsiteSyncRequest() {
        guard !isBusy, automationRequest == .syncWebsites else { return }
        automationRequest = nil
        showsAutomationConfirmation = false
        requestedWebsiteTargets = nil
    }

    func confirmAutomation() async {
        guard let request = automationRequest, !isBusy else { return }
        showsAutomationConfirmation = false
        automationResult = nil
        activity = .checking
        defer { if activity == .checking { activity = nil } }
        do {
            snapshot = try await service.appleLockdownStatus()
            switch request {
            case .inspectCode:
                activity = nil
                await inspectSettings()
            case .setup:
                // The setup form owns the current code. Never retain it for retries.
                return
            case .repairProtection:
                activity = nil
                await repairProtection()
            case .restoreBackup:
                activity = nil
                await restoreFromBackup()
            case .removeCode:
                guard [.readyForRelease, .releaseInProgress].contains(snapshot?.phase) else {
                    automationRequest = nil
                    return
                }
                activity = nil
                await finishEnd()
            case .restoreAppAge:
                activity = nil
                await restoreAppAge()
            case .syncWebsites:
                activity = nil
                await syncWebsites(presentingResult: true)
            }
        } catch {
            failAutomation(request, message: error.localizedDescription)
        }
    }

    enum Activity: Equatable {
        case checking, settingCode, verifyingCode, removingCode, syncingWebsites, restoringAppAge

        var label: String {
            switch self {
            case .restoringAppAge: return "Restoring the app age setting…"
            case .checking: return "Checking Screen Time…"
            case .settingCode: return "Setting the private code…"
            case .verifyingCode: return "Verifying the code…"
            case .removingCode: return "Removing the code…"
            case .syncingWebsites: return "Syncing websites…"
            }
        }

        var failureLabel: String {
            switch self {
            case .restoringAppAge: "Could not restore the app age setting."
            case .checking: "Could not check Screen Time."
            case .settingCode: "Could not finish Screen Time setup."
            case .verifyingCode: "Could not verify Screen Time setup."
            case .removingCode: "Could not remove the Screen Time code."
            case .syncingWebsites: "Could not sync Screen Time websites."
            }
        }
    }

    @Published private(set) var snapshot: AppleLockdownSnapshot?
    @Published private var missingNativeProtection = false
    var needsRestore: Bool {
        snapshot?.expectsScreenTime == true && (missingNativeProtection || snapshot?.screenTimeDrift == true)
    }

    @Published private(set) var codeCheck: Bool?
    @Published private(set) var setupNeedsCurrentCode = false
    private var checkedSetupOperationID: UUID?
    private var automationStarted = Date()
    private(set) var diagnosticURL: URL?
    @Published private(set) var activity: Activity? {
        didSet {
            if oldValue == nil, activity != nil { automationStarted = Date() }
        }
    }
    @Published private(set) var message: String?
    @Published private(set) var hasError = false
    @Published private(set) var nativeWebsites: AppleScreenTimeWebsites?
    @Published private(set) var pendingWebsiteOverwrite: AppleWebsiteOverwrite?
    let hasProAccess: Bool
    private let service: any ProtectedServiceServing
    private let automation: any AppleScreenTimeAutomating
    private let operationLockURL: URL
    private var websiteSyncRequestedWhileBusy = false
    private var statusUnavailable = false
    private var isRefreshing = false
    private var didAttemptAppAgeRestoration = false

    enum BackupStatus: Equatable {
        case unavailable(String)
        case saved, restorable
    }

    @Published private(set) var backupStatus: BackupStatus?
    /// Only a code that Hard Pause already removed; active codes are never published.
    @Published private(set) var lastCode: String?
    /// Nil turns the iCloud Keychain backup off, as in tests.
    private let backupStore: (any ScreenTimeCodeBackupStoring)?

    var isBusy: Bool { activity != nil }
    var isSyncingWebsites: Bool { activity == .syncingWebsites }

    init(
        service: any ProtectedServiceServing, automation: (any AppleScreenTimeAutomating)? = nil,
        operationLockURL: URL? = nil, hasProAccess: Bool = ProLicense.isActive,
        backupStore: (any ScreenTimeCodeBackupStoring)? = nil
    ) {
        self.service = service
        self.backupStore = backupStore
        self.automation = automation ?? ScreenTimeClient()
        self.hasProAccess = hasProAccess
        self.operationLockURL =
            operationLockURL
            ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("HardPause/screen-time-operation.lock")
    }

    func refresh() async {
        guard !isBusy, !isRefreshing else { return }
        isRefreshing = true
        defer { isRefreshing = false }
        do {
            let latest = try await service.appleLockdownStatus()
            guard !isBusy else { return }
            snapshot = latest
            if statusUnavailable {
                message = nil
                hasError = false
                statusUnavailable = false
            }
            if snapshot?.appAgeRestriction == nil {
                if automationRequest == .restoreAppAge { automationRequest = nil }
            }
            if snapshot?.expectsScreenTime != true {
                missingNativeProtection = false
                if automationRequest == .repairProtection { automationRequest = nil }
            }
            if snapshot?.phase == .inactive {
                if automationRequest == .syncWebsites || automationRequest == .removeCode { automationRequest = nil }
            } else {
                lastCode = nil
            }
            if !needsRestore, !didAttemptAppAgeRestoration, snapshot?.appAgeRestriction != nil,
                [.active, .waitingForFullUnlock, .readyForRelease].contains(snapshot?.phase),
                snapshot?.websiteSyncOperationID == nil
            {
                requestAutomation(.restoreAppAge, automatically: true)
            }
            await refreshBackup()
        } catch {
            statusUnavailable = true
            hasError = true
            message = error.localizedDescription
        }
    }

    private func restoreAppAge() async {
        guard !isBusy, snapshot?.appAgeRestriction != nil,
            [.active, .waitingForFullUnlock, .readyForRelease].contains(snapshot?.phase),
            snapshot?.websiteSyncOperationID == nil
        else { return }
        // Keep the saved baseline until native verification and durable completion both succeed.
        await perform(.restoringAppAge, request: .restoreAppAge) {
            let operation = try await self.service.beginAppleAppAgeRestoration()
            // A failed native entry needs an explicit retry, never repeated background code attempts.
            self.didAttemptAppAgeRestoration = true
            guard let restriction = operation.snapshot.appAgeRestriction else {
                throw AppleLockdownError.operationMismatch
            }
            let verified = try await self.automation.restoreAppAge(
                passcode: operation.passcode, restriction: restriction)
            self.snapshot = try await self.service.completeAppleAppAgeRestoration(
                operationID: operation.operationID, verifiedAppRating: verified)
            self.automationRequest = nil
        }
    }

    func inspectSettings() async {
        await perform(.checking, request: .inspectCode) {
            self.codeCheck = nil
            self.codeCheck = try await self.automation.inspectCode()
            if self.snapshot?.expectsScreenTime == true {
                guard self.codeCheck == true else { throw AppleScreenTimeAutomationError.protectionMissing }
                let operation = try await self.service.currentAppleProtection()
                try await self.verifyActive(operation)
                if operation.snapshot.enablesAdultFilter {
                    let websites = try await self.automation.inspectWebsites(passcode: operation.passcode)
                    let targets = AppleWebsiteSyncTargets(blocks: try await self.service.list().blocks)
                    guard websites.matches(targets) else { throw AppleScreenTimeAutomationError.protectionMissing }
                }
                self.missingNativeProtection = false
            }
        }
    }

    private func verifyActive(_ operation: AppleLockdownCredentialOperation) async throws {
        activity = .verifyingCode
        let status = operation.snapshot
        let verified = try await automation.verify(
            passcode: operation.passcode, requiresAdultFilter: status.enablesAdultFilter,
            appAgeRestriction: nil, requiresSharing: status.shareAcrossDevicesVerified == true)
        if let restriction = status.appAgeRestriction {
            let result = try await automation.inspect(
                checkAdultFilter: false, checkAdultApps: true, passcode: operation.passcode)
            guard let age = result.appAgeRating, age.rawValue <= restriction.applied.rawValue else {
                throw AppleScreenTimeAutomationError.appRestrictionNotVerified
            }
        }
        guard verified.hasPasscode, !status.enablesAdultFilter || verified.adultFilterEnabled else {
            throw AppleScreenTimeAutomationError.protectionMissing
        }
    }

    private func repairProtection() async {
        guard snapshot?.expectsScreenTime == true else {
            automationRequest = nil
            return
        }
        await perform(.checking, request: .repairProtection) {
            let operation = try await self.service.currentAppleProtection()
            let status = operation.snapshot
            guard status.expectsScreenTime else { throw AppleLockdownError.protectionNotActive }
            let locked = try await self.automation.inspectCode()
            try await self.saveBackup(operation)
            if status.shareAcrossDevicesVerified == true {
                try await self.automation.enableSharing(passcode: locked ? operation.passcode : nil)
            }
            self.activity = .settingCode
            try await self.automation.install(
                passcode: operation.passcode, replacing: locked ? operation.passcode : nil,
                enableAdultFilter: status.enablesAdultFilter, appAgeRestriction: status.appAgeRestriction,
                repairing: true)
            try await self.verifyActive(operation)
            if status.enablesAdultFilter {
                self.activity = .syncingWebsites
                guard try await self.reconcileWebsites() else { return }
            }
            self.missingNativeProtection = false
        }
    }

    func setUp(enablesAdultFilter: Bool, existingPasscode: String?) async {
        guard !isBusy else { return }
        guard hasProAccess else {
            message = "Pro access is required to set up Screen Time."
            hasError = true
            return
        }
        await perform(.checking, request: .setup) {
            if let existingPasscode, !ScreenTimeCode.validCode(existingPasscode) {
                throw AppleScreenTimeAutomationError.existingPasscodeRequired
            }
            guard try await self.service.appleLockdownStatus().phase == .inactive else {
                throw AppleLockdownError.setupAlreadyPending
            }
            try await self.automation.enableSharing(passcode: existingPasscode)
            let baseline = try await self.automation.inspect(
                checkAdultFilter: enablesAdultFilter, checkAdultApps: false, passcode: existingPasscode)
            guard baseline.shareAcrossDevicesEnabled == true else {
                throw AppleScreenTimeAutomationError.sharingRequired
            }
            self.codeCheck = baseline.hasPasscode
            if baseline.hasPasscode, existingPasscode?.isEmpty != false {
                throw AppleScreenTimeAutomationError.existingPasscodeRequired
            }
            let operation = try await self.service.beginAppleLockdownSetup(
                AppleLockdownSetupRequest(
                    fullUnlockDelay: 0,
                    enablesAdultFilter: enablesAdultFilter,
                    filterWasAlreadyEnabled: baseline.adultFilterEnabled,
                    shareAcrossDevicesVerified: true
                )
            )
            self.snapshot = operation.snapshot
            try await self.installAndVerify(operation, replacing: baseline.hasPasscode ? existingPasscode : nil)
        }
        await syncAfterSetup()
    }

    func continueSetup(existingPasscode: String? = nil) async {
        guard !isBusy else { return }
        await perform(.checking, request: .setup) {
            let status = try await self.service.appleLockdownStatus()
            self.snapshot = status
            guard status.phase == .pendingSetup, let operationID = status.operationID else {
                throw AppleLockdownError.setupNotPending
            }
            if self.checkedSetupOperationID != operationID {
                self.setupNeedsCurrentCode = false
                self.activity = .verifyingCode
                let operation = try await self.service.resumeAppleLockdownSetup(operationID: operationID)
                try await self.saveBackup(operation)
                do {
                    try await self.verifyAndComplete(operation)
                    return
                } catch AppleScreenTimeAutomationError.verificationRequired, AppleScreenTimeAutomationError
                    .protectionMissing,
                    AppleScreenTimeAutomationError.appRestrictionNotVerified,
                    AppleScreenTimeAutomationError.webFilterNotVerified
                {
                    // A failed check can mean unfinished restrictions, not an incorrect code.
                    self.activity = .checking
                    self.setupNeedsCurrentCode = try await self.automation.inspectCode()
                    if !self.setupNeedsCurrentCode { self.markBackupReleased(passcode: operation.passcode) }
                    self.checkedSetupOperationID = operationID
                    if self.setupNeedsCurrentCode {
                        self.message = "Enter your current Screen Time code to finish setup."
                        return
                    }
                }
            }
            if self.setupNeedsCurrentCode {
                guard let existingPasscode, ScreenTimeCode.validCode(existingPasscode) else {
                    throw AppleScreenTimeAutomationError.existingPasscodeRequired
                }
            }
            self.activity = .checking
            let baseline: AppleScreenTimeInspection
            do {
                baseline = try await self.automation.inspect(
                    checkAdultFilter: status.enablesAdultFilter, checkAdultApps: status.appAgeRestriction != nil,
                    passcode: existingPasscode)
            } catch AppleScreenTimeAutomationError.existingPasscodeRequired {
                self.setupNeedsCurrentCode = true
                throw AppleScreenTimeAutomationError.existingPasscodeRequired
            }
            guard status.shareAcrossDevicesVerified != true || baseline.shareAcrossDevicesEnabled == true else {
                throw AppleScreenTimeAutomationError.sharingRequired
            }
            if baseline.hasPasscode, existingPasscode?.isEmpty != false {
                self.setupNeedsCurrentCode = true
                throw AppleScreenTimeAutomationError.existingPasscodeRequired
            }
            let operation = try await self.service.resumeAppleLockdownSetup(operationID: operationID)
            try await self.installAndVerify(operation, replacing: baseline.hasPasscode ? existingPasscode : nil)
        }
        await syncAfterSetup()
    }

    func requestEnd() async {
        await perform(.checking) {
            self.snapshot = try await self.service.requestAppleLockdownEnd()
            self.message =
                self.snapshot?.fullUnlockDelay == 0
                ? nil : "The wait has started. Protection stays on until it finishes."
        }
    }

    func finishEnd() async {
        await perform(.removingCode, request: .removeCode) {
            let operation = try await self.service.beginAppleLockdownRelease()
            self.snapshot = operation.snapshot
            if operation.snapshot.mirroredDomains?.isEmpty == false
                || operation.snapshot.mirroredAllowedDomains?.isEmpty == false
                || operation.snapshot.websiteSyncOperationID != nil
            {
                try await self.removeOwnedWebsitesBeforeRelease()
            }
            try await self.automation.release(
                passcode: operation.passcode,
                restoreUnrestricted: operation.snapshot.enablesAdultFilter
                    && !operation.snapshot.filterWasAlreadyEnabled,
                appAgeRestriction: operation.snapshot.appAgeRestriction
            )
            self.snapshot = try await self.service.completeAppleLockdownRelease(operationID: operation.operationID)
            self.automationRequest = nil
            self.codeCheck = nil
            self.nativeWebsites = nil
            self.markBackupReleased(passcode: operation.passcode)
        }
    }

    /// Adds protection on this Mac with the code and wait from the iCloud Keychain backup.
    func restoreFromBackup() async {
        await perform(.checking, request: .restoreBackup) {
            guard let backupStore = self.backupStore,
                let backup = try self.snapshot?.phase == .active
                    ? backupStore.ownedBackup() : backupStore.restorableBackup(),
                !backup.released
            else {
                throw AppleLockdownError.unavailable
            }
            // If verification failed after the service accepted the restore, retry only verification.
            if self.snapshot?.phase == .active {
                guard self.automationRequest == .restoreBackup, backupStore.ownedBackupID == backup.backupID else {
                    throw AppleLockdownError.operationMismatch
                }
            } else {
                // The service refuses a wait under one day, so a restore never ends sooner than the other device.
                let delay = min(
                    max(backup.restoreDelay, AppleLockdownRestoreRequest.minimumWait), ProtectedBlockLimits.maximumDelay
                )
                self.snapshot = try await self.service.restoreAppleLockdown(
                    AppleLockdownRestoreRequest(
                        passcode: backup.passcode,
                        setup: AppleLockdownSetupRequest(
                            fullUnlockDelay: delay, enablesAdultFilter: backup.enablesAdultFilter,
                            filterWasAlreadyEnabled: backup.filterWasAlreadyEnabled, shareAcrossDevicesVerified: true)))
                backupStore.setOwnedBackupID(backup.backupID)
            }
            self.activity = .verifyingCode
            _ = try await self.automation.verify(
                passcode: backup.passcode, requiresAdultFilter: backup.enablesAdultFilter,
                appAgeRestriction: nil, requiresSharing: true)
        }
        await refreshBackup()
    }

    /// Shows the code removed at the last full unlock, for a device that still asks for it.
    func showLastCode() async {
        await perform(.checking) {
            guard let passcode = try await self.service.lastAppleLockdownCode() else {
                throw AppleLockdownError.invalidRequest("Hard Pause has not removed a Screen Time code on this Mac.")
            }
            self.lastCode = passcode
        }
    }

    private func refreshBackup() async {
        guard let backupStore else { return }
        do {
            switch snapshot?.phase {
            case .inactive:
                backupStatus = try backupStore.restorableBackup() == nil ? nil : .restorable
            case .active, .waitingForFullUnlock, .readyForRelease:
                guard var backup = try backupStore.ownedBackup(), !backup.released else {
                    let operation = try await service.currentAppleProtection()
                    guard snapshot?.expectsScreenTime == true, !isBusy else { return }
                    try await saveBackup(operation)
                    return
                }
                let delay = try await longestWait()
                if delay > backup.restoreDelay, !isBusy, try backupStore.ownedBackup() == backup {
                    backup.restoreDelay = delay
                    try backupStore.save(backup)
                }
                backupStatus = .saved
            default:
                backupStatus = nil
            }
        } catch {
            backupStatus = .unavailable(error.localizedDescription)
        }
    }

    private func installAndVerify(_ operation: AppleLockdownCredentialOperation, replacing old: String?) async throws {
        activity = .settingCode
        try await saveBackup(operation)
        if Task.isCancelled {
            markBackupReleased(passcode: operation.passcode)
            throw CancellationError()
        }
        // Installation may change the native code before a later step fails.
        checkedSetupOperationID = nil
        setupNeedsCurrentCode = false
        do {
            try await automation.install(
                passcode: operation.passcode, replacing: old, enableAdultFilter: operation.snapshot.enablesAdultFilter,
                appAgeRestriction: operation.snapshot.appAgeRestriction, repairing: false)
        } catch AppleScreenTimeAutomationError.installationNotStarted(let reason) {
            markBackupReleased(passcode: operation.passcode)
            throw AppleScreenTimeAutomationError.installationNotStarted(reason)
        }
        try await verifyAndComplete(operation)
    }

    private func saveBackup(_ operation: AppleLockdownCredentialOperation) async throws {
        guard let backupStore else { return }
        do {
            let delay = try await longestWait()
            let owned = try backupStore.ownedBackup()
            let previous = owned.flatMap { backup in
                backup.passcode == operation.passcode
                    && (operation.snapshot.expectsScreenTime && !backup.released
                        || operation.operationID == backup.backupID)
                    ? backup : nil
            }
            let backup = ScreenTimeCodeBackup(
                backupID: previous?.backupID ?? operation.operationID, passcode: operation.passcode,
                restoreDelay: max(delay, previous?.restoreDelay ?? 0),
                enablesAdultFilter: operation.snapshot.enablesAdultFilter,
                filterWasAlreadyEnabled: operation.snapshot.filterWasAlreadyEnabled, released: false)
            if previous != backup {
                try backupStore.save(backup)
                guard try backupStore.read().contains(backup) else { throw ScreenTimeCodeBackupError.invalid }
            }
            backupStore.setOwnedBackupID(backup.backupID)
            backupStatus = .saved
        } catch {
            backupStatus = .unavailable(error.localizedDescription)
            throw ScreenTimeCodeBackupError.setupFailed
        }
    }

    private func markBackupReleased(passcode: String) {
        guard let backupStore else { return }
        do {
            guard var backup = try backupStore.ownedBackup(),
                backup.passcode == passcode, !backup.released
            else { return }
            backup.released = true
            try backupStore.save(backup)
            backupStatus = nil
        } catch {
            backupStatus = .unavailable(error.localizedDescription)
        }
    }

    /// The longest wait that protects the code now: an older fixed code wait or an active plan's wait.
    private func longestWait() async throws -> TimeInterval {
        let planWait =
            try await service.list().blocks.filter { $0.phase != .inactive }.map(\.draft.fullUnlockDelay).max() ?? 0
        return max(planWait, snapshot?.fullUnlockDelay ?? 0)
    }

    @discardableResult
    func syncWebsites(approving overwrite: AppleWebsiteOverwrite? = nil, presentingResult: Bool = false) async -> Bool {
        if isSyncingWebsites {
            websiteSyncRequestedWhileBusy = true
            return false
        }
        guard !isBusy else { return false }
        activity = .syncingWebsites
        automationResult = nil
        if overwrite != nil { pendingWebsiteOverwrite = nil }
        defer {
            activity = nil
            if websiteSyncRequestedWhileBusy {
                websiteSyncRequestedWhileBusy = false
                if case .success = automationResult { Task { await syncWebsites() } }
            }
        }
        var synced = false
        do {
            synced = try await withNativeOperation {
                try await self.reconcileWebsites(approving: overwrite)
            }
        } catch AppleLockdownError.websiteSyncTargetsChanged {
            failAutomation(
                .syncWebsites, message: "The website rules changed. Review the current rules before continuing.")
        } catch {
            recordDrift(error)
            failAutomation(.syncWebsites, message: error.localizedDescription)
        }
        if presentingResult { NSApp?.activate(ignoringOtherApps: true) }
        if synced {
            automationRequest = nil
            automationResult = .success(AutomationRequest.syncWebsites.successLabel)
        }
        return synced
    }

    func cancelWebsiteOverwrite() {
        guard pendingWebsiteOverwrite != nil else { return }
        pendingWebsiteOverwrite = nil
        automationRequest = .syncWebsites
        showsAutomationConfirmation = false
    }

    private func reconcileWebsites(approving overwrite: AppleWebsiteOverwrite? = nil) async throws -> Bool {
        let operation = try await service.beginAppleWebsiteSync()
        guard try await automation.inspectCode() else { throw AppleScreenTimeAutomationError.protectionMissing }
        let current = try await automation.inspectWebsites(passcode: operation.passcode)
        nativeWebsites = current
        let requiredRestricted = Set(operation.activeDomains)
        let requiredAllowed = Set(operation.activeAllowedDomains)
        let ownedRestricted = Set(operation.mirroredDomains)
        let ownedAllowed = Set(operation.mirroredAllowedDomains)
        let restrictedEntries = current.restrictedEntries.map { ($0, URLPatternRule.exactDomain(from: $0)) }
        let allowedEntries = current.allowedEntries.map { ($0, URLPatternRule.exactDomain(from: $0)) }
        let removeRestricted = restrictedEntries.filter { !requiredRestricted.contains($0.1 ?? "") }.map(\.0)
        let removeAllowed = allowedEntries.filter { !requiredAllowed.contains($0.1 ?? "") }.map(\.0)
        let addRestricted = requiredRestricted.subtracting(restrictedEntries.compactMap(\.1)).sorted()
        let addAllowed = requiredAllowed.subtracting(allowedEntries.compactMap(\.1)).sorted()
        let unowned = AppleWebsiteOverwrite(
            restricted: restrictedEntries.filter {
                removeRestricted.contains($0.0)
                    && !ownedRestricted.contains($0.1 ?? "")
            }.map(\.0),
            allowed: allowedEntries.filter {
                removeAllowed.contains($0.0)
                    && !ownedAllowed.contains($0.1 ?? "")
            }.map(\.0))
        if (!unowned.restricted.isEmpty || !unowned.allowed.isEmpty) && overwrite != unowned {
            pendingWebsiteOverwrite = unowned
            NSApp?.activate(ignoringOtherApps: true)
            return false
        }
        pendingWebsiteOverwrite = nil
        let permitted = try await service.claimAppleWebsiteSync(
            domains: addRestricted, allowedDomains: addAllowed,
            expectedDomains: operation.activeDomains, expectedAllowedDomains: operation.activeAllowedDomains)
        guard let operationID = permitted.operationID else { throw AppleLockdownError.operationMismatch }
        let updated = try await automation.updateWebsites(
            passcode: permitted.passcode,
            addRestricted: addRestricted, removeRestricted: removeRestricted,
            addAllowed: addAllowed, removeAllowed: removeAllowed)
        nativeWebsites = updated
        guard
            updated.matches(
                AppleWebsiteSyncTargets(restricted: operation.activeDomains, allowed: operation.activeAllowedDomains))
        else { throw AppleScreenTimeAutomationError.protectionMissing }
        try await service.completeAppleWebsiteSync(
            operationID: operationID,
            verifiedDomains: updated.restricted.sorted(), verifiedAllowedDomains: updated.allowed.sorted(),
            mirroredDomains: Set(permitted.mirroredDomains).intersection(requiredRestricted).sorted(),
            mirroredAllowedDomains: Set(permitted.mirroredAllowedDomains).intersection(requiredAllowed).sorted())
        snapshot = try await service.appleLockdownStatus()
        missingNativeProtection = false
        return true
    }

    private func removeOwnedWebsitesBeforeRelease() async throws {
        let operation = try await service.beginAppleWebsiteSync()
        let current = try await automation.inspectWebsites(passcode: operation.passcode)
        let ownedRestricted = Set(operation.mirroredDomains)
        let ownedAllowed = Set(operation.mirroredAllowedDomains)
        let removeRestricted = current.restrictedEntries.filter {
            URLPatternRule.exactDomain(from: $0).map(ownedRestricted.contains) == true
        }
        let removeAllowed = current.allowedEntries.filter {
            URLPatternRule.exactDomain(from: $0).map(ownedAllowed.contains) == true
        }
        let permitted = try await service.claimAppleWebsiteSync(
            domains: [], allowedDomains: [], expectedDomains: [], expectedAllowedDomains: [])
        guard let operationID = permitted.operationID else { throw AppleLockdownError.operationMismatch }
        let updated = try await automation.updateWebsites(
            passcode: permitted.passcode, addRestricted: [], removeRestricted: removeRestricted,
            addAllowed: [], removeAllowed: removeAllowed)
        guard updated.restricted.isDisjoint(with: ownedRestricted),
            updated.allowed.isDisjoint(with: ownedAllowed)
        else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
        try await service.completeAppleWebsiteSync(
            operationID: operationID,
            verifiedDomains: updated.restricted.sorted(), verifiedAllowedDomains: updated.allowed.sorted(),
            mirroredDomains: [], mirroredAllowedDomains: [])
    }

    private func verifyAndComplete(_ operation: AppleLockdownCredentialOperation) async throws {
        activity = .verifyingCode
        let verified = try await automation.verify(
            passcode: operation.passcode, requiresAdultFilter: operation.snapshot.enablesAdultFilter,
            appAgeRestriction: operation.snapshot.appAgeRestriction,
            requiresSharing: operation.snapshot.shareAcrossDevicesVerified == true)
        guard verified.hasPasscode else { throw AppleScreenTimeAutomationError.protectionMissing }
        guard !operation.snapshot.enablesAdultFilter || verified.adultFilterEnabled else {
            throw AppleScreenTimeAutomationError.webFilterNotVerified
        }
        snapshot = try await service.completeAppleLockdownSetup(
            operationID: operation.operationID, verifiedAppRating: verified.appAgeRating,
            shareAcrossDevicesVerified: verified.shareAcrossDevicesEnabled)
        codeCheck = nil
        setupNeedsCurrentCode = false
        checkedSetupOperationID = nil
        await refreshBackup()
    }

    private func syncAfterSetup() async {
        if !hasError && snapshot?.phase == .active && snapshot?.enablesAdultFilter == true {
            await syncWebsites(presentingResult: true)
        }
    }

    private func recordDrift(_ error: Error) {
        guard snapshot?.expectsScreenTime == true else { return }
        switch error {
        case AppleScreenTimeAutomationError.protectionMissing, AppleScreenTimeAutomationError.webFilterNotVerified,
            AppleScreenTimeAutomationError.contentRestrictionsRequired:
            missingNativeProtection = true
        default: break
        }
    }

    private func perform(_ activity: Activity, request: AutomationRequest? = nil, _ action: () async throws -> Void)
        async
    {
        guard !isBusy else { return }
        automationResult = nil
        self.activity = activity
        message = nil
        hasError = false
        defer {
            self.activity = nil
            NSApp?.activate(ignoringOtherApps: true)
        }
        do {
            try await withNativeOperation(action)
            guard pendingWebsiteOverwrite == nil else { return }
            if let request, request != .setup || snapshot?.phase == .active {
                if automationRequest == request { automationRequest = nil }
                automationResult = .success(message ?? request.successLabel)
            }
        } catch {
            recordDrift(error)
            // These errors contain only fixed descriptions; the automation never returns native UI text.
            message = "\((self.activity ?? activity).failureLabel) \(error.localizedDescription)"
            hasError = true
            if let current = try? await service.appleLockdownStatus() { snapshot = current }
            if let request {
                let restored = request == .restoreBackup && snapshot?.phase == .active
                let prefix = restored ? "Protection was restored. Verification failed. " : ""
                failAutomation(request, message: prefix + error.localizedDescription)
            }
        }
    }

    private func withNativeOperation<T>(_ action: () async throws -> T) async throws -> T {
        try FileManager.default.createDirectory(
            at: operationLockURL.deletingLastPathComponent(), withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700])
        let descriptor = Darwin.open(operationLockURL.path, O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0o600)
        guard descriptor >= 0 else { throw AppleScreenTimeAutomationError.operationInProgress }
        defer { _ = Darwin.close(descriptor) }
        var info = stat()
        guard fstat(descriptor, &info) == 0,
            (info.st_mode & S_IFMT) == S_IFREG, info.st_uid == getuid(),
            (info.st_mode & 0o777) == 0o600, flock(descriptor, LOCK_EX | LOCK_NB) == 0
        else { throw AppleScreenTimeAutomationError.operationInProgress }
        // Never unlink this file: all app copies must lock the same inode.
        defer { _ = flock(descriptor, LOCK_UN) }
        return try await action()
    }
}
