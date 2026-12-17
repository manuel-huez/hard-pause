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
                Text(coverage).font(.headline)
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
        HStack {
            ForEach(AppModel.UpdateStep.allCases, id: \.self) { step in
                if step != .download { Image(systemName: "chevron.right") }
                Text(step.rawValue)
                    .fontWeight(step == progress.step ? .bold : .regular)
                    .foregroundStyle(step == progress.step ? PauseTheme.coral : PauseTheme.muted)
            }
        }
        .font(.callout)
        switch progress {
        case .running(let step):
            ProgressView(step == .access ? "Checking browser access…" : step.rawValue + "…")
                .controlSize(.small)
        case .needsAccess:
            access
            Text("The update will continue automatically.").foregroundStyle(PauseTheme.muted)
        case .failed(_, let message):
            Text(message)
            Button("Retry update") { updater.retryUpdate() }
        }
    }
}
