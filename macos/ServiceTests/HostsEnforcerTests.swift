import Foundation
import XCTest

final class HostsEnforcerTests: XCTestCase {
    func testApplyAndCleanupPreserveEveryUnmanagedByteIncludingBlankLines() throws {
        let original = "127.0.0.1 localhost\r\n# local note\r\n\r\n\r\n"
        let file = FakeManagedTextFile(original)
        let enforcer = HostsEnforcer(file: file)

        try enforcer.apply(domains: ["b.example", "a.example"])

        XCTAssertTrue(file.contents.hasPrefix(original))
        XCTAssertTrue(file.contents.contains("0.0.0.0\ta.example\r\n::\ta.example\r\n"))
        XCTAssertTrue(file.contents.contains("0.0.0.0\tb.example\r\n::\tb.example\r\n"))
        try enforcer.apply(domains: [])
        XCTAssertEqual(file.contents, original)
    }

    func testConflictingEntryIsDisabledWhileBlockedAndRestoredAfter() throws {
        let original = "127.0.0.1 localhost\n203.0.113.8 unrelated.example Selected.Example. # keep\n"
        let file = FakeManagedTextFile(original)
        let enforcer = HostsEnforcer(file: file)

        try enforcer.apply(domains: ["selected.example"])

        XCTAssertTrue(
            file.contents.hasPrefix(
                "127.0.0.1 localhost\n\(HostsEnforcer.disabledPrefix)203.0.113.8 unrelated.example Selected.Example. # keep\n"
                    + "\(HostsEnforcer.beginMarker)\n0.0.0.0\tselected.example\n"))
        try enforcer.apply(domains: [])
        XCTAssertEqual(file.contents, original)
    }

    func testCommentedAliasDoesNotConflictAndExistingSinkEntryIsPreserved() throws {
        let original = "0.0.0.0 selected.example # real.example\n203.0.113.8 other.example # selected.example\n"
        let file = FakeManagedTextFile(original)
        let enforcer = HostsEnforcer(file: file)

        try enforcer.apply(domains: ["selected.example"])

        XCTAssertTrue(file.contents.hasPrefix(original))
    }

    func testEditedOrBrokenSectionIsRebuilt() throws {
        let file = FakeManagedTextFile("127.0.0.1 localhost\n")
        let enforcer = HostsEnforcer(file: file)
        try enforcer.apply(domains: ["selected.example"])
        let enforced = file.contents

        for edit in [
            "127.0.0.1 localhost\n",
            enforced.replacingOccurrences(of: "0.0.0.0\tselected.example\n", with: ""),
            enforced.replacingOccurrences(of: HostsEnforcer.endMarker + "\n", with: ""),
            enforced.replacingOccurrences(of: HostsEnforcer.beginMarker + "\n", with: ""),
            enforced + HostsEnforcer.beginMarker + "\n",
        ] {
            file.contents = edit
            try enforcer.apply(domains: ["selected.example"])
            XCTAssertEqual(file.contents, enforced)
        }
    }

    func testLiteralAddressIsRejectedByHostsLayer() {
        let file = FakeManagedTextFile("127.0.0.1 localhost\n")
        let enforcer = HostsEnforcer(file: file)

        XCTAssertThrowsError(try enforcer.apply(domains: ["203.0.113.8"]))
        XCTAssertTrue(file.writes.isEmpty)
    }
}
