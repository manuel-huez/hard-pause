import type { BrowserProtection, ForeignPolicy } from '../../domain/model.ts';
import { Message, type Model } from '../model.ts';
import { activeBlocks, isBusy, isMac, serviceHealthy } from '../status.ts';
import { button, type H, heading, icon, muted, panel, summaryLine, toggle } from './common.ts';
import { deviceCards } from './devices.ts';
import { sheet } from './plans.ts';
import { screenTimeCard } from './screen-time.ts';
import { statusCard } from './status.ts';

// Settings (specs/app-worker-cli.md 1.10). Stronger website rules come from
// Screen Time on Mac and from browser policies on Windows.

const BENEFITS =
  'Browsers follow your plans’ website rules. Private windows and browser DNS settings that skip blocked domains are turned off.';

const usesPolicies = (model: Model) =>
  activeBlocks(model).some((block) => block.draft.protectionMode === 'lockdown');

const stateLabel = (protection: BrowserProtection | undefined) => {
  if (protection === undefined) return 'Checking';
  if (protection.issues.length > 0) return 'Needs attention';
  switch (protection.phase) {
    case 'inactive':
      return 'Not set up';
    case 'active':
      return 'On';
    case 'waitingForFullUnlock':
      return 'Waiting';
    case 'readyForRelease':
    case 'releaseInProgress':
      return 'Ending';
  }
};

const statusText = (model: Model, protection: BrowserProtection | undefined) => {
  if (protection === undefined) return 'Connecting to browser protection policies.';
  switch (protection.phase) {
    case 'inactive':
      return BENEFITS;
    case 'active':
      return usesPolicies(model)
        ? 'The policies stay on until the last plan that uses them ends.'
        : 'The policies are ready for your next plan. No current plan needs them.';
    case 'waitingForFullUnlock':
      return 'The policies can be removed once all plans that use them have ended.';
    case 'readyForRelease':
    case 'releaseInProgress':
      return 'The wait is complete. Hard Pause can remove its browser policies once all plans have ended.';
  }
};

const policyActions = (h: H, model: Model, protection: BrowserProtection | undefined) => {
  const disabled = isBusy(model) || model.service !== 'ready';
  switch (protection?.phase) {
    case undefined:
      return false;
    case 'inactive':
      return button(
        h,
        'Turn on browser protection policies',
        Message.ClickedBrowserProtectionSetup(),
        {
          primary: true,
          disabled,
        },
      );
    case 'active':
      return (
        !usesPolicies(model) &&
        button(h, 'Remove browser protection policies', Message.ClickedBrowserProtectionEnd(), {
          disabled,
        })
      );
    case 'waitingForFullUnlock':
      return false;
    case 'readyForRelease':
    case 'releaseInProgress':
      return button(h, 'Finish removing policies', Message.ClickedBrowserProtectionRelease(), {
        primary: true,
        disabled: disabled || usesPolicies(model),
      });
  }
};

const browserPolicyCard = (h: H, model: Model) => {
  const protection = model.browserProtection;
  return panel(h).children(
    h.div
      .class('summary-line')
      .children(
        heading(h, 3, 'Browser protection policies'),
        h.span
          .class('small strong', protection?.issues.length ? 'warn' : 'muted')
          .children(stateLabel(protection)),
      ),
    muted(h, statusText(model, protection)),
    policyActions(h, model, protection),
    ...(protection?.issues ?? []).map((issue) =>
      h.p.key(issue.code).class('warning').children(icon(h, 'warning'), h.span(issue.message)),
    ),
    protection !== undefined &&
      protection.phase !== 'inactive' &&
      h.details
        .class('disclosure small muted')
        .children(
          h.summary('Details'),
          h.ul
            .class('rule-list')
            .children(
              protection.browsers.map((browser) =>
                h.li
                  .key(browser.id)
                  .children(
                    `${browser.name}: ${browser.applied ? 'Policies applied' : 'Not installed'}`,
                  ),
              ),
            ),
          h.p(`Safe search: ${protection.enforcesSafeSearch ? 'On' : 'Off'}`),
          h.p('Hard Pause restores the browser settings it changed when the policies are removed.'),
        ),
  );
};

const adultDatabase = (h: H, model: Model) =>
  panel(h).children(
    heading(h, 3, 'Adult website database'),
    muted(h, model.adultDb?.status ?? 'Loading local adult website list…'),
    h.details.class('disclosure small muted').children(
      h.summary('List and browser details'),
      ...(model.agent?.browsers ?? []).map((browser) =>
        h.p.key(browser.id).children(`${browser.name}: ${browser.status}`),
      ),
      h.div.children(
        button(h, 'Update website list', Message.ClickedRefreshAdultList(), {
          compact: true,
          disabled: isBusy(model),
        }),
      ),
    ),
  );

const developerDetails = (h: H, model: Model) => {
  const healthy = serviceHealthy(model);
  const protection = model.snapshot?.protection;
  return h.details
    .class('panel disclosure')
    .children(
      h.summary('Developer details'),
      h.p
        .class('display display-3', healthy ? 'accent' : 'warn')
        .children(
          icon(h, healthy ? 'check' : 'warning'),
          h.span(healthy ? 'Service connected' : 'Service needs attention'),
        ),
      protection !== undefined && [
        summaryLine(
          h,
          'Service version',
          protection.releaseVersion === undefined
            ? 'Unknown'
            : `${protection.releaseVersion} (${protection.releaseBuild ?? '?'})`,
        ),
        summaryLine(h, 'Active plans', String(activeBlocks(model).length)),
        summaryLine(
          h,
          'Network rules',
          model.snapshot?.blockedDomainCount === 0
            ? 'None'
            : protection.isEnforcing
              ? 'Applied'
              : 'Needs attention',
        ),
        protection.lastAppliedAt !== undefined &&
          summaryLine(h, 'Last applied', new Date(protection.lastAppliedAt).toLocaleString()),
        ...protection.issues.map((issue) =>
          h.p.key(issue.code).class('warning').children(icon(h, 'warning'), h.span(issue.message)),
        ),
      ],
      model.appInfo !== undefined &&
        summaryLine(h, 'App version', `${model.appInfo.version} (${model.appInfo.build})`),
    );
};

export const settingsPane = (h: H, model: Model) =>
  h.div
    .class('pane')
    .children(
      heading(h, 1, 'Settings'),
      statusCard(h, model, true),
      deviceCards(h, model),
      isMac(model) ? screenTimeCard(h, model) : browserPolicyCard(h, model),
      adultDatabase(h, model),
      developerDetails(h, model),
    );

const foreignList = (h: H, foreign: ReadonlyArray<ForeignPolicy>) =>
  h.ul
    .class('rule-list')
    .children(
      foreign.map((policy) =>
        h.li
          .key(`${policy.browser}/${policy.policy}`)
          .class('selectable')
          .children(`${policy.browser}: ${policy.policy} = ${policy.value}`),
      ),
    );

export const browserProtectionSetup = (
  h: H,
  model: Model,
  safeSearch: boolean,
  foreign: ReadonlyArray<ForeignPolicy>,
) =>
  sheet(h, 'policies-title', 'alert', Message.ClosedDialog()).children(
    h.h2
      .id('policies-title')
      .class('display display-2')
      .children('Turn on browser protection policies?'),
    h.p(
      'Hard Pause sets policies for Microsoft Edge, Google Chrome, Brave and Firefox. ' + BENEFITS,
    ),
    muted(
      h,
      'Hard Pause plans need these policies. They stay on until the last plan that uses them ends.',
    ),
    toggle(h, 'Force safe search', safeSearch, Message.ToggledSafeSearch()),
    foreign.length > 0 && [
      h.p
        .class('warning')
        .attr('role', 'alert')
        .children(
          icon(h, 'warning'),
          h.span(
            'Another program already set these browser policies. Hard Pause will replace them and restore them when the policies are removed.',
          ),
        ),
      foreignList(h, foreign),
    ],
    h.div.class('actions end').children(
      button(h, 'Cancel', Message.ClosedDialog(), {
        disabled: model.busy === 'browserProtection',
      }),
      button(
        h,
        foreign.length > 0 ? 'Replace and turn on' : 'Turn on',
        Message.ConfirmedBrowserProtectionSetup(),
        { primary: true, disabled: isBusy(model) },
      ),
    ),
  );
