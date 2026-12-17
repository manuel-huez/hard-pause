import XCTest

final class ScreenTimeUIStringsTests: XCTestCase {
    func testInstalledURLFormLabelsAreLoadedForWebsiteSync() throws {
        let bundle = try XCTUnwrap(
            Bundle(path: "/System/Library/ExtensionKit/Extensions/ScreenTimePreferencesExtension.appex"))
        let url = try XCTUnwrap(bundle.url(forResource: "Localizable", withExtension: "loctable"))
        let translations = try XCTUnwrap(
            PropertyListSerialization.propertyList(
                from: Data(contentsOf: url), format: nil) as? [String: [String: Any]])
        let labels = translations.values.compactMap { $0["URLHeaderAndLabel"] as? String }
        XCTAssertFalse(labels.isEmpty)
        let strings = ScreenTimeUIStrings()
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
