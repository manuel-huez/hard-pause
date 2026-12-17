import Foundation
import XCTest

final class AdultWebsiteRulesTests: XCTestCase {
    private func fixture(_ domains: [String]) -> Data {
        Data(("# Entries: \(domains.count)\n" + domains.joined(separator: "\n") + "\n").utf8)
    }

    func testValidCacheLoadsWithoutNetwork() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = root.appendingPathComponent("domains.txt")
        let data = fixture((0..<1_000).map { "site\($0).example" })
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try data.write(to: cache)

        let database = await AdultWebsiteDatabase(cacheURL: cache).current()

        XCTAssertEqual(database?.domains.count, 1_000)
        XCTAssertTrue(database?.contains("site999.example") == true)
    }

    func testFreshInvalidCacheIsRejected() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = root.appendingPathComponent("domains.txt")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try Data("<html>network error</html>".utf8).write(to: cache)
        let store = AdultWebsiteDatabase(cacheURL: cache)

        let database = await store.current()

        XCTAssertNil(database)
    }

    func testDatabaseMatchesWholeLabelsOnly() throws {
        let database = try AdultDomainDatabase(
            data: fixture(["adult.example", "xn--bcher-kva.example"]), minimumCount: 2)
        XCTAssertTrue(database.contains("adult.example"))
        XCTAssertTrue(database.contains("video.deep.adult.example"))
        XCTAssertTrue(database.contains("ADULT.EXAMPLE."))
        XCTAssertTrue(database.contains("bücher.example"))
        XCTAssertFalse(database.contains("notadult.example"))
        XCTAssertFalse(database.contains("adult.example.safe.test"))
        XCTAssertFalse(database.contains("example"))
    }

    func testPortableSupplementMergesWithoutChangingUpstreamValidation() throws {
        let supplement = Data(
            """
            # Format: hard-pause-domain-list-v1
            # Category: adult
            # Revision: 2026-09-17
            # License: CC0-1.0
            # Provenance: manual-review
            # Entries: 2
            supplement.example
            xn--bcher-kva.example

            """.utf8
        )
        let database = try AdultDomainDatabase(
            data: fixture(["upstream.example"]),
            supplementData: supplement,
            minimumCount: 1
        )

        XCTAssertEqual(database.domains.count, 3)
        XCTAssertTrue(database.contains("deep.supplement.example"))
        XCTAssertTrue(database.contains("bücher.example"))
        XCTAssertTrue(database.contains("upstream.example"))
    }

    func testRejectsPartialMalformedAndUnsafeLists() {
        for text in [
            "# Entries: 2\nadult.example\n",
            "<html>upstream failed</html>",
            "# Entries: 1\nhttps://adult.example/path\n",
            "# Entries: 1\n*.adult.example\n",
            "# Entries: 1\n127.0.0.1\n",
            "# Entries: 1\ncom\n",
            "# Entries: 1\na..example\n",
        ] {
            XCTAssertThrowsError(try AdultDomainDatabase(data: Data(text.utf8), minimumCount: 1))
        }
    }

    func testCategoryIsPersistedAndLegacyRulesDoNotChange() throws {
        let rules = ProtectedRules(
            blockedDomains: [], blocksStarterAdultSites: false, blocksAdultWebsites: true)
        try rules.validateForPersistence()
        let encoded = try JSONEncoder().encode(rules)
        XCTAssertEqual(try JSONDecoder().decode(ProtectedRules.self, from: encoded), rules)
        var object = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
        object.removeValue(forKey: "blocksAdultWebsites")
        object["blockedAdultDomains"] = ["legacy.example"]
        object["adultRulesVersion"] = 1
        let legacy = try JSONDecoder().decode(ProtectedRules.self, from: JSONSerialization.data(withJSONObject: object))
        XCTAssertFalse(legacy.blocksAdultWebsites)
        XCTAssertEqual(legacy.blockedAdultDomains, ["legacy.example"])
        object["blocksAdultWebsites"] = NSNull()
        XCTAssertThrowsError(
            try JSONDecoder().decode(ProtectedRules.self, from: JSONSerialization.data(withJSONObject: object)))
        object["blocksAdultWebsites"] = "invalid"
        XCTAssertThrowsError(
            try JSONDecoder().decode(ProtectedRules.self, from: JSONSerialization.data(withJSONObject: object)))
    }

    func testAdultDatabaseOnlyAppliesToSelectedCategory() throws {
        let database = try AdultDomainDatabase(data: fixture(["adult.example"]), minimumCount: 1)
        let enabled = ProtectedRules(
            blockedDomains: [], blocksStarterAdultSites: false, blocksAdultWebsites: true)
        let disabled = ProtectedRules(
            blockedDomains: ["manual.example"], blocksStarterAdultSites: false)
        let url = try XCTUnwrap(URL(string: "https://video.adult.example/"))
        XCTAssertTrue(BrowserURLMatcher.matches(url, rules: [enabled], adultDomains: database))
        XCTAssertFalse(BrowserURLMatcher.matches(url, rules: [disabled], adultDomains: database))
        XCTAssertFalse(BrowserURLMatcher.matches(url, rules: [], adultDomains: database))
        XCTAssertFalse(
            BrowserURLMatcher.matches(
                URL(string: "file://adult.example/path")!, rules: [enabled], adultDomains: database))
    }

    func testAdultListDoesNotApplyDuringBreakOrAfterEnd() throws {
        let database = try AdultDomainDatabase(data: fixture(["unlisted.example"]), minimumCount: 1)
        let rules = ProtectedRules(
            blockedDomains: [], blocksStarterAdultSites: false, blocksAdultWebsites: true)
        let draft = ProtectedBlockDraft(
            name: "Adult sites", rules: rules, breakDelay: 300, fullUnlockDelay: 300, breakDuration: 300,
            elapsedDuration: nil)
        let url = URL(string: "https://unlisted.example/page")!
        for (phase, expected) in [
            (ProtectedBlockPhase.active(naturalEndRemaining: nil), true),
            (.waitingForBreak(remaining: 30, naturalEndRemaining: nil), true),
            (.waitingForFullUnlock(remaining: 30, naturalEndRemaining: nil), true),
            (.breakActive(remaining: 300, fullUnlockRemaining: nil, naturalEndRemaining: nil), false),
            (.inactive, false),
        ] {
            let latest = ProtectedServiceSnapshot(
                generatedAt: Date(),
                blocks: [ProtectedBlockSnapshot(id: UUID(), revision: 1, draft: draft, phase: phase)],
                effectiveRestrictions: EffectiveRestrictions(
                    blockedDomains: [], contributingBlockIDs: []),
                protection: .unavailable)
            XCTAssertEqual(
                BrowserURLMatcher.matches(
                    url, rules: BrowserURLMatcher.rules(from: latest), adultDomains: database),
                expected)
        }
    }

    func testRatingMatchesOnlyHeaderOrExactHeadMetadata() throws {
        let rta = "RTA-5042-1996-1400-1577-RTA"
        let tag = "<meta name='rating' content='\(rta)'>"
        func classify(_ html: String, _ headers: [String: String] = [:], status: Int = 200) -> AdultRating {
            let response = HTTPURLResponse(
                url: URL(string: "https://example.org")!, statusCode: status,
                httpVersion: nil, headerFields: headers)!
            return AdultRating.classify(response, body: Data(html.utf8))
        }
        XCTAssertEqual(classify("", ["rAtInG": "other, \(rta.lowercased())"]), .positive)
        for html in [
            "<head><meta NAME=' RaTiNg ' content=' \(rta.lowercased()) '></head>",
            "<HEAD><META content=\"\(rta)\" http-equiv=Rating></HEAD>",
            "<!doctype html><html><title>A</title><script>1</script>\(tag)",
            "<style>p { color: red }</style><!-- comment -->\(tag)",
        ] {
            XCTAssertEqual(classify(html), .positive, html)
        }
        for html in [
            "<head></head><body>\(rta)\(tag)</body>", "<head><!-- \(tag) --></head>",
            "<meta name='description' content='\(rta)'>", "<meta name=rating content='NOT-\(rta)'>",
            "<script>const text = '\(tag)'</script>", "<title>\(tag)</title>", "<div>\(tag)",
            "<meta name=other http-equiv=rating content='\(rta)'>", "text \(tag)",
            "<head><meta name=rating content='\(rta)'",
        ] {
            XCTAssertEqual(classify(html), .negative, html)
        }
        XCTAssertEqual(classify(tag, ["Content-Type": "text/plain"]), .negative)
        XCTAssertEqual(classify("<title>Just a moment...</title>"), .unknown)
        XCTAssertEqual(classify("<script>cf-chl</script>"), .unknown)
        XCTAssertEqual(classify("", ["CF-Mitigated": "challenge"]), .unknown)
        XCTAssertEqual(classify("captcha", status: 403), .unknown)
        XCTAssertEqual(classify("challenge", status: 503), .unknown)
    }

    func testRatingDoesNotFetchBlockedOrExceptedPages() throws {
        let database = try AdultDomainDatabase(data: fixture(["adult.example"]), minimumCount: 1)
        let rule = ProtectedRules(
            blockedDomains: [], allowedDomains: ["allowed.example"],
            blocksStarterAdultSites: false, blocksAdultWebsites: true)
        let manual = ProtectedRules(blockedDomains: ["manual.example"], blocksStarterAdultSites: false)
        for host in ["adult.example", "manual.example", "allowed.example"] {
            let url = try XCTUnwrap(URL(string: "https://\(host)/"))
            let matched = BrowserURLMatcher.matches(url, rules: [rule, manual], adultDomains: database) {
                XCTFail("Unexpected rating request")
                return false
            }
            XCTAssertEqual(matched, host != "allowed.example")
        }
        let url = try XCTUnwrap(URL(string: "https://unlisted.example/"))
        XCTAssertFalse(BrowserURLMatcher.matches(url, rules: [manual], adultRating: { true }))
        XCTAssertTrue(BrowserURLMatcher.matches(url, rules: [rule], adultRating: { true }))
    }

    func testRatingExcludesLocalAndCredentialedDestinations() throws {
        for value in [
            "file:///index.html", "http://127.0.0.1:8000/BlockedPage/index.html", "http://127.1/",
            "http://[::1]/", "http://[::ffff:127.0.0.1]/", "http://[fd00::1]/", "https://10.1.1.1/",
            "http://192.168.1.1/", "http://169.254.169.254/", "https://localhost./", "http://printer/",
            "http://example.local/", "https://user:pass@example.org/",
        ] {
            XCTAssertNil(RatingDestination.host(try XCTUnwrap(URL(string: value))), value)
        }
        XCTAssertEqual(RatingDestination.host(URL(string: "https://WWW.Example.org/")!), "www.example.org")
    }

    @MainActor
    func testRatingRechecksOnNavigationAndPersistsBySite() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("ratings.json")
        var time = Date(timeIntervalSince1970: 0)
        var requests: [URL] = []
        var result = AdultRating.unknown
        var notifications = 0
        func load() -> AdultRatingStore {
            AdultRatingStore(
                file: file, now: { time },
                fetch: { url in
                    requests.append(url)
                    if result == .unknown { throw URLError(.timedOut) }
                    return result
                })
        }
        var store = load()
        func visit(_ path: String) -> Bool {
            store.blocked(URL(string: "https://\(path)")!) { notifications += 1 }
        }
        XCTAssertFalse(visit("video.example.co.uk/private?token=secret"))
        XCTAssertFalse(visit("example.co.uk/second"))
        await store.waitForChecks()
        XCTAssertEqual(requests.count, 1)
        store = load()
        time.addTimeInterval(299)
        XCTAssertFalse(visit("example.co.uk/third"))
        time.addTimeInterval(1)
        XCTAssertFalse(visit("example.co.uk/third"))  // Safety check is not a navigation.
        await store.waitForChecks()
        XCTAssertEqual(requests.count, 1)

        result = .negative
        XCTAssertFalse(visit("example.co.uk/fourth"))
        await store.waitForChecks()
        XCTAssertEqual(requests.last?.path, "/fourth")
        store = load()
        time.addTimeInterval(86_399)
        XCTAssertFalse(visit("video.example.co.uk/next"))
        await store.waitForChecks()
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(notifications, 0)

        result = .positive
        time.addTimeInterval(1)
        XCTAssertFalse(visit("video.example.co.uk/labelled"))
        await store.waitForChecks()
        XCTAssertEqual(notifications, 1)
        XCTAssertTrue(visit("example.co.uk/different"))
        store = load()
        time.addTimeInterval(31 * 86_400)
        XCTAssertTrue(visit("other.example.co.uk/"))
        XCTAssertEqual(requests.count, 3)
        XCTAssertFalse(visit("different.co.uk/"))
        await store.waitForChecks()
        let text = try String(contentsOf: file, encoding: .utf8)
        XCTAssertFalse(text.contains("example"))
        XCTAssertFalse(text.contains("secret"))
        XCTAssertFalse(text.contains("labelled"))
        let permissions = try FileManager.default.attributesOfItem(atPath: file.path)[.posixPermissions] as? NSNumber
        XCTAssertEqual(permissions?.intValue, 0o600)
    }

    func testUnexpectedLargeListShrinkKeepsPreviousDatabase() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let file = root.appendingPathComponent("domains.txt")
        let store = AdultWebsiteDatabase(cacheURL: file)
        let original = fixture((0..<2_000).map { "site\($0).example" })
        try await store.install(data: original)
        do {
            try await store.install(data: fixture((0..<1_000).map { "site\($0).example" }))
            XCTFail("Unexpected loss of half the list was accepted")
        } catch {}
        let current = await store.current()
        XCTAssertTrue(current?.contains("site1999.example") == true)
        XCTAssertEqual(try Data(contentsOf: file), original)
    }

    func testFailedUpdateKeepsLastValidListOnDiskAndInMemory() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = root.appendingPathComponent("domains.txt")
        let store = AdultWebsiteDatabase(cacheURL: cache)
        let data = fixture((0..<1_000).map { "site\($0).example" })
        try await store.install(data: data)
        do {
            try await store.install(data: Data("<html>network error</html>".utf8))
            XCTFail("Invalid update accepted")
        } catch {}
        let current = await store.current()
        XCTAssertTrue(current?.contains("site999.example") == true)
        XCTAssertEqual(try Data(contentsOf: cache), data)
        let reopened = AdultWebsiteDatabase(cacheURL: cache)
        let restored = await reopened.current()
        XCTAssertEqual(restored?.domains.count, 1_000)
    }
}
