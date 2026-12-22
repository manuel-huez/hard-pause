import AppKit
import SwiftUI

extension NSPanel {
    /// A borderless message that floats over every space and full-screen app without taking focus.
    static func message(_ view: some View) -> NSPanel {
        let panel = NSPanel(
            contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered, defer: false)
        let host = NSHostingView(rootView: view)
        panel.contentView = host
        panel.setContentSize(host.fittingSize)
        host.wantsLayer = true
        host.layer?.cornerRadius = 24
        host.layer?.masksToBounds = true
        panel.backgroundColor = .clear
        panel.isOpaque = false
        panel.hasShadow = true
        panel.isMovableByWindowBackground = true
        panel.hidesOnDeactivate = false
        panel.level = .floating
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        return panel
    }
}

/// Tells the user, in the center of the screen, that website rules may not work in a browser.
@MainActor
final class BrowserNotice {
    private static let repeatInterval: Duration = .seconds(300)
    private var panel: NSPanel?
    private var shown: (browser: NSRunningApplication, at: ContinuousClock.Instant)?

    /// Shows the message each time the user switches to an unreadable browser, and every five minutes
    /// while they stay. `front` is that browser. The panel never becomes the front app.
    func update(front: NSRunningApplication?, now: ContinuousClock.Instant = .now) {
        guard let front else {
            shown = nil
            return
        }
        if let shown, shown.browser == front, now < shown.at.advanced(by: Self.repeatInterval) { return }
        shown = (front, now)
        show(browser: front.localizedName ?? "this browser")
    }

    private func show(browser: String) {
        hide()
        let panel = NSPanel.message(
            PauseMessage(
                title: "Hard Pause cannot check pages in \(browser)",
                detail: "Some website rules may not work there. Your plan is still active. Use another browser."
            ) {
                Button("OK") { [weak self] in self?.hide() }.buttonStyle(PauseButtonStyle(primary: true))
            }
            .frame(width: 520, height: 380))
        self.panel = panel
        panel.center()
        panel.orderFrontRegardless()
    }

    func hide() {
        panel?.orderOut(nil)
        panel = nil
    }
}
