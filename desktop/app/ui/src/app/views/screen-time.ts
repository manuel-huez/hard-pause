import { longDuration } from '../../domain/format.ts';
import type { ScreenTime, WebsiteEntries } from '../../domain/model.ts';
import { type Dialog, Message, type Model } from '../model.ts';
import { isBusy } from '../status.ts';
import {
  button,
  type H,
  heading,
  icon,
  muted,
  panel,
  spinner,
  toggle,
  warningLine,
} from './common.ts';
import { sheet } from './plans.ts';

// Screen Time protection on Mac: the Settings card and its dialogs. The host
// works in System Settings and tells how far it is (README.md).

const BENEFITS = 'Add Apple’s website restrictions, with a private code kept by Hard Pause.';
const HANDS_OFF = 'This opens System Settings. Leave the keyboard and mouse alone while it runs.';

const stateLabel = (screenTime: ScreenTime | undefined) => {
  if (screenTime === undefined) return 'Checking';
  if (screenTime.needed === 'repair') return 'Needs attention';
  switch (screenTime.phase) {
    case 'inactive':
      return 'Not set up';
    case 'pendingSetup':
      return 'Setup incomplete';
    case 'active':
      return 'On';
    case 'waitingForFullUnlock':
      return 'Waiting';
    case 'readyForRelease':
    case 'releaseInProgress':
      return 'Ending';
  }
};

const statusText = (screenTime: ScreenTime | undefined): string => {
  switch (screenTime?.phase) {
    case undefined:
      return 'Connecting to Screen Time protection.';
    case 'inactive':
      return BENEFITS;
    case 'pendingSetup':
      return 'The private code is saved, but setup did not finish.';
    case 'active':
      if (screenTime.needed === 'repair') {
        return 'The Screen Time code or its website limits were removed outside Hard Pause.';
      }
      if (screenTime.needed === 'syncWebsites') {
        return 'The website limits in Screen Time do not match your plans yet.';
      }
      return screenTime.inUse
        ? 'Screen Time stays protected until the last plan that uses it ends.'
        : 'Screen Time is ready for your next plan. No current plan needs it.';
    case 'waitingForFullUnlock':
      return screenTime.remainingDelay === undefined
        ? 'The code can be removed once all plans that use it have ended.'
        : `The code can be removed in ${longDuration(screenTime.remainingDelay)}, once all plans that use it have ended.`;
    case 'readyForRelease':
    case 'releaseInProgress':
      return 'The wait is complete. Hard Pause can remove its Screen Time code.';
  }
};

const actions = (h: H, model: Model, screenTime: ScreenTime | undefined) => {
  const disabled = isBusy(model) || model.service !== 'ready';
  const primary = { primary: true, disabled };
  switch (screenTime?.phase) {
    case undefined:
      return false;
    case 'inactive':
      return [
        ...(screenTime.backup?.state === 'restorable'
          ? [
              muted(
                h,
                'iCloud Keychain has a Screen Time code from another device or an earlier setup of this Mac.',
              ),
              button(
                h,
                'Use the saved code',
                Message.ConfirmedScreenTime({ operation: { op: 'restoreBackup' } }),
                { disabled },
              ),
            ]
          : []),
        button(h, 'Set up Screen Time', Message.ClickedScreenTimeSetup(), primary),
      ];
    case 'pendingSetup':
      return button(h, 'Continue setup', Message.ClickedScreenTimeSetup(), primary);
    case 'active':
    case 'waitingForFullUnlock':
      if (screenTime.needed === 'repair') {
        return button(h, 'Restore Screen Time', Message.ClickedScreenTimeUpdate(), primary);
      }
      if (screenTime.needed === 'syncWebsites') {
        return button(h, 'Update Screen Time', Message.ClickedScreenTimeUpdate(), primary);
      }
      return (
        screenTime.phase === 'active' &&
        !screenTime.inUse &&
        button(h, 'Remove Screen Time protection', Message.ClickedScreenTimeRemove(), { disabled })
      );
    case 'readyForRelease':
    case 'releaseInProgress':
      return button(h, 'Finish removing the code', Message.ClickedScreenTimeRemove(), {
        primary: true,
        disabled: disabled || screenTime.inUse,
      });
  }
};

const backupText = (screenTime: ScreenTime) => {
  switch (screenTime.backup?.state) {
    case 'saved':
      return 'The code is also saved in your iCloud Keychain.';
    case 'unavailable':
      return `The code is not saved in iCloud Keychain. ${screenTime.backup.reason ?? ''}`;
    default:
      return undefined;
  }
};

export const screenTimeCard = (h: H, model: Model) => {
  const screenTime = model.screenTime;
  const backup = screenTime === undefined ? undefined : backupText(screenTime);
  return panel(h).children(
    h.div
      .class('summary-line')
      .children(
        heading(h, 3, 'Screen Time protection'),
        h.span
          .class('small strong', screenTime?.needed === 'repair' ? 'warn' : 'muted')
          .children(stateLabel(screenTime)),
      ),
    muted(h, statusText(screenTime)),
    actions(h, model, screenTime),
    h.details.class('disclosure small muted').children(
      h.summary('Details'),
      h.p(
        'If Share Across Devices is on, the code and the limits apply to all your Apple devices.',
      ),
      backup !== undefined && h.p(backup),
      h.p('If a device still asks for a code after removal, use the last removed code.'),
      h.div.children(
        button(h, 'Show last removed code', Message.ClickedLastScreenTimeCode(), {
          compact: true,
          disabled: isBusy(model),
        }),
      ),
    ),
  );
};

type ScreenTimeDialog = Extract<
  Dialog,
  {
    readonly kind:
      'screenTimeSetup' | 'screenTimeUpdate' | 'screenTimeOverwrite' | 'screenTimeResult';
  }
>;

const setup = (
  h: H,
  model: Model,
  open: Extract<ScreenTimeDialog, { readonly kind: 'screenTimeSetup' }>,
) => {
  const valid = !open.needsCode || /^\d{4}$/.test(open.code);
  return sheet(h, 'screen-time-title', 'alert', Message.ClosedDialog()).children(
    h.h2
      .id('screen-time-title')
      .class('display display-2')
      .children(open.needsCode ? 'Enter your current code' : 'Set up Screen Time?'),
    open.needsCode
      ? [
          h.p(
            'Screen Time already has a code. Hard Pause needs it once, to replace it with a private code.',
          ),
          h.input
            .attrs({
              type: 'password',
              inputmode: 'numeric',
              maxlength: '4',
              placeholder: '4 digits',
              'aria-label': 'Current Screen Time code',
              autocomplete: 'off',
            })
            .class('field')
            .value(open.code)
            .on('input', ({ value }) => Message.ChangedScreenTimeCode({ value })),
        ]
      : [
          h.p(BENEFITS),
          model.screenTime?.phase !== 'pendingSetup' &&
            toggle(h, 'Filter adult websites', open.filter, Message.ToggledScreenTimeFilter()),
          muted(
            h,
            'Hard Pause turns on Share Across Devices, so the code and the limits apply to all your Apple devices.',
          ),
        ],
    muted(h, HANDS_OFF),
    h.div.class('actions end').children(
      button(h, 'Cancel', Message.ClosedDialog()),
      button(h, 'Continue', Message.ConfirmedScreenTimeSetup(), {
        primary: true,
        disabled: isBusy(model) || !valid,
      }),
    ),
  );
};

const updateText = (needed: ScreenTime['needed']) => {
  switch (needed) {
    case 'remove':
      return 'All plans that use Screen Time have ended. Hard Pause can now remove its code.';
    case 'repair':
      return 'The protection was removed outside Hard Pause. Hard Pause can now restore it.';
    default:
      return 'Your plans changed. Hard Pause can now update the website limits in Screen Time.';
  }
};

const entries = (h: H, title: string, values: ReadonlyArray<string>) =>
  values.length > 0 && [
    h.p.class('small strong').children(title),
    h.ul
      .class('rule-list')
      .children(values.map((value) => h.li.key(value).class('selectable').children(value))),
  ];

const overwrite = (h: H, model: Model, found: WebsiteEntries) =>
  sheet(h, 'screen-time-title', 'alert', Message.ClosedDialog()).children(
    h.h2
      .id('screen-time-title')
      .class('display display-2')
      .children('Replace Apple website entries?'),
    h.p(
      'Screen Time has website entries that are not in your plans. Hard Pause must remove them to keep the lists in sync.',
    ),
    entries(h, 'Restricted', found.restricted),
    entries(h, 'Allowed', found.allowed),
    h.div
      .class('actions end')
      .children(
        button(h, 'Keep Apple entries', Message.ClosedDialog()),
        button(
          h,
          'Replace and sync',
          Message.ConfirmedScreenTime({ operation: { op: 'syncWebsites', replace: found } }),
          { primary: true, disabled: isBusy(model) },
        ),
      ),
  );

export const screenTimeDialog = (h: H, model: Model, open: ScreenTimeDialog) => {
  switch (open.kind) {
    case 'screenTimeSetup':
      return setup(h, model, open);
    case 'screenTimeOverwrite':
      return overwrite(h, model, open.found);
    case 'screenTimeUpdate':
      return sheet(h, 'screen-time-title', 'alert', Message.ClosedDialog()).children(
        h.h2.id('screen-time-title').class('display display-2').children('Update Screen Time?'),
        h.p(updateText(model.screenTime?.needed)),
        muted(h, HANDS_OFF),
        h.div.class('actions end').children(
          button(h, 'Not now', Message.ClosedDialog()),
          button(h, 'Continue', Message.ConfirmedScreenTimeUpdate(), {
            primary: true,
            disabled: isBusy(model),
          }),
        ),
      );
    case 'screenTimeResult':
      return sheet(h, 'screen-time-title', 'alert', Message.ClosedDialog()).children(
        h.h2
          .id('screen-time-title')
          .class('display display-2')
          .children(
            open.lastCode !== undefined
              ? 'Last removed code'
              : open.failed
                ? 'Screen Time needs attention'
                : 'All done',
          ),
        open.lastCode !== undefined &&
          h.p.class('display display-1 selectable').children(open.lastCode),
        open.failed ? warningLine(h, open.message) : h.p(open.message),
        h.div
          .class('actions end')
          .children(
            open.hasReport && button(h, 'Show report in Finder', Message.ClickedScreenTimeReport()),
            button(h, 'OK', Message.ClosedDialog(), { primary: true }),
          ),
      );
  }
};

/** Covers the app while the host works in System Settings. */
export const screenTimeProgress = (h: H, model: Model) =>
  sheet(h, 'screen-time-title', 'alert', undefined).children(
    h.h2
      .id('screen-time-title')
      .class('display display-2')
      .children(icon(h, 'shield'), h.span('Updating Screen Time')),
    spinner(h, model.screenTime?.activity ?? 'Opening System Settings…'),
    muted(h, 'Leave the keyboard and mouse alone until this finishes.'),
  );
