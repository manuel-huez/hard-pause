import { longDuration } from '../../domain/format.ts';
import type { BrowserProtection, ForeignPolicy } from '../../domain/model.ts';
import { Message, type Model } from '../model.ts';
import { activeBlocks, isBusy, isMac, serviceHealthy } from '../status.ts';
import {
  button,
  type H,
  heading,
  icon,
  muted,
  panel,
  spinner,
  summaryLine,
  toggle,
} from './common.ts';
import { devicesCard } from './devices.ts';
import { sheet } from './plans.ts';
import { screenTimeCard } from './screen-time.ts';
import { statusCard } from './status.ts';

// Settings. Stronger website rules come from
// Screen Time on Mac and from browser policies on Windows.

const BENEFITS =
  'Browsers block your plans’ websites themselves. Private windows are off, and so are browser settings that skip the block.';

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
      return 'Ready to remove';
    case 'releaseInProgress':
      return 'Ending';
  }
};

const statusText = (model: Model, protection: BrowserProtection | undefined) => {
  if (protection === undefined) return 'Checking the browser policies…';
  switch (protection.phase) {
    case 'inactive':
      return BENEFITS;
    case 'active':
      return usesPolicies(model)
        ? 'The policies stay on until the last plan that needs them ends.'
        : 'No active plan needs the policies.';
    case 'waitingForFullUnlock':
      return `You can remove the policies ${
        protection.remainingDelay === undefined
          ? ''
          : `in ${longDuration(protection.remainingDelay)}, `
      }after all plans that need them have ended.`;
    case 'readyForRelease':
    case 'releaseInProgress':
      return 'You can remove the policies now.';
  }
};

const policyActions = (h: H, model: Model, protection: BrowserProtection | undefined) => {
  const disabled = isBusy(model) || model.service !== 'ready';
  switch (protection?.phase) {
    case undefined:
      return false;
    case 'inactive':
      return button(h, 'Turn on browser policies', Message.ClickedBrowserProtectionSetup(), {
        primary: true,
        disabled,
      });
    case 'active':
      return (
        !usesPolicies(model) &&
        button(h, 'Remove browser policies', Message.ClickedBrowserProtectionEnd(), {
          disabled,
        })
      );
    case 'waitingForFullUnlock':
      return false;
    case 'readyForRelease':
    case 'releaseInProgress':
      return button(h, 'Remove browser policies', Message.ClickedBrowserProtectionRelease(), {
        primary: true,
        disabled: disabled || usesPolicies(model),
      });
  }
};

const browserPolicyCard = (h: H, model: Model) => {
  const protection = model.browserProtection;
  if (protection === undefined && model.service !== 'ready') return false;
  return panel(h).children(
    h.div
      .class('summary-line')
      .children(
        heading(h, 3, 'Browser policies'),
        h.span
          .class('small strong', protection?.issues.length ? 'warn' : 'muted')
          .children(stateLabel(protection)),
      ),
    muted(h, statusText(model, protection)),
    ...(protection?.issues ?? []).map((issue) =>
      h.p.key(issue.code).class('warning').children(icon(h, 'warning'), h.span(issue.message)),
    ),
    policyActions(h, model, protection),
    protection !== undefined &&
      protection.phase !== 'inactive' &&
      h.details
        .class('disclosure small muted')
        .children(
          h.summary('Details'),
          h.div
            .class('stack small-gap')
            .children(
              ...protection.browsers.map((browser) =>
                summaryLine(h, browser.name, browser.applied ? 'On' : 'Not on'),
              ),
              summaryLine(h, 'Safe search', protection.enforcesSafeSearch ? 'On' : 'Off'),
              h.p('When you remove the policies, Hard Pause puts your browser settings back.'),
            ),
        ),
  );
};

const adultList = (h: H, model: Model) =>
  panel(h).children(
    heading(h, 3, 'Adult website list'),
    muted(h, model.adultDb?.status ?? 'Checking the list…'),
    model.busy === 'adultList'
      ? spinner(h, 'Updating the list…')
      : button(h, 'Update list', Message.ClickedRefreshAdultList(), { disabled: isBusy(model) }),
  );

const privacy = (h: H) =>
  panel(h).children(
    heading(h, 3, 'Privacy'),
    muted(
      h,
      'No account and no tracking. Plans stay on this computer and your paired devices. Tab addresses are checked here and never uploaded.',
    ),
    h.details
      .class('disclosure small muted')
      .children(
        h.summary('Details'),
        h.p(
          'Hard Pause connects to the internet only to download updates and the adult website list, and to ask public time servers for the time. If a plan blocks adult websites, it also asks the websites you open for their adult label.',
        ),
      ),
  );

const dateTime = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });

const about = (h: H, model: Model) => {
  const healthy = serviceHealthy(model);
  const protection = model.snapshot?.protection;
  return panel(h).children(
    heading(h, 3, 'About'),
    model.appInfo !== undefined &&
      muted(h, `Hard Pause ${model.appInfo.version} (${model.appInfo.build})`),
    muted(h, 'If the check finds a new version, Hard Pause installs it.'),
    model.busy === 'update'
      ? spinner(h, 'Checking for updates…')
      : button(h, 'Check for updates', Message.ClickedCheckForUpdates(), {
          disabled: isBusy(model) || model.update !== undefined,
        }),
    h.details
      .class('disclosure')
      .children(
        h.summary('Technical details'),
        h.div
          .class('stack small-gap')
          .children(
            summaryLine(h, 'Protection', healthy ? 'Running' : 'Has a problem'),
            protection !== undefined && [
              summaryLine(
                h,
                'Protection version',
                protection.releaseVersion === undefined
                  ? 'Unknown'
                  : `${protection.releaseVersion} (${protection.releaseBuild ?? '?'})`,
              ),
              summaryLine(
                h,
                'Blocked addresses',
                model.snapshot?.blockedDomainCount === 0
                  ? 'None'
                  : protection.isEnforcing
                    ? 'Applied'
                    : 'Not applied',
              ),
              protection.lastAppliedAt !== undefined &&
                summaryLine(h, 'Last applied', dateTime.format(new Date(protection.lastAppliedAt))),
            ],
            ...(model.agent?.browsers ?? []).map((browser) =>
              summaryLine(h, browser.name, browser.status),
            ),
            ...(protection?.issues ?? []).map((issue) =>
              h.p
                .key(issue.code)
                .class('warning')
                .children(icon(h, 'warning'), h.span(issue.message)),
            ),
          ),
      ),
  );
};

export const settingsPane = (h: H, model: Model) =>
  h.div
    .class('pane')
    .children(
      heading(h, 1, 'Settings'),
      statusCard(h, model, true),
      devicesCard(h, model),
      isMac(model) ? screenTimeCard(h, model) : browserPolicyCard(h, model),
      adultList(h, model),
      privacy(h),
      about(h, model),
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
    h.h2.id('policies-title').class('display display-2').children('Turn on browser policies?'),
    h.p('This changes Microsoft Edge, Google Chrome, Brave and Firefox. ' + BENEFITS),
    muted(
      h,
      'A Hard Pause plan needs these policies. They stay on until the last Hard Pause plan ends.',
    ),
    toggle(h, 'Force safe search', safeSearch, Message.ToggledSafeSearch()),
    foreign.length > 0 && [
      h.p
        .class('warning')
        .attr('role', 'alert')
        .children(
          icon(h, 'warning'),
          h.span(
            'Another program set these policies. Hard Pause replaces them now, and puts them back when you remove its own.',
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
