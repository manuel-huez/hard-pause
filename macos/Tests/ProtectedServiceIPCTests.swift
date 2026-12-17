import Foundation
import XCTest

final class ProtectedServiceIPCTests: XCTestCase {
    func testReplyRoundTripPreservesSnapshot() throws {
        let snapshot = ProtectedState().snapshot(
            at: Date(timeIntervalSince1970: 100),
            protection: .unavailable
        )
        let encoded = try ProtectedServiceCodec.encode(ProtectedServiceReply.success(snapshot))
        let decoded = try ProtectedServiceCodec.decode(ProtectedServiceReply.self, from: encoded)

        XCTAssertEqual(decoded, .success(snapshot))
    }

    func testDecoderRejectsPayloadOverLimitBeforeParsing() {
        let data = Data(count: ProtectedServiceContract.maximumPayloadBytes + 1) as NSData

        XCTAssertThrowsError(try ProtectedServiceCodec.decode(ProtectedServiceReply.self, from: data)) {
            error in
            XCTAssertEqual(error as? ProtectedServiceCodecError, .payloadTooLarge)
        }
    }

    func testEnrollmentRequiresUniquePinnedClientRequirements() {
        let invalid = ProtectedServiceEnrollment(
            enrolledUID: 501,
            approvedClientRequirements: ["identifier \"org.hardpause.app\"", "identifier \"org.hardpause.app\""]
        )

        XCTAssertThrowsError(try invalid.validate())
    }

    func testEnrollmentRejectsRootAsInteractiveUser() {
        let invalid = ProtectedServiceEnrollment(
            enrolledUID: 0,
            approvedClientRequirements: ["identifier \"org.hardpause.app\""]
        )

        XCTAssertThrowsError(try invalid.validate())
    }

    func testProtectionStatusIsBoundedForServiceReplies() {
        let issues = (0..<30).map { index in
            ProtectionIssue(
                code: String(repeating: "c", count: 100),
                message: String(repeating: "m", count: 500),
                blockIDs: (0..<20).map { _ in UUID() }
            )
        }

        let status = ProtectionStatus(
            serviceVersion: String(repeating: "v", count: 100),
            isEnforcing: false,
            lastAppliedAt: nil,
            issues: issues
        )

        XCTAssertEqual(status.serviceVersion.count, 64)
        XCTAssertEqual(status.issues.count, 16)
        XCTAssertEqual(status.issues.first?.message.count, 256)
        XCTAssertEqual(status.issues.first?.blockIDs.count, 8)
    }

    func testProtectionStatusBoundsCombiningTextByUTF8Bytes() {
        let combiningMessage = String(repeating: "e\u{301}", count: 500)
        let status = ProtectionStatus(
            serviceVersion: combiningMessage,
            isEnforcing: false,
            lastAppliedAt: nil,
            issues: [ProtectionIssue(code: combiningMessage, message: combiningMessage, blockIDs: [])]
        )

        XCTAssertLessThanOrEqual(status.serviceVersion.utf8.count, 64)
        XCTAssertLessThanOrEqual(status.issues[0].code.utf8.count, 64)
        XCTAssertLessThanOrEqual(status.issues[0].message.utf8.count, 256)
    }

    func testAppleLockdownSnapshotContainsNoCredentialField() throws {
        let snapshot = AppleLockdownSnapshot(
            phase: .pendingSetup,
            fullUnlockDelay: 3_600,
            remainingDelay: nil,
            enablesAdultFilter: true,
            filterWasAlreadyEnabled: false,
            shareAcrossDevicesVerified: nil,
            mirroredDomains: [],
            mirroredAllowedDomains: [],
            operationID: UUID()
        )

        let encoded = try ProtectedServiceCodec.encode(snapshot) as Data
        let text = String(decoding: encoded, as: UTF8.self)

        XCTAssertFalse(text.contains("passcode"))
        XCTAssertFalse(text.contains("credential"))
    }

    func testAppleLockdownCredentialDescriptionRedactsPasscode() {
        let snapshot = AppleLockdownSnapshot(
            phase: .pendingSetup,
            fullUnlockDelay: 3_600,
            remainingDelay: nil,
            enablesAdultFilter: false,
            filterWasAlreadyEnabled: false,
            shareAcrossDevicesVerified: false,
            mirroredDomains: [],
            mirroredAllowedDomains: [],
            operationID: UUID()
        )
        let operation = AppleLockdownCredentialOperation(
            operationID: snapshot.operationID!,
            passcode: "4820",
            snapshot: snapshot
        )

        XCTAssertFalse(String(describing: operation).contains("4820"))
        XCTAssertTrue(String(describing: operation).contains("<redacted>"))
    }

    func testSafeUpdateVersionsRequireAnUpdateGate() {
        XCTAssertTrue(ProtectedServiceContract.supportsSafeUpdate(from: "4"))
        XCTAssertTrue(ProtectedServiceContract.supportsSafeUpdate(from: "5"))
        XCTAssertTrue(ProtectedServiceContract.supportsSafeUpdate(from: "6"))
        XCTAssertTrue(ProtectedServiceContract.supportsSafeUpdate(from: "9"))
        XCTAssertTrue(ProtectedServiceContract.supportsSafeUpdate(from: "12"))
        XCTAssertTrue(ProtectedServiceContract.supportsSafeUpdate(from: "13"))
        XCTAssertTrue(ProtectedServiceContract.supportsSafeUpdate(from: "14"))
        XCTAssertTrue(ProtectedServiceContract.supportsSafeUpdate(from: "15"))
        XCTAssertTrue(
            ProtectedServiceContract.supportsSafeUpdate(
                from: ProtectedServiceContract.serviceVersion
            )
        )
        XCTAssertFalse(ProtectedServiceContract.supportsSafeUpdate(from: "3"))
        XCTAssertFalse(ProtectedServiceContract.supportsSafeUpdate(from: "2"))
        XCTAssertFalse(ProtectedServiceContract.supportsSafeUpdate(from: ""))
    }

    func testOlderAppleLockdownSnapshotDecodesWithoutConfirmedWebsiteTargets() throws {
        let data = Data(
            #"{"phase":"active","fullUnlockDelay":60,"remainingDelay":null,"enablesAdultFilter":true,"filterWasAlreadyEnabled":false,"shareAcrossDevicesVerified":true,"mirroredDomains":[],"mirroredAllowedDomains":[],"operationID":null}"#
                .utf8)

        let snapshot = try JSONDecoder().decode(AppleLockdownSnapshot.self, from: data)

        XCTAssertNil(snapshot.confirmedWebsiteTargets)
    }
}

// Freeze the required 0.2.26 fields independently of the current Codable types.
private enum App026 {
    struct Application: Decodable {
        let bundleIdentifier, displayName: String
        let designatedRequirement: String?
    }
    struct Rules: Decodable {
        let blockedDomains, blockedAdultDomains: [String]
        let blockedApplications: [Application]
        let allowedDomains, blockedURLPatterns: [String]?
        let blocksAdultWebsites: Bool?
        let adultRulesVersion: Int?
    }
    struct Draft: Decodable {
        let name: String
        let rules: Rules
        let breakDelay, fullUnlockDelay, breakDuration: TimeInterval
        let protectionMode: String?
    }
    struct Block: Decodable {
        let id: UUID
        let revision: Int
        let draft: Draft
        let phase: ProtectedBlockPhase
    }
    struct Restrictions: Decodable {
        let blockedDomains: [String]
        let blockedApplications: [Application]
        let contributingBlockIDs: [UUID]
        let blockedURLPatterns: [String]?
    }
    struct Snapshot: Decodable {
        let generatedAt: Date
        let blocks: [Block]
        let effectiveRestrictions: Restrictions
        let protection: ProtectionStatus
    }
    struct ListReply: Decodable { let snapshot: Snapshot }
    struct Status: Decodable {
        let installedAppBuild: UInt64
        let serviceVersion: String
    }
    struct UpdateReply: Decodable { let status: Status }
}

extension ProtectedServiceIPCTests {
    private func fixture(_ version: String) throws -> (list: NSData, update: NSData) {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "Service-\(version)", withExtension: "json"))
        let replies = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        func reply(_ name: String) throws -> NSData {
            try JSONSerialization.data(withJSONObject: XCTUnwrap(replies[name]), options: .sortedKeys) as NSData
        }
        return try (reply("list"), reply("updateInstallationStatus"))
    }

    func testCurrentRepliesStillOpenInApp026() throws {
        let current = try fixture("current")
        let reply = try ProtectedServiceCodec.decode(ProtectedServiceReply.self, from: current.list)
        let protection = try XCTUnwrap(reply.snapshot?.protection)
        XCTAssertEqual(protection.serviceVersion, ProtectedServiceContract.serviceVersion)
        let list = try ProtectedServiceCodec.encode(reply)
        let status = ProtectedServiceUpdateInstallationStatus(installedAppBuild: 56, protection: protection)
        let update = try ProtectedServiceCodec.encode(
            ProtectedServiceUpdateInstallationReply(status: status, error: nil))
        XCTAssertEqual(list, current.list)
        XCTAssertEqual(update, current.update)
        let old = try ProtectedServiceCodec.decode(App026.ListReply.self, from: list).snapshot
        XCTAssertEqual(old.blocks.first?.draft.rules.blockedApplications.count, 0)
        XCTAssertTrue(old.effectiveRestrictions.blockedApplications.isEmpty)
        XCTAssertEqual(
            try ProtectedServiceCodec.decode(App026.UpdateReply.self, from: update).status.installedAppBuild, 56)
    }

    func testEarlierRepliesDecodeWithoutGrantingRestart() throws {
        for version in ["0.2.26", "0.2.27"] {
            let previous = try fixture(version)
            let list = try ProtectedServiceCodec.decode(ProtectedServiceReply.self, from: previous.list)
            XCTAssertEqual(list.snapshot?.blocks.first?.draft.rules.blockedDomains, ["example.com"])
            let reply = try ProtectedServiceCodec.decode(
                ProtectedServiceUpdateInstallationReply.self, from: previous.update)
            let status = try XCTUnwrap(reply.status)
            XCTAssertFalse(status.readyForRestart(build: status.installedAppBuild))
        }
    }

    func testMissingProtectionEvidenceFailsClosed() throws {
        let incomplete = Data(#"{"blockedAdultDomains":[],"blockedDomains":[],"future":true}"#.utf8)
        XCTAssertThrowsError(try ProtectedServiceCodec.decode(ProtectedRules.self, from: incomplete as NSData))
        for enforcing in [false, true] {
            let protection = ProtectionStatus(
                serviceVersion: "18", isEnforcing: enforcing, lastAppliedAt: nil,
                issues: enforcing ? [ProtectionIssue(code: "error", message: "Failed", blockIDs: [])] : [],
                releaseBuild: "56")
            let status = ProtectedServiceUpdateInstallationStatus(installedAppBuild: 56, protection: protection)
            XCTAssertFalse(status.readyForRestart(build: 56))
        }
    }
}
