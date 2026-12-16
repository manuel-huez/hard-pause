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
    private(set) var adultDatabaseStatus = "Loading local adult website list…"
    var isPausePageReady: Bool { pageServer.pageURL != nil }
    var pausePageURL: URL? { pageServer.pageURL }
    private var possiblePauseTabs = 0
    private var isMigratingLocalPauseTabs = false
    var mayHaveLocalPauseTabs: Bool { possiblePauseTabs > 0 }

    /// One Accessibility permission covers every browser.
    nonisolated static let accessEntry = "accessibility"
    nonisolated static let browsers = [(id: accessEntry, name: "Web browsers")]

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

    func refreshAdultDatabase(force: Bool = true) async {
        await adultDatabase.refreshIfNeeded(force: force)
        adultDatabaseStatus = await adultDatabase.status
    }

    /// Installed apps that can open web links.
    func browserIdentifiers() -> Set<String> { accessibility.browserIdentifiers() }

    func requestPermission(for identifier: String) async {
        guard identifier == Self.accessEntry else { return }
        accessibility.requestPermission()
        statuses[identifier] = AXIsProcessTrusted() ? "Connected" : "Allow Hard Pause in Accessibility."
    }

    /// The browser permission guard closes browsers while this reports a denial.
    func permissionStatus() -> OSStatus {
        AXIsProcessTrusted() ? noErr : OSStatus(errAEEventNotPermitted)
    }

    func readiness() async -> [BrowserSetupState] {
        let installed = !browserIdentifiers().isEmpty
        return [
            BrowserSetupState(
                id: Self.accessEntry, name: Self.browsers[0].name, isInstalled: installed,
                permission: !installed ? .unavailable : AXIsProcessTrusted() ? .granted : .denied)
        ]
    }

    func check(
        snapshot: ProtectedServiceSnapshot?,
        currentSnapshot: @escaping @MainActor @Sendable () async -> ProtectedServiceSnapshot?
    ) async {
        guard !isChecking, !isMigratingLocalPauseTabs else { return }
        isChecking = true
        defer { isChecking = false }
        await refreshAdultDatabase(force: false)
        guard snapshot != nil else {
            statuses[Self.accessEntry] = "Waiting for the protection service."
            return
        }
        let database = await adultDatabase.current()
        pageServer.start()
        guard let page = pageServer.pageURL else {
            statuses[Self.accessEntry] = pageServer.failure ?? "Preparing the local pause page…"
            return
        }
        let rules = await currentSnapshot().map(BrowserURLMatcher.rules) ?? []
        let outcome = await accessibility.check(rules: rules, page: page, adultDomains: database)
        if outcome.mayHaveRedirected { possiblePauseTabs += 1 }
        statuses[Self.accessEntry] = outcome.status
    }
}
