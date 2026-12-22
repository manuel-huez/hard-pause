import AppKit
import Combine
import Foundation
import ServiceManagement

@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var snapshot: ProtectedServiceSnapshot?
    @Published private(set) var serviceAvailability: ProtectedServiceAvailability = .checking
    @Published private(set) var isBusy = false
    @Published private(set) var isRefreshing = false
    @Published private(set) var hasPendingMutation = false
    @Published private(set) var displayElapsed: TimeInterval = 0
    @Published private(set) var errorMessage: String?
    @Published private(set) var deviceSync: DeviceSyncStatus?
    @Published private(set) var isChangingDevices = false
    /// Settings is open, so other devices can find this one.
    var looksForDevices = false

    @Published private(set) var browserStatuses: [String: String] = [:]
    @Published private(set) var setupState: SetupState = .checking
    @Published private(set) var hasCompletedSetup = false
    @Published private(set) var browserReadiness: [BrowserSetupState] = []
    @Published private(set) var connectingBrowserID: String?
    @Published private(set) var browserConnectionMessages: [String: String] = [:]
    @Published private(set) var isInstallingService = false
    @Published private(set) var isRecoveringAppAfterUpdate = false
    @Published private(set) var startsAtLogin = false
    private let adultDatabase = AdultWebsiteDatabase()
    private var browserWorker = BrowserWorkerClient()
    @Published private(set) var browserWorkerReadiness: BrowserWorkerReadiness? {
        didSet {
            if browserWorkerReadiness?.browserReadWarning != nil {
                lastConfirmedBrowserChecks = nil
            } else if let report = browserWorkerReadiness, Self.readyForReplacement(report) {
                lastConfirmedBrowserChecks = .now
                missedBrowserProbe = false
            } else if browserWorkerReadiness?.cachedServiceReachability == true && !needsBrowserAccess {
                // Skipping a call during backoff is not a second failed call.
                return
            } else if missedBrowserProbe || needsBrowserAccess {
                lastConfirmedBrowserChecks = nil
            } else {
                missedBrowserProbe = true
            }
        }
    }
    private var lastConfirmedBrowserChecks: ContinuousClock.Instant?
    private var missedBrowserProbe = false
    @Published private var installationStatus: ProtectedServiceUpdateInstallationStatus?
    var installedAppBuild: UInt64? { installationStatus?.installedAppBuild }
    private var replacementBuild: UInt64? {
        guard let build = UInt64(ReleaseVersion.build) else { return nil }
        let latest = max(
            installedAppBuild ?? 0, UInt64(installationStatus?.releaseBuild ?? "") ?? 0,
            UInt64(snapshot?.protection.releaseBuild ?? "") ?? 0)
        return latest > build ? latest : nil
    }
    @Published private var replacementReadiness: BrowserWorkerReadiness?
    private let replacementWorkerProbe: (@MainActor (String) async -> BrowserWorkerReadiness?)?
    var browserWorkerReadyForHandoff: Bool {
        browserWorkerReadiness?.isFresh() == true
            && browserWorkerReadiness?.readyForHandoff == true
    }
    private var lastBrowserWorkerProbe = Date.distantPast
    private var browserWorkerProbeGeneration = 0
    private var lastServiceUpdateRequest = Date.distantPast
    private var serviceUpdateRetryInterval: TimeInterval = 300
    private var isRequestingServiceUpdate = false
    private let serviceInstallAction: @MainActor (Bool, Bool, Bool) async throws -> Void
    @Published private(set) var adultDatabaseStatus = "Loading local adult website list…"

    func refreshAdultDatabase(force: Bool = true) async {
        await adultDatabase.refreshIfNeeded(force: force)
        adultDatabaseStatus = await adultDatabase.status
    }
    private let setupProbe: (@MainActor () async -> SetupAccessState)?
    private let serviceInstallationCheck: () -> Bool
    private var isCheckingSetup = false
    private var hasCheckedSetup = false

    private let service: any ProtectedServiceServing
    let appleProtection: AppleProtectionModel
    private var cancellables = Set<AnyCancellable>()
    private var secondsSinceIdleRefresh = 0
    private var isReconcilingAppleProtection = false
    var hasActiveBrowserRules: Bool {
        activeBlocks.contains {
            !$0.draft.rules.allBlockedDomains.isEmpty || !$0.draft.rules.blockedURLPatterns.isEmpty
                || $0.draft.rules.blocksAdultWebsites
        }
    }
    private var displayAnchor = SystemClock.read().continuousTime

    var blocks: [ProtectedBlockSnapshot] { snapshot?.blocks ?? [] }
    var activeBlocks: [ProtectedBlockSnapshot] { blocks.filter { $0.phase != .inactive } }
    var canChangeBlocks: Bool {
        setupReady && canRequestUnlock && !appleProtection.isBusy
    }
    var canRequestUnlock: Bool {
        serviceAvailability == .ready && !isBusy && !hasPendingMutation && !isInstallingService
            && !isRecoveringAppAfterUpdate
    }
    var isRecoveringServiceConnection: Bool {
        serviceAvailability != .ready
            && (serviceInstallationCheck() || snapshot != nil || hasCompletedSetup)
    }
    var setupReady: Bool { setupState == .ready }
    var shouldShowInitialSetup: Bool {
        !isRecoveringServiceConnection && !hasCompletedSetup && !needsAppUpdate && updateProgress == nil
            && activeBlocks.isEmpty && setupState == .incomplete
    }
    var canRecoverAppAfterUpdate: Bool {
        guard case .unavailable = serviceAvailability else { return false }
        return !isBusy && !hasPendingMutation && !isInstallingService && !isRefreshing
            && !isRequestingServiceUpdate && !isReconcilingAppleProtection && !appleProtection.isBusy
            && connectingBrowserID == nil
    }

    /// The caller must first verify fresh coverage from the signed browser worker.
    func beginAppUpdateRecovery() -> Bool {
        guard !isRecoveringAppAfterUpdate, canRecoverAppAfterUpdate else { return false }
        isRecoveringAppAfterUpdate = true
        return true
    }

    func endAppUpdateRecovery() { isRecoveringAppAfterUpdate = false }
    enum ServiceVersion {
        case older, current, newer, unknown
    }

    var serviceVersion: ServiceVersion {
        let versions = [installationStatus?.serviceVersion, snapshot?.protection.serviceVersion]
        guard let installed = versions.compactMap({ $0.flatMap(Int.init) }).max(),
            let bundled = Int(ProtectedServiceContract.serviceVersion)
        else { return .unknown }
        if installed == bundled { return .current }
        return installed < bundled ? .older : .newer
    }

    var needsAppUpdate: Bool { serviceVersion == .newer || replacementBuild != nil }
    var serviceCanUpdateWithoutApproval: Bool {
        !needsAppUpdate && (Int(snapshot?.protection.serviceVersion ?? "") ?? 0) >= 8
    }
    var serviceIsHealthy: Bool {
        serviceAvailability == .ready && snapshot?.protection.isEnforcing == true
            && snapshot?.protection.issues.isEmpty == true
    }
    var setupServiceReady: Bool {
        serviceIsHealthy && serviceVersion == .current && !needsAppUpdate
    }

    enum ProtectionAction: Hashable {
        case retryService, finishUpdate, updateProtection, allowAccess, retryBrowsers, enableLogin, screenTime
        case unreadableBrowser(String)
    }

    enum UpdateStep: String, CaseIterable {
        case prepare = "Prepare"
        case protection = "Protection"
        case access = "Access"
        case download = "Download"
        case install = "Install"
        case restart = "Restart"
    }

    enum UpdateProgress: Equatable {
        case running(UpdateStep)
        case downloadingProtection
        case downloading(Int)
        case needsAccess
        case failed(UpdateStep, String)

        var isRunning: Bool {
            switch self {
            case .running, .downloadingProtection, .downloading: true
            case .needsAccess, .failed: false
            }
        }

        var step: UpdateStep {
            switch self {
            case .running(let step), .failed(let step, _): step
            case .needsAccess: .access
            case .downloadingProtection: .prepare
            case .downloading: .download
            }
        }
    }

    enum ProtectionStatus: Equatable {
        case protected
        case needsAction([ProtectionAction])
        case updating(UpdateProgress)
        case unknown
    }

    @Published var updateProgress: UpdateProgress?

    var displayedWorker: BrowserWorkerReadiness? {
        replacementBuild == nil ? browserWorkerReadiness : replacementReadiness
    }

    var browserChecksReady: Bool {
        if let worker = displayedWorker, Self.readyForReplacement(worker) { return true }
        // Only the card can bridge a slow reply. Handoff and permission checks always use the current probe.
        guard replacementBuild == nil, !needsBrowserAccess, let lastConfirmedBrowserChecks else { return false }
        let grace: Duration = displayedWorker?.cachedServiceReachability == true ? .seconds(15) : .seconds(10)
        return lastConfirmedBrowserChecks.duration(to: .now) < grace
    }

    var needsBrowserAccess: Bool {
        displayedWorker?.isFresh() == true && !WorkerPermission.accessibility.confirmed(by: displayedWorker)
    }

    var protectionStatus: ProtectionStatus {
        if let updateProgress { return .updating(updateProgress) }
        if needsAppUpdate { return .needsAction([.finishUpdate]) }
        guard serviceAvailability == .ready, serviceVersion != .unknown else { return .unknown }
        guard serviceIsHealthy else { return .needsAction([.retryService]) }
        var actions: [ProtectionAction] = []
        if serviceVersion == .older { actions.append(.updateProtection) }
        if !browserChecksReady {
            if needsBrowserAccess {
                actions.append(.allowAccess)
            } else if let warning = displayedWorker?.browserReadWarning {
                actions.append(.unreadableBrowser(warning))
            } else {
                actions.append(.retryBrowsers)
            }
        }
        if appleProtection.needsRestore {
            actions.insert(.screenTime, at: 0)
        } else if appleProtection.automationRequest != nil || appleProtection.snapshot?.phase == .pendingSetup {
            actions.append(.screenTime)
        }
        if !startsAtLogin { actions.append(.enableLogin) }
        return actions.isEmpty ? .protected : .needsAction(actions)
    }

    var installCommand: String? {
        guard
            let scriptURL = Bundle.main.url(
                forResource: "install-macos-service",
                withExtension: "sh"
            )
        else { return nil }
        return "sudo \(Self.shellQuote(scriptURL.path))"
    }

    init(
        service: (any ProtectedServiceServing)? = nil,
        automaticallyRefreshes: Bool = true,
        setupProbe: (@MainActor () async -> SetupAccessState)? = nil,
        serviceInstallationCheck: (() -> Bool)? = nil,
        serviceInstallAction: (@MainActor (Bool, Bool, Bool) async throws -> Void)? = nil,
        replacementWorkerProbe: (@MainActor (String) async -> BrowserWorkerReadiness?)? = nil
    ) {
        let client = service ?? ProtectedServiceClient()
        self.service = client
        // Only the real service gets the real iCloud Keychain backup; test services never write it.
        appleProtection = AppleProtectionModel(
            service: client, backupStore: service == nil ? KeychainScreenTimeCodeBackupStore() : nil)
        self.setupProbe = setupProbe
        self.replacementWorkerProbe = replacementWorkerProbe
        self.serviceInstallationCheck =
            serviceInstallationCheck ?? {
                FileManager.default.fileExists(atPath: "/Library/LaunchDaemons/org.hardpause.service.plist")
            }
        self.serviceInstallAction =
            serviceInstallAction ?? { updateExisting, liveUpdate, activeLegacyUpdate in
                try await ServiceInstaller.install(
                    updateExisting: updateExisting,
                    liveUpdate: liveUpdate,
                    activeLegacyUpdate: activeLegacyUpdate
                )
            }
        appleProtection.objectWillChange
            .sink { [weak self] _ in self?.objectWillChange.send() }
            .store(in: &cancellables)
        guard automaticallyRefreshes else { return }
        Task {
            await refreshAdultDatabase(force: false)
            await refresh()
            await refreshSetup()
        }
        Timer.publish(every: 1, on: .main, in: .common)
            .autoconnect()
            .sink { [weak self] _ in
                guard let self else { return }
                Task { @MainActor in await self.timerFired() }
            }
            .store(in: &cancellables)
    }

    func requestServiceUpdate(from bundle: URL) async throws {
        guard !needsAppUpdate else { throw ServiceFirstUpdate.Failure.appUnavailable }
        _ = try await service.requestManagedUpdate(bundlePath: bundle.path)
    }

    func updateInstallationStatus() async throws -> ProtectedServiceUpdateInstallationStatus {
        let status = try await service.updateInstallationStatus()
        try Task.checkCancellation()
        if installedAppBuild != status.installedAppBuild { replacementReadiness = nil }
        installationStatus = status
        return status
    }

    func refresh() async {
        guard !isBusy, !isRefreshing, !hasPendingMutation, !isRecoveringAppAfterUpdate else { return }
        isRefreshing = true
        defer { isRefreshing = false }
        let requestStartedAt = SystemClock.read().continuousTime
        do {
            let latest = try await service.list()
            if (Int(latest.protection.serviceVersion) ?? 0) >= 8 {
                _ = try? await updateInstallationStatus()
            }
            accept(latest)
            serviceAvailability = .ready
            secondsSinceIdleRefresh = 0
            updateSetupState()
            await refreshDeviceSync()
        } catch {
            // A newer service can still identify itself when its snapshot cannot be read.
            _ = try? await updateInstallationStatus()
            markServiceUnavailable(
                error.localizedDescription,
                elapsed: SystemClock.read().continuousTime - requestStartedAt,
                operation: "list"
            )
        }
    }

    func create(_ draft: ProtectedBlockDraft) async -> Bool {
        await mutate { try await service.create(draft) }
    }

    /// Returns true once the plan is saved, even if starting it fails. The editor
    /// must close in that case so a retry cannot create a duplicate plan.
    func createAndActivate(_ draft: ProtectedBlockDraft) async -> Bool {
        guard !isRecoveringAppAfterUpdate else { return false }
        guard await screenTimeReady(for: draft) else { return false }
        guard await adultFilterReady(for: draft.rules) else { return false }
        while isCheckingSetup {
            if Task.isCancelled { return false }
            try? await Task.sleep(for: .milliseconds(25))
        }
        await refresh()
        await refreshSetup()
        guard setupReady else {
            errorMessage = "Finish setup before starting a new plan."
            return false
        }
        var startWarning: String?
        var unconfirmedState = false
        let saved = await mutate {
            let validated = try draft.validatedForMutation()
            let before = try await service.list()
            let knownIDs = Set(before.blocks.map(\.id))
            let created = try await service.create(validated)
            let candidates = created.blocks.filter {
                !knownIDs.contains($0.id) && $0.draft == validated && $0.phase == .inactive
            }
            guard candidates.count == 1, let plan = candidates.first else {
                startWarning =
                    "Your plan was saved, but could not be identified safely to start it. Check Plans before trying again."
                return created
            }
            do {
                return try await service.activate(id: plan.id, expectedRevision: plan.revision)
            } catch {
                // A lost reply does not prove activation failed. Refresh if possible
                // and never claim that a potentially active plan is inactive.
                startWarning =
                    "Your plan was saved, but its start could not be confirmed. Check Plans before trying again. \(error.localizedDescription)"
                if let refreshed = try? await service.list() { return refreshed }
                unconfirmedState = true
                return created
            }
        }
        if saved, let startWarning {
            errorMessage = startWarning
            if unconfirmedState {
                snapshot = nil
                serviceAvailability = .unavailable(startWarning)
                updateSetupState()
            }
        }
        return saved
    }

    func update(
        id: UUID,
        expectedRevision: Int,
        draft: ProtectedBlockDraft
    ) async -> Bool {
        if let current = blocks.first(where: { $0.id == id }), current.phase != .inactive {
            guard await adultFilterReady(for: draft.rules) else { return false }
        }
        return await mutate {
            try await service.update(id: id, expectedRevision: expectedRevision, draft: draft)
        }
    }

    func delete(_ block: ProtectedBlockSnapshot) async -> Bool {
        await mutate {
            try await service.delete(id: block.id, expectedRevision: block.revision)
        }
    }

    func activate(_ block: ProtectedBlockSnapshot) async -> Bool {
        guard await screenTimeReady(for: block.draft) else { return false }
        guard await adultFilterReady(for: block.draft.rules) else { return false }
        while isCheckingSetup {
            if Task.isCancelled { return false }
            try? await Task.sleep(for: .milliseconds(25))
        }
        await refresh()
        await refreshSetup()
        guard setupReady else {
            errorMessage = "Finish setup before starting a new plan."
            return false
        }
        return await mutate {
            try await service.activate(id: block.id, expectedRevision: block.revision)
        }
    }

    private func screenTimeReady(for draft: ProtectedBlockDraft) async -> Bool {
        guard !draft.protectionMode.allowsBreaks else { return true }
        await appleProtection.refresh()
        guard appleProtection.snapshot?.phase == .active else {
            errorMessage =
                "Set up the Screen Time code before starting a Hard Pause plan. Open Screen Time protection in Settings."
            return false
        }
        return true
    }

    private func adultFilterReady(for rules: ProtectedRules) async -> Bool {
        guard rules.blocksAdultWebsites else { return true }
        guard await adultDatabase.current() != nil else {
            errorMessage =
                "The adult website list must finish downloading before adult-site blocking can be enabled. Check the download in Settings."
            return false
        }
        return true
    }

    func requestBreak(for block: ProtectedBlockSnapshot) async -> Bool {
        await mutate { try await service.requestBreak(id: block.id) }
    }

    func cancelBreak(for block: ProtectedBlockSnapshot) async -> Bool {
        guard !needsAppUpdate, serviceVersion == .current else {
            errorMessage =
                needsAppUpdate
                ? "Finish the app update before cancelling a break request."
                : "Update Hard Pause protection before cancelling a break request."
            return false
        }
        return await mutate { try await service.cancelBreak(id: block.id) }
    }

    func requestEnd(for block: ProtectedBlockSnapshot) async -> Bool {
        let requested = await mutate { try await service.requestEnd(id: block.id) }
        if requested, !block.draft.protectionMode.allowsBreaks {
            await appleProtection.refresh()
            guard !isRecoveringAppAfterUpdate else { return requested }
            if appleProtection.snapshot?.fullUnlockDelay != 0 {
                await appleProtection.requestEnd()
                if let message = appleProtection.message,
                    appleProtection.snapshot?.phase == .active || appleProtection.snapshot == nil
                {
                    errorMessage = "The plan end was requested. The Screen Time wait could not start: \(message)"
                }
            }
        }
        return requested
    }

    func copyInstallCommand() {
        guard let installCommand else {
            errorMessage = "The service installer is missing from this app build."
            return
        }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(installCommand, forType: .string)
    }

    private func refreshDeviceSync() async {
        guard serviceVersion == .current else {
            deviceSync = nil
            return
        }
        let status = try? await service.sync(.status(looking: looksForDevices))
        // The reply to a change is newer than this one.
        if !isChangingDevices { deviceSync = status }
    }

    func changeDevices(_ request: DeviceSyncRequest) async {
        guard !isChangingDevices else { return }
        isChangingDevices = true
        defer { isChangingDevices = false }
        do {
            deviceSync = try await service.sync(request)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Paired devices that also wait for the end of this plan.
    func devicesWaiting(for block: UUID) -> [String] {
        deviceSync?.peers.filter { $0.waitingBlockIDs.contains(block) }.map(\.name) ?? []
    }

    func clearError() { errorMessage = nil }

    private func mutate(
        _ operation: () async throws -> ProtectedServiceSnapshot
    ) async -> Bool {
        guard !isRecoveringAppAfterUpdate else { return false }
        guard serviceAvailability == .ready else {
            errorMessage =
                isRecoveringServiceConnection
                ? "The protection service is unavailable. Retry the connection before changing plans."
                : "Install and start the Hard Pause service before changing plans."
            return false
        }
        guard !isBusy, !hasPendingMutation, !isInstallingService else { return false }
        hasPendingMutation = true
        defer { hasPendingMutation = false }
        while isRefreshing {
            try? await Task.sleep(for: .milliseconds(25))
        }
        guard serviceAvailability == .ready else {
            errorMessage = "The Hard Pause service became unavailable. Check its status and try again."
            return false
        }
        isBusy = true
        defer { isBusy = false }
        let requestStartedAt = SystemClock.read().continuousTime
        do {
            accept(try await operation())
            serviceAvailability = .ready
            errorMessage = nil
            secondsSinceIdleRefresh = 0
            return true
        } catch {
            if let clientError = error as? ProtectedServiceClientError {
                switch clientError {
                case .unavailable(_), .timedOut, .invalidReply:
                    markServiceUnavailable(
                        error.localizedDescription,
                        elapsed: SystemClock.read().continuousTime - requestStartedAt,
                        operation: "mutation"
                    )
                case .service:
                    break
                }
            }
            errorMessage = error.localizedDescription
            return false
        }
    }

    func showBrowserAccess(_ url: URL) -> Bool {
        url.scheme == "hardpause" && url.host == "browser-access"
            && url.user == nil && url.password == nil && url.query == nil && url.fragment == nil
            && url.pathComponents.count == 2
    }

    static func replacementWorkerName(build: UInt64) -> String {
        "\(BrowserWorkerIdentity.machService).v\(build)"
    }

    func replacementWorkerReadiness(build: UInt64) async -> BrowserWorkerReadiness? {
        let name = Self.replacementWorkerName(build: build)
        guard let client = BrowserWorkerClient(machServiceName: name) else { return nil }
        if let replacementWorkerProbe { return await replacementWorkerProbe(name) }
        return await client.readiness()
    }

    func replacementWorkerReady(build: UInt64) async -> Bool {
        guard let report = await replacementWorkerReadiness(build: build) else { return false }
        return Self.readyForReplacement(report)
    }

    static func readyForReplacement(_ report: BrowserWorkerReadiness) -> Bool {
        WorkerPermission.accessibility.confirmed(by: report) && report.readyForRetirement && report.serviceReachable
            && report.cachedServiceReachability != true
            && report.pausePageURL.map(BrowserWorkerIdentity.isLocalPausePage) == true
    }

    func connectBrowser(_ identifier: String) async {
        guard !isRecoveringAppAfterUpdate, connectingBrowserID == nil else { return }
        connectingBrowserID = identifier
        browserConnectionMessages[identifier] = nil
        defer { connectingBrowserID = nil }
        let target =
            replacementBuild.flatMap { BrowserWorkerClient(machServiceName: Self.replacementWorkerName(build: $0)) }
            ?? browserWorker
        if await target.requestPermission(for: identifier) == nil {
            browserConnectionMessages[identifier] = "Hard Pause Browser Protection is unavailable. Try again."
            if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                NSWorkspace.shared.open(url)
            }
        }
        await probeBrowserWorkerReadiness()
        await refreshSetup()
    }

    /// Always asks the signed worker directly; the cached value is only for display.
    @discardableResult
    func probeBrowserWorkerReadiness() async -> Bool {
        guard !isRecoveringAppAfterUpdate else { return false }
        lastBrowserWorkerProbe = Date()
        browserWorkerProbeGeneration += 1
        let generation = browserWorkerProbeGeneration
        if let replacementWorkerProbe {
            let report = await replacementWorkerProbe(browserWorker.machServiceName)
            guard generation == browserWorkerProbeGeneration else { return false }
            browserWorkerReadiness = report
            return browserWorkerReadyForHandoff
        }
        var candidates = BrowserWorkerClient.installedMachServices()
        if browserWorkerReadiness != nil, !candidates.contains(browserWorker.machServiceName) {
            candidates.append(browserWorker.machServiceName)
        }
        var selected: (BrowserWorkerClient, BrowserWorkerReadiness)?
        for label in candidates {
            guard let client = BrowserWorkerClient(machServiceName: label),
                let report = await client.readiness()
            else { continue }
            if selected == nil || report.readyForHandoff {
                selected = (client, report)
            }
            if report.readyForHandoff { break }
        }
        let readiness = selected?.1
        if generation == browserWorkerProbeGeneration {
            if let selected { browserWorker = selected.0 }
            browserWorkerReadiness = readiness
        }
        return readiness?.isFresh() == true && readiness?.readyForHandoff == true
    }

    func enableLoginStart() {
        guard !isRecoveringAppAfterUpdate else { return }
        do {
            if SMAppService.mainApp.status != .enabled { try SMAppService.mainApp.register() }
            if SMAppService.mainApp.status == .requiresApproval { SMAppService.openSystemSettingsLoginItems() }
        } catch { errorMessage = error.localizedDescription }
        Task { await refreshSetup() }
    }

    func refreshSetup() async {
        guard !isCheckingSetup, !isRecoveringAppAfterUpdate else { return }
        isCheckingSetup = true
        let pendingBuild = replacementBuild
        defer {
            isCheckingSetup = false
            if pendingBuild != replacementBuild { Task { await refreshSetup() } }
        }
        let access: SetupAccessState
        if let setupProbe {
            access = await setupProbe()
        } else {
            // SMAppService.status performs synchronous IPC. Keep its wait off
            // the UI thread, including during trackpad momentum scrolling.
            let loginStatus = Task.detached(priority: .utility) {
                SMAppService.mainApp.status == .enabled
            }
            if browserWorkerReadiness?.isFresh() != true,
                !BrowserWorkerClient.installedMachServices().isEmpty
            {
                _ = await probeBrowserWorkerReadiness()
            }
            let pendingReadiness: BrowserWorkerReadiness?
            if let pendingBuild {
                pendingReadiness = await replacementWorkerReadiness(build: pendingBuild)
            } else {
                pendingReadiness = nil
            }
            guard pendingBuild == replacementBuild else { return }
            replacementReadiness = pendingReadiness
            let permission: BrowserPermissionState
            if WorkerPermission.accessibility.confirmed(by: displayedWorker) {
                permission = .granted
            } else if displayedWorker?.isFresh() == true {
                permission = .denied
            } else {
                permission = .unknown
            }
            let browsers = [
                BrowserSetupState(
                    id: BrowserWorkerIdentity.accessEntry, name: "Web browsers", isInstalled: true,
                    permission: permission)
            ]
            access = await SetupAccessState(
                browsers: browsers,
                startsAtLogin: loginStatus.value)
        }
        guard pendingBuild == replacementBuild else { return }
        browserReadiness = access.browsers
        startsAtLogin = access.startsAtLogin
        hasCheckedSetup = true
        updateSetupState()
    }

    func installService() async {
        guard !needsAppUpdate, !isInstallingService, !isRequestingServiceUpdate, !isBusy, !hasPendingMutation,
            !isRecoveringAppAfterUpdate
        else {
            return
        }
        isInstallingService = true
        defer { isInstallingService = false }
        while isRefreshing {
            try? await Task.sleep(for: .milliseconds(25))
        }
        guard !isRecoveringServiceConnection else {
            errorMessage = "The protection service is unavailable. Retry the connection before installing protection."
            return
        }
        var liveUpdate = false
        var activeLegacyUpdate = false
        if serviceAvailability == .ready {
            await refresh()
            guard let snapshot, serviceAvailability == .ready, !needsAppUpdate, serviceVersion != .unknown else {
                errorMessage = "The protection service could not report its current state."
                return
            }
            guard let appleStatus = try? await service.appleLockdownStatus() else {
                errorMessage = "The protection service could not report Screen Time status."
                return
            }
            if snapshot.blocks.contains(where: { $0.phase != .inactive })
                || appleStatus.phase != .inactive
            {
                guard serviceVersion == .older,
                    let installedVersion = Int(snapshot.protection.serviceVersion),
                    snapshot.protection.isEnforcing,
                    snapshot.protection.issues.isEmpty
                else {
                    errorMessage = "Hard Pause Browser Protection must be ready to update during a plan."
                    return
                }
                if installedVersion == 2 && appleStatus.phase == .inactive {
                    activeLegacyUpdate = true
                } else if installedVersion >= 8,
                    ProtectedServiceContract.liveServiceHandoffEnabled,
                    [.inactive, .active, .waitingForFullUnlock].contains(appleStatus.phase),
                    await probeBrowserWorkerReadiness()
                {
                    liveUpdate = true
                } else {
                    errorMessage = "Hard Pause Browser Protection must be ready to update during a plan."
                    return
                }
            }
        }
        guard !needsAppUpdate else { return }
        do {
            if serviceCanUpdateWithoutApproval {
                try await requestServiceUpdate(from: Bundle.main.bundleURL)
                lastServiceUpdateRequest = Date()
            } else {
                try await serviceInstallAction(serviceVersion == .older, liveUpdate, activeLegacyUpdate)
            }
            await refresh()
            await refreshSetup()
        } catch InstallerError.cancelled {
            // Cancelling the system password prompt simply leaves setup incomplete.
        } catch InstallerError.failed(let message) {
            errorMessage = message
        } catch {
            errorMessage = "Installation did not finish. Try again."
        }
    }

    private func updateSetupState() {
        guard hasCheckedSetup, serviceAvailability != .checking else {
            setupState = .checking
            return
        }
        let isReady = SetupReadiness.ready(
            serviceReady: setupServiceReady,
            access: SetupAccessState(browsers: browserReadiness, startsAtLogin: startsAtLogin)
        )
        if isReady { hasCompletedSetup = true }
        setupState = isReady ? .ready : .incomplete
    }

    private func markServiceUnavailable(_ message: String, elapsed: TimeInterval, operation: String) {
        let didDisconnect = serviceAvailability == .ready
        serviceAvailability = .unavailable(message)
        updateSetupState()
        if didDisconnect {
            NSLog(
                "Hard Pause service disconnected during %@ after %.2fs: %@",
                operation, elapsed, message
            )
        }
    }

    private func timerFired() async {
        guard !isBusy, !isRefreshing, !isRecoveringAppAfterUpdate else { return }
        displayElapsed = max(0, SystemClock.read().continuousTime - displayAnchor)
        secondsSinceIdleRefresh += 1
        if secondsSinceIdleRefresh >= 2 {
            await refresh()
            await refreshSetup()
        }
        guard !isRecoveringAppAfterUpdate else { return }
        if Date().timeIntervalSince(lastBrowserWorkerProbe) >= (browserWorkerReadiness == nil ? 10 : 4) {
            lastBrowserWorkerProbe = Date()
            Task { _ = await probeBrowserWorkerReadiness() }
        }
        await requestAutomaticServiceUpdateIfReady()
        guard !isRecoveringAppAfterUpdate else { return }
        browserStatuses = displayedWorker?.browserStatuses ?? [:]
        adultDatabaseStatus = await adultDatabase.status
    }

    private func requestAutomaticServiceUpdateIfReady() async {
        guard let installedAppBuild, let bundleBuild = UInt64(ReleaseVersion.build), bundleBuild > installedAppBuild,
            !isRecoveringAppAfterUpdate, updateProgress == nil, serviceCanUpdateWithoutApproval,
            !appleProtection.isBusy,
            !isRequestingServiceUpdate, !isInstallingService, !isBusy, !hasPendingMutation,
            !isReconcilingAppleProtection,
            snapshot?.protection.isEnforcing == true,
            snapshot?.protection.issues.isEmpty == true,
            Date().timeIntervalSince(lastServiceUpdateRequest) >= serviceUpdateRetryInterval
        else { return }
        isRequestingServiceUpdate = true
        defer { isRequestingServiceUpdate = false }
        guard let status = try? await service.updateInstallationStatus(),
            status.serviceVersion == snapshot?.protection.serviceVersion,
            bundleBuild > status.installedAppBuild
        else { return }
        guard let appleStatus = try? await service.appleLockdownStatus(),
            appleStatus.websiteSyncOperationID == nil
        else { return }
        let hasActiveBlock =
            snapshot?.blocks.contains { $0.phase != .inactive } == true
            || appleStatus.phase != .inactive
        guard
            !hasActiveBlock
                || (ProtectedServiceContract.liveServiceHandoffEnabled
                    && browserWorkerReadyForHandoff
                    && [.inactive, .active, .waitingForFullUnlock].contains(appleStatus.phase))
        else { return }
        if hasActiveBlock {
            guard await probeBrowserWorkerReadiness() else { return }
        }
        lastServiceUpdateRequest = Date()
        do {
            try await requestServiceUpdate(from: Bundle.main.bundleURL)
            serviceUpdateRetryInterval = 300
        } catch {
            serviceUpdateRetryInterval = 30
            NSLog("Hard Pause automatic service update request failed: %@", error.localizedDescription)
            errorMessage = "Protection could not start its update. Use Update protection to try again."
        }
    }

    private func reconcileAppleProtection() async {
        guard !isRecoveringAppAfterUpdate, !isReconcilingAppleProtection, !appleProtection.isBusy,
            !appleProtection.isSyncingWebsites, !isRequestingServiceUpdate, !isInstallingService
        else { return }
        isReconcilingAppleProtection = true
        defer { isReconcilingAppleProtection = false }
        await appleProtection.refresh()
        guard let status = appleProtection.snapshot else { return }
        if status.fullUnlockDelay == 0,
            status.phase == .readyForRelease || status.phase == .releaseInProgress,
            status.websiteSyncOperationID == nil || status.phase == .releaseInProgress
        {
            appleProtection.requestAutomation(.removeCode, automatically: true)
            return
        }
        guard !needsAppUpdate else {
            appleProtection.clearWebsiteSyncRequest()
            return
        }
        guard !appleProtection.needsRestore, appleProtection.pendingWebsiteOverwrite == nil else { return }
        if status.websiteSyncOperationID != nil {
            appleProtection.requestAutomation(
                .syncWebsites, automatically: true,
                targets: snapshot.map { AppleWebsiteSyncTargets(blocks: $0.blocks) })
            return
        }
        guard serviceVersion == .current, [.active, .waitingForFullUnlock, .readyForRelease].contains(status.phase),
            status.enablesAdultFilter,
            let snapshot
        else { return }
        let targets = AppleWebsiteSyncTargets(blocks: snapshot.blocks)
        if status.confirmedWebsiteTargets != targets {
            appleProtection.requestAutomation(.syncWebsites, automatically: true, targets: targets)
        } else {
            appleProtection.clearWebsiteSyncRequest()
        }
    }

    private func accept(_ nextSnapshot: ProtectedServiceSnapshot) {
        Task { @MainActor in
            await reconcileAppleProtection()
        }
        snapshot = nextSnapshot
        displayAnchor = SystemClock.read().continuousTime
        displayElapsed = 0
    }

    private static func shellQuote(_ value: String) -> String {
        "'\(value.replacingOccurrences(of: "'", with: "'\\''"))'"
    }
}
