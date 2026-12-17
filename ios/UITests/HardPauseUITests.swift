import XCTest

@MainActor
final class HardPauseUITests: XCTestCase {
    private var app: XCUIApplication!

    func testNavigationAndPlanCommitmentFlow() throws {
        continueAfterFailure = false
        app = XCUIApplication()
        app.launch()
        XCTAssertTrue(element("home.screen").waitForExistence(timeout: 10))

        app.tabBars.buttons["Plans"].tap()
        XCTAssertTrue(element("plans.screen").waitForExistence(timeout: 5))

        app.buttons["plans.new"].tap()
        XCTAssertTrue(element("editor.screen").waitForExistence(timeout: 5))

        app.buttons["editor.intention.custom"].tap()
        app.buttons["editor.continue"].tap()

        let planName = app.textFields["editor.name"]
        XCTAssertTrue(planName.waitForExistence(timeout: 5))
        planName.tap()
        planName.typeText("UI smoke plan")

        app.buttons["editor.continue"].tap()

        let pauseMode = app.buttons["editor.mode.softLock"]
        let hardPauseMode = app.buttons["editor.mode.lockdown"]
        scrollUntilVisible(pauseMode)
        XCTAssertTrue(hardPauseMode.isHittable)
        XCTAssertTrue(element("editor.breakWait").exists)
        XCTAssertTrue(element("editor.breakLength").exists)
        XCTAssertTrue(element("editor.fixedDuration").exists)
        XCTAssertTrue(element("editor.fullUnlockWait").exists)

        hardPauseMode.tap()
        XCTAssertFalse(element("editor.breakWait").exists)
        XCTAssertFalse(element("editor.breakLength").exists)
        XCTAssertFalse(element("editor.fixedDuration").exists)
        XCTAssertTrue(element("editor.fullUnlockWait").exists)
        XCTAssertTrue(app.staticTexts["editor.waitingPeriods"].exists)

        let deviceProtection = app.staticTexts["editor.deviceProtection"]
        XCTAssertTrue(deviceProtection.waitForExistence(timeout: 5))
        scrollUntilVisible(deviceProtection)
        XCTAssertFalse(app.switches["editor.preventAppRemoval"].exists)
        XCTAssertFalse(app.switches["editor.requireAutomaticTime"].exists)
        XCTAssertTrue(element("editor.permissionProtectionStatus").exists)
        XCTAssertTrue(staticText("Not verified by this iPhone app").exists)

        scrollBackUntilVisible(pauseMode)
        pauseMode.tap()
        scrollUntilVisible(deviceProtection)
        XCTAssertTrue(app.switches["editor.preventAppRemoval"].exists)
        XCTAssertTrue(app.switches["editor.requireAutomaticTime"].exists)
        XCTAssertTrue(app.staticTexts["These choices become fixed when the plan starts."].exists)

        app.buttons["editor.cancel"].tap()
        XCTAssertTrue(element("plans.screen").waitForExistence(timeout: 5))

        app.tabBars.buttons["Settings"].tap()
        XCTAssertTrue(element("settings.screen").waitForExistence(timeout: 5))
        let passcode = app.staticTexts["settings.optionalPasscode"]
        XCTAssertTrue(passcode.waitForExistence(timeout: 5))
        let passcodeDescription = staticText(
            "On iOS 26.4 or later, iOS can require the passcode before Family Controls access is changed. Anyone who knows the passcode can still revoke access."
        )
        XCTAssertTrue(passcodeDescription.waitForExistence(timeout: 5))
        scrollUntilVisible(passcodeDescription)
        XCTAssertTrue(
            staticText(
                "It adds the most friction when a trusted person keeps the code. Hard Pause cannot set, read, or verify it."
            ).exists
        )

        app.tabBars.buttons["Home"].tap()
        XCTAssertTrue(element("home.screen").waitForExistence(timeout: 5))
    }

    private func element(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any)[identifier]
    }

    private func staticText(_ label: String) -> XCUIElement {
        app.staticTexts.matching(NSPredicate(format: "label == %@", label)).firstMatch
    }

    private func scrollUntilVisible(_ element: XCUIElement, maximumSwipes: Int = 6) {
        var remaining = maximumSwipes
        while !element.isHittable && remaining > 0 {
            app.swipeUp()
            remaining -= 1
        }
        XCTAssertTrue(element.isHittable, "Expected \(element.identifier) to become visible")
    }

    private func scrollBackUntilVisible(_ element: XCUIElement, maximumSwipes: Int = 6) {
        var remaining = maximumSwipes
        while !element.isHittable && remaining > 0 {
            app.swipeDown()
            remaining -= 1
        }
        XCTAssertTrue(element.isHittable, "Expected \(element.identifier) to become visible")
    }
}
