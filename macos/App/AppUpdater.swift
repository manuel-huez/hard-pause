import AppKit
import Combine
import Foundation
import Sparkle

@MainActor
final class AppUpdater: NSObject, ObservableObject, SPUUpdaterDelegate {
    private weak var model: AppModel?
    private var sparkle: SPUUpdater?
    private(set) lazy var driver = AppUpdateDriver(owner: self)
    private var reminderTask: Task<Void, Never>?
    nonisolated private static let updateTimeout: Duration = .seconds(300)
    private var preparation: Task<Void, Never>?
    private var deadline: Task<Void, Never>?
    private var approvedUpdate: ServiceFirstUpdate?
    private var installationCheck: Task<Void, Never>?
    private var installationApproval: (build: UInt64, checkedAt: ContinuousClock.Instant)?
    private var recoveryObservation: AnyCancellable?
    private var recoveryTask: Task<Void, Never>?
    private var lastRecoveryCheck = Date.distantPast
    private var successorNeedsInitialConnection = CommandLine.arguments.contains(AppUpdateRecovery.relaunchArgument)
    private var recoveryWasAttempted = false
    private var successorWasLaunched = false
    private var recoveryReplacement: AppUpdateRecovery.Replacement?
    private var recoveredApplication: NSRunningApplication?
    private var recoveryCoverage: BrowserWorkerReadiness?
    @Published private(set) var isPreparingUpdate = false
    @Published private(set) var recoveryMessage: String?
    private(set) var installationIsStarting = false
    private(set) var recoveryTerminationIsPending = false

    var isConfigured: Bool { sparkle != nil }

    var canCheckForUpdates: Bool {
        sparkle?.canCheckForUpdates == true && sparkle?.sessionInProgress == false && Self.canUpdate(model)
            && !installationIsStarting && !isPreparingUpdate
    }

    func checkForUpdates() {
        bringUpdateForward()
        guard !isPreparingUpdate, !installationIsStarting else { return }
        if sparkle?.sessionInProgress == true {
            if case .failed(let step, _) = model?.updateProgress {
                model?.updateProgress = .failed(step, "The previous update is still stopping. Try again shortly.")
            }
            return
        }
        guard canCheckForUpdates, let sparkle else {
            model?.updateProgress = .failed(
                .prepare,
                isConfigured
                    ? "Wait for Screen Time and protection checks to finish."
                    : "App updates are unavailable in this build.")
            return
        }
        beginUpdate(latest: ServiceFirstUpdate.latest) { sparkle.checkForUpdates() }
    }

    private func bringUpdateForward() {
        NSApp?.activate()
        NSApp?.windows.first(where: { $0.canBecomeMain })?.makeKeyAndOrderFront(nil)
    }

    func beginUpdate(
        timeout: Duration = AppUpdater.updateTimeout,
        latest: @escaping () async throws -> ServiceFirstUpdate,
        install: @escaping () -> Void
    ) {
        model?.updateProgress = .running(.prepare)
        keepReminderHidden()
        isPreparingUpdate = true
        approvedUpdate = nil
        installationApproval = nil
        startDeadline(timeout)
        preparation = Task { @MainActor in
            defer {
                if !Task.isCancelled {
                    preparation = nil
                    isPreparingUpdate = false
                    recoverAfterUpdateIfNeeded()
                }
            }
            do {
                let update = try await latest()
                try Task.checkCancellation()
                try await prepareService(for: update)
                try Task.checkCancellation()
                approvedUpdate = update
                startDeadline(timeout)
                model?.updateProgress = .running(.download)
                install()
            } catch {
                guard !Task.isCancelled else { return }
                failUpdate(error)
                if AppUpdateRecovery.currentImageWasRemoved() {
                    recoveryMessage = "The running app copy was replaced. Select Retry to check the connection."
                }
            }
        }
    }

    private func startDeadline(_ timeout: Duration) {
        deadline?.cancel()
        deadline = Task { @MainActor [weak self] in
            do { try await Task.sleep(for: timeout) } catch { return }
            guard let self else { return }
            self.preparation?.cancel()
            self.preparation = nil
            self.isPreparingUpdate = false
            self.cancelInstallationCheck()
            self.failUpdate(ServiceFirstUpdate.Failure.timedOut)
            self.driver.cancel()
        }
    }

    private func cancelInstallationCheck() {
        installationCheck?.cancel()
        installationCheck = nil
        installationApproval = nil
    }

    /// Cancel the first quit so AppKit keeps running MainActor tasks during the safety check.
    func mayFinishInstallation() -> Bool {
        if let approval = installationApproval {
            installationApproval = nil
            guard installationIsStarting, approvedUpdate?.build == approval.build,
                approval.checkedAt.duration(to: .now) < .seconds(5), Self.canUpdate(model)
            else {
                failUpdate(ServiceFirstUpdate.Failure.restartNotSafe)
                return false
            }
            return true
        }
        guard installationIsStarting, installationCheck == nil, let approvedUpdate else { return false }
        installationCheck = Task { @MainActor [weak self] in
            guard let self else { return }
            let safe = await self.checkInstallationSafety(build: approvedUpdate.build)
            guard !Task.isCancelled else { return }
            self.installationCheck = nil
            guard safe, self.installationIsStarting, self.approvedUpdate?.build == approvedUpdate.build else {
                self.failUpdate(ServiceFirstUpdate.Failure.restartNotSafe)
                return
            }
            self.installationApproval = (approvedUpdate.build, .now)
            NSApplication.shared.terminate(nil)
        }
        return false
    }

    func checkInstallationSafety(build: UInt64) async -> Bool {
        guard let model, Self.canUpdate(model),
            let status = try? await model.updateInstallationStatus(),
            status.readyForRestart(build: build),
            await model.replacementWorkerReady(build: build),
            !Task.isCancelled, Self.canUpdate(model)
        else { return false }
        return true
    }

    func start(model: AppModel) {
        guard self.model == nil else { return }
        self.model = model
        recoveryObservation = model.$serviceAvailability.sink { [weak self] availability in
            if availability == .ready, self?.successorNeedsInitialConnection == true,
                !AppUpdateRecovery.currentImageWasRemoved()
            {
                self?.successorNeedsInitialConnection = false
            }
            guard case .unavailable = availability else { return }
            Task { @MainActor [weak self] in self?.recoverAfterUpdateIfNeeded() }
        }
        guard Self.hasReleaseConfiguration else { return }
        let updater = SPUUpdater(hostBundle: .main, applicationBundle: .main, userDriver: driver, delegate: self)
        do {
            try updater.start()
            sparkle = updater
        } catch {
            model.updateProgress = .failed(.prepare, error.localizedDescription)
        }
    }

    private func keepReminderHidden() {
        guard isConfigured else { return }
        reminderTask?.cancel()
        reminderTask = Task {
            let client = ScreenTimeClient()
            while !Task.isCancelled {
                let acknowledged = await client.appUpdateInProgress()
                do { try await Task.sleep(for: .seconds(acknowledged ? 20 : 2)) } catch { return }
            }
        }
    }

    private func recoverAfterUpdateIfNeeded(reusing existingApplication: NSRunningApplication? = nil) {
        guard !successorNeedsInitialConnection,
            !recoveryWasAttempted || existingApplication != nil, recoveryTask == nil,
            !recoveryTerminationIsPending,
            !installationIsStarting, !isPreparingUpdate,
            model?.canRecoverAppAfterUpdate == true,
            Date().timeIntervalSince(lastRecoveryCheck) >= 60
        else { return }
        lastRecoveryCheck = Date()
        guard let replacement = AppUpdateRecovery.replacement() else { return }
        if let application = existingApplication {
            guard recoveryReplacement == replacement,
                AppUpdateRecovery.validates(application, replacement: replacement)
            else { return }
        }
        recoveryMessage =
            existingApplication == nil
            ? "The app was updated. Checking protection before restarting Hard Pause…"
            : "The updated app is running. Checking protection before closing this copy…"
        recoveryTask = Task { @MainActor [weak self] in
            guard let self else { return }
            defer {
                self.recoveryTask = nil
                if !self.recoveryTerminationIsPending { self.model?.endAppUpdateRecovery() }
            }
            guard let coverage = await AppUpdateRecovery.browserCoverage(for: replacement),
                coverage.isFresh(), self.recoveryGuardsPass,
                AppUpdateRecovery.replacement() == replacement,
                self.model?.beginAppUpdateRecovery() == true
            else {
                self.recoveryMessage =
                    "The app was updated, but a safe restart could not be confirmed. Keep Hard Pause open and select Retry."
                return
            }
            self.recoveryWasAttempted = true
            do {
                guard self.recoveryGuardsPass, AppUpdateRecovery.replacement() == replacement else {
                    throw RecoveryFailure.unsafe
                }
                let application: NSRunningApplication
                if let existing = existingApplication {
                    application = existing
                } else {
                    application = try await AppUpdateRecovery.launch(replacement)
                }
                self.successorWasLaunched =
                    application.processIdentifier != NSRunningApplication.current.processIdentifier
                self.recoveryReplacement = replacement
                self.recoveredApplication = application
                guard self.recoveryGuardsPass,
                    AppUpdateRecovery.validates(application, replacement: replacement)
                else { throw RecoveryFailure.unsafe }
                self.recoveryMessage = "The updated app is running. Checking protection before closing this copy…"
                guard let finalCoverage = await AppUpdateRecovery.browserCoverage(for: replacement) else {
                    self.recoveryExitFailed()
                    return
                }
                self.recoveryCoverage = finalCoverage
                self.recoveryTerminationIsPending = true
                guard self.mayTerminateForRecovery() else { return }
                NSApplication.shared.terminate(nil)
            } catch {
                self.recoveryMessage =
                    "Hard Pause could not restart safely after the update. Keep the app open and select Retry to check the connection."
            }
        }
    }

    func retryRecoveryAfterUpdate() {
        guard recoveryTask == nil, !recoveryTerminationIsPending else { return }
        if let application = recoveredApplication, let replacement = recoveryReplacement {
            guard !application.isTerminated,
                AppUpdateRecovery.validates(application, replacement: replacement),
                AppUpdateRecovery.replacement() == replacement
            else {
                if application.isTerminated { successorWasLaunched = false }
                recoveryReplacement = nil
                recoveredApplication = nil
                recoveryMessage =
                    "The updated app is no longer available. Keep this app open and select Retry to check the connection."
                return
            }
            lastRecoveryCheck = .distantPast
            recoverAfterUpdateIfNeeded(reusing: application)
            return
        }
        if !successorWasLaunched {
            recoveryWasAttempted = false
        }
        lastRecoveryCheck = .distantPast
        recoverAfterUpdateIfNeeded()
    }

    private var recoveryGuardsPass: Bool {
        !Task.isCancelled && !installationIsStarting && !isPreparingUpdate
            && model?.canRecoverAppAfterUpdate == true
    }

    /// Quit must stay synchronous: AppKit's termination loop can block MainActor tasks.
    func mayTerminateForRecovery() -> Bool {
        guard recoveryTerminationIsPending,
            let replacement = recoveryReplacement, let application = recoveredApplication,
            model?.isRecoveringAppAfterUpdate == true, recoveryGuardsPass,
            recoveryCoverage?.isFresh() == true,
            AppUpdateRecovery.replacement() == replacement,
            AppUpdateRecovery.validates(application, replacement: replacement)
        else {
            recoveryExitFailed()
            return false
        }
        return true
    }

    private func recoveryExitFailed() {
        recoveryTerminationIsPending = false
        recoveryCoverage = nil
        let successorEnded = recoveredApplication?.isTerminated == true
        if successorEnded { successorWasLaunched = false }
        if let replacement = recoveryReplacement, let application = recoveredApplication,
            !AppUpdateRecovery.validates(application, replacement: replacement)
        {
            recoveryReplacement = nil
            recoveredApplication = nil
        }
        model?.endAppUpdateRecovery()
        recoveryMessage =
            successorEnded
            ? "The updated app closed. Keep this app open and select Retry to check the connection."
            : "The updated app opened, but protection could not be confirmed. Keep Hard Pause open and select Retry to check protection again."
    }

    private enum RecoveryFailure: Error { case unsafe, runningImageRemoved }

    func updater(_ updater: SPUUpdater, mayPerform updateCheck: SPUUpdateCheck) throws {
        guard updateCheck == .updates, approvedUpdate != nil, Self.canUpdate(model) else {
            throw NSError(
                domain: "org.hardpause.app.updates",
                code: 1,
                userInfo: [
                    NSLocalizedDescriptionKey:
                        "Protection must update before the app can install."
                ]
            )
        }
    }

    func updater(
        _ updater: SPUUpdater,
        shouldProceedWithUpdate item: SUAppcastItem,
        updateCheck: SPUUpdateCheck
    ) throws {
        guard isApproved(.offer(item)) else { throw ServiceFirstUpdate.Failure.changed }
    }

    fileprivate func isApproved(_ offer: ServiceFirstUpdate?) -> Bool {
        guard let approvedUpdate, let current = UInt64(ReleaseVersion.build),
            approvedUpdate.build > current, model?.updateProgress?.isRunning == true
        else { return false }
        return approvedUpdate == offer
    }

    fileprivate func report(_ progress: AppModel.UpdateProgress) {
        guard model?.updateProgress?.isRunning == true, model?.updateProgress != progress else { return }
        model?.updateProgress = progress
    }

    func updater(_ updater: SPUUpdater, willInstallUpdate item: SUAppcastItem) {
        installationIsStarting = true
        guard let approvedUpdate, approvedUpdate == ServiceFirstUpdate.offer(item) else {
            self.approvedUpdate = nil
            failUpdate(ServiceFirstUpdate.Failure.changed)
            return
        }
        report(.running(.restart))
    }

    func updater(_ updater: SPUUpdater, didAbortWithError error: Error) {
        installationIsStarting = false
        cancelInstallationCheck()
    }

    func updater(
        _ updater: SPUUpdater,
        didFinishUpdateCycleFor updateCheck: SPUUpdateCheck,
        error: Error?
    ) {
        guard let approvedUpdate else { return }
        if error == nil && installationIsStarting { return }
        deadline?.cancel()
        reminderTask?.cancel()
        self.approvedUpdate = nil
        installationIsStarting = false
        cancelInstallationCheck()
        if case .failed = model?.updateProgress { return }
        if let error {
            let noUpdate =
                (error as NSError).domain == SUSparkleErrorDomain
                && (error as NSError).code == SUError.noUpdateError.rawValue
            if !noUpdate {
                failUpdate(error)
                return
            }
        }
        if approvedUpdate.build > UInt64(ReleaseVersion.build) ?? 0 {
            failUpdate(ServiceFirstUpdate.Failure.appUnavailable)
            return
        }
        model?.updateProgress = nil
    }

    private static func canUpdate(_ model: AppModel?) -> Bool {
        guard let model else { return false }
        return !model.isBusy && !model.appleProtection.isBusy && !model.hasPendingMutation
            && !model.isInstallingService && !model.isRecoveringAppAfterUpdate
    }

    private func prepareService(for update: ServiceFirstUpdate) async throws {
        guard let currentBuild = UInt64(ReleaseVersion.build), let model else {
            throw ServiceFirstUpdate.Failure.invalidFeed
        }
        let appOnly = model.needsAppUpdate
        let status = try await model.updateInstallationStatus()
        try Task.checkCancellation()
        if update.build <= currentBuild {
            guard !appOnly && !model.needsAppUpdate else { throw ServiceFirstUpdate.Failure.appUnavailable }
            return
        }
        if status.installedAppBuild != update.build {
            guard !appOnly, !model.needsAppUpdate, status.installedAppBuild < update.build else {
                throw ServiceFirstUpdate.Failure.appUnavailable
            }
            model.updateProgress = .downloadingProtection
            let staged = try await update.verifiedBundle()
            defer { try? FileManager.default.removeItem(at: staged.directory) }
            try Task.checkCancellation()
            let workerURL = staged.bundle.appendingPathComponent("Contents/Resources/HardPauseBrowserWorker.app")
            guard let worker = Bundle(url: workerURL),
                worker.bundleIdentifier == BrowserWorkerIdentity.bundleIdentifier,
                let info = worker.infoDictionary
            else { throw ServiceFirstUpdate.Failure.invalidArchive }
            let permissions = try WorkerPermission.requirements(in: info)
            try await waitForWorker(build: status.installedAppBuild, permissions: permissions, replacing: false)
            model.updateProgress = .running(.protection)
            // Recheck both the running service and browser coverage after a permission prompt.
            guard await model.probeBrowserWorkerReadiness(),
                try await model.updateInstallationStatus() == status,
                status.safeToRestartApp == true, !model.needsAppUpdate, Self.canUpdate(model)
            else { throw ServiceFirstUpdate.Failure.serviceDidNotUpdate }
            try await model.requestServiceUpdate(from: staged.bundle)
            try await waitForService(build: update.build)
            try Task.checkCancellation()
            // The replacement worker has its own reminder.
            keepReminderHidden()
        } else if !status.readyForRestart(build: update.build) {
            throw ServiceFirstUpdate.Failure.serviceDidNotUpdate
        }
        try await waitForWorker(build: update.build, permissions: [.accessibility], replacing: true)
        guard try await model.updateInstallationStatus().readyForRestart(build: update.build), Self.canUpdate(model)
        else { throw ServiceFirstUpdate.Failure.restartNotSafe }
    }

    private func waitForService(build: UInt64) async throws {
        for _ in 0..<90 {
            try Task.checkCancellation()
            if AppUpdateRecovery.currentImageWasRemoved() { throw RecoveryFailure.runningImageRemoved }
            if let status = try? await model?.updateInstallationStatus(), status.readyForRestart(build: build) {
                return
            }
            try await Task.sleep(for: .seconds(2))
        }
        throw ServiceFirstUpdate.Failure.serviceDidNotUpdate
    }

    private func waitForWorker(build: UInt64, permissions: [WorkerPermission], replacing: Bool) async throws {
        try Task.checkCancellation()
        if permissions.isEmpty && !replacing { return }
        model?.updateProgress = .running(.access)
        let startupDeadline = ContinuousClock.now.advanced(by: .seconds(90))
        while true {
            try Task.checkCancellation()
            if AppUpdateRecovery.currentImageWasRemoved() { throw RecoveryFailure.runningImageRemoved }
            let readiness = await model?.replacementWorkerReadiness(build: build)
            try Task.checkCancellation()
            if let report = readiness, report.isFresh(),
                !permissions.allSatisfy({ $0.confirmed(by: report) })
            {
                if model?.updateProgress != .needsAccess {
                    model?.updateProgress = .needsAccess
                    bringUpdateForward()
                }
            } else if let report = readiness, report.isFresh(), !replacing || AppModel.readyForReplacement(report) {
                return
            } else {
                if ContinuousClock.now >= startupDeadline { break }
                model?.updateProgress = .running(.access)
            }
            try await Task.sleep(for: .seconds(2))
        }
        let name = AppModel.replacementWorkerName(build: build)
        guard BrowserWorkerClient.installedMachServices().contains(name) else {
            throw ServiceFirstUpdate.Failure.workerMissing
        }
        throw ServiceFirstUpdate.Failure.workerNotReady
    }

    fileprivate func failUpdate(_ error: Error) {
        deadline?.cancel()
        reminderTask?.cancel()
        bringUpdateForward()
        guard let progress = model?.updateProgress else { return }
        let reason = error is DecodingError ? "Protection sent an unreadable reply." : error.localizedDescription
        model?.updateProgress = .failed(progress.step, reason)
    }

    func retryUpdate() {
        if installationIsStarting {
            guard approvedUpdate != nil else { return }
            keepReminderHidden()
            startDeadline(Self.updateTimeout)
            model?.updateProgress = .running(.restart)
            NSApplication.shared.terminate(nil)
        } else {
            checkForUpdates()
        }
    }

    private static var hasReleaseConfiguration: Bool {
        #if DEBUG
            return false
        #else
            guard
                let key = Bundle.main.object(forInfoDictionaryKey: "SUPublicEDKey") as? String,
                let decoded = Data(base64Encoded: key),
                decoded.count == 32,
                decoded.base64EncodedString() == key,
                let feed = Bundle.main.object(forInfoDictionaryKey: "SUFeedURL") as? String
            else { return false }
            return feed == "https://github.com/manuel-huez/hard-pause/releases/latest/download/appcast.xml"
        #endif
    }
}

/// Sparkle owns verification and installation. The app card owns all update UI.
@MainActor
final class AppUpdateDriver: NSObject, SPUUserDriver {
    private weak var owner: AppUpdater?
    private var accepted: ServiceFirstUpdate?
    private var cancellation: (() -> Void)?
    private var expected: UInt64 = 0
    private var received: UInt64 = 0

    init(owner: AppUpdater) { self.owner = owner }

    func show(_ request: SPUUpdatePermissionRequest, reply: @escaping (SUUpdatePermissionResponse) -> Void) {
        reply(SUUpdatePermissionResponse(automaticUpdateChecks: false, sendSystemProfile: false))
    }

    func showUserInitiatedUpdateCheck(cancellation: @escaping () -> Void) {
        self.cancellation = cancellation
    }

    func showUpdateFound(
        with item: SUAppcastItem, state: SPUUserUpdateState, reply: @escaping (SPUUserUpdateChoice) -> Void
    ) {
        // Sparkle skips shouldProceedWithUpdate when resuming an earlier session.
        reply(choice(for: .offer(item), stage: state.stage))
    }

    func choice(for offer: ServiceFirstUpdate?, stage: SPUUserUpdateStage) -> SPUUserUpdateChoice {
        cancellation = nil
        guard let offer, owner?.isApproved(offer) == true else {
            accepted = nil
            owner?.failUpdate(ServiceFirstUpdate.Failure.changed)
            // Dismiss would keep a stale download or let a staged build install on quit.
            return stage == .notDownloaded ? .dismiss : .skip
        }
        accepted = offer
        if stage != .notDownloaded { owner?.report(.running(.install)) }
        return .install
    }

    func showDownloadInitiated(cancellation: @escaping () -> Void) {
        self.cancellation = cancellation
        expected = accepted?.length ?? 0
        received = 0
        owner?.report(.running(.download))
    }

    func showDownloadDidReceiveExpectedContentLength(_ length: UInt64) {
        if length > 0 { expected = length }
    }

    func showDownloadDidReceiveData(ofLength length: UInt64) {
        received += length
        guard expected > 0 else { return }
        let percent = Int(min(100, 100 * Double(received) / Double(expected)))
        owner?.report(.downloading(percent))
    }

    func showDownloadDidStartExtractingUpdate() {
        cancellation = nil
        owner?.report(.running(.install))
    }

    func showReady(toInstallAndRelaunch reply: @escaping (SPUUserUpdateChoice) -> Void) {
        reply(owner?.isApproved(accepted) == true ? .install : .skip)
    }

    func cancel() {
        cancellation?()
        dismissUpdateInstallation()
    }

    func dismissUpdateInstallation() {
        cancellation = nil
        accepted = nil
    }

    // The updater delegate handles errors and restart safety for the entire cycle.
    func showUpdateNotFoundWithError(_ error: Error, acknowledgement: @escaping () -> Void) { acknowledgement() }
    func showUpdaterError(_ error: Error, acknowledgement: @escaping () -> Void) { acknowledgement() }
    func showUpdateInstalledAndRelaunched(_ relaunched: Bool, acknowledgement: @escaping () -> Void) {
        acknowledgement()
    }
    func showInstallingUpdate(
        withApplicationTerminated terminated: Bool, retryTerminatingApplication: @escaping () -> Void
    ) {}
    func showExtractionReceivedProgress(_ progress: Double) {}
    func showUpdateReleaseNotes(with downloadData: SPUDownloadData) {}
    func showUpdateReleaseNotesFailedToDownloadWithError(_ error: Error) {}
}
