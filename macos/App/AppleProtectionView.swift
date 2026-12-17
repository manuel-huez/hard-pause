import AppKit
import SwiftUI

struct ProBadge: View {
    var body: some View {
        Text("PRO")
            .font(.caption2.weight(.bold))
            .foregroundStyle(PauseTheme.coral)
            .padding(.horizontal, 7).padding(.vertical, 3)
            .background(PauseTheme.coral.opacity(0.12), in: Capsule())
            .accessibilityLabel("Pro feature")
    }
}

struct ScreenTimeBenefits: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Add Apple’s website restrictions, with a private code kept by Hard Pause.")
            Text(
                "Setup turns on Share Across Devices on this Mac. Your iPhone and iPad must use the same Apple Account and have sharing on. Check the restrictions on each device."
            )
            .foregroundStyle(PauseTheme.muted)
        }
        .fixedSize(horizontal: false, vertical: true)
    }
}

struct AppleProtectionCard: View {
    @ObservedObject var model: AppleProtectionModel
    var waitsForAppUpdate = false
    var canRemoveCode = false
    @State private var showsSetup = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Screen Time protection")
                    .font(PauseFont.display(18))
                ProBadge()
                Spacer()
                Text(stateLabel)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(needsAttention ? .orange : PauseTheme.muted)
            }
            Text(statusText)
                .foregroundStyle(PauseTheme.muted)
                .fixedSize(horizontal: false, vertical: true)
            if model.snapshot?.phase == .inactive {
                ScreenTimeBenefits().font(.callout)
            }
            actions
            if model.hasError, model.automationRequest == nil, let message = model.message {
                Text(message).font(.callout).foregroundStyle(.orange)
            }
            backupDetails
            if model.snapshot?.phase.hasConfirmedSystemPasscode == true {
                DisclosureGroup("Details") {
                    VStack(alignment: .leading, spacing: 10) {
                        if model.snapshot?.enablesAdultFilter == true {
                            Text("Apple’s adult filter and website limits stay on during breaks.")
                            if let websites = model.nativeWebsites {
                                websiteGroup("Restricted", entries: websites.restrictedEntries)
                                websiteGroup("Allowed", entries: websites.allowedEntries)
                            }
                        }
                        Text(
                            "Screen Time settings sync across devices on the same Apple Account when Share Across Devices is on."
                        )
                    }
                    .font(.caption).foregroundStyle(PauseTheme.muted)
                    .padding(.top, 8)
                }
            }
        }
        .task { await model.refresh() }
        .sheet(isPresented: $showsSetup) { AppleProtectionSetupView(model: model) }
        .screenTimeWebsiteOverwriteSheet(model: model, isActive: !showsSetup)
    }

    @ViewBuilder private var actions: some View {
        switch model.snapshot?.phase {
        case .inactive:
            Button("Set up Screen Time") { showsSetup = true }
                .buttonStyle(PauseButtonStyle(primary: true))
        case .pendingSetup:
            Button("Continue setup") { showsSetup = true }
                .buttonStyle(PauseButtonStyle(primary: true))
        case .active:
            if model.snapshot?.fullUnlockDelay != 0 {
                Button("Request to end protection") { Task { await model.requestEnd() } }
                    .buttonStyle(PauseButtonStyle())
            } else if canRemoveCode {
                Button("Remove unused Screen Time code") {
                    Task {
                        await model.requestEnd()
                        if model.snapshot?.phase == .readyForRelease { model.requestAutomation(.removeCode) }
                    }
                }
                .buttonStyle(PauseButtonStyle())
            }
        case .readyForRelease, .releaseInProgress:
            Button("Finish removing code") { model.requestAutomation(.removeCode) }
                .buttonStyle(PauseButtonStyle(primary: true))
        case nil:
            if model.hasError {
                Button("Retry connection") { Task { await model.refresh() } }
                    .buttonStyle(PauseButtonStyle())
            }
        case .waitingForFullUnlock: EmptyView()
        }
    }

    @ViewBuilder private var backupDetails: some View {
        switch model.backupStatus {
        case .restorable:
            Text("iCloud Keychain has a Screen Time code from another Mac that is still in use.")
                .font(.callout).foregroundStyle(PauseTheme.muted)
            Button("Restore protection on this Mac") { Task { await model.restoreFromBackup() } }
                .buttonStyle(PauseButtonStyle())
                .disabled(model.isBusy)
        case .saved:
            Text("The Screen Time code is saved in iCloud Keychain.")
                .font(.caption).foregroundStyle(PauseTheme.muted)
        case .unavailable(let reason):
            Text("The code is not backed up. \(reason)").font(.caption).foregroundStyle(.orange)
        case nil:
            EmptyView()
        }
        if model.snapshot?.phase == .inactive {
            if let code = model.lastCode {
                Text("Last removed code: \(code). Use it only on a device that still asks for a Screen Time code.")
                    .font(.callout).textSelection(.enabled)
            } else {
                Button("Show last removed code") { Task { await model.showLastCode() } }
                    .buttonStyle(.link)
                    .disabled(model.isBusy)
            }
        }
    }

    private var needsAttention: Bool {
        model.hasError || model.automationRequest != nil || model.snapshot?.phase == .pendingSetup
    }

    private var stateLabel: String {
        if waitsForAppUpdate, model.snapshot?.phase == .active, model.snapshot?.enablesAdultFilter == true {
            return "Waits for the app update"
        }
        if needsAttention { return "Needs attention" }
        switch model.snapshot?.phase {
        case .inactive: return "Not set up"
        case .active: return "On"
        case .waitingForFullUnlock: return "Waiting"
        case .readyForRelease, .releaseInProgress: return "Ending"
        case .pendingSetup: return "Setup incomplete"
        case nil: return "Checking"
        }
    }

    private var statusText: String {
        switch model.snapshot?.phase {
        case .inactive:
            return model.hasProAccess ? "Automatic setup is included with Pro." : "Automatic setup requires Pro."
        case .pendingSetup:
            return "The private code is saved. Finish setup so Hard Pause can verify it."
        case .active:
            if model.snapshot?.fullUnlockDelay == 0 {
                return canRemoveCode
                    ? "The code is ready for your next plan. No current plan needs it."
                    : "The code stays on until the last plan that uses Screen Time ends."
            }
            return
                "To remove the code, end all plans and wait \(duration(model.snapshot?.fullUnlockDelay)) after your request."
        case .waitingForFullUnlock:
            return "The code can be removed in \(duration(model.snapshot?.remainingDelay)), once all plans have ended."
        case .readyForRelease, .releaseInProgress:
            return "The wait is complete. Hard Pause can finish removing its code once all plans have ended."
        case nil:
            return "Connecting to saved Screen Time protection."
        }
    }

    private func duration(_ seconds: TimeInterval?) -> String {
        guard let seconds else { return "the saved waiting period" }
        return Duration.seconds(max(0, seconds)).formatted(.units(allowed: [.days, .hours, .minutes], width: .wide))
    }

    private func websiteGroup(_ title: String, entries: [String]) -> some View {
        DisclosureGroup("\(title) (\(entries.count))") {
            ForEach(entries, id: \.self) { Text($0).textSelection(.enabled) }
        }
    }
}

struct ScreenTimeWebsiteOverwriteView: View {
    @ObservedObject var model: AppleProtectionModel
    let overwrite: AppleWebsiteOverwrite

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Replace Apple website entries?")
                .font(PauseFont.display(24))
            Text(
                "These entries are in Screen Time but not in your current plans. Sync will remove them from Apple’s lists."
            )
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    entries("Restricted entries to remove", overwrite.restricted)
                    entries("Allowed entries to remove", overwrite.allowed)
                }.frame(maxWidth: .infinity, alignment: .leading)
            }
            Text("This opens System Settings. Leave the keyboard and mouse alone while it runs.")
                .font(.callout).foregroundStyle(PauseTheme.muted)
            HStack {
                Button("Keep Apple entries") { model.cancelWebsiteOverwrite() }
                    .buttonStyle(PauseButtonStyle())
                Spacer()
                Button("Replace and sync") {
                    Task { await model.syncWebsites(approving: overwrite, presentingResult: true) }
                }
                .buttonStyle(PauseButtonStyle(primary: true))
            }.disabled(model.isBusy)
        }
        .padding(24).frame(width: 520, height: 400)
        .background(PauseTheme.background)
        .interactiveDismissDisabled(model.isBusy)
    }

    private func entries(_ title: String, _ values: [String]) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("\(title) (\(values.count))").font(.headline)
            ForEach(values, id: \.self) { Text($0).textSelection(.enabled) }
        }
    }
}

struct AppleProtectionSetupView: View {
    @ObservedObject var model: AppleProtectionModel
    @Environment(\.dismiss) private var dismiss
    @State private var hasInspected = false
    @State private var showsCodeStep = false
    @FocusState private var codeIsFocused: Bool
    @State private var enableAdultFilter = true
    @State private var currentCode = ""
    @EnvironmentObject private var app: AppModel

    var body: some View {
        Group {
            if !model.hasProAccess && !isPending {
                VStack(alignment: .leading, spacing: 18) {
                    Text("Available with Pro")
                        .font(PauseFont.display(24))
                    Text("Automatic Screen Time setup requires a Pro license.")
                    HStack {
                        Spacer()
                        Button("OK") { dismiss() }.buttonStyle(PauseButtonStyle(primary: true))
                    }
                }
            } else if WorkerPermission.accessibility.confirmed(by: app.displayedWorker) || model.isBusy {
                setupSteps
            } else {
                accessibilityStep
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(24).frame(width: 540)
        .foregroundStyle(PauseTheme.ink)
        .background(PauseTheme.background)
        .interactiveDismissDisabled(model.isBusy || model.automationResult != nil)
        .modifier(
            ScreenTimeAutomationScreen(
                model: model, onCancel: { dismiss() },
                retrySetup: {
                    if model.setupNeedsCurrentCode || (!isPending && model.codeCheck == true) {
                        codeIsFocused = true
                    } else {
                        runSetup(retry: isPending)
                    }
                })
        )
        .onChange(of: model.codeCheck) { _, value in
            if value != nil { hasInspected = true }
        }
        .onChange(of: model.snapshot?.phase) { _, phase in
            if phase == .active { dismiss() }
        }
        .onDisappear { currentCode = "" }
    }

    private var accessibilityStep: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("Allow Hard Pause Browser Protection in Accessibility")
                .font(PauseFont.display(24))
            Text("This lets Hard Pause Browser Protection enter the private code and manage Screen Time.")
            Text("Setup will continue automatically.")
                .foregroundStyle(PauseTheme.muted)
            HStack {
                Button("Close") { dismiss() }.buttonStyle(PauseButtonStyle())
                Spacer()
                Button("Open Accessibility Settings") {
                    Task { await app.connectBrowser(BrowserWorkerIdentity.accessEntry) }
                }
                .buttonStyle(PauseButtonStyle(primary: true))
            }.disabled(model.isBusy)
        }
    }

    private var setupSteps: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text(setupTitle)
                    .font(PauseFont.display(24))
                ProBadge()
            }
            if isPending {
                Text(
                    "Hard Pause will check your progress and finish setup with the saved private code."
                )
                Text("This opens System Settings. Leave the keyboard and mouse alone while it runs.")
                    .font(.callout).foregroundStyle(PauseTheme.muted)
            } else if !hasInspected {
                ScreenTimeBenefits()
                Text(
                    "Setup opens System Settings. Leave the keyboard and mouse alone while it runs."
                )
                .font(.callout)
                .foregroundStyle(PauseTheme.muted)
            } else if !showsCodeStep {
                VStack(alignment: .leading, spacing: 16) {
                    restrictionOption(
                        "Filter adult websites", detail: "Use Apple’s filter and sync website limits.",
                        isOn: $enableAdultFilter)
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(PauseTheme.surface, in: RoundedRectangle(cornerRadius: 14))
                if enableAdultFilter {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("These restrictions stay on during plan breaks.")
                        Text("Before setup, turn on Content & Privacy in Screen Time.")
                    }
                    .font(.callout).foregroundStyle(PauseTheme.muted)
                }
            } else {
                if model.codeCheck == true {
                    codeEntry(
                        "Current Screen Time code",
                        detail: "Enter your current 4-digit code so Hard Pause can replace it.")
                } else {
                    Text("Hard Pause will create and keep a private Screen Time code for you.")
                }
                Text(restrictionSummary)
                    .font(.callout).foregroundStyle(PauseTheme.muted)
                Text("Setup opens System Settings. Look away if you do not want to see the new code.")
                    .font(.callout)
            }
            if isPending && model.setupNeedsCurrentCode {
                codeEntry(
                    "Current Screen Time code",
                    detail: "Enter your current 4-digit code so Hard Pause can finish setup."
                )
            }
            HStack {
                if showsCodeStep && !isPending {
                    Button("Back") { showsCodeStep = false }.buttonStyle(PauseButtonStyle())
                } else {
                    Button("Close") { dismiss() }.buttonStyle(PauseButtonStyle())
                }
                Spacer()
                if isPending {
                    Button("Continue setup") { runSetup(retry: true) }
                        .buttonStyle(PauseButtonStyle(primary: true))
                        .disabled(model.setupNeedsCurrentCode && !ScreenTimeCode.validCode(currentCode))
                } else if !hasInspected {
                    Button("Continue") {
                        Task {
                            await model.inspectSettings()
                            hasInspected = model.codeCheck != nil && !model.hasError
                        }
                    }
                    .buttonStyle(PauseButtonStyle(primary: true))
                } else if !showsCodeStep {
                    Button("Continue") { showsCodeStep = true }
                        .buttonStyle(PauseButtonStyle(primary: true))
                } else {
                    Button("Set private code") { runSetup(retry: false) }
                        .buttonStyle(PauseButtonStyle(primary: true))
                        .disabled(model.codeCheck == true && !ScreenTimeCode.validCode(currentCode))
                }
            }.disabled(model.isBusy)
        }
    }

    private var setupTitle: String {
        if isPending { return "Finish Screen Time setup" }
        if !hasInspected { return "Add Screen Time protection" }
        return showsCodeStep ? "Set the private code" : "Choose protection"
    }

    private var restrictionSummary: String {
        enableAdultFilter ? "Protects: adult websites." : "Keeps your current Screen Time restrictions."
    }

    private func restrictionOption(_ title: String, detail: String, isOn: Binding<Bool>) -> some View {
        Toggle(isOn: isOn) {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.body.weight(.medium))
                Text(detail).font(.callout).foregroundStyle(PauseTheme.muted)
            }
        }
        .toggleStyle(.checkbox)
    }

    private func codeEntry(_ title: String, detail: String) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title).font(.body.weight(.medium))
            Text(detail).font(.callout).foregroundStyle(PauseTheme.muted)
            SecureField("4 digits", text: $currentCode)
                .textFieldStyle(.plain)
                .font(.body)
                .multilineTextAlignment(.center)
                .frame(width: 120, height: 32)
                .background(PauseTheme.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay {
                    RoundedRectangle(cornerRadius: 8)
                        .stroke(
                            codeIsFocused ? PauseTheme.coral : PauseTheme.stroke, lineWidth: codeIsFocused ? 1.5 : 1)
                }
                .focused($codeIsFocused)
                .accessibilityLabel(title)
                .privacySensitive()
        }
        .task { codeIsFocused = true }
    }

    private var isPending: Bool { model.snapshot?.phase == .pendingSetup }

    private func runSetup(retry: Bool) {
        let oldCode = currentCode
        currentCode = ""
        Task {
            if retry {
                await model.continueSetup(existingPasscode: oldCode.isEmpty ? nil : oldCode)
            } else {
                await model.setUp(
                    enablesAdultFilter: enableAdultFilter,
                    existingPasscode: oldCode.isEmpty ? nil : oldCode)
            }
        }
    }
}

/// Cover the main window and any setup or plan sheet without discarding the draft.
struct ScreenTimeAutomationScreen: ViewModifier {
    @ObservedObject var model: AppleProtectionModel
    var onCancel: (() -> Void)?
    var retrySetup: (() -> Void)?

    func body(content: Content) -> some View {
        let blocked = model.isBusy || model.automationResult != nil
        content
            .disabled(blocked)
            .accessibilityHidden(blocked)
            .overlay {
                if blocked {
                    VStack(spacing: 16) {
                        if let activity = model.activity {
                            ProgressView()
                            Text(activity.label).font(PauseFont.display(24))
                            Text("Leave the keyboard and mouse alone.").foregroundStyle(PauseTheme.muted)
                        } else if let result = model.automationResult {
                            switch result {
                            case .success(let message):
                                Image(systemName: "checkmark.circle").font(.largeTitle).foregroundStyle(
                                    PauseTheme.coral)
                                Text(message).font(PauseFont.display(22))
                                Button("Done") { model.dismissAutomationResult() }
                                    .buttonStyle(PauseButtonStyle(primary: true))
                            case .failure(let message):
                                Text("Screen Time needs attention").font(PauseFont.display(22))
                                Text(message).foregroundStyle(PauseTheme.muted)
                                HStack {
                                    Button("Cancel") {
                                        model.dismissAutomationResult()
                                        onCancel?()
                                    }.buttonStyle(PauseButtonStyle())
                                    Button("Retry") {
                                        if model.automationRequest == .setup, let retrySetup {
                                            model.dismissAutomationResult()
                                            retrySetup()
                                        } else {
                                            Task { await model.retryAutomation() }
                                        }
                                    }.buttonStyle(PauseButtonStyle(primary: true))
                                }
                            }
                        }
                    }
                    .multilineTextAlignment(.center)
                    .padding(24)
                    .frame(maxWidth: 520)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(PauseTheme.background)
                    .foregroundStyle(PauseTheme.ink)
                }
            }
    }
}
