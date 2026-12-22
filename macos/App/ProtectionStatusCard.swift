import SwiftUI

struct ProtectionStatusCard: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var updater: AppUpdater
    var showsAllActions = false
    @State private var showsSetup = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            switch model.protectionStatus {
            case .protected:
                Text(readyTitle).font(PauseFont.display(24))
                if model.activeBlocks.isEmpty {
                    Text("No plans are active.").foregroundStyle(PauseTheme.muted)
                }
                DeviceSyncLine()
            case .unknown:
                ServiceConnectionBanner()
            case .needsAction(let actions):
                if let first = actions.first {
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                        Text(problemTitle(first)).font(PauseFont.display(24))
                    }
                    Text(problemDetail(first)).font(PauseFont.body(14))
                    if let stillOn { Text(stillOn).font(PauseFont.body(13)).foregroundStyle(PauseTheme.muted) }
                }
                ForEach(Array(actions.prefix(showsAllActions ? actions.count : 1)), id: \.self) { action in
                    actionRow(action)
                }
            case .updating(let progress):
                update(progress)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .buttonStyle(PauseButtonStyle(primary: true))
        .settingsPanel()
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.2), value: model.protectionStatus)
        .sheet(isPresented: $showsSetup) {
            AppleProtectionSetupView(model: model.appleProtection)
        }
    }

    private var readyTitle: String {
        if model.activeBlocks.isEmpty { return "Protection is ready." }
        if model.activeBlocks.contains(where: {
            if case .breakActive = $0.phase { return true }
            return false
        }) {
            return "A break is active."
        }
        return "Your pause is active."
    }

    /// What keeps working while an action is pending, so a problem never reads as "all good".
    private var stillOn: String? {
        guard model.serviceIsHealthy, !model.activeBlocks.isEmpty else { return nil }
        var parts: [String] = []
        if model.snapshot?.effectiveRestrictions.blockedDomains.isEmpty == false { parts.append("domain blocks") }
        if model.browserChecksReady { parts.append("browser checks") }
        guard !parts.isEmpty else { return nil }
        return "Still on: " + parts.joined(separator: " and ") + "."
    }

    private func problemTitle(_ action: AppModel.ProtectionAction) -> String {
        switch action {
        case .retryService: "Protection needs a check"
        case .finishUpdate: "Finish the app update"
        case .updateProtection: "Protection needs an update"
        case .allowAccess: "Browser checks are off"
        case .retryBrowsers: "Browser checks could not be confirmed"
        case .unreadableBrowser(let warning): warning
        case .screenTime:
            model.appleProtection.needsRestore ? "Screen Time protection is off" : "Screen Time needs an update"
        case .enableLogin: "Hard Pause does not start at login"
        }
    }

    private func problemDetail(_ action: AppModel.ProtectionAction) -> String {
        switch action {
        case .retryService:
            model.snapshot?.protection.issues.first?.message ?? "The protection service reported a problem."
        case .finishUpdate: "The protection service is newer than this app."
        case .updateProtection: "This app has a newer protection service. One administrator approval is needed."
        case .allowAccess: "Allow Hard Pause Browser Protection in Accessibility to turn them back on."
        case .retryBrowsers: "Hard Pause Browser Protection did not answer."
        case .unreadableBrowser:
            "Some website rules may not apply. Return to the browser and open a webpage. Hard Pause will check again."
        case .screenTime:
            model.appleProtection.needsRestore
                ? "It was removed outside Hard Pause. Restore it to keep your plan working."
                : "Apply your plan's latest rules to Screen Time."
        case .enableLogin: "Turn it on so protection starts again after a restart."
        }
    }

    @ViewBuilder private func actionRow(_ action: AppModel.ProtectionAction) -> some View {
        switch action {
        case .retryService:
            Button("Retry protection check") { Task { await model.refresh() } }
        case .finishUpdate:
            Button("Finish the app update") { updater.checkForUpdates() }
        case .updateProtection:
            if model.isInstallingService {
                ProgressView("Updating protection…")
            } else {
                Button("Update protection") { Task { await model.installService() } }
            }
        case .allowAccess:
            accessButton
        case .unreadableBrowser:
            EmptyView()
        case .retryBrowsers:
            Button("Retry browser checks") {
                Task {
                    await model.probeBrowserWorkerReadiness()
                    await model.refreshSetup()
                }
            }
        case .screenTime:
            if model.appleProtection.needsRestore {
                Button("Restore Screen Time protection") { model.appleProtection.requestAutomation(.repairProtection) }
            } else {
                Button("Continue Screen Time update") {
                    switch model.appleProtection.automationRequest {
                    case .setup, .inspectCode, nil: showsSetup = true
                    default: model.appleProtection.showAutomationConfirmation()
                    }
                }
            }
        case .enableLogin:
            Button("Start at login") { model.enableLoginStart() }
        }
    }

    private var accessButton: some View {
        Button("Open Accessibility Settings") {
            Task { await model.connectBrowser(BrowserWorkerIdentity.accessEntry) }
        }
        .disabled(model.connectingBrowserID != nil)
    }

    @ViewBuilder private func update(_ progress: AppModel.UpdateProgress) -> some View {
        let steps = AppModel.UpdateStep.allCases
        let current = steps.firstIndex(of: progress.step) ?? 0
        VStack(alignment: .leading, spacing: 6) {
            Text(updateTitle(progress)).font(PauseFont.display(24))
            Text(updateDetail(progress)).font(PauseFont.body(14)).foregroundStyle(PauseTheme.muted)
        }
        // Narrow windows keep every marker but label only the current step. Labels never wrap.
        ViewThatFits(in: .horizontal) {
            stepper(steps, current: current, progress: progress, labelAll: true)
            stepper(steps, current: current, progress: progress, labelAll: false)
        }
        .padding(.top, 4)
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.25), value: progress)
        switch progress {
        case .running, .downloadingProtection:
            EmptyView()
        case .downloading(let percent):
            ProgressView(value: Double(percent), total: 100)
        case .needsAccess:
            accessButton
        case .failed:
            if model.needsAppUpdate { Text("Finish the app update") }
            Button("Retry update") { updater.retryUpdate() }
        }
    }

    private func stepper(
        _ steps: [AppModel.UpdateStep], current: Int, progress: AppModel.UpdateProgress, labelAll: Bool
    ) -> some View {
        HStack(spacing: 5) {
            ForEach(Array(steps.enumerated()), id: \.element) { index, step in
                if index > 0 {
                    Capsule()
                        .fill(index <= current ? PauseTheme.coral : PauseTheme.stroke)
                        .frame(width: 12, height: 2)
                }
                HStack(spacing: 6) {
                    stepMarker(index: index, current: current, progress: progress)
                    if labelAll || index == current {
                        Text(step.rawValue)
                            .font(PauseFont.body(13))
                            .foregroundStyle(index <= current ? PauseTheme.ink : PauseTheme.muted)
                            .lineLimit(1)
                            .fixedSize()
                    }
                }
            }
        }
    }

    @ViewBuilder private func stepMarker(index: Int, current: Int, progress: AppModel.UpdateProgress) -> some View {
        Group {
            if index < current {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(PauseTheme.coral)
            } else if index > current {
                Image(systemName: "circle").foregroundStyle(PauseTheme.stroke)
            } else if case .failed = progress {
                Image(systemName: "exclamationmark.circle.fill").foregroundStyle(.orange)
            } else if case .needsAccess = progress {
                Image(systemName: "hand.raised.circle.fill").foregroundStyle(PauseTheme.coral)
            } else {
                ProgressView().controlSize(.mini)
            }
        }
        .frame(width: 16, height: 16)
    }

    private func updateTitle(_ progress: AppModel.UpdateProgress) -> String {
        switch progress {
        case .failed(let step, _): "\(step.rawValue) failed"
        case .needsAccess: "One step needs you"
        case .running, .downloadingProtection, .downloading: "Updating Hard Pause"
        }
    }

    private func updateDetail(_ progress: AppModel.UpdateProgress) -> String {
        switch progress {
        case .failed(_, let message): message
        case .needsAccess:
            "Allow Hard Pause Browser Protection in Accessibility. The update continues by itself."
        case .running(.prepare): "Checking for updates…"
        case .downloadingProtection: "Downloading the protection update…"
        case .running(.download): "Downloading…"
        case .downloading(let percent): "Downloading… \(percent)%"
        case .running(.protection): "Installing the new protection. Your blocks stay on."
        case .running(.access): "Checking browser access…"
        case .running(.install): "Installing…"
        case .running(.restart): "Restarting…"
        }
    }
}
