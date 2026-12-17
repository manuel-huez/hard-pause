import Foundation
import XCTest

final class ProcessCommandRunnerTests: XCTestCase {
    func testDrainsLargeStandardOutputAndStandardErrorWithoutDeadlock() async throws {
        let runner = ProcessCommandRunner(
            timeout: 5,
            terminationGrace: 1,
            maximumCapturedBytes: 1_024 * 1_024
        )
        // Each stream exceeds pipe capacity. A sequential reader would deadlock.
        let result = try await runner.runInBackground(
            executable: "/bin/sh",
            arguments: ["-c", "printf '%300000s' out; printf '%300000s' err >&2"],
            standardInput: nil
        ).get()

        XCTAssertEqual(result.status, 0)
        XCTAssertEqual(result.standardOutput.utf8.count, 300_000)
        XCTAssertEqual(result.standardError.utf8.count, 300_000)
        XCTAssertTrue(result.standardOutput.hasSuffix("out"))
        XCTAssertTrue(result.standardError.hasSuffix("err"))
    }

    func testWritesBoundedStandardInputWhileDrainingOutput() async throws {
        let runner = ProcessCommandRunner(
            timeout: 5,
            terminationGrace: 1,
            maximumCapturedBytes: 512 * 1_024,
            maximumInputBytes: 512 * 1_024
        )
        let input = Data(repeating: 0x5A, count: 256 * 1_024)

        let result = try await runner.runInBackground(
            executable: "/bin/cat",
            arguments: [],
            standardInput: input
        ).get()

        XCTAssertEqual(result.status, 0)
        XCTAssertEqual(result.standardOutput.data(using: .utf8), input)
        XCTAssertEqual(result.standardError, "")
    }

    func testTerminatesStalledCommandAtTimeout() async {
        let runner = ProcessCommandRunner(
            timeout: 0.05,
            terminationGrace: 0.5,
            maximumCapturedBytes: 1_024
        )

        let result = await runner.runInBackground(
            executable: "/bin/sleep",
            arguments: ["5"],
            standardInput: nil
        )
        XCTAssertThrowsError(try result.get()) { error in
            XCTAssertEqual(error as? ServiceRuntimeError, .commandTimedOut("/bin/sleep"))
        }
    }

    func testRejectsCapturedOutputOverLimit() async {
        let runner = ProcessCommandRunner(
            timeout: 5,
            terminationGrace: 1,
            maximumCapturedBytes: 128
        )

        let result = await runner.runInBackground(
            executable: "/bin/sh",
            arguments: ["-c", "printf '%1024s' x >&2"],
            standardInput: nil
        )
        XCTAssertThrowsError(try result.get()) { error in
            XCTAssertEqual(error as? ServiceRuntimeError, .commandOutputTooLarge("/bin/sh"))
        }
    }
}

extension ProcessCommandRunner {
    // Match the service's utility work instead of blocking the interactive XCTest thread.
    fileprivate func runInBackground(executable: String, arguments: [String], standardInput: Data?) async -> Result<
        CommandResult, Error
    > {
        await Task.detached(priority: .utility) {
            try run(executable: executable, arguments: arguments, standardInput: standardInput)
        }.result
    }
}
