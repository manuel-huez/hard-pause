import AppKit
import Foundation
import notify

@MainActor
private final class BrowserWorkerRuntime {
    private let service = ProtectedServiceClient()
    private let protection = BrowserProtection()
    private lazy var permissionGuard = BrowserPermissionGuard { [protection] in protection.browserIdentifiers() }
    private let menu = AppStatusMenu()
    private let reminder = ScreenTimeReminder()
    private let browserNotice = BrowserNotice()
    private var screenTimeDrift = false
    private var awaitingService = true
    private var ownsMenu = false

    private let machServiceName: String
    /// Browser events and service rule changes wake checks. This slow check only covers missed events.
    private static let safetyInterval: TimeInterval = 30

    init(machServiceName: String) { self.machServiceName = machServiceName }
    private var cachedSnapshot: ProtectedServiceSnapshot?
    private var lastServiceCheck: Date?
    private var retryServiceAfter = Date.distantPast
    private var lastServiceSuccess: ContinuousClock.Instant?
    private var drainingUntil: Date?
    private var monitor: BrowserActivityMonitor?
    private var scheduledCheck: (deadline: ContinuousClock.Instant, task: Task<Void, Never>)?
    private var isCheckingTabs = false
    private var tabsChangedDuringCheck = false

    func run() async {
        // The service signals when a block starts, ends, or changes, so an open page is checked at once.
        var rulesToken: Int32 = 0
        notify_register_dispatch(ProtectedServiceContract.rulesChangedNotification, &rulesToken, .main) {
            [weak self] _ in MainActor.assumeIsolated { self?.scheduleCheck() }
        }
        defer { notify_cancel(rulesToken) }
        var driftToken: Int32 = 0
        notify_register_dispatch(ProtectedServiceContract.screenTimeChangedNotification, &driftToken, .main) {
            [weak self] _ in Task { @MainActor in await self?.checkScreenTime() }
        }
        defer { notify_cancel(driftToken) }
        let activations = Task { [self] in
            for await event in NSWorkspace.shared.notificationCenter.notifications(
                named: NSWorkspace.didActivateApplicationNotification)
            {
                if let app = event.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication,
                    app.bundleIdentifier == "org.hardpause.app"
                {
                    reminder.appOpened()
                }
            }
        }
        defer { activations.cancel() }
        monitor = BrowserActivityMonitor(
            isBrowser: { [protection] in protection.browserIdentifiers().contains($0) },
            onChange: { [weak self] in self?.scheduleCheck() })
        let launches = Task { [self] in
            for await _ in NSWorkspace.shared.notificationCenter.notifications(
                named: NSWorkspace.didLaunchApplicationNotification)
            {
                await checkBrowserAccess()
            }
        }
        let accessChecks = Task { [self] in
            while !Task.isCancelled {
                await checkBrowserAccess()
                // A browser without access closes only after repeated checks, so check often only then.
                try? await Task.sleep(for: .seconds(AXIsProcessTrusted() ? Self.safetyInterval : 1))
            }
        }
        defer {
            launches.cancel()
            accessChecks.cancel()
        }
        while !Task.isCancelled {
            await checkTabs()
            try? await Task.sleep(for: .seconds(Self.safetyInterval))
        }
    }

    /// Coalesce bursts without postponing a pending retry or delaying an earlier navigation.
    private func scheduleCheck(at deadline: ContinuousClock.Instant = .now.advanced(by: .seconds(1))) {
        if let scheduledCheck, scheduledCheck.deadline <= deadline { return }
        scheduledCheck?.task.cancel()
        let task = Task { [weak self] in
            do { try await Task.sleep(until: deadline, clock: .continuous) } catch { return }
            guard let self, !Task.isCancelled else { return }
            self.scheduledCheck = nil
            await self.checkTabs()
        }
        scheduledCheck = (deadline, task)
    }

    private func checkTabs() async {
        guard !isCheckingTabs else {
            tabsChangedDuringCheck = true
            return
        }
        isCheckingTabs = true
        defer { isCheckingTabs = false }
        repeat {
            tabsChangedDuringCheck = false
            if let drainingUntil, Date() < drainingUntil { return }
            drainingUntil = nil
            let snapshot = await latestSnapshot()
            let previousWarning = protection.browserReadWarning
            let retryAt = await protection.check(
                snapshot: snapshot, onPositiveRating: { [weak self] in self?.scheduleCheck() },
                currentSnapshot: { [self] in await latestSnapshot() })
            if snapshot != nil { lastServiceCheck = Date() }
            if let retryAt { scheduleCheck(at: retryAt) }
            if previousWarning != protection.browserReadWarning { updateMenu(snapshot: cachedSnapshot) }
            if protection.browserReadWarning == nil {
                browserNotice.hide()
            } else if ownsMenu, let browser = protection.takeUnannouncedBrowser() {
                browserNotice.show(browser: browser)
            }
        } while tabsChangedDuringCheck
    }

    func readiness() async -> BrowserWorkerReadiness {
        let retrying = Date() < retryServiceAfter
        let live = retrying ? nil : await liveSnapshot()
        let standby = live == nil ? await validatedStandbySnapshot() : nil
        if let standby { cachedSnapshot = standby }
        let cachedActive = cachedSnapshot.map(Self.hasActiveBrowserRestrictions) == true
        let adultRulesActive =
            cachedSnapshot.map {
                BrowserURLMatcher.rules(from: $0).contains(where: \.blocksAdultWebsites)
            } == true
        let adultDatabaseReady: Bool
        if adultRulesActive {
            adultDatabaseReady = await protection.hasAdultDatabase()
        } else {
            adultDatabaseReady = true
        }
        let serviceReady =
            (live != nil || standby != nil || cachedActive)
            && lastServiceCheck.map { Date().timeIntervalSince($0) < Self.safetyInterval + 15 } == true
        let browsers = await protection.readiness()
        let browserIDs = protection.browserIdentifiers()
        let browserRunning = NSWorkspace.shared.runningApplications.contains {
            $0.bundleIdentifier.map(browserIDs.contains) == true
        }
        let recentlyReachable = retrying && lastServiceSuccess.map { $0.duration(to: .now) < .seconds(15) } == true
        return BrowserWorkerReadiness(
            observedAt: Date(),
            serviceReady: serviceReady,
            serviceReachable: live != nil || recentlyReachable,
            standbyReady: standby != nil,
            cachedActiveRestrictions: cachedActive,
            pausePageReady: protection.isPausePageReady,
            adultDatabaseReady: adultDatabaseReady,
            pausePageURL: protection.pausePageURL,
            browserAccess: browsers.map { browser in
                BrowserWorkerAccess(
                    identifier: browser.id,
                    installed: browser.isInstalled,
                    running: browserRunning,
                    permission: Self.permissionName(browser.permission))
            },
            browserStatuses: protection.statuses,
            cachedServiceReachability: recentlyReachable,
            checksPermissionsOnLaunch: serviceReady && live?.protection.isEnforcing == true
                && live?.protection.issues.isEmpty == true,
            browsersClosedForMissingAccess: Array(permissionGuard.blockedBrowsers).sorted(),
            browserReadWarning: protection.browserReadWarning)
    }

    private func updateMenu(snapshot: ProtectedServiceSnapshot?) {
        menu.update(
            snapshot: snapshot, ownsMenu: ownsMenu, drift: screenTimeDrift,
            browserWarning: protection.browserReadWarning)
    }

    private func checkScreenTime() async {
        guard ownsMenu else { return }
        guard let status = try? await service.appleLockdownStatus(), ownsMenu else {
            awaitingService = true
            return
        }
        awaitingService = false
        if status.expectsScreenTime, status.enablesAdultFilter, status.screenTimeDrift == nil { return }
        screenTimeDrift = status.screenTimeDrift == true
        reminder.update(needed: screenTimeDrift)
        updateMenu(snapshot: cachedSnapshot)
    }

    private func checkBrowserAccess() async {
        let current = try? await service.list()
        // Versioned workers can overlap during an update; only the current service's worker owns the icon.
        let ownsMenu =
            current?.protection.releaseBuild.map { $0 == ReleaseVersion.build }
            ?? (BrowserWorkerClient.installedMachServices().first == machServiceName)
        if self.ownsMenu != ownsMenu || (ownsMenu && awaitingService && current != nil) {
            self.ownsMenu = ownsMenu
            if ownsMenu { await checkScreenTime() } else { reminder.update(needed: false) }
        }
        updateMenu(snapshot: current)
        let closed = await permissionGuard.check(
            active: current.map(Self.hasActiveBrowserRestrictions) == true,
            permission: { [self] _ in protection.permissionStatus() },
            currentRules: { [self] in
                guard let live = try? await service.list(), live.protection.isEnforcing,
                    live.protection.issues.isEmpty
                else { return nil }
                return Self.hasActiveBrowserRestrictions(live)
            },
            otherWorkerAccess: { [self] identifier in
                var unknown = false
                for name in BrowserWorkerClient.installedMachServices() where name != machServiceName {
                    guard let peer = BrowserWorkerClient(machServiceName: name),
                        let report = await peer.readiness(),
                        let browser = report.browserAccess.first(where: { $0.identifier == identifier }),
                        browser.running
                    else {
                        unknown = true
                        continue
                    }
                    if browser.permission == "granted" { return true }
                    if browser.permission != "denied" { unknown = true }
                }
                return unknown ? nil : false
            })
        guard let identifier = closed.sorted().first,
            let url = URL(string: "hardpause://browser-access/" + identifier)
        else { return }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        _ = try? await NSWorkspace.shared.open(
            [url], withApplicationAt: URL(fileURLWithPath: "/Applications/HardPause.app"),
            configuration: configuration)
    }

    private func liveSnapshot() async -> ProtectedServiceSnapshot? {
        do {
            let live = try await service.list()
            lastServiceSuccess = .now
            cachedSnapshot = live
            retryServiceAfter = .distantPast
            return live
        } catch {
            // Keep the failure category, never the request, response, or browser data.
            let reason: String
            switch error {
            case ProtectedServiceClientError.timedOut: reason = "timeout"
            case ProtectedServiceClientError.invalidReply, is DecodingError: reason = "invalid response"
            case ProtectedServiceClientError.service: reason = "service error"
            default: reason = "connection error"
            }
            NSLog("Browser protection could not read the service snapshot (%@).", reason)
            retryServiceAfter = Date().addingTimeInterval(5)
            return nil
        }
    }

    private func latestSnapshot() async -> ProtectedServiceSnapshot? {
        guard Date() >= retryServiceAfter else { return cachedSnapshot }
        if let live = await liveSnapshot() { return live }
        if let standby = await validatedStandbySnapshot() {
            cachedSnapshot = standby
            return standby
        }
        return cachedSnapshot.map(Self.hasActiveBrowserRestrictions) == true ? cachedSnapshot : nil
    }

    private func validatedStandbySnapshot() async -> ProtectedServiceSnapshot? {
        guard let snapshot = try? await service.listStandby(),
            snapshot.protection.isEnforcing,
            snapshot.protection.lastAppliedAt != nil
        else { return nil }
        return snapshot
    }

    private static func hasActiveBrowserRestrictions(_ snapshot: ProtectedServiceSnapshot) -> Bool {
        BrowserURLMatcher.rules(from: snapshot).contains {
            !$0.allBlockedDomains.isEmpty || !$0.blockedURLPatterns.isEmpty || $0.blocksAdultWebsites
        }
    }

    func requestPermission(for identifier: String) async -> BrowserWorkerReadiness {
        await protection.requestPermission(for: identifier)
        return await readiness()
    }

    func migratePausePages(to newPage: URL) async -> Bool {
        guard BrowserWorkerIdentity.isLocalPausePage(newPage), protection.isPausePageReady else {
            return false
        }
        guard await protection.migrateLocalPauseTabs(to: newPage) else { return false }
        // The replacement already checks tabs. Resume if its installer cannot retire this worker.
        drainingUntil = Date().addingTimeInterval(15)
        Task { [self] in
            try? await Task.sleep(for: .seconds(16))
            await checkTabs()
        }
        return true
    }

    private static func permissionName(_ permission: BrowserPermissionState) -> String {
        switch permission {
        case .unavailable: "unavailable"
        case .unknown: "unknown"
        case .denied: "denied"
        case .granted: "granted"
        }
    }
}

private final class BrowserWorkerServer: NSObject, NSXPCListenerDelegate, BrowserWorkerXPC {
    private let screenTime = ScreenTimeServer()
    private let runtime: BrowserWorkerRuntime

    init(runtime: BrowserWorkerRuntime) { self.runtime = runtime }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        connection.setCodeSigningRequirement(BrowserWorkerIdentity.clientRequirement)
        connection.exportedInterface = NSXPCInterface(with: BrowserWorkerXPC.self)
        connection.exportedObject = self
        connection.activate()
        return true
    }

    func screenTimeEndpoint(withReply reply: @escaping (NSXPCListenerEndpoint) -> Void) {
        reply(screenTime.listener.endpoint)
    }

    func readiness(_ challenge: NSString, withReply reply: @escaping (NSData) -> Void) {
        respond(to: challenge, withReply: reply) { await $0.readiness() }
    }

    func requestPermission(
        _ identifier: NSString, challenge: NSString, withReply reply: @escaping (NSData) -> Void
    ) {
        guard identifier as String == BrowserWorkerIdentity.accessEntry else {
            reply(NSData())
            return
        }
        respond(to: challenge, withReply: reply) {
            await $0.requestPermission(for: identifier as String)
        }
    }

    func migratePausePages(
        _ newPage: NSString, challenge: NSString, withReply reply: @escaping (NSData) -> Void
    ) {
        guard challenge.length == 36,
            let url = URL(string: newPage as String), BrowserWorkerIdentity.isLocalPausePage(url)
        else {
            reply(NSData())
            return
        }
        Task { @MainActor [runtime] in
            let response = BrowserWorkerMigrationReply(
                challenge: challenge as String, migrated: await runtime.migratePausePages(to: url))
            reply((try? JSONEncoder().encode(response)) as NSData? ?? NSData())
        }
    }

    private func respond(
        to challenge: NSString, withReply reply: @escaping (NSData) -> Void,
        read: @escaping @MainActor (BrowserWorkerRuntime) async -> BrowserWorkerReadiness
    ) {
        guard challenge.length == 36 else {
            reply(NSData())
            return
        }
        Task { @MainActor [runtime] in
            let response = BrowserWorkerReply(challenge: challenge as String, readiness: await read(runtime))
            reply((try? JSONEncoder().encode(response)) as NSData? ?? NSData())
        }
    }
}

@main
enum BrowserWorkerMain {
    @MainActor static func main() {
        let arguments = Array(CommandLine.arguments.dropFirst())
        if arguments.first == "--probe" || arguments.first == "--probe-existing" {
            let name =
                arguments.count == 1
                ? BrowserWorkerIdentity.machService
                : arguments.count == 2 ? arguments[1] : ""
            guard let client = BrowserWorkerClient(machServiceName: name) else { exit(EX_USAGE) }
            Task { @MainActor in
                let report = await client.readiness()
                let ready =
                    arguments.first == "--probe"
                    ? report?.readyForRetirement == true
                    : report?.readyForHandoff == true
                if ready, let report, let data = try? JSONEncoder().encode(report),
                    let json = String(data: data, encoding: .utf8)
                {
                    print(json)
                }
                if !ready { fputs("Hard Pause Browser Protection is not ready.\n", stderr) }
                exit(ready ? EXIT_SUCCESS : EXIT_FAILURE)
            }
            RunLoop.main.run()
            return
        }
        if arguments.count == 3, arguments[0] == "--migrate",
            let old = BrowserWorkerClient(machServiceName: arguments[1]),
            let new = BrowserWorkerClient(machServiceName: arguments[2]),
            old.machServiceName != new.machServiceName
        {
            Task { @MainActor in
                guard let report = await new.readiness(), report.readyForRetirement,
                    let page = report.pausePageURL, await old.migratePausePages(to: page)
                else {
                    fputs("Hard Pause browser page migration did not finish.\n", stderr)
                    exit(EXIT_FAILURE)
                }
                exit(EXIT_SUCCESS)
            }
            RunLoop.main.run()
            return
        }
        let name =
            arguments.isEmpty
            ? BrowserWorkerIdentity.machService
            : arguments.count == 2 && arguments[0] == "--serve" ? arguments[1] : ""
        guard BrowserWorkerIdentity.acceptsMachService(name) else { exit(EX_USAGE) }
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let runtime = BrowserWorkerRuntime(machServiceName: name)
        let server = BrowserWorkerServer(runtime: runtime)
        let listener = NSXPCListener(machServiceName: name)
        listener.delegate = server
        listener.resume()
        Task { await runtime.run() }
        withExtendedLifetime((listener, server)) { app.run() }
    }
}
