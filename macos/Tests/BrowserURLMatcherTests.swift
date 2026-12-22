import AppKit
import ApplicationServices
import Foundation
import XCTest

final class BrowserURLMatcherTests: XCTestCase {
    private var rules: ProtectedRules {
        ProtectedRules(
            blockedDomains: ["example.com"],
            blocksStarterAdultSites: true, blockedURLPatterns: ["reddit.com/r/example", "*.xxx"]
        )
    }

    @MainActor
    func testUnreadableTabRetriesOnceAndKeepsWarningUntilRecovery() throws {
        // Register the standalone test process with AppKit before using it as a running browser.
        _ = NSApplication.shared
        let browser = NSRunningApplication.current
        let window = AXUIElementCreateApplication(getpid())
        var recovery = BrowserReadRecovery()
        var requests = 0
        var now = ContinuousClock.now
        func fail(_ target: AXUIElement) {
            recovery.beginCheck(browser: browser, rulesApply: true)
            recovery.failed(in: browser, window: target, now: { now }, requestEnhancedAccess: { requests += 1 })
        }

        fail(window)
        let deadline = try XCTUnwrap(recovery.retryAt)
        XCTAssertEqual(deadline, now.advanced(by: .seconds(2)))
        now = now.advanced(by: .seconds(1))
        fail(window)
        XCTAssertEqual(recovery.retryAt, deadline)
        XCTAssertNil(recovery.warning)

        now = deadline
        fail(window)
        XCTAssertNil(recovery.retryAt)
        let warning = try XCTUnwrap(recovery.warning)
        XCTAssertNotNil(recovery.takeUnannounced())
        XCTAssertNil(recovery.takeUnannounced())
        recovery.beginCheck(browser: nil, rulesApply: true)
        XCTAssertEqual(recovery.warning, warning)
        recovery.resolved(browser)
        XCTAssertNil(recovery.warning)

        fail(window)
        now = try XCTUnwrap(recovery.retryAt)
        let otherWindow = AXUIElementCreateSystemWide()
        fail(otherWindow)
        XCTAssertNil(recovery.warning)
        now = try XCTUnwrap(recovery.retryAt)
        fail(otherWindow)
        XCTAssertNotNil(recovery.warning)
        XCTAssertNil(recovery.takeUnannounced(), "One message per browser launch.")
        recovery.beginCheck(browser: browser, rulesApply: false)
        XCTAssertNil(recovery.warning)
        XCTAssertNil(recovery.retryAt)
        XCTAssertEqual(requests, 1)
    }

    @MainActor
    func testAdultRuleUsesWindowDocumentWhenBrowserExposesNoWebArea() throws {
        let window = AXUIElementCreateApplication(getpid())
        var attributes: [String: CFTypeRef] = [
            kAXRoleAttribute: kAXWindowRole as CFString,
            kAXDocumentAttribute: "https://video.adult.example/watch?id=2" as CFString,
        ]
        func scan(pid: pid_t = getpid()) -> AccessibilityBrowserProtection.Target? {
            AccessibilityBrowserProtection.scan(window: window, pid: pid) { _, key in
                XCTAssertNotEqual(key, kAXValueAttribute)
                return attributes[key]
            }
        }
        XCTAssertNil(scan(pid: getppid()))
        let target = try XCTUnwrap(scan())
        XCTAssertEqual(target.url.absoluteString, "https://video.adult.example/watch?id=2")
        XCTAssertNil(target.tab, "The window alone cannot identify a tab during an update.")
        let database = try AdultDomainDatabase(data: Data("# Entries: 1\nadult.example\n".utf8), minimumCount: 1)
        let adultRule = ProtectedRules(blockedDomains: [], blocksStarterAdultSites: false, blocksAdultWebsites: true)
        XCTAssertTrue(BrowserURLMatcher.matches(target.url, rules: [adultRule], adultDomains: database))

        attributes[kAXDocumentAttribute] = nil
        XCTAssertNil(scan())
        attributes[kAXDocumentAttribute] = "relative/path" as CFString
        XCTAssertNil(scan())
    }

    func testExactRulesAndPatternsShareRedirectButNeverLocalPage() throws {
        for value in [
            "https://example.com/path", "https://reddit.com/r/example/new",
            "https://reddit.com/r/%65xample/new", "https://site.xxx/",
            "https://www.pornhub.com/",
        ] {
            XCTAssertTrue(BrowserURLMatcher.matches(try XCTUnwrap(URL(string: value)), rules: [rules]), value)
        }
        for value in [
            "https://example.com.evil.test/", "https://sub.example.com/", "https://reddit.com/r/examples",
            "file:///tmp/BlockedPage/index.html", "chrome://settings", "https://allowed.test/",
        ] {
            XCTAssertFalse(BrowserURLMatcher.matches(try XCTUnwrap(URL(string: value)), rules: [rules]), value)
        }
    }

    func testInternationalDomainMatchesBrowserASCIIHost() throws {
        let rule = ProtectedRules(
            blockedDomains: ["bücher.example"], blocksStarterAdultSites: false)
        XCTAssertTrue(
            BrowserURLMatcher.matches(try XCTUnwrap(URL(string: "https://xn--bcher-kva.example/path")), rules: [rule]))
        XCTAssertTrue(
            URLPatternRule.matches(
                try XCTUnwrap(URL(string: "https://xn--bcher-kva.example/read")), pattern: "bücher.example/read"))
    }

    func testAllowedDomainAppliesOnlyWithinItsPlan() throws {
        let allowedPlan = ProtectedRules(
            blockedDomains: ["example.com"], allowedDomains: ["example.com"],
            blocksStarterAdultSites: false)
        let url = try XCTUnwrap(URL(string: "https://example.com/"))
        XCTAssertFalse(BrowserURLMatcher.matches(url, rules: [allowedPlan]))
        let otherPlan = ProtectedRules(
            blockedDomains: ["example.com"], blocksStarterAdultSites: false)
        XCTAssertTrue(BrowserURLMatcher.matches(url, rules: [allowedPlan, otherPlan]))
        let snapshot = { (rules: ProtectedRules) in
            ProtectedBlockSnapshot(
                id: UUID(), revision: 1,
                draft: ProtectedBlockDraft(
                    name: "Test", rules: rules, breakDelay: 60,
                    fullUnlockDelay: 60, breakDuration: 60, elapsedDuration: nil),
                phase: .active(naturalEndRemaining: nil))
        }
        XCTAssertEqual(
            AppleWebsiteSyncTargets(blocks: [snapshot(allowedPlan)]).allowed,
            ["example.com"])
        let targets = AppleWebsiteSyncTargets(blocks: [snapshot(allowedPlan), snapshot(otherPlan)])
        XCTAssertEqual(targets.restricted, ["example.com"])
        XCTAssertTrue(targets.allowed.isEmpty)

        let unrelatedException = ProtectedRules(
            blockedDomains: ["example.com"], allowedDomains: ["other.example"],
            blocksStarterAdultSites: false)
        XCTAssertTrue(AppleWebsiteSyncTargets(blocks: [snapshot(unrelatedException)]).allowed.isEmpty)

        let subdomainBlock = ProtectedRules(
            blockedDomains: ["www.example.com"], blocksStarterAdultSites: false)
        XCTAssertTrue(
            AppleWebsiteSyncTargets(blocks: [snapshot(allowedPlan), snapshot(subdomainBlock)]).allowed.isEmpty)
    }

    func testUnsupportedSchemesCannotCreateUnenforcedPatterns() {
        XCTAssertNil(URLPatternRule.normalize("ftp://example.com/private"))
        XCTAssertNil(URLPatternRule.exactDomain(from: "file://example.com"))
    }

    func testAppleTargetsCollapseCoveredHostsAcrossPlansWithoutAddingParents() {
        let snapshot = { (domains: [String]) in
            ProtectedBlockSnapshot(
                id: UUID(), revision: 1,
                draft: ProtectedBlockDraft(
                    name: "Test",
                    rules: ProtectedRules(
                        blockedDomains: domains, blocksStarterAdultSites: false),
                    breakDelay: 60, fullUnlockDelay: 60, breakDuration: 60, elapsedDuration: nil),
                phase: .active(naturalEndRemaining: nil))
        }
        let parent = snapshot(["example.com"])
        let children = snapshot(["www.example.com", "deep.sub.example.com", "notexample.com", "only.other.test"])
        XCTAssertEqual(
            AppleWebsiteSyncTargets(blocks: [parent, children]).restricted,
            ["example.com", "notexample.com", "only.other.test"])
        XCTAssertEqual(
            AppleWebsiteSyncTargets(blocks: [children]).restricted,
            children.draft.rules.blockedDomains.sorted())
    }

    func testOnlyCurrentlyEnforcedPhasesRedirect() {
        let draft = ProtectedBlockDraft(
            name: "Test", rules: rules, breakDelay: 60,
            fullUnlockDelay: 60, breakDuration: 60, elapsedDuration: nil)
        let phases: [(ProtectedBlockPhase, Bool)] = [
            (.inactive, false), (.active(naturalEndRemaining: nil), true),
            (.waitingForBreak(remaining: 60, naturalEndRemaining: nil), true),
            (.waitingForFullUnlock(remaining: 60, naturalEndRemaining: nil), true),
            (.breakActive(remaining: 60, fullUnlockRemaining: nil, naturalEndRemaining: nil), false),
        ]
        for (phase, applies) in phases {
            let snapshot = ProtectedServiceSnapshot(
                generatedAt: Date(),
                blocks: [ProtectedBlockSnapshot(id: UUID(), revision: 1, draft: draft, phase: phase)],
                effectiveRestrictions: EffectiveRestrictions(
                    blockedDomains: [], contributingBlockIDs: []),
                protection: .unavailable)
            XCTAssertEqual(!BrowserURLMatcher.rules(from: snapshot).isEmpty, applies)
        }
    }
}
