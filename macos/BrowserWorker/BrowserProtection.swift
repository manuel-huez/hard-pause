import AppKit
import ApplicationServices
import Foundation

/// Shared browser checks for the app and its user-session worker. URLs are never persisted or logged.
@MainActor
final class BrowserProtection: ObservableObject {
    @Published private(set) var statuses: [String: String] = [:]
    @Published private(set) var isChecking = false
    private let pageServer = LocalPausePageServer()
    private let accessibility = AccessibilityBrowserProtection()
    private let adultDatabase = AdultWebsiteDatabase()
    var browserReadWarning: String? { accessibility.recovery.warning }
    /// The browser in front, if its pages cannot be read while rules apply.
    var unreadableFrontBrowser: NSRunningApplication? {
        NSWorkspace.shared.frontmostApplication.flatMap { accessibility.recovery.isUnreadable($0) ? $0 : nil }
    }
    var isPausePageReady: Bool { pageServer.pageURL != nil }
    var pausePageURL: URL? { pageServer.pageURL }
    private var possiblePauseTabs = 0
    private var isMigratingLocalPauseTabs = false
    var mayHaveLocalPauseTabs: Bool { possiblePauseTabs > 0 }

    /// Move pages served by this process before it exits. A tab we cannot reach keeps handoff closed.
    func migrateLocalPauseTabs(to newPage: URL) async -> Bool {
        guard !isMigratingLocalPauseTabs else { return false }
        isMigratingLocalPauseTabs = true
        defer { isMigratingLocalPauseTabs = false }
        guard let oldPage = pageServer.pageURL, oldPage != newPage else { return !mayHaveLocalPauseTabs }
        for _ in 0..<200 {
            if !isChecking { break }
            try? await Task.sleep(for: .milliseconds(25))
        }
        guard !isChecking else { return false }
        while possiblePauseTabs > 0 {
            guard await accessibility.migratePausePage(from: oldPage, to: newPage) else { break }
            possiblePauseTabs -= 1
        }
        return !mayHaveLocalPauseTabs
    }

    func hasAdultDatabase() async -> Bool { await adultDatabase.current() != nil }

    /// Installed apps that can open web links.
    func browserIdentifiers() -> Set<String> { accessibility.browserIdentifiers() }

    func requestPermission(for identifier: String) async {
        guard identifier == BrowserWorkerIdentity.accessEntry else { return }
        AccessibilityBrowserProtection.requestPermission()
        statuses[identifier] =
            AXIsProcessTrusted() ? "Connected" : "Allow Hard Pause Browser Protection in Accessibility."
    }

    /// The browser permission guard closes browsers while this reports a denial.
    func permissionStatus() -> OSStatus {
        AXIsProcessTrusted() ? noErr : OSStatus(errAEEventNotPermitted)
    }

    func readiness() async -> [BrowserSetupState] {
        let installed = !browserIdentifiers().isEmpty
        return [
            BrowserSetupState(
                id: BrowserWorkerIdentity.accessEntry, name: "Web browsers", isInstalled: installed,
                permission: !installed ? .unavailable : AXIsProcessTrusted() ? .granted : .denied)
        ]
    }

    func check(
        snapshot: ProtectedServiceSnapshot?,
        onPositiveRating: @escaping @MainActor () -> Void,
        currentSnapshot: @escaping @MainActor @Sendable () async -> ProtectedServiceSnapshot?
    ) async -> ContinuousClock.Instant? {
        guard !isChecking, !isMigratingLocalPauseTabs else { return nil }
        isChecking = true
        defer { isChecking = false }
        await adultDatabase.refreshIfNeeded()
        guard snapshot != nil else {
            statuses[BrowserWorkerIdentity.accessEntry] = "Waiting for the protection service."
            return nil
        }
        let database = await adultDatabase.current()
        pageServer.start()
        guard let page = pageServer.pageURL else {
            statuses[BrowserWorkerIdentity.accessEntry] = pageServer.failure ?? "Preparing the local pause page…"
            return nil
        }
        let rules = await currentSnapshot().map(BrowserURLMatcher.rules) ?? []
        let outcome = await accessibility.check(
            rules: rules, page: page, adultDomains: database, onPositiveRating: onPositiveRating)
        if outcome.mayHaveRedirected { possiblePauseTabs += 1 }
        statuses[BrowserWorkerIdentity.accessEntry] = browserReadWarning ?? outcome.status
        return accessibility.recovery.retryAt
    }
}
