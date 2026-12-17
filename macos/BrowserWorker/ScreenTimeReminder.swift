import AppKit
import SwiftUI
import UserNotifications

struct ScreenTimeReminderView: View {
    let action: ScreenTimeReminderAction
    let snooze: () -> Void
    let restore: () -> Void

    var body: some View {
        ScreenTimeMessage(
            title: "Screen Time protection was removed outside Hard Pause",
            detail: "You set up this protection. Restore it to keep your plan working."
        ) {
            Button("Remind me in 10 minutes", action: snooze).buttonStyle(PauseButtonStyle())
            Button(action.title, action: restore).buttonStyle(PauseButtonStyle(primary: true))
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
    private let appURL = URL(fileURLWithPath: "/Applications/HardPause.app")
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
            snoozedUntil = nil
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
        let host = NSHostingView(rootView: reminderView)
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

    private var action: ScreenTimeReminderAction {
        let running = NSRunningApplication.runningApplications(withBundleIdentifier: "org.hardpause.app")
        let url = running.first?.bundleURL ?? appURL
        let info = CFBundleCopyInfoDictionaryForURL(url as CFURL) as? [String: Any]
        return ScreenTimeReminderAction(
            appBuild: info?["CFBundleVersion"] as? String, workerBuild: ReleaseVersion.build)
    }

    private var reminderView: ScreenTimeReminderView {
        ScreenTimeReminderView(
            action: action, snooze: { [weak self] in self?.snooze() },
            restore: { [weak self] in self?.restore() })
    }

    private func show() {
        guard let panel else { return }
        // Never take focus from a running Screen Time step; try again after it settles.
        guard !ScreenTimeAutomationActivity.shared.isBusy else { return snooze(for: 65) }
        (panel.contentView as? NSHostingView<ScreenTimeReminderView>)?.rootView = reminderView
        wake?.cancel()
        snoozedUntil = nil
        panel.center()
        panel.orderFrontRegardless()
    }

    private func snooze(for seconds: Int = 600) {
        guard panel != nil else { return }
        panel?.orderOut(nil)
        wake?.cancel()
        let delay = max(TimeInterval(seconds), snoozedUntil?.timeIntervalSinceNow ?? 0)
        snoozedUntil = Date().addingTimeInterval(delay)
        wake = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(delay)) } catch { return }
            self?.show()
        }
    }

    private func restore() {
        let url = action.url
        snooze()
        openingRestore = true
        Task {
            do {
                _ = try await NSWorkspace.shared.open(
                    [url],
                    withApplicationAt: appURL,
                    configuration: NSWorkspace.OpenConfiguration())
            } catch { show() }
            openingRestore = false
        }
    }

    private func notify() async {
        let center = UNUserNotificationCenter.current()
        guard !ScreenTimeAutomationActivity.shared.isBusy,
            (try? await center.requestAuthorization(options: [.alert])) == true,
            !ScreenTimeAutomationActivity.shared.isBusy, panel != nil
        else { return }
        let content = UNMutableNotificationContent()
        content.title = "Screen Time protection was removed outside Hard Pause"
        content.body = "You set up this protection. Restore it to keep your plan working."
        try? await center.add(UNNotificationRequest(identifier: notificationID, content: content, trigger: nil))
    }
}
