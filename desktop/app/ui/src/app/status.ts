import type { Block, ProtectionMode } from '../domain/model.ts';
import type { Model } from './model.ts';

// What the app derives from the latest refresh: setup readiness and the
// actions the protection status card offers.

export const elapsed = (model: Model): number => Math.max(0, (model.now - model.snapshotAt) / 1000);

export const blocks = (model: Model): ReadonlyArray<Block> => model.snapshot?.blocks ?? [];
export const activeBlocks = (model: Model): ReadonlyArray<Block> =>
  blocks(model).filter((block) => block.phase.kind !== 'inactive');

const versionNumber = (value: string | undefined) =>
  value !== undefined && /^\d+$/.test(value) ? Number(value) : undefined;

/** The installed service contract against the one this app bundles. */
export const serviceVersion = (model: Model): 'older' | 'current' | 'newer' | 'unknown' => {
  const installed = versionNumber(model.snapshot?.protection.serviceVersion);
  const bundled = versionNumber(model.appInfo?.serviceVersion);
  if (model.service !== 'ready' || installed === undefined || bundled === undefined) {
    return 'unknown';
  }
  return installed < bundled ? 'older' : installed > bundled ? 'newer' : 'current';
};

export const needsAppUpdate = (model: Model): boolean => {
  const releaseBuild = versionNumber(model.snapshot?.protection.releaseBuild);
  return (
    serviceVersion(model) === 'newer' ||
    (releaseBuild !== undefined &&
      model.appInfo !== undefined &&
      releaseBuild > model.appInfo.build)
  );
};

export const serviceHealthy = (model: Model): boolean =>
  model.service === 'ready' &&
  model.snapshot !== undefined &&
  model.snapshot.protection.isEnforcing &&
  model.snapshot.protection.issues.length === 0;

export const isMac = (model: Model): boolean => model.appInfo?.platform === 'mac';

/** Setup step 1: the healthy service at the bundled version. */
export const setupServiceReady = (model: Model): boolean =>
  serviceHealthy(model) && serviceVersion(model) === 'current';

/** Setup step 2: the browser checks run, may read other apps, have its pause page, and can read every open browser. */
export const browserChecksReady = (model: Model): boolean =>
  model.agent !== undefined &&
  model.agent.running &&
  model.agent.access !== false &&
  model.agent.pausePageURL !== undefined &&
  model.agent.browserReadWarning === undefined &&
  model.agent.browsers.every((browser) => !browser.running || browser.readable);

export const setupReady = (model: Model): boolean =>
  setupServiceReady(model) &&
  !needsAppUpdate(model) &&
  model.autostart === true &&
  browserChecksReady(model);

/** No refresh has finished yet. */
export const checking = (model: Model): boolean => model.appInfo === undefined;

/** Also after a completed setup when the service is gone, for example after a reinstall. */
export const showsSetup = (model: Model): boolean =>
  (!model.setupCompleted || model.service === 'notInstalled') &&
  !checking(model) &&
  !needsAppUpdate(model) &&
  model.update === undefined &&
  activeBlocks(model).length === 0;

/** An update runs now. A failed one stays on screen, but it stops nothing. */
const isUpdating = (model: Model): boolean =>
  model.update !== undefined && model.update.state !== 'failed';

export const isBusy = (model: Model): boolean => model.busy !== undefined;

/** Plans can change: setup ready, the service answers, and nothing else is running. */
export const canChangeBlocks = (model: Model): boolean =>
  !isBusy(model) && model.service === 'ready' && setupReady(model) && !isUpdating(model);

/** Break and end requests only need a working service. */
export const canRequestUnlock = (model: Model): boolean =>
  !isBusy(model) && model.service === 'ready' && !isUpdating(model);

export type ProtectionAction =
  | { readonly kind: 'retryService' }
  | { readonly kind: 'finishUpdate' }
  | { readonly kind: 'updateProtection' }
  | { readonly kind: 'unreadableBrowser'; readonly warning: string }
  | { readonly kind: 'allowAccess' }
  | { readonly kind: 'retryBrowsers' }
  | { readonly kind: 'screenTimeOff' }
  | { readonly kind: 'screenTimeUnchecked'; readonly message: string }
  | { readonly kind: 'browserPolicies'; readonly message: string }
  | { readonly kind: 'enableLogin' };

/** Whether Screen Time protection is really on. `none`: not set up, not on a Mac, or ending. */
export const screenTimeState = (
  model: Model,
):
  | { readonly kind: 'none' | 'on' | 'off' }
  | { readonly kind: 'unchecked'; readonly message: string } => {
  const { screenTime, screenTimeError } = model;
  if (screenTimeError !== undefined) return { kind: 'unchecked', message: screenTimeError };
  if (screenTime?.needed === 'repair') return { kind: 'off' };
  if (screenTime?.unchecked) {
    return { kind: 'unchecked', message: 'It must be on, but macOS does not say if it is.' };
  }
  return screenTime?.phase === 'active' || screenTime?.phase === 'waitingForFullUnlock'
    ? { kind: 'on' }
    : { kind: 'none' };
};

export type ProtectionStatus =
  | { readonly kind: 'updating' }
  | { readonly kind: 'unknown' }
  | { readonly kind: 'protected' }
  | { readonly kind: 'needsAction'; readonly actions: ReadonlyArray<ProtectionAction> };

export const protectionStatus = (model: Model): ProtectionStatus => {
  if (model.update !== undefined) return { kind: 'updating' };
  if (needsAppUpdate(model)) return { kind: 'needsAction', actions: [{ kind: 'finishUpdate' }] };
  if (model.service !== 'ready' || serviceVersion(model) === 'unknown') return { kind: 'unknown' };
  if (!serviceHealthy(model)) return { kind: 'needsAction', actions: [{ kind: 'retryService' }] };
  const actions: Array<ProtectionAction> = [];
  const screenTime = screenTimeState(model);
  if (screenTime.kind === 'off') actions.push({ kind: 'screenTimeOff' });
  if (screenTime.kind === 'unchecked') {
    actions.push({ kind: 'screenTimeUnchecked', message: screenTime.message });
  }
  if (!browserChecksReady(model)) {
    const warning = model.agent?.browserReadWarning;
    actions.push(
      model.agent?.access === false
        ? { kind: 'allowAccess' }
        : warning === undefined
          ? { kind: 'retryBrowsers' }
          : { kind: 'unreadableBrowser', warning },
    );
  }
  const policyIssue = model.browserProtection?.issues[0];
  if (policyIssue !== undefined) {
    actions.push({ kind: 'browserPolicies', message: policyIssue.message });
  }
  if (serviceVersion(model) === 'older') actions.push({ kind: 'updateProtection' });
  if (model.autostart !== true) actions.push({ kind: 'enableLogin' });
  return actions.length === 0 ? { kind: 'protected' } : { kind: 'needsAction', actions };
};

/** What keeps working while an action is pending, so a problem never reads as "all good". */
export const stillOn = (model: Model): string | undefined => {
  if (!serviceHealthy(model) || activeBlocks(model).length === 0) return undefined;
  const parts = [
    (model.snapshot?.blockedDomainCount ?? 0) > 0 ? 'website blocking' : undefined,
    browserChecksReady(model) ? 'browser checks' : undefined,
  ].filter((part) => part !== undefined);
  return parts.length === 0 ? undefined : `Still working: ${parts.join(' and ')}.`;
};

export const strongerRulesPhase = (model: Model) =>
  isMac(model) ? model.screenTime?.phase : model.browserProtection?.phase;

/** Screen Time protection or the browser policies are on their way out, so no plan can start with them. */
export const strongerRulesEnding = (model: Model): boolean => {
  const phase = strongerRulesPhase(model);
  return (
    !lockdownReady(model) &&
    (phase === 'waitingForFullUnlock' ||
      phase === 'readyForRelease' ||
      phase === 'releaseInProgress')
  );
};

export const endingText = (model: Model): string => {
  const [name, it] = isMac(model)
    ? ['Screen Time protection is', 'it']
    : ['The browser policies are', 'them'];
  return strongerRulesPhase(model) === 'waitingForFullUnlock'
    ? `${name} ending. When the wait is over, remove ${it} in Settings. Then start this plan.`
    : `${name} ending. Remove ${it} in Settings first, then start this plan.`;
};

/** Whether a plan with this protection can start now, or can ask for the setup it needs. */
export const canStartNow = (model: Model, plan: { readonly protectionMode: ProtectionMode }) =>
  plan.protectionMode !== 'lockdown' || !strongerRulesEnding(model);

/** A Hard Pause plan needs Screen Time or browser policies on, as the service checks on start. */
export const lockdownReady = (model: Model): boolean => {
  if (isMac(model)) return model.screenTime?.phase === 'active';
  const protection = model.browserProtection;
  return (
    protection !== undefined &&
    (protection.phase === 'active' ||
      (protection.phase === 'waitingForFullUnlock' && protection.fullUnlockDelay > 0))
  );
};
