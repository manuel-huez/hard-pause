#!/usr/bin/env swift
import Foundation

#if SCREEN_TIME_PROBE
    import AppKit
    import ApplicationServices

    struct ProbeError: LocalizedError {
        let message: String
        var errorDescription: String? { message }
        init(_ message: String) { self.message = message }
    }

    let strings = ScreenTimeUIStrings.installed

    func nodes(_ root: AXUIElement) -> [AXUIElement] {
        ScreenTimeAX.structure(root).map(\.node)
    }

    func isSheet(_ node: AXUIElement) -> Bool {
        ScreenTimeAX.attribute(node, kAXRoleAttribute) as? String == kAXSheetRole
            || ScreenTimeAX.attribute(node, kAXSubroleAttribute) as? String == kAXDialogSubrole
    }

    func press(_ node: AXUIElement) throws {
        var pid: pid_t = 0
        guard AXUIElementGetPid(node, &pid) == .success, ScreenTimeAX.isScreenTimeProcess(pid),
            AXUIElementPerformAction(node, kAXPressAction as CFString) == .success
        else { throw ProbeError("Could not navigate in System Settings.") }
    }

    func window() -> AXUIElement? {
        guard let app = ScreenTimeAX.application,
            let value = ScreenTimeAX.attribute(app, kAXMainWindowAttribute),
            CFGetTypeID(value) == AXUIElementGetTypeID()
        else { return nil }
        return (value as! AXUIElement)
    }

    func probe() throws {
        guard AXIsProcessTrusted() else { throw ProbeError("The terminal needs Accessibility access.") }
        if let current = window(), nodes(current).contains(where: isSheet) {
            throw ProbeError("A sheet is already open. Left it untouched.")
        }
        guard NSWorkspace.shared.open(ScreenTimeAX.settingsURL) else { throw ProbeError("Cannot open Screen Time.") }
        let deadline = Date().addingTimeInterval(10)
        var returned = false
        while Date() < deadline {
            Thread.sleep(forTimeInterval: 0.4)
            guard let main = window() else { continue }
            let pane = nodes(main)
            guard !pane.contains(where: isSheet) else { throw ProbeError("Unexpected sheet. Left it untouched.") }
            func identified(_ id: String) -> [AXUIElement] {
                pane.filter { ScreenTimeAX.attribute($0, kAXIdentifierAttribute) as? String == id }
            }
            let rows = identified("ManageScreenTimeRow")
            if rows.count == 1 {
                print("Screen Time\n" + ScreenTimeAX.snapshot(main, strings: strings))
                try press(rows[0])
                Thread.sleep(forTimeInterval: 1)
                guard let page = window() else { throw ProbeError("Missing management window.") }
                let controls = nodes(page)
                let sheets = controls.filter(isSheet)
                print("Passcode & Management\n" + ScreenTimeAX.snapshot(page, strings: strings))
                if let sheet = sheets.first {
                    let close = nodes(sheet).filter { node in
                        if ScreenTimeAX.attribute(node, kAXSubroleAttribute) as? String == kAXCloseButtonSubrole {
                            return true
                        }
                        return ScreenTimeAX.canPress(node)
                            && ScreenTimeAX.labels(node, read: ScreenTimeAX.attribute, for: .diagnostic)
                                .contains { strings.matches($0, keys: ["Close"]) || $0 == "Close" }
                    }
                    guard sheets.count == 1, close.count == 1 else {
                        throw ProbeError("Could not identify a unique Close button.")
                    }
                    try press(close[0])
                } else if controls.contains(where: {
                    ScreenTimeAX.attribute($0, kAXIdentifierAttribute) as? String == "ManageScreenTimeRow"
                }) {
                    throw ProbeError("The management page did not open.")
                }
                return
            }
            if !returned, !identified("share-across-devices-toggle").isEmpty,
                identified("chevron.backward").count == 1
            {
                try press(identified("chevron.backward")[0])
                returned = true
            }
        }
        if let main = window() { print("Screen Time\n" + ScreenTimeAX.snapshot(main, strings: strings)) }
        throw ProbeError("Could not identify the Passcode & Management row.")
    }

    do {
        try probe()
    } catch {
        FileHandle.standardError.write(Data("\(error.localizedDescription)\n".utf8))
        exit(1)
    }
#else
    // Swift scripts compile only their first file. Run this script with the worker's shared AX source.
    let script = URL(fileURLWithPath: #filePath)
    let shared = script.deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("macos/BrowserWorker/ScreenTimeAX.swift")
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/bin/swift")
    process.arguments = ["-D", "SCREEN_TIME_PROBE", "-"]
    let input = Pipe()
    process.standardInput = input
    let source =
        try String(contentsOf: shared, encoding: .utf8) + "\n"
        + String(contentsOf: script, encoding: .utf8).drop(while: { $0 != "\n" })
    try process.run()
    input.fileHandleForWriting.write(Data(source.utf8))
    try input.fileHandleForWriting.close()
    process.waitUntilExit()
    exit(process.terminationStatus)
#endif
