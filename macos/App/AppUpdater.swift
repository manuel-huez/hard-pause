import AppKit
import Combine
import Foundation
import Sparkle

@MainActor
final class AppUpdater: NSObject, ObservableObject, SPUUpdaterDelegate {
    private weak var model: AppModel?
    private var controller: SPUStandardUpdaterController?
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

    var isConfigured: Bool { controller != nil }

    var canCheckForUpdates: Bool {
        controller?.updater.canCheckForUpdates == true && Self.canUpdate(model)
            && !installationIsStarting && !isPreparingUpdate
    }

    func checkForUpdates() {
        guard !isPreparingUpdate else { return }
        guard canCheckForUpdates else {
            if installationIsStarting { return }
            model?.updateProgress = .failed(
                .download,
                isConfigured
                    ? "Wait for Screen Time and protection checks to finish."
                    : "App updates are unavailable in this build.")
            return
        }
        if let controller, controller.updater.sessionInProgress, approvedUpdate != nil {
            if case .failed = model?.updateProgress {
                model?.updateProgress = .running(.install)
                startDeadline(Self.updateTimeout)
            }
            controller.checkForUpdates(nil)
            return
        }
        beginUpdate(latest: ServiceFirstUpdate.latest) { [weak self] in
            self?.controller?.checkForUpdates(nil)
        }
    }

    func beginUpdate(
        timeout: Duration = AppUpdater.updateTimeout,
        latest: @escaping () async throws -> ServiceFirstUpdate,
        install: @escaping () -> Void
    ) {
        model?.updateProgress = .running(.download)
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
                model?.updateProgress = .running(.install)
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
            return installationIsStarting && approvedUpdate?.build == approval.build
                && approval.checkedAt.duration(to: .now) < .seconds(5) && Self.canUpdate(model)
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
        controller = SPUStandardUpdaterController(
            startingUpdater: true,
            updaterDelegate: self,
            userDriverDelegate: nil
        )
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
        guard approvedUpdate != nil, Self.canUpdate(model) else {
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
        let currentBuild =
            UInt64(Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "") ?? 0
        guard let approvedUpdate, approvedUpdate.build > currentBuild, approvedUpdate.matches(item) else {
            throw NSError(
                domain: "org.hardpause.app.updates",
                code: 2,
                userInfo: [NSLocalizedDescriptionKey: "The update changed after protection was checked."]
            )
        }
    }

    func updater(_ updater: SPUUpdater, willInstallUpdate item: SUAppcastItem) {
        installationIsStarting = true
        if case .failed = model?.updateProgress { return }
        model?.updateProgress = .running(.restart)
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
            if approvedUpdate.build > UInt64(ReleaseVersion.build) ?? 0 {
                failUpdate(ServiceFirstUpdate.Failure.appUnavailable)
                return
            }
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
        model.updateProgress = .running(appOnly ? .install : .protection)
        let status = try await model.updateInstallationStatus()
        if update.build <= currentBuild {
            guard !appOnly && !model.needsAppUpdate else { throw ServiceFirstUpdate.Failure.appUnavailable }
            return
        }
        if status.installedAppBuild != update.build {
            guard !appOnly, !model.needsAppUpdate, status.installedAppBuild < update.build else {
                throw ServiceFirstUpdate.Failure.appUnavailable
            }
            model.updateProgress = .running(.download)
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
                model?.updateProgress = .needsAccess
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

    private func failUpdate(_ error: Error) {
        deadline?.cancel()
        guard let progress = model?.updateProgress else { return }
        let reason = error is DecodingError ? "Protection sent an unreadable reply." : error.localizedDescription
        model?.updateProgress = .failed(progress.step, reason)
    }

    func retryUpdate() {
        if installationIsStarting {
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
