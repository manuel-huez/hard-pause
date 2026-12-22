import AppKit
import ApplicationServices
import Foundation

/// Only a second failure in the same foreground window confirms a gap. Keep confirmed
/// warnings when the user switches to Hard Pause to inspect them.
@MainActor
struct BrowserReadRecovery {
    private var requested: Set<NSRunningApplication> = []
    private var unreadable: Set<NSRunningApplication> = []
    private var announced: Set<NSRunningApplication> = []
    private var pending: (browser: NSRunningApplication, window: AXUIElement, deadline: ContinuousClock.Instant)?

    var retryAt: ContinuousClock.Instant? { pending?.deadline }

    var warning: String? {
        guard !unreadable.isEmpty else { return nil }
        let names = Set(unreadable.map { $0.localizedName ?? "this browser" }).sorted()
        return "Cannot check pages in " + ListFormatter.localizedString(byJoining: names)
    }

    mutating func beginCheck(browser: NSRunningApplication?, rulesApply: Bool) {
        requested = requested.filter { !$0.isTerminated }
        unreadable = unreadable.filter { rulesApply && !$0.isTerminated }
        announced = announced.filter { !$0.isTerminated }
        if !rulesApply || pending?.browser != browser { pending = nil }
    }

    /// Returns the name of an unreadable browser once per launch, so the message does not repeat on every page.
    mutating func takeUnannounced() -> String? {
        guard let browser = unreadable.subtracting(announced).first else { return nil }
        announced.insert(browser)
        return browser.localizedName ?? "this browser"
    }

    mutating func resolved(_ browser: NSRunningApplication) {
        pending = nil
        unreadable.remove(browser)
    }

    mutating func failed(
        in browser: NSRunningApplication, window: AXUIElement, now: () -> ContinuousClock.Instant = { .now },
        requestEnhancedAccess: () -> Void
    ) {
        guard !unreadable.contains(browser) else { return }
        if let pending, pending.browser == browser, pending.window == window {
            if now() >= pending.deadline {
                unreadable.insert(browser)
                self.pending = nil
            }
            return
        }
        // Chromium counts requests and restarts its two-second delay on each write.
        if requested.insert(browser).inserted { requestEnhancedAccess() }
        pending = (browser, window, now().advanced(by: .seconds(2)))
    }
}

/// Reads the front tab's document URL through Accessibility, never text typed in the address field.
@MainActor
final class AccessibilityBrowserProtection {
    private static let scanLimit = 400
    private static let returnKeyCode: CGKeyCode = 36
    private static let webAreaRole = "AXWebArea"
    private static let discoveryInterval: TimeInterval = 30
    private let ratings = AdultRatingStore()
    var recovery = BrowserReadRecovery()
    private var discovered: Set<String> = []
    private var discoveredAt: Date?
    private var lastNewTab: (pid: pid_t, url: URL, at: Date)?

    struct Outcome {
        let status: String
        let mayHaveRedirected: Bool
    }

    /// Covered even if Launch Services no longer lists them as able to open web links.
    private static let knownBrowsers: Set<String> = [
        "com.apple.Safari", "com.apple.SafariTechnologyPreview", "com.google.Chrome", "com.google.Chrome.canary",
        "org.chromium.Chromium", "com.microsoft.edgemac", "com.brave.Browser", "company.thebrowser.Browser",
        "com.vivaldi.Vivaldi", "com.operasoftware.Opera", "org.mozilla.firefox", "org.mozilla.firefoxdeveloperedition",
        "org.mozilla.nightly", "com.kagi.kagimacOS", "app.zen-browser.zen", "com.duckduckgo.macos.browser",
    ]

    /// Every installed app that can open web links, and every known browser, except Hard Pause.
    func browserIdentifiers() -> Set<String> {
        if let discoveredAt, Date().timeIntervalSince(discoveredAt) < Self.discoveryInterval { return discovered }
        guard let probe = URL(string: "https://example.com") else { return discovered }
        let linkHandlers = NSWorkspace.shared.urlsForApplications(toOpen: probe).compactMap {
            Bundle(url: $0)?.bundleIdentifier
        }
        discovered = Set(linkHandlers).union(Self.knownBrowsers).filter { !$0.hasPrefix("org.hardpause.") }
        discoveredAt = Date()
        return discovered
    }

    static func requestPermission() {
        guard !AXIsProcessTrusted() else { return }
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
        _ = AXIsProcessTrustedWithOptions(options as CFDictionary)
        if !AXIsProcessTrusted() { openSettings() }
    }

    static func openSettings() {
        guard
            let settings = URL(
                string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            )
        else { return }
        NSWorkspace.shared.open(settings)
    }

    func check(
        rules: [ProtectedRules], page: URL, adultDomains: AdultDomainDatabase?,
        onPositiveRating: @escaping @MainActor () -> Void
    ) async -> Outcome {
        var checkedRating = false
        defer { if !checkedRating { ratings.resetNavigation() } }
        func matches(_ url: URL) -> Bool {
            BrowserURLMatcher.matches(url, rules: rules, adultDomains: adultDomains) {
                checkedRating = true
                return ratings.blocked(url, onPositive: onPositiveRating)
            }
        }
        func done(_ status: String) -> Outcome { Outcome(status: status, mayHaveRedirected: false) }
        let trusted = AXIsProcessTrusted()
        let rulesApply = rules.contains {
            !$0.allBlockedDomains.isEmpty || !$0.blockedURLPatterns.isEmpty || $0.blocksAdultWebsites
        }
        let front = NSWorkspace.shared.frontmostApplication
        let browser = front?.bundleIdentifier.map(browserIdentifiers().contains) == true ? front : nil
        recovery.beginCheck(browser: browser, rulesApply: trusted && rulesApply)
        guard trusted else { return done("Allow Hard Pause Browser Protection in Accessibility.") }
        guard rulesApply else { return done("Connected · no website rules apply.") }
        guard let browser else { return done("Connected · open a browser to check its current tab.") }

        let pid = browser.processIdentifier
        let application = AXUIElementCreateApplication(pid)
        // A browser that stops responding must not block every other check.
        AXUIElementSetMessagingTimeout(application, 1)
        // Some browsers build a web area only after a client asks for it.
        AXUIElementSetAttributeValue(application, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        var focused: CFTypeRef?
        let result = AXUIElementCopyAttributeValue(application, kAXFocusedWindowAttribute as CFString, &focused)
        if result == .noValue {
            recovery.resolved(browser)
            return done("Connected · open a browser window to check its current tab.")
        }
        let window = Self.element(focused)
        guard let window, let target = Self.scan(window: window, pid: pid) else {
            recovery.failed(in: browser, window: window ?? application) {
                Self.requestEnhancedAccess(application)
            }
            return done(recovery.warning ?? "Trying to read the current tab…")
        }
        recovery.resolved(browser)
        guard target.url != page, matches(target.url) else {
            if adultDomains == nil && rules.contains(where: \.blocksAdultWebsites) {
                return done("Adult website list unavailable · check Settings")
            }
            return done("Checking current tab")
        }

        // Re-read every mutable reference immediately before changing the browser. A tab switch,
        // navigation, window change, or focus change makes this check a no-op until the next change.
        guard let current = NSWorkspace.shared.frontmostApplication,
            current.processIdentifier == pid,
            let currentWindow = Self.element(Self.attribute(application, kAXFocusedWindowAttribute)),
            CFEqual(currentWindow, window),
            let currentTarget = Self.scan(window: currentWindow, pid: pid),
            currentTarget.tab == target.tab,
            currentTarget.url.absoluteString == target.url.absoluteString,
            matches(currentTarget.url)
        else { return done("The browser changed before the blocked page could be redirected.") }

        if let address = currentTarget.address, !Self.isBeingEdited(address, application: application),
            Self.focusAndSet(address, value: page.absoluteString, pid: pid)
        {
            let submitted = Self.submit(address, pid: pid)
            return Outcome(
                status: submitted ? "Redirected blocked page." : "Cannot open the local pause page.",
                mayHaveRedirected: true)
        }
        // Without a usable address field, open the pause page in a new tab in front of the blocked page.
        if let lastNewTab, lastNewTab.pid == pid, lastNewTab.url == currentTarget.url,
            Date().timeIntervalSince(lastNewTab.at) < 5
        {
            return Outcome(status: "Redirected blocked page.", mayHaveRedirected: true)
        }
        guard let applicationURL = browser.bundleURL else { return done("Cannot open the local pause page.") }
        lastNewTab = (pid, currentTarget.url, Date())
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        do {
            _ = try await NSWorkspace.shared.open(
                [page], withApplicationAt: applicationURL, configuration: configuration)
            return Outcome(status: "Redirected blocked page.", mayHaveRedirected: true)
        } catch {
            return done("Cannot open the local pause page.")
        }
    }

    static func requestEnhancedAccess(_ application: AXUIElement) {
        let enhanced = "AXEnhancedUserInterface"
        guard attribute(application, enhanced) as? Bool != true else { return }
        AXUIElementSetAttributeValue(application, enhanced as CFString, kCFBooleanTrue)
    }

    /// Only the foreground tab is available through Accessibility. Other tabs keep handoff closed.
    func migratePausePage(from oldPage: URL, to newPage: URL) async -> Bool {
        guard AXIsProcessTrusted(),
            let browser = NSWorkspace.shared.frontmostApplication,
            let identifier = browser.bundleIdentifier, browserIdentifiers().contains(identifier)
        else { return false }
        let pid = browser.processIdentifier
        let application = AXUIElementCreateApplication(pid)
        // A browser that stops responding must not block every other check.
        AXUIElementSetMessagingTimeout(application, 1)
        guard let window = Self.element(Self.attribute(application, kAXFocusedWindowAttribute)),
            let target = Self.scan(window: window, pid: pid), let tab = target.tab, let address = target.address,
            target.url == oldPage,
            !Self.isBeingEdited(address, application: application),
            let current = NSWorkspace.shared.frontmostApplication,
            current.processIdentifier == pid,
            let currentWindow = Self.element(Self.attribute(application, kAXFocusedWindowAttribute)),
            CFEqual(currentWindow, window),
            let currentTarget = Self.scan(window: currentWindow, pid: pid),
            currentTarget.tab == tab,
            let currentAddress = currentTarget.address, CFEqual(currentAddress, address),
            currentTarget.url == oldPage,
            !Self.isBeingEdited(currentAddress, application: application),
            Self.focusAndSet(currentAddress, value: newPage.absoluteString, pid: pid)
        else { return false }
        guard Self.submit(currentAddress, pid: pid) else { return false }
        // Sending a navigation event does not prove that the old tab loaded the new page.
        // Keep checking the original document so a tab switch cannot confirm a different tab.
        for _ in 0..<20 {
            guard let active = NSWorkspace.shared.frontmostApplication,
                active.processIdentifier == pid,
                let focusedWindow = Self.element(Self.attribute(application, kAXFocusedWindowAttribute)),
                CFEqual(focusedWindow, window)
            else { return false }
            if let loaded = Self.scan(window: focusedWindow, pid: pid), loaded.tab == tab, loaded.url == newPage {
                return true
            }
            try? await Task.sleep(for: .milliseconds(100))
        }
        return false
    }

    struct Target {
        let url: URL
        // A window can outlive a tab switch. Handoff needs an identity that belongs to the tab.
        let tab: AXUIElement?
        let address: AXUIElement?
    }

    static func scan(
        window: AXUIElement, pid: pid_t, read: (AXUIElement, String) -> CFTypeRef? = attribute
    ) -> Target? {
        guard belongsToProcess(window, pid: pid) else { return nil }
        var queue = [window]
        var next = 0
        var visited = Set<AXUIElement>()
        var webArea: AXUIElement?
        var selectedTab: AXUIElement?
        var address: AXUIElement?

        while next < queue.count, next < scanLimit, webArea == nil || address == nil {
            let element = queue[next]
            next += 1
            guard visited.insert(element).inserted, belongsToProcess(element, pid: pid) else { continue }

            let role = string(read(element, kAXRoleAttribute))
            if role == webAreaRole {
                if url(from: read(element, kAXURLAttribute)) != nil {
                    webArea = webArea ?? element
                } else if let children = elements(read(element, kAXChildrenAttribute)) {
                    // Ladybird puts the page's web area in a scroll area inside a web area without a URL.
                    queue.append(
                        contentsOf: children.filter {
                            [webAreaRole, kAXScrollAreaRole].contains(string(read($0, kAXRoleAttribute)))
                        })
                }
                // Page content is large and cannot contain the browser toolbar address field.
                continue
            }
            if role == kAXRadioButtonRole, read(element, kAXSelectedAttribute) as? Bool == true,
                string(read(element, kAXSubroleAttribute)) == NSAccessibility.Subrole.tabButtonSubrole.rawValue
            {
                selectedTab = element
            }
            if address == nil, role == kAXComboBoxRole || role == kAXTextFieldRole,
                isAddressField(element, read: read)
            {
                address = element
            }
            if let children = elements(read(element, kAXChildrenAttribute)) {
                queue.append(contentsOf: children)
            }
        }
        if let webArea, let url = url(from: read(webArea, kAXURLAttribute)) {
            return Target(url: url, tab: webArea, address: address)
        }
        // Chromium browsers can expose the current URL on the window without building a web area.
        guard let url = url(from: read(window, kAXDocumentAttribute)) else { return nil }
        return Target(url: url, tab: selectedTab, address: address)
    }

    private static func isAddressField(_ element: AXUIElement, read: (AXUIElement, String) -> CFTypeRef?) -> Bool {
        let text = [kAXIdentifierAttribute, kAXTitleAttribute, kAXDescriptionAttribute, kAXHelpAttribute]
            .compactMap { string(read(element, $0)) }
            .joined(separator: " ")
            .lowercased()
        return ["address", "location", "urlbar", "url bar", "enter url", "search or enter", "smart search"].contains {
            text.contains($0)
        }
    }

    private static func isBeingEdited(
        _ address: AXUIElement,
        application: AXUIElement
    ) -> Bool {
        if (attribute(address, kAXFocusedAttribute) as? Bool) == true { return true }
        guard let focused = element(attribute(application, kAXFocusedUIElementAttribute)) else {
            return false
        }
        if CFEqual(focused, address) { return true }

        // Some browsers report a text child of the address field as the focused element.
        var queue = elements(attribute(address, kAXChildrenAttribute)) ?? []
        var next = 0
        var visited = Set<CFHashCode>()
        while next < queue.count, visited.count < 16 {
            let element = queue[next]
            next += 1
            guard visited.insert(CFHash(element)).inserted else { continue }
            if CFEqual(element, focused) { return true }
            if string(attribute(element, kAXRoleAttribute)) != webAreaRole,
                let children = elements(attribute(element, kAXChildrenAttribute))
            {
                queue.append(contentsOf: children)
            }
        }
        return false
    }

    private static func focusAndSet(_ element: AXUIElement, value: String, pid: pid_t) -> Bool {
        // Qt browsers such as Ladybird ignore new text until a key edits it, so type the last character.
        let needsTyping = string(attribute(element, kAXIdentifierAttribute))?.hasPrefix("QApplication.") == true
        var settable = DarwinBoolean(false)
        guard AXUIElementIsAttributeSettable(element, kAXValueAttribute as CFString, &settable) == .success,
            settable.boolValue,
            AXUIElementSetAttributeValue(
                element,
                kAXFocusedAttribute as CFString,
                kCFBooleanTrue
            ) == .success,
            AXUIElementSetAttributeValue(
                element,
                kAXValueAttribute as CFString,
                (needsTyping ? String(value.dropLast()) : value) as CFString
            ) == .success
        else {
            return false
        }
        return !needsTyping || press(0, typing: String(value.suffix(1)), pid: pid)
    }

    private static func press(_ key: CGKeyCode, typing text: String? = nil, pid: pid_t) -> Bool {
        let events = [true, false].compactMap {
            CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: $0)
        }
        guard events.count == 2 else { return false }
        for event in events {
            event.flags = []
            if let text {
                let characters = Array(text.utf16)
                event.keyboardSetUnicodeString(stringLength: characters.count, unicodeString: characters)
            }
            event.postToPid(pid)
        }
        return true
    }

    private static func submit(_ element: AXUIElement, pid: pid_t) -> Bool {
        var rawActions: CFArray?
        if AXUIElementCopyActionNames(element, &rawActions) == .success,
            let actions = rawActions as? [String],
            actions.contains(kAXConfirmAction)
        {
            return AXUIElementPerformAction(element, kAXConfirmAction as CFString) == .success
        }

        return press(returnKeyCode, pid: pid)
    }

    private nonisolated static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else {
            return nil
        }
        return value
    }

    private static func element(_ value: CFTypeRef?) -> AXUIElement? {
        guard let value, CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        return unsafeBitCast(value, to: AXUIElement.self)
    }

    private static func elements(_ value: CFTypeRef?) -> [AXUIElement]? {
        guard let values = value as? [Any] else { return nil }
        return values.compactMap { element($0 as CFTypeRef) }
    }

    private static func string(_ value: CFTypeRef?) -> String? {
        if let value = value as? String { return value }
        if let value = value as? URL { return value.absoluteString }
        return nil
    }

    private static func url(from value: CFTypeRef?) -> URL? {
        guard let text = string(value), let url = URL(string: text), url.scheme != nil else { return nil }
        return url
    }

    private static func belongsToProcess(_ element: AXUIElement, pid: pid_t) -> Bool {
        var owner = pid_t()
        return AXUIElementGetPid(element, &owner) == .success && owner == pid
    }
}

/// Wakes browser checks when the front app, window, tab title, or page load changes, instead of polling.
/// It watches only the front browser, so other apps cause no work.
@MainActor
final class BrowserActivityMonitor {
    private static let notifications = [
        kAXFocusedWindowChangedNotification, kAXMainWindowChangedNotification, kAXTitleChangedNotification,
        "AXLoadComplete",
    ]
    private let isBrowser: (String) -> Bool
    private let onChange: () -> Void
    private var observer: AXObserver?
    private var observedPID: pid_t?
    private var tokens: [NSObjectProtocol] = []

    init(isBrowser: @escaping (String) -> Bool, onChange: @escaping () -> Void) {
        self.isBrowser = isBrowser
        self.onChange = onChange
        let center = NSWorkspace.shared.notificationCenter
        for name in [
            NSWorkspace.didActivateApplicationNotification, NSWorkspace.didLaunchApplicationNotification,
            NSWorkspace.didTerminateApplicationNotification,
        ] {
            tokens.append(
                center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated { self?.frontmostChanged() }
                })
        }
        frontmostChanged()
    }

    private func frontmostChanged() {
        let front = NSWorkspace.shared.frontmostApplication
        observe(front.flatMap { $0.bundleIdentifier.map(isBrowser) == true ? $0.processIdentifier : nil })
        onChange()
    }

    private func observe(_ pid: pid_t?) {
        guard pid != observedPID else { return }
        if let observer {
            CFRunLoopRemoveSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(observer), .defaultMode)
        }
        observer = nil
        observedPID = nil
        guard let pid, AXIsProcessTrusted() else { return }
        var created: AXObserver?
        let callback: AXObserverCallback = { _, _, _, context in
            guard let context else { return }
            let monitor = Unmanaged<BrowserActivityMonitor>.fromOpaque(context).takeUnretainedValue()
            MainActor.assumeIsolated { monitor.onChange() }
        }
        guard AXObserverCreate(pid, callback, &created) == .success, let created else { return }
        let application = AXUIElementCreateApplication(pid)
        let context = Unmanaged.passUnretained(self).toOpaque()
        for name in Self.notifications {
            AXObserverAddNotification(created, application, name as CFString, context)
        }
        CFRunLoopAddSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(created), .defaultMode)
        observer = created
        observedPID = pid
    }
}
