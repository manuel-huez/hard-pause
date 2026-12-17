import ApplicationServices
import XCTest

final class ScreenTimeUIStringsTests: XCTestCase {
    private typealias Node = [String: Any]

    private func labels(_ node: Node) -> [String] {
        ScreenTimeAX.labels(node, read: { $0[$1] })
    }

    func testPasscodeFieldAndHeadingAcrossSettingsVersions() {
        let strings = ScreenTimeUIStrings(values: [
            "Passcode": ["Passcode", "Code"], "Enter new Screen Time passcode": ["Enter new Screen Time passcode"],
            "RecoveryAppleIDAlertTitle": ["Recovery"],
        ])
        func field(_ node: Node, focusable: Bool = false) -> Bool {
            strings.passcodeField(
                role: node[kAXRoleAttribute] as? String ?? "", subrole: node[kAXSubroleAttribute] as? String ?? "",
                labels: labels(node), focusable: focusable || node[kAXFocusedAttribute] as? Bool == true)
        }
        XCTAssertTrue(field([kAXRoleAttribute: "AXSecureTextField"]))
        XCTAssertTrue(field([kAXRoleAttribute: kAXTextFieldRole, kAXSubroleAttribute: "AXPasscodeBox"]))
        XCTAssertTrue(field([kAXRoleAttribute: kAXTextFieldRole, kAXSubroleAttribute: kAXSecureTextFieldSubrole]))
        let box: Node = [
            kAXRoleAttribute: kAXUnknownRole, kAXDescriptionAttribute: "Passcode", kAXFocusedAttribute: true,
        ]
        XCTAssertTrue(field(box))
        let linked: Node = [kAXRoleAttribute: "NewRole", kAXTitleUIElementAttribute: [kAXHelpAttribute: "Code"]]
        XCTAssertTrue(field(linked, focusable: true))
        XCTAssertFalse(field(linked))
        XCTAssertFalse(field([kAXDescriptionAttribute: "Forgot Passcode?"], focusable: true))
        let title = "Enter new Screen Time passcode"
        for heading: Node in [
            [kAXRoleAttribute: kAXStaticTextRole, kAXValueAttribute: title],
            [kAXRoleAttribute: "AXHeading", kAXDescriptionAttribute: title],
            [kAXRoleAttribute: "NewRole", kAXTitleUIElementAttribute: [kAXTitleAttribute: title]],
        ] {
            let text = [heading, box].flatMap(labels)
            XCTAssertEqual(strings.passcodeStage(labels: text), .create)
            XCTAssertNil(strings.passcodeStage(labels: text, expected: .confirm))
            XCTAssertNil(strings.passcodeStage(labels: text + ["Recovery"], expected: .create))
        }
    }

    func testLockControlPrefersIdentifierThenLocalizedLabelAndRejectsTies() {
        let key = "Lock Screen Time Settings"
        let strings = ScreenTimeUIStrings(values: [key: ["Verrouiller"]])
        let checkbox: Node = [
            kAXRoleAttribute: kAXCheckBoxRole, kAXTitleAttribute: "Verrouiller", kAXValueAttribute: 1,
        ]
        let button: Node = [kAXRoleAttribute: kAXButtonRole, kAXDescriptionAttribute: "Verrouiller"]
        let changed: Node = [kAXRoleAttribute: "NewRole", kAXIdentifierAttribute: "add-screen-time-passcode"]
        func hits(_ nodes: [Node]) -> [Node] {
            strings.candidates(
                in: nodes, ids: ["add-screen-time-passcode"], keys: [key], roles: [kAXCheckBoxRole, kAXButtonRole],
                identifier: { $0[kAXIdentifierAttribute] as? String ?? "" },
                role: { $0[kAXRoleAttribute] as? String ?? "" }, labels: labels, actionable: { _ in true })
        }
        XCTAssertEqual(labels(checkbox), ["Verrouiller"])
        XCTAssertEqual(hits([checkbox]).count, 1)
        XCTAssertEqual(hits([button]).count, 1)
        XCTAssertEqual(hits([checkbox, button]).count, 2)
        XCTAssertEqual(hits([checkbox, button, changed]).first?[kAXRoleAttribute] as? String, "NewRole")
        let alternate: Node = [kAXRoleAttribute: "NewRole", kAXHelpAttribute: "Verrouiller"]
        XCTAssertEqual(hits([alternate]).count, 1)
        XCTAssertEqual(hits([alternate, button]).first?[kAXRoleAttribute] as? String, kAXButtonRole)
    }

    func testDiagnosticNeverReadsFieldValuesOrEmitsDigits() {
        let strings = ScreenTimeUIStrings(values: ["Passcode": ["Passcode"]])
        for role in ["AXSecureTextField", kAXUnknownRole, "NewRole"] {
            let node: Node = [
                kAXRoleAttribute: role, kAXValueAttribute: "private", kAXDescriptionAttribute: "Passcode",
                kAXIdentifierAttribute: "field-١٢٣٤", kAXHelpAttribute: "1234", kAXFocusedAttribute: true,
                kAXTitleUIElementAttribute: [kAXValueAttribute: "private"],
            ]
            let line = ScreenTimeAX.line(node, strings: strings) { element, key in
                XCTAssertNotEqual(key, kAXValueAttribute)
                return element[key]
            }
            XCTAssertTrue(line.contains(role))
            XCTAssertTrue(line.contains("focused=yes"))
            XCTAssertFalse(line.contains("private"))
            XCTAssertFalse(line.contains(where: \.isNumber))
        }
    }

    func testFailureReportsArePrivateAndKeepOnlyTheFiveNewest() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let reports = ScreenTimeDiagnostics(directory: directory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let start = Date()
        for index in 1...7 { try reports.save("step-\(index)") }
        let files = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        XCTAssertEqual(
            try files.map { try String(contentsOf: $0, encoding: .utf8) }.sorted(),
            ["step-3", "step-4", "step-5", "step-6", "step-7"])
        let latest = try XCTUnwrap(reports.latest(since: start))
        XCTAssertEqual(try String(contentsOf: latest, encoding: .utf8), "step-7")
        XCTAssertNil(reports.latest(since: .distantFuture))
        let attributes = try FileManager.default.attributesOfItem(atPath: latest.path)
        XCTAssertEqual(attributes[.posixPermissions] as? Int, 0o600)
    }

    func testInstalledPasscodeAndWebsiteLabelsAreLoaded() throws {
        let bundle = try XCTUnwrap(
            Bundle(path: "/System/Library/ExtensionKit/Extensions/ScreenTimePreferencesExtension.appex"))
        let url = try XCTUnwrap(bundle.url(forResource: "Localizable", withExtension: "loctable"))
        let translations = try XCTUnwrap(
            PropertyListSerialization.propertyList(
                from: Data(contentsOf: url), format: nil) as? [String: [String: Any]])
        let labels = translations.values.compactMap { $0["URLHeaderAndLabel"] as? String }
        XCTAssertFalse(labels.isEmpty)
        let strings = ScreenTimeUIStrings()
        if #available(macOS 27, *) {
            XCTAssertTrue(strings.matches("Passcode", keys: ["Passcode"]))
        }
        for label in labels {
            XCTAssertTrue(strings.matches(label, keys: ["URLHeaderAndLabel"]))
        }
        XCTAssertFalse(strings.matches("https://example.com", keys: ["URLHeaderAndLabel"]))
    }

    func testAppRatingsUseLocalizedMeaningAndRejectUnknownOrAmbiguousScales() {
        let strings = ScreenTimeUIStrings(values: [
            "DontAllowLabel": ["許可しない"], "16+": ["فوق ١٦"], "18+": ["18+"],
            "Unrated": ["Non classé"], "4+": ["Ambiguous"], "9+": ["Ambiguous"],
        ])

        XCTAssertEqual(strings.appAgeRating("許可しない"), .disallowed)
        XCTAssertEqual(strings.appAgeRating("فوق ١٦"), .sixteen)
        XCTAssertEqual(strings.appAgeRating("Non classé"), .unrated)
        XCTAssertNil(strings.appAgeRating("17+"))
        XCTAssertNil(strings.appAgeRating("Ambiguous"))
    }

    func testAmbiguousSystemTranslationNeedsTheExpectedStep() {
        // Apple uses the same Russian title for these two non-adjacent steps.
        let title = "Введите код‑пароль Экранного времени"
        let strings = ScreenTimeUIStrings(values: [
            "Enter Screen Time Passcode": [title],
            "Re-enter new Screen Time passcode": [title],
            "Enter new Screen Time passcode": ["Введите новый код"],
        ])

        XCTAssertNil(strings.passcodeStage(labels: [title]))
        XCTAssertEqual(strings.passcodeStage(labels: [title], expected: .authenticate), .authenticate)
        XCTAssertEqual(strings.passcodeStage(labels: [title], expected: .confirm), .confirm)
        XCTAssertNil(strings.passcodeStage(labels: [title], expected: .create))
        XCTAssertNil(strings.passcodeStage(labels: [title, "Введите новый код"], expected: .create))
    }

    func testPasscodeStepsUseLocalizedSystemMeaning() {
        let strings = ScreenTimeUIStrings(values: [
            "AuthenticateToUpdatePasscodeHelpText": ["Saisissez l’ancien code"],
            "UpdatePasscodeHelpText": ["Saisissez le nouveau code"],
            "VerifyUpdatePasscodeHelpText": ["Confirmez le nouveau code"],
            "RecoveryAppleIDAlertTitle": ["Récupération du code"],
            "RecoveryAppleIDAlertConfirmSkipMessage": ["Un compte Apple permet de réinitialiser le code."],
        ])

        XCTAssertEqual(strings.passcodeStage(labels: ["Saisissez l’ancien code", "Annuler"]), .authenticateChange)
        XCTAssertEqual(strings.passcodeStage(labels: ["Saisissez le nouveau code"]), .create)
        XCTAssertEqual(strings.passcodeStage(labels: ["Confirmez le nouveau code"]), .confirm)
        XCTAssertEqual(strings.passcodeStage(labels: ["Récupération du code"]), .recovery)
        XCTAssertEqual(
            strings.passcodeStage(labels: ["Confirmez-vous ?", "Un compte Apple permet de réinitialiser le code."]),
            .confirmRecoverySkip)
        XCTAssertNil(strings.passcodeStage(labels: ["Le code est incorrect", "Annuler"]))
        XCTAssertNil(strings.passcodeStage(labels: ["Saisissez le nouveau code", "Confirmez le nouveau code"]))
    }

    func testWebPoliciesDoNotDependOnMenuOrderOrLanguage() {
        let strings = ScreenTimeUIStrings(values: [
            "UnrestrictedAccessSpecifierName": ["Sans restriction", "制限なし"],
            "LimitAdultWebsitesSpecifierName": ["Limiter les sites pour adultes", "成人向けWebサイトを制限"],
            "AllowedWebsitesSpecifierName": ["Sites autorisés uniquement", "許可されたWebサイトのみ"],
        ])

        XCTAssertEqual(strings.webFilterLevel("Sites autorisés uniquement"), 2)
        XCTAssertEqual(strings.webFilterLevel("制限なし"), 0)
        XCTAssertEqual(strings.webFilterLevel("Limiter les sites pour adultes"), 1)
        XCTAssertNil(strings.webFilterLevel("Unknown policy"))
        XCTAssertFalse(strings.matches("", keys: ["Missing key"]))
    }

    func testLocalizedRowsUseOnlyTheLeadingLabelAndRejectConflictingSummaries() {
        let strings = ScreenTimeUIStrings(values: [
            "Filtering": ["Filtrage"], "Full Web Access": ["Accès libre"],
            "Limit Adult Websites": ["Limiter les sites pour adultes"], "18+": ["18+"],
        ])
        XCTAssertTrue(strings.rowMatches("Filtrage, Accès libre", keys: ["Filtering"]))
        XCTAssertFalse(strings.rowMatches("Autre, Filtrage", keys: ["Filtering"]))
        XCTAssertEqual(strings.rowValue(["Apps، 18+، Accès libre"], decode: strings.webFilterLevel), 0)
        XCTAssertEqual(strings.rowValue(["Âge、18+"], decode: strings.appAgeRating), .eighteen)
        XCTAssertNil(
            strings.rowValue(
                ["Filtrage, Accès libre", "Limiter les sites pour adultes"], decode: strings.webFilterLevel))
    }

    func testConflictingPolicyTranslationsFailSafely() {
        let strings = ScreenTimeUIStrings(values: [
            "Unrestricted": ["Same label"],
            "Approved Websites Only": ["Same label"],
        ])

        XCTAssertNil(strings.webFilterLevel("Same label"))
    }
}
