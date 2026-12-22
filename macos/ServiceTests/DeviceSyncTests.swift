import XCTest

final class DeviceSyncTests: XCTestCase {
    /// The Mac state must survive the round trip through the shared sync code.
    func testSyncNamesOldActivationsAndKeepsTheRest() throws {
        var state = ProtectedState()
        let record = try state.create(serviceTestDraft())
        try state.activate(id: record.id, expectedRevision: 1, at: serviceTestReading(0))
        let deleted = try state.create(serviceTestDraft(name: "Deleted"))
        try state.delete(id: deleted.id, expectedRevision: 1)
        // State from before sync has no activation ID.
        var json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(state)) as? [String: Any])
        var blocks = try XCTUnwrap(json["blocks"] as? [[String: Any]])
        var activation = try XCTUnwrap(blocks[0]["activation"] as? [String: Any])
        activation["id"] = nil
        blocks[0]["activation"] = activation
        json["blocks"] = blocks
        let old = try JSONDecoder().decode(
            ProtectedState.self, from: JSONSerialization.data(withJSONObject: json))
        XCTAssertNil(old.blocks[0].activation?.id)

        let store = FakeProtectedStateStore(old)
        let clock = FakeServiceClock(serviceTestReading(1))
        let engine = try ProtectedServiceEngine(
            stateStore: store, enforcer: FakeProtectionEnforcer(), clock: clock)
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("devices.json")
        let sync = try XCTUnwrap(
            DeviceSync(
                engine: engine,
                appleLockdown: AppleLockdownEngine(
                    stateStore: FakeAppleLockdownStateStore(), credentialVault: FakeAppleLockdownVault()),
                coordinator: ProtectedServiceCoordinator(),
                fileURL: file))

        sync.synchronize()

        let saved = store.persisted
        XCTAssertNotNil(saved.blocks[0].activation?.id)
        XCTAssertEqual(saved.blocks[0].draft, old.blocks[0].draft)
        XCTAssertEqual(saved.blocks[0].activation?.activatedAt, old.blocks[0].activation?.activatedAt)
        XCTAssertEqual(saved.deletedBlocks, old.deletedBlocks)
        let mode = try FileManager.default.attributesOfItem(atPath: file.path)[.posixPermissions] as? Int
        XCTAssertEqual(mode, 0o600)

        let reply = sync.reply(to: Data(#"{"op":"syncStatus","request":{"looking":false}}"#.utf8))
        let status = try XCTUnwrap(JSONDecoder().decode(DeviceSyncReply.self, from: reply).sync)
        XCTAssertEqual(status.device.platform, "mac")
        XCTAssertTrue(status.peers.isEmpty)
    }
}
