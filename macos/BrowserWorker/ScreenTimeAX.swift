import AppKit
import ApplicationServices
import Foundation

enum ScreenTimePasscodeStage: Hashable {
    case authenticateChange, authenticate, create, confirm, recovery, confirmRecoverySkip
}

/// Match the installed system's translations, including a language set only for Settings.
/// Values read from the AX tree are never retained in this catalog.
struct ScreenTimeUIStrings {
    static let installed = ScreenTimeUIStrings()
    private let values: [String: Set<String>]
    private let translations: Set<String>

    init(values: [String: Set<String>]) {
        self.values = values
        translations = Set(values.values.joined())
    }

    init() {
        let paths = [
            "/System/Library/ExtensionKit/Extensions/ScreenTimePreferencesExtension.appex",
            "/System/Library/PrivateFrameworks/ScreenTimeSettingsServicesUI.framework",
            "/System/Library/PrivateFrameworks/ScreenTimeSettingsUI.framework",
            "/System/Library/PrivateFrameworks/ScreenTimeUI.framework",
            "/System/Library/PrivateFrameworks/ScreenTimeCore.framework",
            "/System/Library/PrivateFrameworks/CloudFamilyRestrictions.framework",
            "/System/Library/PrivateFrameworks/ScreenTimeServiceUI.framework/Versions/A/XPCServices/ScreenTimeViewService.xpc",
        ]
        var result: [String: Set<String>] = [:]
        for path in paths {
            guard let bundle = Bundle(path: path) else { continue }
            for table in ["Localizable", "Restrictions", "RatingProviders"] {
                if let url = bundle.url(forResource: table, withExtension: "loctable"),
                    let data = try? Data(contentsOf: url),
                    let locales = try? PropertyListSerialization.propertyList(from: data, format: nil)
                        as? [String: [String: Any]]
                {
                    for translations in locales.values { Self.collect(translations, into: &result) }
                }
                for locale in bundle.localizations {
                    guard
                        let url = bundle.url(
                            forResource: table, withExtension: "strings", subdirectory: nil, localization: locale),
                        let data = try? Data(contentsOf: url),
                        let translations = try? PropertyListSerialization.propertyList(from: data, format: nil)
                            as? [String: Any]
                    else { continue }
                    Self.collect(translations, into: &result)
                }
            }
        }
        // New provider labels can be delivered without a local translation entry.
        for label in ["4+", "9+", "13+", "16+", "18+", "Unrated"] {
            result[label, default: []].insert(label)
        }
        self.init(values: result)
    }

    func knownLabel(_ label: String) -> Bool {
        translations.contains(label)
    }

    func matches(_ text: String, keys: [String]) -> Bool {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return !text.isEmpty && keys.contains { values[$0]?.contains(text) == true }
    }

    // SwiftUI joins the row label and its live values into one accessibility description.
    func rowParts(_ text: String) -> [String] {
        text.split(whereSeparator: { ",،、，".contains($0) }).map {
            $0.trimmingCharacters(in: .whitespacesAndNewlines)
        }
    }

    func rowMatches(_ text: String, keys: [String]) -> Bool {
        matches(text, keys: keys) || rowParts(text).first.map { matches($0, keys: keys) } == true
    }

    func rowValue<T: Hashable>(_ labels: [String], decode: (String) -> T?) -> T? {
        let values = Set(labels.flatMap(rowParts).compactMap(decode))
        return values.count == 1 ? values.first : nil
    }

    func passcodeStage(
        labels: [String], expected: ScreenTimePasscodeStage? = nil
    ) -> ScreenTimePasscodeStage? {
        let meanings = labels.map { label in
            Set(Self.stageKeys.filter { matches(label, keys: $0.value) }.map(\.key))
        }.filter { !$0.isEmpty }
        guard let first = meanings.first else { return nil }
        var stages = meanings.dropFirst().reduce(first) { $0.intersection($1) }
        if let expected { stages.formIntersection([expected]) }
        return stages.count == 1 ? stages.first : nil
    }

    func webFilterLevel(_ label: String) -> Int? {
        let levels = Self.filterKeys.indices.filter { matches(label, keys: Self.filterKeys[$0]) }
        return levels.count == 1 ? levels[0] : nil
    }

    private static let stageKeys: [ScreenTimePasscodeStage: [String]] = [
        .authenticateChange: ["AuthenticateToUpdatePasscodeHelpText", "Enter old Screen Time passcode"],
        .authenticate: [
            "AuthenticateToSetOrRemovePasscodeHelpText", "Enter Screen Time Passcode",
            "Enter passcode to change this setting.",
        ],
        .create: [
            "SetPasscodeHelpText", "UpdatePasscodeHelpText", "Set a Screen Time Passcode",
            "Enter new Screen Time passcode",
        ],
        .confirm: [
            "VerifySetPasscodeHelpText", "VerifyUpdatePasscodeHelpText", "Re-enter Screen Time Passcode",
            "Re-enter new Screen Time passcode",
        ],
        .recovery: ["RecoveryAppleIDAlertTitle", "Screen Time Passcode Recovery"],
        .confirmRecoverySkip: [
            "RecoveryAppleIDAlertConfirmSkipMessage", "RecoveryAppleIDAlertConfirmSkipMessageChild",
        ],
    ]
    private static let filterKeys = [
        ["UnrestrictedAccessSpecifierName", "Unrestricted", "Full Web Access"],
        ["LimitAdultWebsitesSpecifierName", "Limit Adult Websites"],
        ["AllowedWebsitesSpecifierName", "Approved Websites Only", "Only Approved Websites"],
    ]
    private static func collect(_ translations: [String: Any], into result: inout [String: Set<String>]) {
        for (key, translation) in translations {
            if let value = translation as? String, !value.isEmpty {
                result[key, default: []].insert(value.trimmingCharacters(in: .whitespacesAndNewlines))
            }
        }
    }
}

/// The worker and the read-only probe use the same AX vocabulary and privacy boundary.
enum ScreenTimeAX {
    static let settingsURL = URL(string: "x-apple.systempreferences:com.apple.Screen-Time-Settings.extension")!

    static func isScreenTimeProcess(_ processID: pid_t) -> Bool {
        let bundles = [
            "com.apple.systempreferences": "/System/Applications/System Settings.app",
            "com.apple.Screen-Time-Settings.extension":
                "/System/Library/ExtensionKit/Extensions/ScreenTimePreferencesExtension.appex",
            "com.apple.ScreenTimeViewService":
                "/System/Library/PrivateFrameworks/ScreenTimeServiceUI.framework/Versions/A/XPCServices/ScreenTimeViewService.xpc",
        ]
        guard processID > 0, let app = NSRunningApplication(processIdentifier: processID),
            let identifier = app.bundleIdentifier, let path = bundles[identifier],
            let expected = Bundle(path: path)?.executableURL,
            let actual = app.executableURL
        else { return false }
        return actual.resolvingSymlinksInPath() == expected.resolvingSymlinksInPath()
    }

    static var application: AXUIElement? {
        guard
            let app = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.systempreferences")
                .first(where: { isScreenTimeProcess($0.processIdentifier) })
        else { return nil }
        let element = AXUIElementCreateApplication(app.processIdentifier)
        AXUIElementSetMessagingTimeout(element, 2)
        return element
    }

    static func secure(role: String, subrole: String) -> Bool {
        role == "AXSecureTextField" || ["AXPasscodeBox", kAXSecureTextFieldSubrole].contains(subrole)
    }

    enum LabelUse { case matching, diagnostic, websiteRow }

    // Follow the title link once. A title element can point back to its control.
    static func labels<Node>(
        _ node: Node, read: (Node, String) throws -> Any?, for use: LabelUse = .matching
    ) rethrows -> [String] {
        func direct(_ element: Node) throws -> [String] {
            var keys = [kAXTitleAttribute, kAXValueAttribute, kAXDescriptionAttribute]
            if use != .websiteRow {
                keys += [kAXHelpAttribute, kAXIdentifierAttribute, kAXPlaceholderValueAttribute]
                let role = try read(element, kAXRoleAttribute) as? String ?? ""
                let subrole = try read(element, kAXSubroleAttribute) as? String ?? ""
                if secure(role: role, subrole: subrole)
                    || use == .diagnostic && ![kAXStaticTextRole, "AXHeading"].contains(role)
                {
                    keys.removeAll { $0 == kAXValueAttribute }
                }
            }
            return try keys.compactMap { try read(element, $0) as? String }.filter { !$0.isEmpty }
        }
        var result = try direct(node)
        if use != .websiteRow, let title = try read(node, kAXTitleUIElementAttribute) as? Node {
            result += try direct(title)
        }
        return result
    }

    static func attribute(_ node: AXUIElement, _ key: String) -> CFTypeRef? {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(node, key as CFString, &value) == .success else { return nil }
        return value
    }

    static func canPress(_ node: AXUIElement) -> Bool {
        var actions: CFArray?
        return AXUIElementCopyActionNames(node, &actions) == .success
            && (actions as? [String])?.contains(kAXPressAction) == true
    }

    static func line<Node>(_ node: Node, strings: ScreenTimeUIStrings, read: (Node, String) -> Any?) -> String {
        func text(_ key: String) -> String { read(node, key) as? String ?? "-" }
        func flag(_ key: String) -> String { (read(node, key) as? Bool).map { $0 ? "yes" : "no" } ?? "-" }
        let role = text(kAXRoleAttribute)
        let subrole = text(kAXSubroleAttribute)
        let rawID = text(kAXIdentifierAttribute)
        let identifier = rawID.contains("/") || rawID.contains("@") ? "[redacted]" : rawID
        var line =
            "\(role) subrole=\(subrole) id=\(identifier) enabled=\(flag(kAXEnabledAttribute)) focused=\(flag(kAXFocusedAttribute))"
        // Only static text and headings can supply value labels, including via title links.
        // Only system translations may leave the AX tree. Rows can also contain names and usage data.
        if !secure(role: role, subrole: subrole) {
            let labels = labels(node, read: read, for: .diagnostic).compactMap { label in
                strings.knownLabel(label)
                    ? label : strings.rowParts(label).first.flatMap { strings.knownLabel($0) ? $0 : nil }
            }
            if !labels.isEmpty { line += " labels=" + Set(labels).sorted().joined(separator: " | ") }
        }
        return String(
            line.unicodeScalars.map {
                CharacterSet.decimalDigits.contains($0) ? "#" : CharacterSet.newlines.contains($0) ? " " : Character($0)
            })
    }

    static func structure(_ window: AXUIElement) -> [(node: AXUIElement, depth: Int)] {
        var result: [(AXUIElement, Int)] = []
        func visit(_ node: AXUIElement, depth: Int) {
            guard depth <= 20, result.count < 1500 else { return }
            let identifier = attribute(node, kAXIdentifierAttribute) as? String
            guard identifier != "com.apple.settings.sidebar.collectionView", identifier != "apps-and-websites-list"
            else { return }
            result.append((node, depth))
            for child in attribute(node, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
                visit(child, depth: depth + 1)
            }
        }
        visit(window, depth: 0)
        return result
    }

    static func snapshot(_ window: AXUIElement, strings: ScreenTimeUIStrings) -> String {
        structure(window).map { node, depth in
            String(repeating: "  ", count: depth) + line(node, strings: strings, read: attribute)
        }.joined(separator: "\n")
    }
}

extension ScreenTimeUIStrings {
    func passcodeField(
        role: String, subrole: String, labels: @autoclosure () throws -> [String], focusable: Bool
    ) rethrows -> Bool {
        if ScreenTimeAX.secure(role: role, subrole: subrole) { return true }
        guard focusable else { return false }
        return try labels().contains { matches($0, keys: ["Passcode"]) }
    }

    /// Keep all equally good candidates so the caller can reject an ambiguous result.
    func candidates<Node>(
        in nodes: [Node], ids: [String], keys: [String], roles: [String],
        identifier: (Node) -> String, role: (Node) -> String, labels: (Node) throws -> [String],
        actionable: (Node) -> Bool
    ) rethrows -> [Node] {
        var hits = ids.isEmpty ? [] : nodes.filter { ids.contains(identifier($0)) }
        if hits.isEmpty {
            hits = try nodes.filter { node in
                try labels(node).contains { rowMatches($0, keys: keys) } && actionable(node)
            }
        }
        if hits.count > 1 {
            let preferred = hits.filter { roles.contains(role($0)) }
            if !preferred.isEmpty { return preferred }
        }
        return hits
    }
}
