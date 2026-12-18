import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

extension ScreenTimeUIStrings {
    func appAgeRating(_ label: String) -> AppleAppAgeRating? {
        let ratings = Self.appRatingKeys.filter { matches(label, keys: $0.value) }.map(\.key)
        return ratings.count == 1 ? ratings.first : nil
    }

    private static let appRatingKeys: [AppleAppAgeRating: [String]] = [
        .disallowed: ["DontAllowLabel", "DontAllow", "APPS_DISALLOW_ALL"],
        .four: ["4+"], .nine: ["9+"], .thirteen: ["13+"], .sixteen: ["16+"], .eighteen: ["18+"],
        .unrated: ["Unrated", "AllowAll", "APPS_ALLOW_ALL"],
    ]
}

@MainActor
final class AppleScreenTimeAutomation: AppleScreenTimeAutomating {
    private let worker = ScreenTimeAccessibilityWorker()

    func inspectCode() async throws -> Bool {
        try await run {
            try await worker.inspectCode()
        }
    }

    func enableSharing(passcode: String?) async throws {
        try await run {
            try await worker.enableSharing(passcode: passcode)
        }
    }

    func inspect(checkAdultFilter: Bool, checkAdultApps: Bool, passcode: String?) async throws
        -> AppleScreenTimeInspection
    {
        try await run {
            try await worker.inspect(
                checkAdultFilter: checkAdultFilter, checkAdultApps: checkAdultApps, passcode: passcode)
        }
    }

    func install(
        passcode: String, replacing existingPasscode: String?, enableAdultFilter: Bool,
        appAgeRestriction: AppleAppAgeRestriction?, repairing: Bool
    ) async throws {
        do {
            let prepared = try await run(step: "prepareInstallation") {
                try await worker.prepareInstallation(
                    passcode: passcode, replacing: existingPasscode, enableAdultFilter: enableAdultFilter,
                    appAgeRestriction: appAgeRestriction, repairing: repairing)
            }
            guard prepared else { return }
        } catch let error as AppleScreenTimeAutomationError {
            throw AppleScreenTimeAutomationError.installationNotStarted(error.localizedDescription)
        }
        do {
            try await worker.installCode(passcode)
        } catch {
            await worker.recordFailure(error, step: "installCode")
            throw error
        }
    }

    func verify(
        passcode: String, requiresAdultFilter: Bool, appAgeRestriction: AppleAppAgeRestriction?, requiresSharing: Bool
    ) async throws -> AppleScreenTimeInspection {
        try await run {
            try await worker.verify(
                passcode: passcode, requiresAdultFilter: requiresAdultFilter, appAgeRestriction: appAgeRestriction,
                requiresSharing: requiresSharing)
        }
    }

    func release(passcode: String, restoreUnrestricted: Bool, appAgeRestriction: AppleAppAgeRestriction?) async throws {
        try await run {
            try await worker.release(
                passcode: passcode, restoreUnrestricted: restoreUnrestricted, appAgeRestriction: appAgeRestriction)
        }
    }

    func restoreAppAge(passcode: String, restriction: AppleAppAgeRestriction) async throws -> AppleAppAgeRating {
        try await run {
            try await worker.restoreAppAge(passcode: passcode, restriction: restriction)
        }
    }

    func inspectWebsites(passcode: String) async throws -> AppleScreenTimeWebsites {
        try await run {
            try await worker.inspectWebsites(passcode: passcode)
        }
    }

    func updateWebsites(
        passcode: String, addRestricted: [String], removeRestricted: [String],
        addAllowed: [String], removeAllowed: [String]
    ) async throws -> AppleScreenTimeWebsites {
        try await run {
            try await worker.updateWebsites(
                passcode: passcode, addRestricted: addRestricted, removeRestricted: removeRestricted,
                addAllowed: addAllowed, removeAllowed: removeAllowed)
        }
    }

    private func run<T>(step: String = #function, _ operation: () async throws -> T) async throws -> T {
        do {
            guard AXIsProcessTrusted() else { throw AppleScreenTimeAutomationError.accessibilityRequired }
            guard NSWorkspace.shared.open(ScreenTimeAX.settingsURL)
            else { throw AppleScreenTimeAutomationError.unsupportedScreen }
            try await worker.waitForScreenTime()
            return try await operation()
        } catch {
            await worker.recordFailure(error, step: step)
            throw error
        }
    }
}

/// AX calls can wait on another process; keep them off the app's main thread.
private actor ScreenTimeAccessibilityWorker {
    private var strings: ScreenTimeUIStrings { .installed }
    private var readDeadline: ContinuousClock.Instant?

    private var recordedFailure = false

    func recordFailure(_ error: Error, step: String) {
        guard !recordedFailure, let error = error as? AppleScreenTimeAutomationError else { return }
        switch error {
        case .unsupportedScreen, .unsupportedPasscodeFlow, .missingControl: break
        default: return
        }
        let window = ScreenTimeAX.application.flatMap {
            element($0, kAXFocusedWindowAttribute) ?? element($0, kAXMainWindowAttribute)
        }
        let map = window.map { ScreenTimeAX.snapshot($0, strings: strings) } ?? "No System Settings window"
        recordedFailure = (try? ScreenTimeDiagnostics().save("Step: \(step)\n\(map)\n")) != nil
    }

    func waitForScreenTime() async throws {
        let deadline = ContinuousClock.now + .seconds(8)
        readDeadline = deadline
        defer { readDeadline = nil }
        var backSteps = 0
        var timeoutError = AppleScreenTimeAutomationError.missingControl(
            "Passcode & Management or Lock Screen Time Settings")
        while ContinuousClock.now < deadline {
            try Task.checkCancellation()
            do {
                _ = try homeControls()
                return
            } catch AppleScreenTimeAutomationError.personalSettingsRequired {
                throw AppleScreenTimeAutomationError.personalSettingsRequired
            } catch AppleScreenTimeAutomationError.settingsNotResponding {
                // A pane switch can temporarily make AX reads fail with cannotComplete.
                timeoutError = .settingsNotResponding
            } catch {
                // The pane URL can retain this subpage from a previous attempt.
                do {
                    // Nested subpages can need more than one step back.
                    if backSteps < 3, try onSettingsSubpage(), try credentialPrompt() == nil {
                        backSteps += 1
                        try await goBack()
                    }
                } catch AppleScreenTimeAutomationError.settingsNotResponding {
                    timeoutError = .settingsNotResponding
                }
            }
            try await Task.sleep(for: .milliseconds(100))
        }
        throw timeoutError
    }
    private var application: AXUIElement {
        get throws {
            guard let app = ScreenTimeAX.application else { throw AppleScreenTimeAutomationError.unsupportedScreen }
            return app
        }
    }

    func inspectCode() async throws -> Bool {
        let page = try await managementControls()
        let locked = try passcodeState(in: page.controls).locked
        if page.navigated { try await goBack() }
        return locked
    }

    func enableSharing(passcode: String?) async throws {
        let page = try await managementControls()
        let toggle = try sharingSwitch(in: page.controls)
        if try !boolValue(toggle) {
            try press(toggle)
            try await settle()
            if let passcode { try await authorizeWebsiteChange(passcode: passcode) }
            // Sharing can replace local settings. The user must confirm that warning.
            if let prompt = try credentialPrompt() {
                if let cancel = element(prompt, kAXCancelButtonAttribute) { try press(cancel) }
                throw AppleScreenTimeAutomationError.sharingRequired
            }
        }
        guard try boolValue(sharingSwitch(in: personalControls())) else {
            throw AppleScreenTimeAutomationError.sharingRequired
        }
        if page.navigated { try await goBack() }
    }

    func inspect(checkAdultFilter: Bool, checkAdultApps: Bool, passcode: String?) async throws
        -> AppleScreenTimeInspection
    {
        let page = try await managementControls()
        let hasPasscode = try passcodeState(in: page.controls).locked
        if hasPasscode && passcode == nil { throw AppleScreenTimeAutomationError.existingPasscodeRequired }
        let shared = try boolValue(sharingSwitch(in: page.controls))
        if page.navigated { try await goBack() }
        var adultFilterEnabled = false
        if checkAdultFilter {
            guard try await openRestrictions(.web, passcode: passcode) else {
                try await goBack()
                throw AppleScreenTimeAutomationError.contentRestrictionsRequired
            }
            let level = try webFilterLevel()
            try await closeRestrictionSettings(.web)
            guard level != 2 else { throw AppleScreenTimeAutomationError.unsupportedWebsitePolicy }
            adultFilterEnabled = level == 1
        }
        var rating: AppleAppAgeRating?
        if checkAdultApps {
            try await openAppSettings(passcode: passcode)
            rating = try appAgeRating()
            try await closeRestrictionSettings(.age)
        }
        return AppleScreenTimeInspection(
            hasPasscode: hasPasscode, adultFilterEnabled: adultFilterEnabled,
            appAgeRating: rating, shareAcrossDevicesEnabled: shared)
    }

    func prepareInstallation(
        passcode: String, replacing old: String?, enableAdultFilter: Bool, appAgeRestriction: AppleAppAgeRestriction?,
        repairing: Bool
    ) async throws -> Bool {
        guard ScreenTimeCode.validCode(passcode) else {
            throw AppleScreenTimeAutomationError.unsupportedScreen
        }
        if let restriction = appAgeRestriction {
            try await openAppSettings(passcode: old)
            let current = try appAgeRating()
            let target =
                repairing
                ? (current.rawValue > restriction.applied.rawValue ? restriction.applied : nil)
                : restriction.restorationTarget(current: current)
            if let target {
                try await selectRestriction(.age, value: target, passcode: old, decode: strings.appAgeRating)
            }
            try await closeRestrictionSettings(.age)
        }
        if enableAdultFilter {
            guard try await openRestrictions(.web, passcode: old) else {
                try await goBack()
                throw AppleScreenTimeAutomationError.contentRestrictionsRequired
            }
            let level = try webFilterLevel()
            guard level != 2 else { throw AppleScreenTimeAutomationError.unsupportedWebsitePolicy }
            if level == 0 { try await selectRestriction(.web, value: 1, passcode: old, decode: strings.webFilterLevel) }
            try await closeRestrictionSettings(.web)
        }
        let page = try await managementControls()
        let lock = try passcodeState(in: page.controls)
        if lock.locked {
            guard let old, ScreenTimeCode.validCode(old) else {
                throw AppleScreenTimeAutomationError.existingPasscodeRequired
            }
            // Repair may only need to restore restrictions. Verify the existing code separately.
            if repairing && old == passcode {
                if page.navigated { try await goBack() }
                return false
            }
            try await openChangePasscode(in: page.controls)
            try await enterCode(old, from: .authenticateChange, expecting: .prompt(.create))
        } else if let add = lock.action {
            try press(add)
            try await settle()
        }
        _ = try codePrompt(expecting: .create)
        return true
    }

    func installCode(_ passcode: String) async throws {
        try await enterCode(passcode, from: .create, expecting: .prompt(.confirm))
        try await enterCode(passcode, from: .confirm, expecting: .closed)
        guard try credentialPrompt() == nil else { throw AppleScreenTimeAutomationError.verificationRequired }
        // Code acceptance must be proved by a separate native authentication, not a toggle alone.
    }

    func verify(
        passcode: String, requiresAdultFilter: Bool, appAgeRestriction: AppleAppAgeRestriction?, requiresSharing: Bool
    ) async throws -> AppleScreenTimeInspection {
        if let restriction = appAgeRestriction {
            _ = try await restoreAppAge(passcode: passcode, restriction: restriction)
        }
        let inspection = try await inspect(
            checkAdultFilter: requiresAdultFilter, checkAdultApps: appAgeRestriction != nil, passcode: passcode)
        guard inspection.hasPasscode else { throw AppleScreenTimeAutomationError.protectionMissing }
        guard !requiresAdultFilter || inspection.adultFilterEnabled else {
            throw AppleScreenTimeAutomationError.webFilterNotVerified
        }
        if let restriction = appAgeRestriction {
            guard let current = inspection.appAgeRating, restriction.restorationTarget(current: current) == nil else {
                throw AppleScreenTimeAutomationError.appRestrictionNotVerified
            }
        }
        guard !requiresSharing || inspection.shareAcrossDevicesEnabled == true else {
            throw AppleScreenTimeAutomationError.sharingRequired
        }
        let page = try await managementControls()
        try await openChangePasscode(in: page.controls)
        do {
            try await enterCode(passcode, from: .authenticateChange, expecting: .prompt(.create))
        } catch AppleScreenTimeAutomationError.verificationRequired {
            if (try? codePrompt(expecting: .authenticateChange)) != nil {
                try cancelCodePrompt()
                try await settle()
            }
            throw AppleScreenTimeAutomationError.verificationRequired
        }
        // Authentication succeeded. Never enter another code during verification.
        try cancelCodePrompt()
        guard try await waitFor({ try self.credentialPrompt() == nil ? true : nil }) != nil else {
            throw AppleScreenTimeAutomationError.verificationRequired
        }
        guard try passcodeState(in: personalControls()).locked else {
            throw AppleScreenTimeAutomationError.verificationRequired
        }
        if page.navigated { try await goBack() }
        return inspection
    }

    func restoreAppAge(passcode: String, restriction: AppleAppAgeRestriction) async throws -> AppleAppAgeRating {
        do {
            try await openAppSettings(passcode: passcode)
            if let target = restriction.restorationTarget(current: try appAgeRating()) {
                try await selectRestriction(.age, value: target, passcode: passcode, decode: strings.appAgeRating)
            }
            let verified = try appAgeRating()
            guard restriction.restorationTarget(current: verified) == nil else {
                throw AppleScreenTimeAutomationError.appRestrictionNotVerified
            }
            try await closeRestrictionSettings(.age)
            return verified
        } catch {
            recordFailure(error, step: "restoreAppAge")
            if (try? codePrompt(expecting: .authenticate)) != nil {
                try? cancelCodePrompt()
                try? await settle()
            }
            if let sheet = try? credentialPrompt(), (try? restrictionControl(.age, in: sheet)) != nil {
                try? await closeRestrictionSettings(.age)
            }
            throw error
        }
    }

    func release(passcode: String, restoreUnrestricted: Bool, appAgeRestriction: AppleAppAgeRestriction?) async throws {
        // Caller obtains this credential only after the protected service authorizes full release.
        if let restriction = appAgeRestriction {
            _ = try await restoreAppAge(passcode: passcode, restriction: restriction)
        }
        if restoreUnrestricted {
            let hasContentRestrictions = try await openRestrictions(.web, passcode: passcode)
            if hasContentRestrictions {
                let current = try webFilterLevel()
                if current == 1 {
                    try await selectRestriction(.web, value: 0, passcode: passcode, decode: strings.webFilterLevel)
                } else if current != 0 {
                    // Never weaken a stricter allow-only policy added after setup.
                    throw AppleScreenTimeAutomationError.verificationRequired
                }
                try await closeRestrictionSettings(.web)
            } else {
                try await goBack()
            }
        }
        let page = try await managementControls()
        let lock = try passcodeState(in: page.controls)
        if lock.locked {
            if let turnOff = lock.action {
                try press(turnOff)
                try await settle()
            } else {
                try await openPasscodeAction(
                    in: page.controls, ids: ["turn-off-screen-time-passcode"], keys: ["Turn Off Screen Time Passcode"])
            }
            try await enterCode(passcode, from: .authenticate, expecting: .closed)
        }
        guard try !passcodeState(in: personalControls()).locked else {
            throw AppleScreenTimeAutomationError.verificationRequired
        }
    }

    func inspectWebsites(passcode: String) async throws -> AppleScreenTimeWebsites {
        try await openWebsiteList(passcode: passcode)
        let restricted = try await websiteList(.restricted).rows
        let allowed = try await websiteList(.allowed).rows
        let websites = AppleScreenTimeWebsites(
            restricted: Set(restricted.compactMap(\.domain)), allowed: Set(allowed.compactMap(\.domain)),
            restrictedEntries: restricted.map(\.raw), allowedEntries: allowed.map(\.raw))
        try await closeWebsiteList()
        return websites
    }

    func updateWebsites(
        passcode: String, addRestricted: [String], removeRestricted: [String],
        addAllowed: [String], removeAllowed: [String]
    ) async throws -> AppleScreenTimeWebsites {
        try await openWebsiteList(passcode: passcode)
        for raw in removeAllowed { try await removeWebsite(raw, from: .allowed, passcode: passcode) }
        for domain in addRestricted { try await addWebsite(domain, to: .restricted, passcode: passcode) }
        for raw in removeRestricted { try await removeWebsite(raw, from: .restricted, passcode: passcode) }
        for domain in addAllowed { try await addWebsite(domain, to: .allowed, passcode: passcode) }
        try await closeWebsiteList()
        // Read the saved lists again after leaving the editor, including the live filter level.
        return try await inspectWebsites(passcode: passcode)
    }

    private func closeWebsiteList() async throws {
        if let sheet = try credentialPrompt() {
            _ = try websiteSection(.allowed, in: sheet)
            try await dismissSheet(sheet)
            try await closeRestrictionSettings(.web)
        } else {
            _ = try websitePicker()
            try await goBack()
            guard let apps = try appsRow(homeControls()) else {
                throw AppleScreenTimeAutomationError.missingControl("Apps & Websites")
            }
            if let summary = strings.rowValue(try matchingLabels(apps), decode: strings.webFilterLevel), summary != 1 {
                throw AppleScreenTimeAutomationError.webFilterNotVerified
            }
        }
    }

    private enum WebsiteKind { case allowed, restricted }

    private func addWebsite(_ domain: String, to kind: WebsiteKind, passcode: String) async throws {
        var phase = "checking the website list"
        var entry: WebsiteEntryForm?
        do {
            let list = try await websiteList(kind)
            if list.rows.contains(where: { $0.domain == domain }) { return }
            phase = "opening the URL form"
            try press(list.add)
            try await settle()
            if (try? codePrompt(expecting: .authenticate)) != nil {
                phase = "authorizing the website change"
                try await authorizeWebsiteChange(passcode: passcode)
                if (try? websiteEntryForm()) == nil {
                    try press(try await websiteList(kind).add)
                    try await settle()
                }
            }
            phase = "recognizing the URL form"
            let form = try websiteEntryForm()
            entry = form
            phase = "waiting for the URL field"
            if (try readAttribute(form.field, kAXFocusedAttribute) as? NSNumber)?.boolValue != true,
                isSettable(form.field, kAXFocusedAttribute)
            {
                guard
                    AXUIElementSetAttributeValue(form.field, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                        == .success
                else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
            }
            let focusDeadline = ContinuousClock.now + .seconds(3)
            while try (readAttribute(form.field, kAXEnabledAttribute) as? NSNumber)?.boolValue != true
                || (readAttribute(form.field, kAXFocusedAttribute) as? NSNumber)?.boolValue != true
            {
                guard ContinuousClock.now < focusDeadline else {
                    throw AppleScreenTimeAutomationError.websiteSyncUnavailable
                }
                try await Task.sleep(for: .milliseconds(100))
            }
            let url = "https://\(domain)"
            phase = "writing the URL"
            guard AXUIElementSetAttributeValue(form.field, kAXValueAttribute as CFString, url as CFString) == .success
            else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
            phase = "checking the entered URL and Done button"
            let valueDeadline = ContinuousClock.now + .seconds(5)
            while try readAttribute(form.field, kAXValueAttribute) as? String != url
                || (try readAttribute(form.done, kAXEnabledAttribute) as? NSNumber)?.boolValue != true
            {
                guard ContinuousClock.now < valueDeadline else {
                    throw AppleScreenTimeAutomationError.websiteSyncUnavailable
                }
                // macOS 27 enables Done only after the URL's suggestion is picked. Pick only this exact URL.
                if let sheet = try credentialPrompt(),
                    let suggestion = try nodes(sheet).first(where: {
                        role($0) == kAXButtonRole && text($0, kAXIdentifierAttribute) == "website-suggestion-\(url)"
                    })
                {
                    try press(suggestion)
                }
                try await Task.sleep(for: .milliseconds(100))
            }
            phase = "saving the website"
            try press(form.done)
            // macOS 27 asks to confirm after Done. Wait until the form closes, then answer only that question.
            let confirmKey = kind == .allowed ? "Allow Website" : "Block Website"
            let confirm = try await waitFor { () -> AXUIElement?? in
                guard let sheet = try self.credentialPrompt() else { return .some(nil) }
                if (try? self.codePrompt()) != nil { return .some(nil) }
                if (try? self.websiteEntryForm()) != nil { return nil }
                return try self.find(in: self.nodes(sheet), keys: [confirmKey]).map { .some($0) }
            }
            if case .some(.some(let button)) = confirm {
                phase = "confirming the website"
                guard enabled(button) else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
                // This press can report an AX error even when it works. The checks below prove the result.
                _ = AXUIElementPerformAction(button, kAXPressAction as CFString)
            }
            try await settle()
            if (try? codePrompt(expecting: .authenticate)) != nil {
                phase = "authorizing the website change"
                try await authorizeWebsiteChange(passcode: passcode)
            }
            phase = "verifying the website list"
            // The list can update a moment after the sheet closes.
            let listDeadline = ContinuousClock.now + .seconds(3)
            while try await !websiteList(kind).rows.contains(where: { $0.domain == domain }) {
                guard ContinuousClock.now < listDeadline else {
                    throw AppleScreenTimeAutomationError.websiteSyncUnavailable
                }
                try await Task.sleep(for: .milliseconds(200))
            }
        } catch {
            recordFailure(error, step: phase)
            if let form = entry ?? (try? websiteEntryForm()) {
                try? press(form.cancel)
                try? await settle()
            }
            let reason = (error as? AppleScreenTimeAutomationError)?.localizedDescription ?? "The operation stopped."
            throw AppleScreenTimeAutomationError.websiteEntryFailed(phase: phase, reason: reason)
        }
    }

    private func removeWebsite(_ raw: String, from kind: WebsiteKind, passcode: String) async throws {
        for attempt in 0..<2 {
            let rows = try await websiteList(kind).rows
            let matches = rows.filter { $0.raw == raw }
            guard matches.count <= 1 else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
            guard let row = matches.first else { return }
            for other in rows where other.raw != raw {
                guard let selected = try readAttribute(other.element, kAXSelectedAttribute) as? NSNumber else {
                    throw AppleScreenTimeAutomationError.websiteSyncUnavailable
                }
                if selected.boolValue {
                    guard
                        AXUIElementSetAttributeValue(
                            other.element, kAXSelectedAttribute as CFString, kCFBooleanFalse) == .success
                    else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
                }
            }
            let selected =
                AXUIElementSetAttributeValue(
                    row.element, kAXSelectedAttribute as CFString, kCFBooleanTrue) == .success
            if !selected { try press(row.element) }
            let current = try await websiteList(kind)
            let selectedRows = try current.rows.filter {
                guard let selected = try readAttribute($0.element, kAXSelectedAttribute) as? NSNumber else {
                    throw AppleScreenTimeAutomationError.websiteSyncUnavailable
                }
                return selected.boolValue
            }
            guard selectedRows.count == 1, selectedRows[0].raw == raw else {
                throw AppleScreenTimeAutomationError.websiteSyncUnavailable
            }
            if let remove = current.remove {
                try press(remove)
            } else {
                // A mixed list can also contain apps. Only invoke a delete action on this exact website.
                let selected = selectedRows[0].element
                var actions: CFArray?
                guard AXUIElementCopyActionNames(selected, &actions) == .success,
                    (actions as? [String])?.contains("AXDelete") == true,
                    AXUIElementPerformAction(selected, "AXDelete" as CFString) == .success
                else { throw AppleScreenTimeAutomationError.missingControl("Remove website") }
            }
            try await settle()
            if (try? codePrompt(expecting: .authenticate)) != nil {
                try await authorizeWebsiteChange(passcode: passcode)
            } else if attempt == 1 {
                break
            }
        }
        guard try await !websiteList(kind).rows.contains(where: { $0.raw == raw }) else {
            throw AppleScreenTimeAutomationError.websiteSyncUnavailable
        }
    }

    private struct WebsiteRow {
        let element: AXUIElement
        let raw: String
        let domain: String?
    }

    private struct WebsiteList {
        let rows: [WebsiteRow]
        let add: AXUIElement
        let remove: AXUIElement?
    }

    private struct WebsiteEntryForm {
        let field: AXUIElement
        let done: AXUIElement
        let cancel: AXUIElement
    }

    private func websiteEntryForm() throws -> WebsiteEntryForm {
        guard let sheet = try credentialPrompt() else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
        let controls = try nodes(sheet)
        let fields = controls.filter {
            [kAXTextFieldRole, kAXTextAreaRole].contains(role($0))
                && !ScreenTimeAX.secure(role: role($0), subrole: text($0, kAXSubroleAttribute))
                && (text($0, kAXIdentifierAttribute) == "search-for-website-textfield"
                    || matches($0, keys: ["URLHeaderAndLabel", "Enter website URLs"]))
        }
        guard fields.count == 1 else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
        return try WebsiteEntryForm(
            field: fields[0],
            done: control(
                in: controls, ids: ["confirm-button"],
                keys: ["DoneButton", "Done", "Add", "Allow Website", "Block Website"]),
            cancel: control(in: controls, ids: ["dismiss-button"], keys: ["CancelButton", "Cancel"]))
    }

    private func openWebsiteList(passcode: String) async throws {
        guard try await openRestrictions(.web, passcode: passcode) else {
            try await goBack()
            throw AppleScreenTimeAutomationError.contentRestrictionsRequired
        }
        let level = try webFilterLevel()
        guard level == 1 else {
            try await closeRestrictionSettings(.web)
            throw level == 2 ? AppleScreenTimeAutomationError.unsupportedWebsitePolicy : .webFilterNotVerified
        }
        guard let sheet = try credentialPrompt() else {
            throw AppleScreenTimeAutomationError.missingControl("Filtering")
        }
        if role(try restrictionControl(.web, in: sheet)) == kAXButtonRole {
            try await dismissSheet(sheet)
            _ = try websitePicker()
        } else {
            try press(try control(in: nodes(sheet), keys: ["Customize…"]))
            try await settle()
            try await authorizeWebsiteChange(passcode: passcode)
        }
    }

    private func authorizeWebsiteChange(passcode: String) async throws {
        if (try? codePrompt(expecting: .authenticate)) != nil {
            try await enterCode(passcode, from: .authenticate, expecting: .authenticated)
        }
    }

    private func websitePicker() throws -> AXUIElement {
        try control(
            in: personalControls(), roles: [kAXRadioGroupRole], ids: ["allow-block-picker"],
            keys: ["Allowed/Blocked Apps & Websites"])
    }

    private func websiteList(_ kind: WebsiteKind) async throws -> WebsiteList {
        if let sheet = try credentialPrompt() {
            let section = try websiteSection(kind, in: sheet)
            let controls = try nodes(section)
            return WebsiteList(
                rows: try websiteRows(in: section),
                add: try control(in: controls, keys: ["Add"]), remove: try control(in: controls, keys: ["Remove"]))
        }
        func segment(_ picker: AXUIElement) throws -> AXUIElement {
            try control(
                in: nodes(picker), roles: [kAXRadioButtonRole],
                ids: [kind == .allowed ? "allowed-segment" : "blocked-segment"],
                keys: [kind == .allowed ? "Allowed" : "Blocked"])
        }
        let target = try segment(websitePicker())
        if try !boolValue(target) {
            try press(target)
            try await settle()
        }
        let picker = try websitePicker()
        guard try boolValue(segment(picker)), let section = parent(of: picker),
            let children = try readAttribute(section, kAXChildrenAttribute) as? [AXUIElement]
        else { throw AppleScreenTimeAutomationError.missingControl("Allowed or Blocked websites") }
        let areas = children.filter { role($0) == kAXScrollAreaRole }
        let add = try control(in: children, ids: ["add-website-button"], keys: ["Add…"])
        // macOS 27 replaces an empty Blocked list with a message instead of an empty list.
        if areas.isEmpty,
            children.contains(where: {
                role($0) == kAXStaticTextRole
                    && matches($0, keys: ["You have no blocked apps or websites.", "There are no apps or websites."])
            })
        {
            return WebsiteList(rows: [], add: add, remove: nil)
        }
        guard areas.count == 1, let scroll = areas.first else {
            throw AppleScreenTimeAutomationError.missingControl("Website list")
        }
        return WebsiteList(
            rows: try websiteRows(in: scroll), add: add, remove: try find(in: children, keys: ["Remove", "Delete"]))
    }

    private func websiteSection(_ kind: WebsiteKind, in sheet: AXUIElement) throws -> AXUIElement {
        let heading = try control(
            in: nodes(sheet), roles: ["AXHeading"],
            keys: kind == .allowed ? ["Allowed"] : ["RestrictedTitle"])
        guard let parent = parent(of: heading),
            let siblings = attribute(parent, kAXChildrenAttribute) as? [AXUIElement],
            let index = siblings.firstIndex(where: { CFEqual($0, heading) }),
            siblings.indices.contains(index + 1), role(siblings[index + 1]) == kAXGroupRole
        else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
        return siblings[index + 1]
    }

    private func websiteRows(in section: AXUIElement) throws -> [WebsiteRow] {
        let mixed = role(section) == kAXScrollAreaRole
        let controls = try mixed ? readAttribute(section, kAXChildrenAttribute) as? [AXUIElement] ?? [] : nodes(section)
        let lists = controls.filter { [kAXListRole, kAXOutlineRole].contains(role($0)) }
        guard lists.count == 1, let list = lists.first,
            !mixed || text(list, kAXIdentifierAttribute) == "apps-and-websites-list"
        else {
            throw AppleScreenTimeAutomationError.missingControl("Website list")
        }
        guard try readAttribute(list, kAXChildrenAttribute) is [AXUIElement] else {
            throw AppleScreenTimeAutomationError.websiteSyncUnavailable
        }
        let candidates = try !mixed ? nodes(list) : (readAttribute(list, kAXRowsAttribute) as? [AXUIElement])
        guard let candidates else { throw AppleScreenTimeAutomationError.websiteSyncUnavailable }
        return try candidates.filter {
            guard let role = try readAttribute($0, kAXRoleAttribute) as? String else {
                throw AppleScreenTimeAutomationError.websiteSyncUnavailable
            }
            return role == kAXRowRole
        }.compactMap { row -> WebsiteRow? in
            if mixed,
                try nodes(row).contains(where: {
                    text($0, kAXIdentifierAttribute).hasPrefix("app-list-row-")
                })
            {
                return nil
            }
            // Only row content can name a website. Help text and identifiers are not domains.
            // macOS 27 rows show a page title and the address. Use the one text that is an address.
            let texts =
                try ScreenTimeAX.labels(row, read: readAttribute, for: .websiteRow)
                + nodes(row).filter {
                    guard let role = try readAttribute($0, kAXRoleAttribute) as? String else {
                        throw AppleScreenTimeAutomationError.websiteSyncUnavailable
                    }
                    return role == kAXStaticTextRole
                }.compactMap { try readAttribute($0, kAXValueAttribute) as? String }
            // The same site can appear as a URL and as a bare domain. Group by the domain it names.
            let addresses = texts.flatMap { [$0] + strings.rowParts($0) }.map {
                $0.trimmingCharacters(in: .whitespacesAndNewlines)
            }.filter { $0.contains(".") }.compactMap { text -> (raw: String, domain: String)? in
                guard let domain = DomainRule.normalize(URLComponents(string: text)?.host ?? text) else { return nil }
                return (text, domain)
            }
            guard Set(addresses.map(\.domain)).count == 1, let value = addresses.first?.raw else {
                throw AppleScreenTimeAutomationError.websiteSyncUnavailable
            }
            if let components = URLComponents(string: value),
                ["http", "https"].contains(components.scheme?.lowercased() ?? ""),
                let host = components.host, let domain = DomainRule.normalize(host)
            {
                let whole =
                    components.port == nil
                    && ["", "/"].contains(components.path)
                    && components.query == nil && components.fragment == nil
                return WebsiteRow(element: row, raw: value, domain: whole ? domain : nil)
            }
            guard let domain = DomainRule.normalize(value) else {
                throw AppleScreenTimeAutomationError.websiteSyncUnavailable
            }
            return WebsiteRow(element: row, raw: value, domain: domain)
        }
    }

    private func openChangePasscode(in controls: [AXUIElement]) async throws {
        try await openPasscodeAction(in: controls, ids: [], keys: ["Change Screen Time Passcode"])
    }

    /// macOS 27 first asks whether to change or turn off the passcode. Pick the choice by its exact label.
    private func openPasscodeAction(in controls: [AXUIElement], ids: [String], keys: [String]) async throws {
        let change = try control(
            in: controls, ids: ["change-screen-time-passcode"],
            keys: ["Change Screen Time Passcode", "Change Passcode…"])
        try press(change)
        // The chooser or prompt appears about 400 ms later. Wait for it instead of a fixed delay.
        let choice = try await waitFor { () -> AXUIElement?? in
            if (try? self.codePrompt()) != nil { return .some(nil) }
            guard let chooser = try self.credentialPrompt() else { return nil }
            return try self.find(in: self.nodes(chooser), ids: ids, keys: keys).map { .some($0) }
        }
        guard let choice else { throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow }
        if let choice {
            // macOS 27 reports an AX error for this press even when it works. The code prompt proves it.
            guard enabled(choice) else { throw AppleScreenTimeAutomationError.unsupportedScreen }
            _ = AXUIElementPerformAction(choice, kAXPressAction as CFString)
            guard try await waitFor({ try self.codePrompt() }) != nil else {
                throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow
            }
        }
    }

    /// Poll until the probe returns a value. Errors during a sheet transition count as "not yet".
    private func waitFor<T>(seconds: Int = 3, _ probe: () throws -> T?) async throws -> T? {
        let deadline = ContinuousClock.now + .seconds(seconds)
        while true {
            if let value = (try? probe()) ?? nil { return value }
            guard ContinuousClock.now < deadline else { return nil }
            try await Task.sleep(for: .milliseconds(100))
        }
    }

    private func credentialPrompt() throws -> AXUIElement? {
        let all = try settingsControls(in: application)
        let sheets = try all.filter {
            guard let role = try readAttribute($0, kAXRoleAttribute) as? String else {
                throw AppleScreenTimeAutomationError.unsupportedScreen
            }
            return role == kAXSheetRole
        }
        // Authorization can be a sheet inside the restriction settings sheet.
        let frontSheets = try sheets.filter { sheet in
            try nodes(sheet).dropFirst().allSatisfy {
                guard let role = try readAttribute($0, kAXRoleAttribute) as? String else {
                    throw AppleScreenTimeAutomationError.unsupportedScreen
                }
                return role != kAXSheetRole
            }
        }
        if frontSheets.count == 1 { return frontSheets[0] }
        guard sheets.isEmpty else { throw AppleScreenTimeAutomationError.unsupportedScreen }
        let dialogs = try all.filter { node in
            guard try readAttribute(node, kAXSubroleAttribute) as? String == kAXDialogSubrole else { return false }
            guard let modal = try readAttribute(node, kAXModalAttribute) as? NSNumber,
                let focusedWindow = element(try application, kAXFocusedWindowAttribute)
            else { throw AppleScreenTimeAutomationError.unsupportedScreen }
            if modal.boolValue || CFEqual(node, focusedWindow) { return true }
            // Keep recognized code prompts even when another window has focus.
            return try promptStage(in: nodes(node)) != nil
        }
        guard dialogs.count <= 1 else { throw AppleScreenTimeAutomationError.unsupportedScreen }
        return dialogs.first
    }

    private enum CodeTransition: Equatable {
        case prompt(ScreenTimePasscodeStage)
        case authenticated, closed
    }

    private struct CodePrompt {
        let stage: ScreenTimePasscodeStage
        let fields: [AXUIElement]
        let focusedField: AXUIElement?
        let processID: pid_t
    }

    private func codePrompt(expecting stage: ScreenTimePasscodeStage? = nil) throws -> CodePrompt {
        guard let prompt = try credentialPrompt() else {
            throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow
        }
        return try codePrompt(children: nodes(prompt), expecting: stage)
    }

    private func codePrompt(
        children: [AXUIElement], expecting expected: ScreenTimePasscodeStage? = nil
    ) throws -> CodePrompt {
        let fields = try children.filter { node in
            guard (attribute(node, kAXEnabledAttribute) as? NSNumber)?.boolValue != false else { return false }
            let focused = (attribute(node, kAXFocusedAttribute) as? NSNumber)?.boolValue == true
            return try strings.passcodeField(
                role: role(node), subrole: text(node, kAXSubroleAttribute), labels: try matchingLabels(node),
                focusable: focused || isSettable(node, kAXFocusedAttribute))
        }
        guard [1, 4].contains(fields.count), let stage = promptStage(in: children, expecting: expected),
            ![.recovery, .confirmRecoverySkip].contains(stage)
        else {
            throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow
        }
        let focused = fields.first { (attribute($0, kAXFocusedAttribute) as? NSNumber)?.boolValue == true }
        var processID: pid_t = 0
        guard AXUIElementGetPid(focused ?? fields[0], &processID) == .success,
            ScreenTimeAX.isScreenTimeProcess(processID)
        else {
            throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow
        }
        guard
            fields.allSatisfy({ field in
                var owner: pid_t = 0
                return AXUIElementGetPid(field, &owner) == .success && owner == processID
            })
        else { throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow }
        return CodePrompt(
            stage: stage, fields: fields, focusedField: focused, processID: processID)
    }

    private func promptStage(
        in children: [AXUIElement], expecting stage: ScreenTimePasscodeStage? = nil
    ) -> ScreenTimePasscodeStage? {
        guard
            let labels = try? children.flatMap({ node -> [String] in
                if ScreenTimeAX.secure(role: role(node), subrole: text(node, kAXSubroleAttribute)) { return [] }
                return try matchingLabels(node)
            })
        else { return nil }
        return strings.passcodeStage(labels: labels, expected: stage)
    }

    private func cancelCodePrompt() throws {
        guard let prompt = try credentialPrompt() else {
            throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow
        }
        if let cancel = element(prompt, kAXCancelButtonAttribute) {
            try press(cancel)
            return
        }
        // macOS 27 passcode prompts have only an unidentified Close button.
        if let cancel = try find(
            in: nodes(prompt), ids: ["change-pin-dismiss-button"], keys: ["Cancel", "CancelButton", "Close"])
        {
            try press(cancel)
            return
        }
        // Some Settings views expose only the native keyboard action.
        try postKey(53, character: nil, into: try codePrompt().processID, field: nil)
    }

    private func enterCode(
        _ code: String, from stage: ScreenTimePasscodeStage, expecting transition: CodeTransition
    ) async throws {
        guard ScreenTimeCode.validCode(code) else { throw AppleScreenTimeAutomationError.unsupportedScreen }
        let start = try codePrompt(expecting: stage)
        switch transition {
        case .prompt(.create):
            guard start.stage == .authenticateChange else { throw AppleScreenTimeAutomationError.verificationRequired }
        case .prompt(.confirm):
            guard start.stage == .create else { throw AppleScreenTimeAutomationError.verificationRequired }
        case .authenticated:
            guard start.stage == .authenticate else { throw AppleScreenTimeAutomationError.verificationRequired }
        case .closed:
            guard [.authenticate, .confirm].contains(start.stage) else {
                throw AppleScreenTimeAutomationError.verificationRequired
            }
        default:
            throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow
        }
        let valueIsSettable = start.fields.allSatisfy { isSettable($0, kAXValueAttribute) }
        // SwiftUI passcode boxes can accept AX value writes without sending native text-input events.
        let writesSingleField = start.fields.count == 1 && valueIsSettable
        if writesSingleField {
            guard ScreenTimeAX.isScreenTimeProcess(start.processID),
                AXUIElementSetAttributeValue(start.fields[0], kAXValueAttribute as CFString, code as CFString)
                    == .success
            else { throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow }
        } else {
            guard start.focusedField != nil else { throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow }
            try await bringToFront(start.processID)
            for digit in code.utf8 {
                // macOS 27 replaces the empty box with one "Passcode" dot per typed digit, so
                // count fields only at the start. Then follow the focused element in the same prompt.
                guard let prompt = try credentialPrompt(),
                    promptStage(in: try nodes(prompt), expecting: stage) == start.stage,
                    let field = try focusedPasscodeField(in: prompt, processID: start.processID)
                else { throw AppleScreenTimeAutomationError.verificationRequired }
                try typeDigit(digit, into: field, of: start.processID)
                try await Task.sleep(for: .milliseconds(90))
            }
        }
        var closedSamples = 0
        var skippedRecoveryPrompts = 0
        for sample in 0..<25 {
            try await Task.sleep(for: .milliseconds(100))
            guard let prompt = try credentialPrompt() else {
                closedSamples += 1
                if [.closed, .authenticated].contains(transition), closedSamples >= 5 { return }
                continue
            }
            closedSamples = 0
            let children = try nodes(prompt)
            if [.recovery, .confirmRecoverySkip].contains(promptStage(in: children)) {
                // An Apple Account recovery would let the account password reset the stored code.
                guard skippedRecoveryPrompts < 2 else { throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow }
                skippedRecoveryPrompts += 1
                try press(try control(in: children, keys: ["Skip", "RecoveryAppleIDAlertSkipButton"]))
                try await settle()
                continue
            }
            let samePrompt = try? codePrompt(children: children, expecting: stage)
            if case .prompt(let expected) = transition,
                (try? codePrompt(children: children, expecting: expected)) != nil,
                promptStage(in: children, expecting: stage) == nil
            {
                return
            }
            if transition == .authenticated, samePrompt == nil,
                (try? restrictionControl(.web, in: prompt)) != nil || (try? restrictionControl(.age, in: prompt)) != nil
                    || children.contains(where: {
                        ["AgeRatingPane", "webContent.filterPolicy.section"].contains(text($0, kAXIdentifierAttribute))
                    })
                    || (try? websiteSection(.allowed, in: prompt)) != nil || (try? websiteEntryForm()) != nil
            {
                return
            }
            if sample == 6, samePrompt?.processID == start.processID,
                let button = element(prompt, kAXDefaultButtonAttribute)
            {
                let cancel = element(prompt, kAXCancelButtonAttribute)
                if cancel.map({ !CFEqual(button, $0) }) ?? true { try press(button) }
            }
        }
        throw AppleScreenTimeAutomationError.verificationRequired
    }

    private func focusedPasscodeField(in prompt: AXUIElement, processID: pid_t) throws -> AXUIElement? {
        var owner: pid_t = 0
        guard let focused = element(AXUIElementCreateSystemWide(), kAXFocusedUIElementAttribute),
            AXUIElementGetPid(focused, &owner) == .success, owner == processID,
            try strings.passcodeField(
                role: role(focused), subrole: text(focused, kAXSubroleAttribute), labels: try matchingLabels(focused),
                focusable: true)
        else { return nil }
        var node = focused
        for _ in 0..<30 {
            if CFEqual(node, prompt) { return focused }
            guard let parent = element(node, kAXParentAttribute) else { return nil }
            node = parent
        }
        return nil
    }

    private func typeDigit(_ digit: UInt8, into field: AXUIElement, of processID: pid_t) throws {
        guard let key = Self.keypadCode(for: digit) else {
            throw AppleScreenTimeAutomationError.unsupportedScreen
        }
        try postKey(key, character: UniChar(digit), into: processID, field: field)
    }

    // The macOS 27 passcode box ignores keys posted to its process. It accepts only keys from the
    // system keyboard path, which go to the focused app, so the code must never type elsewhere.
    private func bringToFront(_ processID: pid_t) async throws {
        guard ScreenTimeAX.isScreenTimeProcess(processID),
            let app = NSRunningApplication(processIdentifier: processID)
        else { throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow }
        for _ in 0..<20 where NSWorkspace.shared.frontmostApplication?.processIdentifier != processID {
            app.activate()
            try await Task.sleep(for: .milliseconds(100))
        }
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == processID else {
            throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow
        }
    }

    private func postKey(_ key: CGKeyCode, character: UniChar?, into processID: pid_t, field: AXUIElement?) throws {
        guard ScreenTimeAX.isScreenTimeProcess(processID), let source = CGEventSource(stateID: .hidSystemState),
            let down = CGEvent(keyboardEventSource: source, virtualKey: key, keyDown: true),
            let up = CGEvent(keyboardEventSource: source, virtualKey: key, keyDown: false)
        else { throw AppleScreenTimeAutomationError.unsupportedPasscodeFlow }
        // Check right before each key. Another app or field must never receive it.
        // Check once per press, so a key is never left down.
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == processID,
            field.map(Self.hasKeyboardFocus) ?? true
        else { throw AppleScreenTimeAutomationError.verificationRequired }
        for event in [down, up] {
            if let character {
                var unicode = [character]
                event.flags = .maskNumericPad
                event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &unicode)
            }
            event.post(tap: .cghidEventTap)
        }
    }

    private static func hasKeyboardFocus(_ field: AXUIElement) -> Bool {
        var focused: CFTypeRef?
        guard
            AXUIElementCopyAttributeValue(
                AXUIElementCreateSystemWide(), kAXFocusedUIElementAttribute as CFString, &focused) == .success,
            let focused, CFGetTypeID(focused) == AXUIElementGetTypeID()
        else { return false }
        return CFEqual(focused, field)
    }

    private static func keypadCode(for digit: UInt8) -> CGKeyCode? {
        guard (48...57).contains(digit) else { return nil }
        // ANSI keypad virtual key codes, independent of the selected keyboard layout.
        let codes: [CGKeyCode] = [82, 83, 84, 85, 86, 87, 88, 89, 91, 92]
        return codes[Int(digit - 48)]
    }

    private func settingsControls(in root: AXUIElement) throws -> [AXUIElement] {
        let windows = try readAttribute(root, kAXWindowsAttribute) as? [AXUIElement] ?? [root]
        // Settings can retain invalid elements in its virtualized sidebar.
        return try windows.flatMap {
            try nodes($0, excluding: "com.apple.settings.sidebar.collectionView")
        }
    }

    private func personalControls() throws -> [AXUIElement] {
        let controls = try settingsControls(in: application)
        guard
            try !controls.contains(where: { node in
                try matchingLabels(node).contains { strings.matches($0, keys: ["Family Member"]) }
            })
        else { throw AppleScreenTimeAutomationError.personalSettingsRequired }
        return controls
    }

    private func find(
        in controls: [AXUIElement], roles: [String] = [kAXButtonRole],
        ids: [String] = [], keys: [String]
    ) throws -> AXUIElement? {
        let structural = roles == ["AXHeading"] || roles == [kAXRadioGroupRole]
        var hits = try strings.candidates(
            in: controls, ids: ids, keys: keys, roles: roles, identifier: { text($0, kAXIdentifierAttribute) },
            role: role, labels: matchingLabels, actionable: { structural || ScreenTimeAX.canPress($0) })
        // Some SwiftUI switches only have a sibling static label.
        if hits.isEmpty, roles.contains(kAXCheckBoxRole) {
            func isToggle(_ node: AXUIElement) -> Bool {
                attribute(node, kAXValueAttribute) is NSNumber && ScreenTimeAX.canPress(node)
            }
            hits = controls.filter { node in
                guard isToggle(node), let group = parent(of: node),
                    let siblings = attribute(group, kAXChildrenAttribute) as? [AXUIElement],
                    siblings.filter(isToggle).count == 1
                else { return false }
                return siblings.contains { role($0) == kAXStaticTextRole && matches($0, keys: keys) }
            }
        }
        guard hits.count <= 1 else { throw AppleScreenTimeAutomationError.missingControl(keys[0]) }
        return hits.first
    }

    private func control(
        in controls: [AXUIElement], roles: [String] = [kAXButtonRole],
        ids: [String] = [], keys: [String]
    ) throws -> AXUIElement {
        guard let node = try find(in: controls, roles: roles, ids: ids, keys: keys) else {
            throw AppleScreenTimeAutomationError.missingControl(keys[0])
        }
        return node
    }

    private func managementRow(_ controls: [AXUIElement]) throws -> AXUIElement? {
        try find(in: controls, ids: ["ManageScreenTimeRow"], keys: ["Passcode & Management"])
    }

    private func appsRow(_ controls: [AXUIElement]) throws -> AXUIElement? {
        try find(in: controls, ids: ["ScreenTime.AppsAndWebsitesRow"], keys: ["Apps & Websites"])
    }

    private func lockControl(_ controls: [AXUIElement]) throws -> AXUIElement? {
        try find(
            in: controls, roles: [kAXCheckBoxRole, kAXButtonRole], ids: ["add-screen-time-passcode"],
            keys: ["Lock Screen Time Settings", "Use a passcode to secure Screen Time settings."])
    }

    private func homeControls() throws -> [AXUIElement] {
        let controls = try personalControls()
        // A subpage can contain labels that look like home rows. Never treat it as home.
        guard try !isSubpage(controls),
            try managementRow(controls) != nil || appsRow(controls) != nil
                || lockControl(controls).map({ attribute($0, kAXValueAttribute) is NSNumber }) == true
        else {
            throw AppleScreenTimeAutomationError.missingControl("Passcode & Management or Lock Screen Time Settings")
        }
        return controls
    }

    private func onSettingsSubpage() throws -> Bool { try isSubpage(personalControls()) }

    private func isSubpage(_ controls: [AXUIElement]) throws -> Bool {
        try find(in: controls, ids: ["app-restrictions-row"], keys: ["Restrictions"]) != nil
            || controls.contains { text($0, kAXIdentifierAttribute) == "allow-block-picker" }
            || find(
                in: controls, roles: [kAXCheckBoxRole],
                ids: ["share-across-devices-toggle", "all-restrictions-toggle"],
                keys: ["Content & Privacy", "ContentPrivacyTitle"]) != nil
    }

    private func managementControls() async throws -> (controls: [AXUIElement], navigated: Bool) {
        let home = try homeControls()
        guard let row = try managementRow(home) else { return (home, false) }
        try press(row)
        try await settle()
        return (try personalControls(), true)
    }

    /// The action adds the passcode when unlocked, or turns it off when locked. macOS 27 puts
    /// turn-off behind Change Screen Time Passcode, so a locked state can have no action.
    private func passcodeState(in controls: [AXUIElement]) throws -> (locked: Bool, action: AXUIElement?) {
        let add = try lockControl(controls)
        let remove = try find(
            in: controls, ids: ["turn-off-screen-time-passcode"], keys: ["Turn Off Screen Time Passcode"])
        switch (add, remove) {
        case (let add?, nil):
            if text(add, kAXIdentifierAttribute) == "add-screen-time-passcode" { return (false, add) }
            // Only a stateless action can mean “add”. Never infer an unlocked state from an unreadable switch.
            var attributes: CFArray?
            guard AXUIElementCopyAttributeNames(add, &attributes) == .success, let names = attributes as? [String]
            else { throw AppleScreenTimeAutomationError.unsupportedScreen }
            return (names.contains(kAXValueAttribute) ? try boolValue(add) : false, add)
        case (nil, let remove?): return (true, remove)
        case (nil, nil)
        where try find(in: controls, ids: ["change-screen-time-passcode"], keys: ["Change Screen Time Passcode"])
            != nil:
            return (true, nil)
        default:
            throw AppleScreenTimeAutomationError.missingControl(
                "Lock Screen Time Settings or Turn Off Screen Time Passcode")
        }
    }

    private func sharingSwitch(in controls: [AXUIElement]) throws -> AXUIElement {
        try control(
            in: controls, roles: [kAXCheckBoxRole],
            ids: ["share-across-devices-toggle", "Share across devices"],
            keys: ["Share Across Devices", "ShareAcrossDevicesFeatureName"])
    }

    private func goBack() async throws {
        guard let window = element(try application, kAXMainWindowAttribute),
            let children = try readAttribute(window, kAXChildrenAttribute) as? [AXUIElement],
            let toolbar = children.first(where: { role($0) == kAXToolbarRole })
        else { throw AppleScreenTimeAutomationError.missingControl("Go Back") }
        try press(
            try control(
                in: nodes(toolbar), roles: [kAXButtonRole, kAXMenuButtonRole],
                ids: ["chevron.backward"], keys: ["Go Back"]))
        try await settle()
    }

    private enum Restriction { case web, age }

    private func openRestrictions(_ kind: Restriction, passcode: String?) async throws -> Bool {
        let home = try homeControls()
        let apps = try appsRow(home)
        let row = try apps ?? control(in: home, keys: ["Content & Privacy", "Content & Privacy Restrictions"])
        try press(row)
        try await settle()
        if let passcode { try await authorizeWebsiteChange(passcode: passcode) }
        let page = try personalControls()
        let restrictions: AXUIElement
        if let combined = try find(in: page, ids: ["app-restrictions-row"], keys: ["Restrictions"]) {
            restrictions = combined
        } else {
            let toggle = try control(
                in: page, roles: [kAXCheckBoxRole], ids: ["all-restrictions-toggle"],
                keys: [
                    "Content & Privacy", "ContentPrivacyTitle",
                    "Restrict explicit content, purchases, downloads, and privacy settings.",
                ])
            guard try boolValue(toggle) else { return false }
            restrictions = try control(
                in: page,
                keys: kind == .web
                    ? [
                        "ContentRestrictionsTitle", "ContentRestrictionsTitle_GreyMatterAlternate",
                        "AADC_ContentRestrictionsTitle",
                    ]
                    : ["StoreRestrictionsTitle"])
        }
        try press(restrictions)
        try await settle()
        if let passcode { try await authorizeWebsiteChange(passcode: passcode) }
        _ = try restrictionControl(kind)
        return true
    }

    private func openAppSettings(passcode: String?) async throws {
        guard try await openRestrictions(.age, passcode: passcode) else {
            try await goBack()
            throw AppleScreenTimeAutomationError.contentRestrictionsRequired
        }
    }

    private func dismissSheet(_ sheet: AXUIElement) async throws {
        try press(try control(in: nodes(sheet), keys: ["Done", "DoneButton"]))
        try await settle()
    }

    private func closeRestrictionSettings(_ kind: Restriction) async throws {
        guard let sheet = try credentialPrompt() else {
            throw AppleScreenTimeAutomationError.missingControl("Restrictions")
        }
        let row = try restrictionControl(kind, in: sheet)
        let level = kind == .web && role(row) == kAXButtonRole ? try webFilterLevel() : nil
        try await dismissSheet(sheet)
        try await goBack()
        let home = try homeControls()
        if let level, let apps = try appsRow(home),
            let summary = strings.rowValue(try matchingLabels(apps), decode: strings.webFilterLevel),
            summary != level
        {
            throw AppleScreenTimeAutomationError.webFilterNotVerified
        }
    }

    private func restrictionControl(_ kind: Restriction, in root: AXUIElement? = nil) throws -> AXUIElement {
        guard let sheet = try root ?? credentialPrompt() else {
            throw AppleScreenTimeAutomationError.missingControl("Restrictions")
        }
        return try control(
            in: nodes(sheet), roles: [kAXPopUpButtonRole, kAXButtonRole],
            ids: [kind == .web ? "web-filtering" : "app-permissions-age-rating-toggle"],
            keys: kind == .web
                ? ["Filtering", "Access to Web Content", "WebContentSpecifierName"]
                : ["Age Rating", "AppsSpecifierName"])
    }

    private func restrictionValue<T: Hashable>(_ kind: Restriction, decode: (String) -> T?) throws -> T? {
        let node = try restrictionControl(kind)
        return strings.rowValue(try matchingLabels(node), decode: decode)
    }

    private func appAgeRating() throws -> AppleAppAgeRating {
        guard let rating = try restrictionValue(.age, decode: strings.appAgeRating) else {
            throw AppleScreenTimeAutomationError.unsupportedAppAgeRating
        }
        return rating
    }

    private func webFilterLevel() throws -> Int {
        guard let level = try restrictionValue(.web, decode: strings.webFilterLevel) else {
            throw AppleScreenTimeAutomationError.missingControl("Filtering policy")
        }
        return level
    }

    private func selectRestriction<T: Hashable>(
        _ kind: Restriction, value: T, passcode: String?,
        decode: (String) -> T?
    ) async throws {
        let row = try restrictionControl(kind)
        let popup = role(row) == kAXPopUpButtonRole
        try press(row)
        try await settle()
        if let passcode { try await authorizeWebsiteChange(passcode: passcode) }
        guard let sheet = try credentialPrompt() else {
            throw AppleScreenTimeAutomationError.missingControl("Restrictions")
        }
        let controls = try popup ? settingsControls(in: application) : nodes(sheet)
        if !popup {
            let marker = kind == .web ? "webContent.filterPolicy.section" : "AgeRatingPane"
            guard
                controls.contains(where: { text($0, kAXIdentifierAttribute) == marker })
                    || !controls.contains(where: { CFEqual($0, row) })
            else { throw AppleScreenTimeAutomationError.missingControl("Restriction choices") }
        }
        let choices = try controls.compactMap { node -> (AXUIElement, T)? in
            guard !CFEqual(node, row),
                let value = strings.rowValue(try matchingLabels(node), decode: decode),
                ScreenTimeAX.canPress(node)
            else { return nil }
            return (node, value)
        }
        let values = Set(choices.map { $0.1 })
        guard values.count == choices.count, kind != .web || choices.count == 3,
            let choice = choices.first(where: { $0.1 == value })
        else {
            throw AppleScreenTimeAutomationError.missingControl(
                kind == .web ? "Website filtering choices" : "App age ratings")
        }
        try press(choice.0)
        try await settle()
        if let passcode { try await authorizeWebsiteChange(passcode: passcode) }
        if !popup, let current = try credentialPrompt(), CFEqual(current, sheet) {
            try await dismissSheet(current)
        }
        guard try restrictionValue(kind, decode: decode) == value else {
            throw kind == .web ? AppleScreenTimeAutomationError.webFilterNotVerified : .appRestrictionNotVerified
        }
    }

    private func settle() async throws { try await Task.sleep(for: .milliseconds(350)) }

    private func press(_ node: AXUIElement) throws {
        guard enabled(node), AXUIElementPerformAction(node, kAXPressAction as CFString) == .success else {
            throw AppleScreenTimeAutomationError.unsupportedScreen
        }
    }

    private func nodes(_ root: AXUIElement, excluding identifier: String? = nil) throws -> [AXUIElement] {
        var result: [AXUIElement] = []
        var pending = [(root, 0)]
        while let (node, depth) = pending.popLast() {
            if let identifier {
                // Window chrome and scrollbars can retain invalid AX children after navigation.
                if role(node) == kAXScrollBarRole || role(node) == kAXToolbarRole { continue }
                if depth == 1, role(root) == kAXWindowRole, role(node) == kAXButtonRole { continue }
                if [identifier, "apps-and-websites-list"].contains(text(node, kAXIdentifierAttribute)) { continue }
            }
            guard result.count < 1_500 else { throw AppleScreenTimeAutomationError.unsupportedScreen }
            result.append(node)
            if let value = try readAttribute(node, kAXChildrenAttribute) {
                guard let children = value as? [AXUIElement] else {
                    throw AppleScreenTimeAutomationError.unsupportedScreen
                }
                if !children.isEmpty {
                    guard depth < 20 else { throw AppleScreenTimeAutomationError.unsupportedScreen }
                    pending.append(contentsOf: children.reversed().map { ($0, depth + 1) })
                }
            }
        }
        return result
    }

    private func readAttribute(_ node: AXUIElement, _ key: String) throws -> CFTypeRef? {
        try Task.checkCancellation()
        if let readDeadline, ContinuousClock.now >= readDeadline {
            throw AppleScreenTimeAutomationError.settingsNotResponding
        }
        var value: CFTypeRef?
        switch AXUIElementCopyAttributeValue(node, key as CFString, &value) {
        case .success:
            if key == kAXTitleUIElementAttribute, let value, CFGetTypeID(value) != AXUIElementGetTypeID() {
                throw AppleScreenTimeAutomationError.unsupportedScreen
            }
            return value
        case .attributeUnsupported, .noValue: return nil
        // Some Screen Time controls have other labels but fail to provide a description.
        case .failure where key == kAXDescriptionAttribute: return nil
        case .cannotComplete: throw AppleScreenTimeAutomationError.settingsNotResponding
        default: throw AppleScreenTimeAutomationError.unsupportedScreen
        }
    }

    private func attribute(_ node: AXUIElement, _ key: String) -> CFTypeRef? {
        try? readAttribute(node, key)
    }

    private func parent(of node: AXUIElement) -> AXUIElement? {
        element(node, kAXParentAttribute)
    }

    private func element(_ node: AXUIElement, _ key: String) -> AXUIElement? {
        guard let value = attribute(node, key), CFGetTypeID(value) == AXUIElementGetTypeID() else {
            return nil
        }
        return (value as! AXUIElement)
    }

    private func isSettable(_ node: AXUIElement, _ key: String) -> Bool {
        var settable: DarwinBoolean = false
        return AXUIElementIsAttributeSettable(node, key as CFString, &settable) == .success && settable.boolValue
    }

    private func text(_ node: AXUIElement, _ key: String) -> String { attribute(node, key) as? String ?? "" }
    private func matches(_ node: AXUIElement, keys: [String]) -> Bool {
        (try? matchingLabels(node).contains { strings.matches($0, keys: keys) }) == true
    }

    private func matchingLabels(_ node: AXUIElement) throws -> [String] {
        try ScreenTimeAX.labels(node, read: readAttribute)
    }

    private func role(_ node: AXUIElement) -> String { text(node, kAXRoleAttribute) }
    private func enabled(_ node: AXUIElement) -> Bool {
        (attribute(node, kAXEnabledAttribute) as? NSNumber)?.boolValue == true
    }
    private func boolValue(_ node: AXUIElement) throws -> Bool {
        guard let value = attribute(node, kAXValueAttribute) as? NSNumber else {
            throw AppleScreenTimeAutomationError.unsupportedScreen
        }
        return value.boolValue
    }
}
