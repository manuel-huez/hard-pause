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
            case .unknown:
                ServiceConnectionBanner()
            case .needsAction(let actions):
                Text(coverage).font(.headline)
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

    private var coverage: String {
        guard model.serviceIsHealthy else { return "Protection could not be confirmed." }
        let service =
            model.activeBlocks.isEmpty
            ? "No plans are active."
            : model.snapshot?.effectiveRestrictions.blockedDomains.isEmpty == false
                ? "Website blocks are on." : "The protection service is running."
        if model.browserChecksReady { return service + " Browser checks are on." }
        if model.needsBrowserAccess {
            return service + " Browser checks are off until you allow access."
        }
        return service + " Browser checks could not be confirmed."
    }

    @ViewBuilder private func actionRow(_ action: AppModel.ProtectionAction) -> some View {
        switch action {
        case .retryService:
            if let issue = model.snapshot?.protection.issues.first { Text(issue.message) }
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
            access
        case .retryBrowsers:
            Button("Retry browser checks") {
                Task {
                    await model.probeBrowserWorkerReadiness()
                    await model.refreshSetup()
                }
            }
        case .screenTime:
            if model.appleProtection.needsRestore {
                Text("Screen Time protection was removed outside Hard Pause.")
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

    private var access: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Allow Hard Pause Browser Protection in Accessibility")
            Button("Open Accessibility Settings") {
                Task { await model.connectBrowser(BrowserWorkerIdentity.accessEntry) }
            }
            .disabled(model.connectingBrowserID != nil)
        }
    }

    @ViewBuilder private func update(_ progress: AppModel.UpdateProgress) -> some View {
        let steps = AppModel.UpdateStep.allCases
        let current = steps.firstIndex(of: progress.step) ?? 0
        VStack(alignment: .leading, spacing: 6) {
            Text(updateTitle(progress)).font(PauseFont.display(24))
            Text(updateDetail(progress)).font(PauseFont.body(14)).foregroundStyle(PauseTheme.muted)
        }
        HStack(spacing: 10) {
            ForEach(Array(steps.enumerated()), id: \.element) { index, step in
                if index > 0 {
                    Capsule()
                        .fill(index <= current ? PauseTheme.coral : PauseTheme.stroke)
                        .frame(width: 18, height: 2)
                }
                HStack(spacing: 6) {
                    stepMarker(index: index, current: current, progress: progress)
                    Text(step.rawValue)
                        .font(PauseFont.body(13))
                        .foregroundStyle(index <= current ? PauseTheme.ink : PauseTheme.muted)
                }
            }
        }
        .padding(.top, 4)
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.25), value: progress)
        switch progress {
        case .running:
            EmptyView()
        case .needsAccess:
            Button("Open Accessibility Settings") {
                Task { await model.connectBrowser(BrowserWorkerIdentity.accessEntry) }
            }
            .disabled(model.connectingBrowserID != nil)
        case .failed:
            Button("Retry update") { updater.retryUpdate() }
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
        case .failed: "The update did not finish"
        case .needsAccess: "One step needs you"
        case .running: "Updating Hard Pause"
        }
    }

    private func updateDetail(_ progress: AppModel.UpdateProgress) -> String {
        switch progress {
        case .failed(_, let message): message
        case .needsAccess:
            "Allow Hard Pause Browser Protection in Accessibility. The update continues by itself."
        case .running(.download): "Downloading the new version…"
        case .running(.protection): "Installing the new protection. Your blocks stay on."
        case .running(.access): "Checking browser access…"
        case .running(.restart): "Restarting Hard Pause…"
        }
    }
}
