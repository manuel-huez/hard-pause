import Foundation
import Sparkle
import XCTest

@MainActor
final class AppModelTests: XCTestCase {
    func testReplacementWorkerGateRejectsReadyOlderWorkerAndStaleTarget() async {
        let oldName = AppModel.replacementWorkerName(build: 51)
        let targetName = AppModel.replacementWorkerName(build: 52)
        let browsers = [BrowserWorkerIdentity.accessEntry]
        func report(permission: String, observedAt: Date = Date()) -> BrowserWorkerReadiness {
            BrowserWorkerReadiness(
                observedAt: observedAt, serviceReady: true, serviceReachable: true, standbyReady: false,
                cachedActiveRestrictions: false, pausePageReady: true, adultDatabaseReady: true,
                pausePageURL: URL(string: "http://127.0.0.1:1234/BlockedPage/index.html"),
                browserAccess: browsers.map {
                    BrowserWorkerAccess(identifier: $0, installed: true, running: true, permission: permission)
                }, browserStatuses: [:])
        }
        let oldReady = report(permission: "granted")
        var target = report(permission: "denied")
        var probedNames: [String] = []
        let model = AppModel(
            automaticallyRefreshes: false,
            replacementWorkerProbe: { name in
                probedNames.append(name)
                return name == oldName ? oldReady : target
            })

        let denied = await model.replacementWorkerReady(build: 52)
        XCTAssertFalse(denied)
        XCTAssertEqual(probedNames, [targetName])

        target = report(permission: "granted", observedAt: Date().addingTimeInterval(-20))
        let stale = await model.replacementWorkerReady(build: 52)
        XCTAssertFalse(stale)

        target = report(permission: "granted")
        let ready = await model.replacementWorkerReady(build: 52)
        XCTAssertTrue(ready)
        XCTAssertEqual(probedNames, [targetName, targetName, targetName])
    }

    func testProtectionRequiresLiveBrowserCoverageAndExplicitUpdatePermission() async throws {
        func report(_ permission: String, id: String = BrowserWorkerIdentity.accessEntry, age: TimeInterval = 0)
            -> BrowserWorkerReadiness
        {
            BrowserWorkerReadiness(
                observedAt: Date().addingTimeInterval(-age), serviceReady: true, serviceReachable: true,
                standbyReady: false,
                cachedActiveRestrictions: false, pausePageReady: true, adultDatabaseReady: true,
                pausePageURL: URL(string: "http://127.0.0.1:1234/BlockedPage/index.html"),
                browserAccess: [
                    BrowserWorkerAccess(identifier: id, installed: true, running: false, permission: permission)
                ],
                browserStatuses: [:], checksPermissionsOnLaunch: true)
        }
        let required = try WorkerPermission.requirements(in: ["HardPauseRequiredPermissions": ["Accessibility"]])
        XCTAssertThrowsError(try WorkerPermission.requirements(in: [:]))
        XCTAssertThrowsError(try WorkerPermission.requirements(in: ["HardPauseRequiredPermissions": ["Unknown"]]))
        XCTAssertFalse(required.allSatisfy { $0.confirmed(by: report("granted", id: "com.apple.Safari")) })
        XCTAssertFalse(required.allSatisfy { $0.confirmed(by: report("granted", age: 20)) })
        var worker: BrowserWorkerReadiness?
        let model = AppModel(
            service: ControlledProtectedService(snapshot: makeSnapshot()), automaticallyRefreshes: false,
            setupProbe: { SetupAccessState(browsers: [], startsAtLogin: true) },
            replacementWorkerProbe: { _ in worker })
        XCTAssertEqual(model.protectionStatus, .unknown)
        await model.refresh()
        await model.refreshSetup()
        XCTAssertEqual(model.protectionStatus, .needsAction([.retryBrowsers]))
        worker = report("denied")
        await model.probeBrowserWorkerReadiness()
        XCTAssertTrue(model.browserWorkerReadyForHandoff)
        XCTAssertFalse(required.allSatisfy { $0.confirmed(by: worker) })
        XCTAssertEqual(model.protectionStatus, .needsAction([.allowAccess]))
        worker = report("granted")
        await model.probeBrowserWorkerReadiness()
        XCTAssertTrue(required.allSatisfy { $0.confirmed(by: worker) })
        XCTAssertEqual(model.protectionStatus, .protected)
        let warning = "Cannot check pages in Helium"
        worker?.browserReadWarning = warning
        await model.probeBrowserWorkerReadiness()
        XCTAssertFalse(model.browserChecksReady)
        XCTAssertFalse(AppModel.readyForReplacement(try XCTUnwrap(worker)))
        XCTAssertEqual(model.protectionStatus, .needsAction([.unreadableBrowser(warning)]))
        worker = nil
        await model.probeBrowserWorkerReadiness()
        XCTAssertFalse(model.browserChecksReady)
        worker = report("granted")
        await model.probeBrowserWorkerReadiness()
        XCTAssertEqual(model.protectionStatus, .protected)
        worker = nil
        await model.probeBrowserWorkerReadiness()
        XCTAssertFalse(model.browserWorkerReadyForHandoff)
        XCTAssertEqual(model.protectionStatus, .protected)
        worker = report("granted")
        worker?.cachedServiceReachability = true
        await model.probeBrowserWorkerReadiness()
        XCTAssertFalse(AppModel.readyForReplacement(try XCTUnwrap(worker)))
        XCTAssertEqual(model.protectionStatus, .protected)
        worker = nil
        await model.probeBrowserWorkerReadiness()
        XCTAssertFalse(model.browserWorkerReadyForHandoff)
        XCTAssertEqual(model.protectionStatus, .needsAction([.retryBrowsers]))
        worker = report("granted")
        await model.probeBrowserWorkerReadiness()
        worker = report("denied")
        await model.probeBrowserWorkerReadiness()
        XCTAssertEqual(model.protectionStatus, .needsAction([.allowAccess]))
        model.updateProgress = .needsAccess
        XCTAssertEqual(model.protectionStatus, .updating(.needsAccess))
        XCTAssertTrue(model.showBrowserAccess(URL(string: "hardpause://browser-access/future")!))
    }

    func testFinishUpdateWithUnreadableSnapshotUsesOnlyStatusAndTargetWorker() async throws {
        let build = try XCTUnwrap(UInt64(ReleaseVersion.build)) + 1
        let service = ControlledProtectedService(snapshot: makeSnapshot(serviceVersion: "999"))
        service.installedBuild = build
        service.failNextList()
        var permission = "denied"
        let model = AppModel(
            service: service, automaticallyRefreshes: false, serviceInstallationCheck: { true },
            replacementWorkerProbe: { name in
                XCTAssertEqual(name, AppModel.replacementWorkerName(build: build))
                return BrowserWorkerReadiness(
                    observedAt: Date(), serviceReady: true, serviceReachable: true, standbyReady: false,
                    cachedActiveRestrictions: false, pausePageReady: true, adultDatabaseReady: true,
                    pausePageURL: URL(string: "http://127.0.0.1:1234/BlockedPage/index.html"),
                    browserAccess: [
                        BrowserWorkerAccess(
                            identifier: BrowserWorkerIdentity.accessEntry, installed: true,
                            running: true, permission: permission)
                    ], browserStatuses: [:])
            })
        await model.refresh()
        XCTAssertEqual(model.protectionStatus, .needsAction([.finishUpdate]))
        let updater = AppUpdater()
        updater.start(model: model)
        let update = ServiceFirstUpdate(
            build: build, archiveURL: URL(fileURLWithPath: "/unused"), signature: Data(), length: 1)
        updater.beginUpdate(
            timeout: .milliseconds(100), latest: { update },
            install: { XCTFail("The replacement worker needs permission") })
        let limit = ContinuousClock.now.advanced(by: .seconds(2))
        while updater.isPreparingUpdate && ContinuousClock.now < limit { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(model.updateProgress, .failed(.access, ServiceFirstUpdate.Failure.timedOut.localizedDescription))
        permission = "granted"
        let driver = updater.driver
        var choice: SPUUserUpdateChoice?
        updater.beginUpdate(
            latest: { update },
            install: {
                choice = driver.choice(for: update, stage: .notDownloaded)
            })
        while updater.isPreparingUpdate && ContinuousClock.now < limit { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(choice, .install)
        XCTAssertEqual(model.updateProgress, .running(.download))
        driver.showDownloadInitiated(cancellation: {})
        driver.showDownloadDidReceiveExpectedContentLength(200)
        driver.showDownloadDidReceiveData(ofLength: 30)
        driver.showDownloadDidReceiveData(ofLength: 70)
        XCTAssertEqual(model.updateProgress, .downloading(50))
        driver.showDownloadDidStartExtractingUpdate()
        XCTAssertEqual(model.updateProgress, .running(.install))
        choice = nil
        driver.showReady { choice = $0 }
        XCTAssertEqual(choice, .install)
        let safe = await updater.checkInstallationSafety(build: build)
        XCTAssertTrue(safe)
        service.installedBuild += 1
        let changed = await updater.checkInstallationSafety(build: build)
        XCTAssertFalse(changed)

        let other = ServiceFirstUpdate(
            build: build + 1, archiveURL: update.archiveURL, signature: update.signature, length: update.length)
        XCTAssertEqual(driver.choice(for: other, stage: .installing), .skip)
        choice = nil
        driver.showReady { choice = $0 }
        XCTAssertEqual(choice, .skip)
        XCTAssertEqual(model.updateProgress, .failed(.install, ServiceFirstUpdate.Failure.changed.localizedDescription))
        XCTAssertEqual(service.managedRequests, 0)
        XCTAssertEqual(service.listCalls, 1)
    }

    func testVersionSkewDirectsOnlyOlderServicesToInstallation() async throws {
        let version = try XCTUnwrap(Int(ProtectedServiceContract.serviceVersion))
        let build = try XCTUnwrap(UInt64(ReleaseVersion.build))
        for (installed, installedBuild) in [(version - 1, build), (version + 1, build), (version, build + 1)] {
            let service = ControlledProtectedService(snapshot: makeSnapshot(serviceVersion: String(installed)))
            service.installedBuild = installedBuild
            var installs = 0
            let model = AppModel(
                service: service, automaticallyRefreshes: false,
                setupProbe: { SetupAccessState(browsers: [], startsAtLogin: false) },
                serviceInstallAction: { _, _, _ in installs += 1 })
            await model.refresh()
            await model.refreshSetup()
            if installed < version {
                XCTAssertEqual(model.protectionStatus, .needsAction([.updateProtection, .retryBrowsers, .enableLogin]))
            } else {
                XCTAssertEqual(model.protectionStatus, .needsAction([.finishUpdate]))
                XCTAssertFalse(model.shouldShowInitialSetup)
                XCTAssertFalse(model.serviceCanUpdateWithoutApproval)
                await model.installService()
                XCTAssertEqual(installs, 0)
                XCTAssertEqual(service.managedRequests, 0)
            }
        }
    }

    func testActivationRechecksPermissionAndUnlockRemainsAvailable() async {
        let status = ProtectionStatus(
            serviceVersion: ProtectedServiceContract.serviceVersion, isEnforcing: true, lastAppliedAt: Date(),
            issues: [])
        let snapshot = ProtectedState().snapshot(at: Date(), protection: status)
        let service = ControlledProtectedService(snapshot: snapshot)
        var permission = BrowserPermissionState.granted
        let model = AppModel(
            service: service, automaticallyRefreshes: false,
            setupProbe: {
                SetupAccessState(
                    browsers: [
                        BrowserSetupState(id: "browser", name: "Browser", isInstalled: true, permission: permission)
                    ], startsAtLogin: true)
            })
        await model.refresh()
        await model.refreshSetup()
        XCTAssertTrue(model.setupReady)

        let block = ProtectedBlockSnapshot(
            id: UUID(), revision: 1,
            draft: ProtectedBlockDraft(
                name: "Test",
                rules: ProtectedRules(
                    blockedDomains: ["example.com"], blocksStarterAdultSites: false),
                breakDelay: 60, fullUnlockDelay: 60, breakDuration: 60, elapsedDuration: nil),
            phase: .active(naturalEndRemaining: nil))
        permission = .denied
        let activated = await model.activate(block)
        XCTAssertFalse(activated)
        XCTAssertEqual(service.activationCalls, 0)
        XCTAssertFalse(model.canChangeBlocks)
        XCTAssertTrue(model.canRequestUnlock)
        let ended = await model.requestEnd(for: block)
        XCTAssertTrue(ended)
        XCTAssertEqual(service.endCalls, 1)

        permission = .granted
        let readyActivation = await model.activate(block)
        XCTAssertTrue(readyActivation)
        XCTAssertEqual(service.activationCalls, 1)
    }

    func testScreenTimeStartupSkipsConfirmedWebsiteTargets() async {
        let active = makeBlock(
            draft: makeDraft(), phase: .active(naturalEndRemaining: nil))
        let targets = AppleWebsiteSyncTargets(blocks: [active])
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(blocks: [active]),
            appleSnapshot: makeAppleSnapshot(
                phase: .active, enablesAdultFilter: true, confirmedWebsiteTargets: targets))
        let model = AppModel(service: service, automaticallyRefreshes: false)

        await model.refresh()
        await waitForAppleStatusRead(service)

        XCTAssertNil(model.appleProtection.automationRequest)
        XCTAssertEqual(service.websiteSyncBeginCalls, 0)
    }

    func testScreenTimeStartupRequestsApprovalForUnknownOrChangedWebsiteTargets() async {
        let active = makeBlock(
            draft: makeDraft(), phase: .active(naturalEndRemaining: nil))
        let previousTargets = AppleWebsiteSyncTargets(restricted: ["old.example"], allowed: [])

        for confirmedTargets in [nil, previousTargets] as [AppleWebsiteSyncTargets?] {
            let service = ControlledProtectedService(
                snapshot: makeSnapshot(blocks: [active]),
                appleSnapshot: makeAppleSnapshot(
                    phase: .active, enablesAdultFilter: true,
                    confirmedWebsiteTargets: confirmedTargets))
            let model = AppModel(service: service, automaticallyRefreshes: false)

            await model.refresh()
            await waitForAutomationRequest(model)

            XCTAssertEqual(model.appleProtection.automationRequest, .syncWebsites)
            XCTAssertEqual(service.websiteSyncBeginCalls, 0)
            await model.appleProtection.confirmAutomation()
            guard case .failure = model.appleProtection.automationResult else {
                return XCTFail("Expected the unavailable sync to fail")
            }
            model.appleProtection.dismissAutomationResult()
            await model.refresh()
            await waitForAppleStatusRead(service)
            XCTAssertFalse(model.appleProtection.showsAutomationConfirmation)
            guard case .needsAction(let actions) = model.protectionStatus else {
                return XCTFail("Home lost the pending sync")
            }
            XCTAssertTrue(actions.contains(.screenTime))
            XCTAssertEqual(service.websiteSyncBeginCalls, 1)
        }
    }

    func testScreenTimeStartupRequestsApprovalBeforeRecoveringPendingWebsiteSync() async {
        let active = makeBlock(
            draft: makeDraft(), phase: .active(naturalEndRemaining: nil))
        let targets = AppleWebsiteSyncTargets(blocks: [active])
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(blocks: [active], serviceVersion: "14"),
            appleSnapshot: makeAppleSnapshot(
                phase: .active, enablesAdultFilter: true,
                websiteSyncOperationID: UUID(), confirmedWebsiteTargets: targets))
        let model = AppModel(service: service, automaticallyRefreshes: false)

        await model.refresh()
        await waitForAutomationRequest(model)

        XCTAssertEqual(model.appleProtection.automationRequest, .syncWebsites)
        XCTAssertEqual(service.websiteSyncBeginCalls, 0)
    }

    func testPendingWebsiteSyncWaitsWhenTheAppIsBehind() async throws {
        let version = try XCTUnwrap(Int(ProtectedServiceContract.serviceVersion))
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(serviceVersion: String(version + 1)),
            appleSnapshot: makeAppleSnapshot(
                phase: .active, enablesAdultFilter: true, websiteSyncOperationID: UUID()))
        let model = AppModel(service: service, automaticallyRefreshes: false)
        await model.refresh()
        await waitForAppleStatusRead(service)
        XCTAssertNil(model.appleProtection.automationRequest)
        XCTAssertEqual(service.websiteSyncBeginCalls, 0)
    }

    func testScreenTimeStartupWaitsForSupportedServiceBeforeRequestingWebsiteSync() async {
        let active = makeBlock(
            draft: makeDraft(), phase: .active(naturalEndRemaining: nil))
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(blocks: [active], serviceVersion: "14"),
            appleSnapshot: makeAppleSnapshot(phase: .active, enablesAdultFilter: true))
        let model = AppModel(service: service, automaticallyRefreshes: false)

        await model.refresh()
        await waitForAppleStatusRead(service)

        XCTAssertNil(model.appleProtection.automationRequest)
        XCTAssertEqual(service.websiteSyncBeginCalls, 0)
    }

    func testCreateSavesPlanWithoutActivatingIt() async {
        let draft = makeDraft()
        let created = makeBlock(draft: draft)
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(),
            createResponse: makeSnapshot(blocks: [created])
        )
        let model = AppModel(service: service, automaticallyRefreshes: false)

        await model.refresh()
        let saved = await model.create(draft)

        XCTAssertTrue(saved)
        XCTAssertEqual(service.createCalls, 1)
        XCTAssertEqual(service.activationCalls, 0)
        XCTAssertEqual(model.blocks.map(\.id), [created.id])
    }

    func testCreateAndActivateStartsTheNewMatchingPlanDespitePreexistingPlans() async {
        let draft = makeDraft()
        let preexisting = makeBlock(revision: 3, draft: draft)
        let created = makeBlock(revision: 7, draft: draft)
        let active = makeBlock(
            id: created.id,
            revision: 8,
            draft: draft,
            phase: .active(naturalEndRemaining: nil)
        )
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(blocks: [preexisting]),
            createResponse: makeSnapshot(blocks: [preexisting, created]),
            activationResponse: makeSnapshot(blocks: [preexisting, active])
        )
        let model = makeReadyModel(service: service)

        let started = await model.createAndActivate(draft)

        XCTAssertTrue(started)
        XCTAssertEqual(service.createCalls, 1)
        XCTAssertEqual(service.activationCalls, 1)
        XCTAssertEqual(service.lastActivationID, created.id)
        XCTAssertEqual(service.lastActivationRevision, created.revision)
        XCTAssertEqual(model.blocks.first(where: { $0.id == created.id })?.phase, active.phase)
    }

    func testCreateAndActivateDoesNotCreateOrStartWhenSetupIsDenied() async {
        let draft = makeDraft()
        let service = ControlledProtectedService(snapshot: makeSnapshot())
        let model = AppModel(
            service: service,
            automaticallyRefreshes: false,
            setupProbe: {
                SetupAccessState(
                    browsers: [
                        BrowserSetupState(
                            id: "browser",
                            name: "Browser",
                            isInstalled: true,
                            permission: .denied
                        )
                    ],
                    startsAtLogin: true
                )
            }
        )

        let started = await model.createAndActivate(draft)

        XCTAssertFalse(started)
        XCTAssertEqual(service.createCalls, 0)
        XCTAssertEqual(service.activationCalls, 0)
        XCTAssertEqual(model.errorMessage, "Finish setup before starting a new plan.")
    }

    func testHardPausePreflightDoesNotCreateOrActivateWithoutActiveScreenTimeProtection() async {
        for phase in [AppleLockdownPhase.inactive, .pendingSetup] {
            let operationID = phase == .pendingSetup ? UUID() : nil
            let service = ControlledProtectedService(
                snapshot: makeSnapshot(),
                appleSnapshot: makeAppleSnapshot(phase: phase, operationID: operationID)
            )
            let model = makeReadyModel(service: service)

            let started = await model.createAndActivate(
                makeDraft(protectionMode: .lockdown)
            )

            XCTAssertFalse(started, "phase=\(phase)")
            XCTAssertEqual(service.appleStatusCalls, 1, "phase=\(phase)")
            XCTAssertEqual(service.createCalls, 0, "phase=\(phase)")
            XCTAssertEqual(service.activationCalls, 0, "phase=\(phase)")
            XCTAssertEqual(
                model.errorMessage,
                "Set up the Screen Time code before starting a Hard Pause plan. Open Screen Time protection in Settings."
            )
        }
    }

    func testHardPauseRequestEndStartsPlanAndScreenTimeWaits() async {
        let draft = makeDraft(protectionMode: .lockdown)
        let id = UUID()
        let active = makeBlock(
            id: id,
            revision: 2,
            draft: draft,
            phase: .active(naturalEndRemaining: nil)
        )
        let waiting = makeBlock(
            id: id,
            revision: 3,
            draft: draft,
            phase: .waitingForFullUnlock(remaining: 60, naturalEndRemaining: nil)
        )
        let appleWaiting = makeAppleSnapshot(
            phase: .waitingForFullUnlock,
            remainingDelay: 86_400
        )
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(blocks: [active]),
            endResponse: makeSnapshot(blocks: [waiting]),
            appleSnapshot: makeAppleSnapshot(phase: .active),
            appleEndResponse: appleWaiting
        )
        let model = AppModel(service: service, automaticallyRefreshes: false)
        await model.refresh()

        let ended = await model.requestEnd(for: active)

        XCTAssertTrue(ended)
        XCTAssertEqual(service.endCalls, 1)
        XCTAssertEqual(service.appleEndCalls, 1)
        XCTAssertEqual(model.blocks, [waiting])
        XCTAssertEqual(model.appleProtection.snapshot, appleWaiting)
        XCTAssertNil(model.errorMessage)
    }

    func testCreateAndActivateKeepsSavedPlanAndShowsWarningWhenActivationFails() async {
        let draft = makeDraft()
        let created = makeBlock(draft: draft)
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(),
            createResponse: makeSnapshot(blocks: [created]),
            activationError: .failed
        )
        let model = makeReadyModel(service: service)

        let started = await model.createAndActivate(draft)

        XCTAssertTrue(started)
        XCTAssertEqual(service.createCalls, 1)
        XCTAssertEqual(service.activationCalls, 1)
        XCTAssertEqual(model.blocks, [created])
        XCTAssertEqual(
            model.errorMessage,
            "Your plan was saved, but its start could not be confirmed. Check Plans before trying again. Activation failed."
        )
    }

    func testCreateAndActivateKeepsSavedPlanWhenActivationAndStateCheckFail() async {
        let draft = makeDraft()
        let created = makeBlock(draft: draft)
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(),
            createResponse: makeSnapshot(blocks: [created]),
            activationError: .failed,
            failsNextListAfterActivation: true
        )
        let model = makeReadyModel(service: service)

        let started = await model.createAndActivate(draft)

        XCTAssertTrue(started)
        XCTAssertEqual(service.createCalls, 1)
        XCTAssertEqual(service.activationCalls, 1)
        XCTAssertNil(model.snapshot)
        XCTAssertEqual(
            model.serviceAvailability,
            .unavailable(
                "Your plan was saved, but its start could not be confirmed. Check Plans before trying again. Activation failed."
            )
        )
    }

    func testCreateAndActivateDoesNotStartWhenMultipleNewPlansMatch() async {
        let draft = makeDraft()
        let first = makeBlock(draft: draft)
        let second = makeBlock(draft: draft)
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(),
            createResponse: makeSnapshot(blocks: [first, second])
        )
        let model = makeReadyModel(service: service)

        let started = await model.createAndActivate(draft)

        XCTAssertTrue(started)
        XCTAssertEqual(service.createCalls, 1)
        XCTAssertEqual(service.activationCalls, 0)
        XCTAssertEqual(
            model.errorMessage,
            "Your plan was saved, but could not be identified safely to start it. Check Plans before trying again."
        )
    }

    func testSetupRequiresServiceLoginAndEveryInstalledBrowser() {
        let granted = BrowserSetupState(id: "a", name: "A", isInstalled: true, permission: .granted)
        let missing = BrowserSetupState(id: "b", name: "B", isInstalled: false, permission: .unavailable)
        XCTAssertTrue(
            SetupReadiness.ready(
                serviceReady: true, access: SetupAccessState(browsers: [granted, missing], startsAtLogin: true)))
        for permission in [BrowserPermissionState.unknown, .denied, .unavailable] {
            let blocked = BrowserSetupState(id: "c", name: "C", isInstalled: true, permission: permission)
            XCTAssertFalse(
                SetupReadiness.ready(
                    serviceReady: true, access: SetupAccessState(browsers: [granted, blocked], startsAtLogin: true)))
        }
        XCTAssertFalse(
            SetupReadiness.ready(
                serviceReady: false, access: SetupAccessState(browsers: [granted], startsAtLogin: true)))
        XCTAssertFalse(
            SetupReadiness.ready(
                serviceReady: true, access: SetupAccessState(browsers: [granted], startsAtLogin: false)))
    }

    func testInstallerQuotesPathsAsDataAtBothBoundaries() {
        XCTAssertEqual(ServiceInstaller.shellQuote("a'b"), "'a'\\''b'")
        XCTAssertEqual(ServiceInstaller.appleScriptQuote("a\\b\"c"), "\"a\\\\b\\\"c\"")
        XCTAssertEqual(ServiceInstaller.shellQuote("$(touch nope)`nope`"), "'$(touch nope)`nope`'")
    }

    func testInstallationRejectsConcurrentMutationsBeforeItsStateCheckFinishes() async {
        let active = makeBlock(draft: makeDraft(), phase: .active(naturalEndRemaining: nil))
        let service = ControlledProtectedService(snapshot: makeSnapshot(blocks: [active]))
        let model = AppModel(service: service, automaticallyRefreshes: false)
        await model.refresh()
        service.suspendNextList()
        let installation = Task { await model.installService() }
        while !model.isRefreshing { await Task.yield() }

        XCTAssertTrue(model.isInstallingService)
        let saved = await model.create(makeDraft())
        XCTAssertFalse(saved)
        XCTAssertEqual(service.createCalls, 0)
        await model.installService()

        service.resumeList()
        await installation.value
        XCTAssertFalse(model.isInstallingService)
        XCTAssertNotNil(model.errorMessage)
    }

    func testRefreshKeepsKnownStateWhileNextServiceCheckIsPending() async throws {
        let expected = ProtectedState().snapshot(
            at: Date(timeIntervalSince1970: 100),
            protection: .unavailable
        )
        let service = ControlledProtectedService(snapshot: expected)
        let model = AppModel(service: service, automaticallyRefreshes: false)

        await model.refresh()
        XCTAssertEqual(model.snapshot, expected)
        XCTAssertEqual(model.serviceAvailability, .ready)

        service.suspendNextList()
        let refresh = Task { await model.refresh() }
        while !model.isRefreshing { await Task.yield() }

        XCTAssertEqual(model.snapshot, expected)
        XCTAssertEqual(model.serviceAvailability, .ready)

        service.resumeList()
        await refresh.value
        XCTAssertEqual(model.snapshot, expected)
        XCTAssertEqual(model.serviceAvailability, .ready)
    }

    func testServiceOutageRetainsActivePlanBlocksWritesAndRecovers() async {
        let active = makeBlock(draft: makeDraft(), phase: .active(naturalEndRemaining: nil))
        let knownSnapshot = makeSnapshot(blocks: [active])
        let service = ControlledProtectedService(snapshot: knownSnapshot)
        let model = makeReadyModel(service: service)

        await model.refresh()
        await model.refreshSetup()
        XCTAssertTrue(model.hasCompletedSetup)
        XCTAssertFalse(model.shouldShowInitialSetup)
        XCTAssertTrue(model.canRequestUnlock)

        service.failNextList()
        await model.refresh()

        XCTAssertEqual(model.snapshot, knownSnapshot)
        XCTAssertEqual(model.activeBlocks, [active])
        XCTAssertEqual(model.serviceAvailability, .unavailable("State check failed."))
        XCTAssertFalse(model.canRequestUnlock)
        XCTAssertFalse(model.canChangeBlocks)
        XCTAssertTrue(model.hasCompletedSetup)
        XCTAssertFalse(model.shouldShowInitialSetup)

        let saved = await model.create(makeDraft())
        XCTAssertFalse(saved)
        XCTAssertEqual(service.createCalls, 0)

        await model.refresh()

        XCTAssertEqual(model.snapshot, knownSnapshot)
        XCTAssertEqual(model.activeBlocks, [active])
        XCTAssertEqual(model.serviceAvailability, .ready)
        XCTAssertTrue(model.canRequestUnlock)
        XCTAssertFalse(model.shouldShowInitialSetup)
    }

    func testInstalledServiceColdOutageKeepsRecoveryRouteAndDoesNotInstall() async {
        let active = makeBlock(draft: makeDraft(), phase: .active(naturalEndRemaining: nil))
        let service = ControlledProtectedService(snapshot: makeSnapshot(blocks: [active]))
        service.failNextList()
        var installCalls = 0
        let model = AppModel(
            service: service,
            automaticallyRefreshes: false,
            setupProbe: {
                SetupAccessState(browsers: [], startsAtLogin: false)
            },
            serviceInstallationCheck: { true },
            serviceInstallAction: { _, _, _ in installCalls += 1 }
        )

        await model.refresh()
        await model.refreshSetup()

        XCTAssertEqual(model.serviceAvailability, .unavailable("State check failed."))
        XCTAssertTrue(model.isRecoveringServiceConnection)
        XCTAssertFalse(model.shouldShowInitialSetup)
        XCTAssertFalse(model.hasCompletedSetup)
        XCTAssertFalse(model.canRequestUnlock)
        XCTAssertFalse(model.canChangeBlocks)

        await model.installService()
        XCTAssertEqual(installCalls, 0)
        XCTAssertFalse(model.isInstallingService)

        XCTAssertTrue(model.beginAppUpdateRecovery())
        await model.refresh()
        XCTAssertNil(model.snapshot)
        XCTAssertEqual(model.serviceAvailability, .unavailable("State check failed."))
        model.endAppUpdateRecovery()
        await model.refresh()

        XCTAssertEqual(model.serviceAvailability, .ready)
        XCTAssertEqual(model.activeBlocks, [active])
        XCTAssertFalse(model.isRecoveringServiceConnection)
        XCTAssertFalse(model.shouldShowInitialSetup)
    }

    func testFreshInstallStillShowsInitialSetup() async {
        let service = ControlledProtectedService(snapshot: makeSnapshot())
        service.failNextList()
        var installationExists = false
        let model = AppModel(
            service: service,
            automaticallyRefreshes: false,
            setupProbe: {
                SetupAccessState(browsers: [], startsAtLogin: false)
            },
            serviceInstallationCheck: { installationExists }
        )

        await model.refresh()
        XCTAssertFalse(model.shouldShowInitialSetup)

        await model.refreshSetup()

        XCTAssertFalse(model.hasCompletedSetup)
        XCTAssertTrue(model.shouldShowInitialSetup)

        installationExists = true
        XCTAssertTrue(model.isRecoveringServiceConnection)
        XCTAssertFalse(model.shouldShowInitialSetup)
        await model.refresh()
        XCTAssertFalse(model.isRecoveringServiceConnection)
        XCTAssertTrue(model.shouldShowInitialSetup)
    }

    func testCancelBreakUsesServiceAndAcceptsActiveSnapshot() async {
        let draft = makeDraft()
        let id = UUID()
        let waiting = makeBlock(
            id: id,
            revision: 3,
            draft: draft,
            phase: .waitingForBreak(remaining: 45, naturalEndRemaining: nil)
        )
        let active = makeBlock(
            id: id,
            revision: 4,
            draft: draft,
            phase: .active(naturalEndRemaining: nil)
        )
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(blocks: [waiting]),
            cancelBreakResponse: makeSnapshot(blocks: [active])
        )
        let model = AppModel(service: service, automaticallyRefreshes: false)
        await model.refresh()

        let cancelled = await model.cancelBreak(for: waiting)

        XCTAssertTrue(cancelled)
        XCTAssertEqual(service.cancelBreakCalls, 1)
        XCTAssertEqual(service.lastCancelledBreakID, id)
        XCTAssertEqual(model.blocks, [active])
    }

    func testCancelBreakDoesNotCallOlderServiceInterface() async {
        let draft = makeDraft()
        let waiting = makeBlock(
            draft: draft,
            phase: .waitingForBreak(remaining: 45, naturalEndRemaining: nil)
        )
        let service = ControlledProtectedService(
            snapshot: makeSnapshot(blocks: [waiting], serviceVersion: "2")
        )
        let model = AppModel(service: service, automaticallyRefreshes: false)
        await model.refresh()

        let cancelled = await model.cancelBreak(for: waiting)

        XCTAssertFalse(cancelled)
        XCTAssertEqual(service.cancelBreakCalls, 0)
        XCTAssertEqual(
            model.errorMessage,
            "Update Hard Pause protection before cancelling a break request."
        )
    }

    private func makeDraft(
        name: String = "Test",
        protectionMode: ProtectionMode = .softLock
    ) -> ProtectedBlockDraft {
        ProtectedBlockDraft(
            name: name,
            rules: ProtectedRules(
                blockedDomains: ["example.com"],
                blocksStarterAdultSites: false
            ),
            protectionMode: protectionMode,
            breakDelay: 60,
            fullUnlockDelay: 60,
            breakDuration: 60,
            elapsedDuration: nil
        )
    }

    private func makeBlock(
        id: UUID = UUID(),
        revision: Int = 1,
        draft: ProtectedBlockDraft,
        phase: ProtectedBlockPhase = .inactive
    ) -> ProtectedBlockSnapshot {
        ProtectedBlockSnapshot(id: id, revision: revision, draft: draft, phase: phase)
    }

    private func makeSnapshot(
        blocks: [ProtectedBlockSnapshot] = [],
        serviceVersion: String = ProtectedServiceContract.serviceVersion
    ) -> ProtectedServiceSnapshot {
        ProtectedServiceSnapshot(
            generatedAt: Date(timeIntervalSince1970: 100),
            blocks: blocks,
            effectiveRestrictions: EffectiveRestrictions(
                blockedDomains: [],
                contributingBlockIDs: []
            ),
            protection: ProtectionStatus(
                serviceVersion: serviceVersion,
                isEnforcing: true,
                lastAppliedAt: Date(timeIntervalSince1970: 100),
                issues: []
            )
        )
    }

    private func makeAppleSnapshot(
        phase: AppleLockdownPhase,
        remainingDelay: TimeInterval? = nil,
        operationID: UUID? = nil,
        enablesAdultFilter: Bool = false,
        websiteSyncOperationID: UUID? = nil,
        confirmedWebsiteTargets: AppleWebsiteSyncTargets? = nil
    ) -> AppleLockdownSnapshot {
        AppleLockdownSnapshot(
            phase: phase,
            fullUnlockDelay: phase == .inactive ? nil : 86_400,
            remainingDelay: remainingDelay,
            enablesAdultFilter: enablesAdultFilter,
            filterWasAlreadyEnabled: false,
            shareAcrossDevicesVerified: nil,
            mirroredDomains: [],
            mirroredAllowedDomains: [],
            operationID: operationID,
            websiteSyncOperationID: websiteSyncOperationID,
            confirmedWebsiteTargets: confirmedWebsiteTargets
        )
    }

    private func waitForAppleStatusRead(_ service: ControlledProtectedService) async {
        for _ in 0..<100 where service.appleStatusCalls == 0 { await Task.yield() }
        for _ in 0..<5 { await Task.yield() }
    }

    private func waitForAutomationRequest(_ model: AppModel) async {
        for _ in 0..<100 where model.appleProtection.automationRequest == nil { await Task.yield() }
    }

    private func makeReadyModel(service: ControlledProtectedService) -> AppModel {
        AppModel(
            service: service,
            automaticallyRefreshes: false,
            setupProbe: {
                SetupAccessState(
                    browsers: [
                        BrowserSetupState(
                            id: "browser",
                            name: "Browser",
                            isInstalled: true,
                            permission: .granted
                        )
                    ],
                    startsAtLogin: true
                )
            }
        )
    }
}

@MainActor
private final class ControlledProtectedService: ProtectedServiceServing {
    private(set) var activationCalls = 0
    private(set) var createCalls = 0
    private(set) var cancelBreakCalls = 0
    private(set) var endCalls = 0
    private(set) var appleStatusCalls = 0
    private(set) var websiteSyncBeginCalls = 0
    private(set) var appleEndCalls = 0
    private(set) var lastActivationID: UUID?
    private(set) var lastActivationRevision: Int?
    private(set) var lastCancelledBreakID: UUID?
    private var snapshot: ProtectedServiceSnapshot
    private let createResponse: ProtectedServiceSnapshot?
    private let activationResponse: ProtectedServiceSnapshot?
    private let cancelBreakResponse: ProtectedServiceSnapshot?
    private let endResponse: ProtectedServiceSnapshot?
    private var appleSnapshot: AppleLockdownSnapshot?
    private let appleEndResponse: AppleLockdownSnapshot?
    private let activationError: ControlledServiceError?
    private let failsNextListAfterActivation: Bool
    private var shouldFailNextList = false
    private var shouldSuspendList = false
    private var continuation: CheckedContinuation<Void, Never>?

    init(
        snapshot: ProtectedServiceSnapshot,
        createResponse: ProtectedServiceSnapshot? = nil,
        activationResponse: ProtectedServiceSnapshot? = nil,
        cancelBreakResponse: ProtectedServiceSnapshot? = nil,
        endResponse: ProtectedServiceSnapshot? = nil,
        appleSnapshot: AppleLockdownSnapshot? = nil,
        appleEndResponse: AppleLockdownSnapshot? = nil,
        activationError: ControlledServiceError? = nil,
        failsNextListAfterActivation: Bool = false
    ) {
        self.snapshot = snapshot
        self.createResponse = createResponse
        self.activationResponse = activationResponse
        self.cancelBreakResponse = cancelBreakResponse
        self.endResponse = endResponse
        self.appleSnapshot = appleSnapshot
        self.appleEndResponse = appleEndResponse
        self.activationError = activationError
        self.failsNextListAfterActivation = failsNextListAfterActivation
    }

    var installedBuild: UInt64 = 0
    var managedRequests = 0
    func updateInstallationStatus() async throws -> ProtectedServiceUpdateInstallationStatus {
        let protection = snapshot.protection
        return .init(
            installedAppBuild: installedBuild,
            protection: ProtectionStatus(
                serviceVersion: protection.serviceVersion, isEnforcing: protection.isEnforcing,
                lastAppliedAt: protection.lastAppliedAt, issues: protection.issues,
                releaseBuild: String(installedBuild)))
    }

    func requestManagedUpdate(bundlePath: String) async throws -> UUID {
        managedRequests += 1
        return UUID()
    }

    func suspendNextList() {
        shouldSuspendList = true
    }

    func resumeList() {
        continuation?.resume()
        continuation = nil
    }

    func failNextList() {
        shouldFailNextList = true
    }

    private(set) var listCalls = 0

    func list() async throws -> ProtectedServiceSnapshot {
        listCalls += 1
        if shouldSuspendList {
            shouldSuspendList = false
            await withCheckedContinuation { continuation = $0 }
        }
        if shouldFailNextList {
            shouldFailNextList = false
            throw ControlledServiceError.listFailed
        }
        return snapshot
    }

    func create(_ draft: ProtectedBlockDraft) async throws -> ProtectedServiceSnapshot {
        createCalls += 1
        if let createResponse {
            snapshot = createResponse
        }
        return snapshot
    }

    func update(
        id: UUID,
        expectedRevision: Int,
        draft: ProtectedBlockDraft
    ) async throws -> ProtectedServiceSnapshot {
        snapshot
    }

    func delete(id: UUID, expectedRevision: Int) async throws -> ProtectedServiceSnapshot {
        snapshot
    }

    func activate(id: UUID, expectedRevision: Int) async throws -> ProtectedServiceSnapshot {
        activationCalls += 1
        lastActivationID = id
        lastActivationRevision = expectedRevision
        if let activationError {
            shouldFailNextList = failsNextListAfterActivation
            throw activationError
        }
        if let activationResponse {
            snapshot = activationResponse
        }
        return snapshot
    }

    func requestBreak(id: UUID) async throws -> ProtectedServiceSnapshot {
        snapshot
    }

    func cancelBreak(id: UUID) async throws -> ProtectedServiceSnapshot {
        cancelBreakCalls += 1
        lastCancelledBreakID = id
        if let cancelBreakResponse {
            snapshot = cancelBreakResponse
        }
        return snapshot
    }

    func requestEnd(id: UUID) async throws -> ProtectedServiceSnapshot {
        endCalls += 1
        if let endResponse { snapshot = endResponse }
        return snapshot
    }

    func appleLockdownStatus() async throws -> AppleLockdownSnapshot {
        appleStatusCalls += 1
        guard let appleSnapshot else { throw AppleLockdownError.unavailable }
        return appleSnapshot
    }

    func requestAppleLockdownEnd() async throws -> AppleLockdownSnapshot {
        appleEndCalls += 1
        guard let appleEndResponse else { throw AppleLockdownError.unavailable }
        appleSnapshot = appleEndResponse
        return appleEndResponse
    }

    func beginAppleWebsiteSync() async throws -> AppleWebsiteSyncOperation {
        websiteSyncBeginCalls += 1
        throw AppleLockdownError.unavailable
    }
}

private enum ControlledServiceError: LocalizedError {
    case failed
    case listFailed

    var errorDescription: String? {
        switch self {
        case .failed: return "Activation failed."
        case .listFailed: return "State check failed."
        }
    }
}
