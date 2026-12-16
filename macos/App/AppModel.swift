import AppKit
import Combine
import Foundation
import Security
import ServiceManagement
import UniformTypeIdentifiers

@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var snapshot: ProtectedServiceSnapshot?
    @Published private(set) var serviceAvailability: ProtectedServiceAvailability = .checking
    @Published private(set) var isBusy = false
    @Published private(set) var isRefreshing = false
    @Published private(set) var hasPendingMutation = false
    @Published private(set) var displayElapsed: TimeInterval = 0
    @Published private(set) var errorMessage: String?

    @Published private(set) var browserStatuses: [String: String] = [:]
    @Published private(set) var setupState: SetupState = .checking
    @Published private(set) var hasCompletedSetup = false
    @Published private(set) var browserReadiness: [BrowserSetupState] = []
    @Published private(set) var connectingBrowserID: String?
    @Published private(set) var browserConnectionMessages: [String: String] = [:]
    @Published private(set) var isInstallingService = false
    @Published private(set) var isRecoveringAppAfterUpdate = false
    @Published private(set) var startsAtLogin = false
    private let browserProtection = BrowserProtection()
    private var browserWorker = BrowserWorkerClient()
    @Published private(set) var browserWorkerReadiness: BrowserWorkerReadiness?
    private(set) var pendingBrowserWorkerBuild: UInt64?
    private let replacementWorkerProbe: (@MainActor (String) async -> BrowserWorkerReadiness?)?
    var browserWorkerReadyForHandoff: Bool {
        browserWorkerReadiness?.isFresh() == true
            && browserWorkerReadiness?.readyForHandoff == true
            && !browserProtection.mayHaveLocalPauseTabs
    }
    private var lastBrowserWorkerProbe = Date.distantPast
    private var browserWorkerProbeGeneration = 0
    private var lastServiceUpdateRequest = Date.distantPast
    private var serviceUpdateRetryInterval: TimeInterval = 300
    private var isRequestingServiceUpdate = false
    private let serviceInstallAction: @MainActor (Bool, Bool, Bool) async throws -> Void
    @Published private(set) var adultDatabaseStatus = "Loading local adult website list…"

    func refreshAdultDatabase(force: Bool = true) async {
        await browserProtection.refreshAdultDatabase(force: force)
        adultDatabaseStatus = browserProtection.adultDatabaseStatus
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
    private var browserActivity: NSObjectProtocol?
    private(set) var keepsBrowserProtectionRunning = false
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
        !isRecoveringServiceConnection && !hasCompletedSetup
            && activeBlocks.isEmpty && setupState == .incomplete
    }
    var canRecoverAppAfterUpdate: Bool {
        guard case .unavailable = serviceAvailability else { return false }
        return !isBusy && !hasPendingMutation && !isInstallingService && !isRefreshing
            && !isRequestingServiceUpdate && !isReconcilingAppleProtection && !appleProtection.isBusy
            && connectingBrowserID == nil && !browserProtection.isChecking
            && !browserProtection.mayHaveLocalPauseTabs
    }

    /// The caller must first verify fresh coverage from the signed browser worker.
    func beginAppUpdateRecovery() -> Bool {
        guard !isRecoveringAppAfterUpdate, canRecoverAppAfterUpdate else { return false }
        isRecoveringAppAfterUpdate = true
        return true
    }

    func endAppUpdateRecovery() { isRecoveringAppAfterUpdate = false }
    var needsServiceUpdate: Bool {
        snapshot.map { $0.protection.serviceVersion != ProtectedServiceContract.serviceVersion } ?? false
    }
    var serviceCanUpdateWithoutApproval: Bool {
        guard let installed = Int(snapshot?.protection.serviceVersion ?? ""),
            let bundled = Int(ProtectedServiceContract.serviceVersion)
        else { return false }
        return installed >= 8 && bundled >= installed
    }
    var serviceIsHealthy: Bool {
        serviceAvailability == .ready && snapshot?.protection.isEnforcing == true
            && snapshot?.protection.issues.isEmpty == true
    }
    var setupServiceReady: Bool {
        serviceIsHealthy && snapshot?.protection.serviceVersion == ProtectedServiceContract.serviceVersion
    }
    var serviceUpdateIsOnlySetupGap: Bool {
        needsServiceUpdate && serviceIsHealthy
            && SetupReadiness.ready(
                serviceReady: true,
                access: SetupAccessState(browsers: browserReadiness, startsAtLogin: startsAtLogin)
            )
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

    func refresh() async {
        guard !isBusy, !isRefreshing, !hasPendingMutation, !isRecoveringAppAfterUpdate else { return }
        isRefreshing = true
        defer { isRefreshing = false }
        let requestStartedAt = SystemClock.read().continuousTime
        do {
            accept(try await service.list())
            serviceAvailability = .ready
            secondsSinceIdleRefresh = 0
            updateSetupState()
        } catch {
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
        guard await browserProtection.hasAdultDatabase() else {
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
        guard !needsServiceUpdate else {
            errorMessage = "Update Hard Pause protection before cancelling a break request."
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

    func chooseApplications() async -> [ProtectedApplication] {
        let panel = NSOpenPanel()
        panel.title = "Choose apps that Hard Pause will close"
        panel.prompt = "Add apps"
        panel.allowedContentTypes = [.application]
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        let response = await panel.begin()
        guard response == .OK else { return [] }
        do {
            return try panel.urls.map(Self.protectedApplication)
        } catch {
            errorMessage = error.localizedDescription
            return []
        }
    }

    func copyInstallCommand() {
        guard let installCommand else {
            errorMessage = "The service installer is missing from this app build."
            return
        }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(installCommand, forType: .string)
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

    @Published var browserAccessRequests: Set<String> = []

    func showBrowserAccess(_ url: URL) {
        guard url.scheme == "hardpause", url.host == "browser-access",
            url.user == nil, url.password == nil, url.query == nil, url.fragment == nil,
            BrowserProtection.browsers.contains(where: { url.path == "/" + $0.id })
        else { return }
        browserAccessRequests.insert(String(url.path.dropFirst()))
    }

    func setPendingBrowserWorkerBuild(_ build: UInt64?) {
        guard pendingBrowserWorkerBuild != build else { return }
        pendingBrowserWorkerBuild = build
        Task { await refreshSetup() }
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
        return report.isFresh() && report.readyForRetirement && report.serviceReachable
            && report.pausePageURL.map(BrowserWorkerIdentity.isLocalPausePage) == true
    }

    func connectBrowser(_ identifier: String) async {
        guard !isRecoveringAppAfterUpdate, connectingBrowserID == nil else { return }
        connectingBrowserID = identifier
        browserConnectionMessages[identifier] = nil
        defer { connectingBrowserID = nil }
        if let pendingBrowserWorkerBuild {
            let name = Self.replacementWorkerName(build: pendingBrowserWorkerBuild)
            guard BrowserWorkerClient.installedMachServices().contains(name),
                let target = BrowserWorkerClient(machServiceName: name)
            else {
                browserConnectionMessages[identifier] =
                    "The new browser worker is missing. Its installation needs repair before the update can continue."
                return
            }
            let readiness = await target.requestPermission(for: identifier)
            browserConnectionMessages[identifier] =
                readiness?.browserStatuses[identifier]
                ?? "The new browser worker did not reply. Retry the app update."
        } else if !BrowserWorkerClient.installedMachServices().isEmpty {
            _ = await probeBrowserWorkerReadiness()
            guard browserWorkerReadiness != nil else {
                browserConnectionMessages[identifier] = "Hard Pause Worker is unavailable. Try again."
                return
            }
            browserWorkerProbeGeneration += 1
            let generation = browserWorkerProbeGeneration
            let readiness = await browserWorker.requestPermission(for: identifier)
            if generation == browserWorkerProbeGeneration { browserWorkerReadiness = readiness }
            browserConnectionMessages[identifier] =
                readiness?.browserStatuses[identifier]
                ?? "Check the macOS permission prompt or try again."
        } else {
            await browserProtection.requestPermission(for: identifier)
            browserConnectionMessages[identifier] = browserProtection.statuses[identifier]
        }
        await refreshSetup()
    }

    /// Always asks the signed worker directly; the cached value is only for display and fallback polling.
    @discardableResult
    func probeBrowserWorkerReadiness() async -> Bool {
        guard !isRecoveringAppAfterUpdate else { return false }
        lastBrowserWorkerProbe = Date()
        browserWorkerProbeGeneration += 1
        let generation = browserWorkerProbeGeneration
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
        if generation == browserWorkerProbeGeneration,
            readiness?.isFresh() == true, readiness?.readyForHandoff == true,
            let newPage = readiness?.pausePageURL, browserProtection.mayHaveLocalPauseTabs
        {
            _ = await browserProtection.migrateLocalPauseTabs(to: newPage)
        }
        return readiness?.isFresh() == true && readiness?.readyForHandoff == true
            && !browserProtection.mayHaveLocalPauseTabs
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
        let pendingBuild = pendingBrowserWorkerBuild
        defer {
            isCheckingSetup = false
            if pendingBuild != pendingBrowserWorkerBuild { Task { await refreshSetup() } }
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
            let presentedWorker = pendingBuild == nil ? browserWorkerReadiness : pendingReadiness
            let browsers: [BrowserSetupState]
            if let worker = presentedWorker, worker.isFresh() {
                browsers = worker.browserAccess.map { browser in
                    let permission: BrowserPermissionState
                    if !browser.installed {
                        permission = .unavailable
                    } else if browser.permission == "granted" {
                        permission = .granted
                    } else if worker.browsersClosedForMissingAccess?.contains(browser.identifier) == true {
                        permission = .denied
                    } else if browser.accessCanBeCheckedOnOpen && worker.checksPermissionsOnLaunch == true {
                        permission = .whenOpened
                    } else if browser.permission == "previouslyGranted" && !browser.running {
                        permission = .previouslyGranted
                    } else {
                        permission = browser.permission == "denied" ? .denied : .unknown
                    }
                    return BrowserSetupState(
                        id: browser.identifier,
                        name: BrowserProtection.browsers.first { $0.id == browser.identifier }?.name
                            ?? browser.identifier,
                        isInstalled: browser.installed,
                        permission: permission)
                }
            } else if pendingBuild != nil {
                browsers = BrowserProtection.browsers.map { browser in
                    let installed =
                        NSWorkspace.shared.urlForApplication(withBundleIdentifier: browser.id) != nil
                        || !NSRunningApplication.runningApplications(withBundleIdentifier: browser.id).isEmpty
                    return BrowserSetupState(
                        id: browser.id, name: browser.name, isInstalled: installed,
                        permission: installed ? .unknown : .unavailable)
                }
            } else {
                browsers = await browserProtection.readiness()
            }
            access = await SetupAccessState(
                browsers: browsers,
                startsAtLogin: loginStatus.value)
        }
        guard pendingBuild == pendingBrowserWorkerBuild else { return }
        browserReadiness = access.browsers
        browserAccessRequests.subtract(access.browsers.filter { $0.permission == .granted }.map(\.id))
        startsAtLogin = access.startsAtLogin
        hasCheckedSetup = true
        updateSetupState()
    }

    func installService() async {
        guard !isInstallingService, !isRequestingServiceUpdate, !isBusy, !hasPendingMutation,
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
            guard let snapshot else {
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
                guard needsServiceUpdate,
                    let installedVersion = Int(snapshot.protection.serviceVersion),
                    snapshot.protection.isEnforcing,
                    snapshot.protection.issues.isEmpty
                else {
                    errorMessage = "Protection can update after all plans end or the browser worker is ready."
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
                    errorMessage = "Protection can update after all plans end or the browser worker is ready."
                    return
                }
            }
        }
        do {
            if serviceCanUpdateWithoutApproval {
                _ = try await service.requestManagedUpdate(bundlePath: Bundle.main.bundleURL.path)
                lastServiceUpdateRequest = Date()
            } else {
                try await serviceInstallAction(needsServiceUpdate, liveUpdate, activeLegacyUpdate)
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
        if let worker = browserWorkerReadiness, worker.isFresh(), worker.readyForHandoff {
            browserStatuses = worker.browserStatuses
            return
        }
        await browserProtection.check(snapshot: snapshot) { [weak self] in self?.snapshot }
        browserStatuses = browserProtection.statuses
        adultDatabaseStatus = browserProtection.adultDatabaseStatus
    }

    private func requestAutomaticServiceUpdateIfReady() async {
        guard !isRecoveringAppAfterUpdate, serviceCanUpdateWithoutApproval, !appleProtection.isBusy,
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
            let bundleBuildText = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String,
            let bundleBuild = UInt64(bundleBuildText),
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
            _ = try await service.requestManagedUpdate(bundlePath: Bundle.main.bundleURL.path)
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
        guard appleProtection.pendingWebsiteOverwrite == nil, !appleProtection.websiteSyncNeedsRetry else { return }
        if status.websiteSyncOperationID != nil {
            appleProtection.requestAutomation(
                .syncWebsites, automatically: true,
                targets: snapshot.map { AppleWebsiteSyncTargets(blocks: $0.blocks) })
            return
        }
        guard snapshot?.protection.serviceVersion == ProtectedServiceContract.serviceVersion,
            [.active, .waitingForFullUnlock, .readyForRelease].contains(status.phase),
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
        keepsBrowserProtectionRunning = nextSnapshot.blocks.contains {
            $0.phase != .inactive
                && (!$0.draft.rules.allBlockedDomains.isEmpty || !$0.draft.rules.blockedURLPatterns.isEmpty
                    || $0.draft.rules.blocksAdultWebsites)
        }
        if keepsBrowserProtectionRunning && browserActivity == nil {
            browserActivity = ProcessInfo.processInfo.beginActivity(
                options: .userInitiatedAllowingIdleSystemSleep,
                reason: "Check browser pages during an active Hard Pause block"
            )
        } else if !keepsBrowserProtectionRunning, let activity = browserActivity {
            ProcessInfo.processInfo.endActivity(activity)
            browserActivity = nil
        }
        displayAnchor = SystemClock.read().continuousTime
        displayElapsed = 0
    }

    private static func protectedApplication(at url: URL) throws -> ProtectedApplication {
        guard let bundle = Bundle(url: url), let identifier = bundle.bundleIdentifier else {
            throw ApplicationSelectionError.invalidBundle(url.lastPathComponent)
        }
        let name =
            bundle.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String
            ?? bundle.object(forInfoDictionaryKey: "CFBundleName") as? String
            ?? url.deletingPathExtension().lastPathComponent

        var staticCode: SecStaticCode?
        var result = SecStaticCodeCreateWithPath(url as CFURL, SecCSFlags(), &staticCode)
        guard result == errSecSuccess, let staticCode else {
            throw ApplicationSelectionError.cannotReadIdentity(name, result)
        }
        result = SecStaticCodeCheckValidity(staticCode, SecCSFlags(), nil)
        guard result == errSecSuccess else {
            throw ApplicationSelectionError.invalidSignature(name, result)
        }
        var requirement: SecRequirement?
        result = SecCodeCopyDesignatedRequirement(staticCode, SecCSFlags(), &requirement)
        guard result == errSecSuccess, let requirement else {
            throw ApplicationSelectionError.cannotReadIdentity(name, result)
        }
        var requirementText: CFString?
        result = SecRequirementCopyString(requirement, SecCSFlags(), &requirementText)
        guard result == errSecSuccess, let requirementText else {
            throw ApplicationSelectionError.cannotReadIdentity(name, result)
        }
        return ProtectedApplication(
            bundleIdentifier: identifier,
            displayName: name,
            designatedRequirement: requirementText as String
        )
    }

    private static func shellQuote(_ value: String) -> String {
        "'\(value.replacingOccurrences(of: "'", with: "'\\''"))'"
    }
}

private enum ApplicationSelectionError: LocalizedError {
    case invalidBundle(String)
    case cannotReadIdentity(String, OSStatus)
    case invalidSignature(String, OSStatus)

    var errorDescription: String? {
        switch self {
        case .invalidBundle(let name):
            return "\(name) is not an application bundle."
        case .cannotReadIdentity(let name, let status):
            return "Hard Pause could not read the signed identity for \(name) (\(status))."
        case .invalidSignature(let name, let status):
            return "\(name) does not have a valid code signature (\(status))."
        }
    }
}
