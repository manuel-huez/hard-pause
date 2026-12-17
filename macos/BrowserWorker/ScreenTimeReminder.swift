import AppKit
import SwiftUI
import UserNotifications

struct ScreenTimeReminderView: View {
    let snooze: () -> Void
    let restore: () -> Void

    var body: some View {
        ScreenTimeMessage(
            title: "Screen Time protection was removed outside Hard Pause",
            detail: "You set up this protection. Restore it to keep your plan working."
        ) {
            Button("Remind me in 10 minutes", action: snooze).buttonStyle(PauseButtonStyle())
            Button("Restore now", action: restore).buttonStyle(PauseButtonStyle(primary: true))
        }
        .frame(width: 520, height: 380)
    }
}

@MainActor
final class ScreenTimeReminder {
    private var panel: NSPanel?
    private var wake: Task<Void, Never>?
    private var openingRestore = false
    private var snoozedUntil: Date?
    private let notificationID = "screen-time-removed"

    init() {
        ScreenTimeAutomationActivity.shared.changed = { [weak self] running in
            // Hide during automation; check again a minute after it ends, if still needed.
            if running {
                self?.wake?.cancel()
                self?.panel?.orderOut(nil)
            } else {
                self?.snooze(for: 65)
            }
        }
    }

    func update(needed: Bool) {
        guard needed else {
            guard panel != nil else { return }
            wake?.cancel()
            wake = nil
            panel?.orderOut(nil)
            panel = nil
            openingRestore = false
            UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [notificationID])
            return
        }
        guard panel == nil else { return }
        let window = NSPanel(
            contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered, defer: false)
        let host = NSHostingView(
            rootView: ScreenTimeReminderView(
                snooze: { [weak self] in self?.snooze() },
                restore: { [weak self] in self?.restore() }))
        window.contentView = host
        window.setContentSize(host.fittingSize)
        window.contentView?.wantsLayer = true
        window.contentView?.layer?.cornerRadius = 24
        window.contentView?.layer?.masksToBounds = true
        window.backgroundColor = .clear
        window.isOpaque = false
        window.hasShadow = true
        window.isMovableByWindowBackground = true
        window.hidesOnDeactivate = false
        window.level = .floating
        window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel = window
        show()
        Task { await notify() }
    }

    func appOpened() {
        if openingRestore {
            openingRestore = false
            return
        }
        // A snooze holds until it ends, even when Hard Pause comes to the front.
        if let snoozedUntil, Date() < snoozedUntil { return }
        show()
    }

    private func show() {
        // Never take focus from a running Screen Time step; try again after it settles.
        guard !ScreenTimeAutomationActivity.shared.isBusy else { return snooze(for: 65) }
        wake?.cancel()
        snoozedUntil = nil
        panel?.center()
        panel?.orderFrontRegardless()
    }

    private func snooze(for seconds: Int = 600) {
        guard panel != nil else { return }
        panel?.orderOut(nil)
        wake?.cancel()
        snoozedUntil = Date().addingTimeInterval(TimeInterval(seconds))
        wake = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(seconds)) } catch { return }
            self?.show()
        }
    }

    private func restore() {
        guard let url = URL(string: "hardpause://restore-screen-time") else { return }
        snooze()
        openingRestore = true
        Task {
            do {
                _ = try await NSWorkspace.shared.open(
                    [url],
                    withApplicationAt: URL(fileURLWithPath: "/Applications/HardPause.app"),
                    configuration: NSWorkspace.OpenConfiguration())
            } catch { show() }
            openingRestore = false
        }
    }

    private func notify() async {
        let center = UNUserNotificationCenter.current()
        guard (try? await center.requestAuthorization(options: [.alert])) == true, panel != nil else { return }
        let content = UNMutableNotificationContent()
        content.title = "Screen Time protection was removed outside Hard Pause"
        content.body = "You set up this protection. Restore it to keep your plan working."
        try? await center.add(UNNotificationRequest(identifier: notificationID, content: content, trigger: nil))
    }
}
