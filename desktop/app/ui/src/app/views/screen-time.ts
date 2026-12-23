import { dateTime, longDuration } from '../../domain/format.ts';
import type { ScreenTime, WebsiteEntries } from '../../domain/model.ts';
import { type Dialog, Message, type Model } from '../model.ts';
import { isBusy, screenTimeState } from '../status.ts';
import {
  button,
  type H,
  heading,
  muted,
  panel,
  sheet,
  spinner,
  toggle,
  warningLine,
} from './common.ts';
import { checkScreenTime } from './status.ts';

// Screen Time protection on Mac: the Settings card and its dialogs. The host
// works in System Settings and tells how far it is (README.md).

const BENEFITS =
  'Hard Pause sets a Screen Time code and keeps it. Screen Time can also block your plans’ websites.';
const UNFINISHED_CODE =
  'Hard Pause saved a new code but did not finish setting it. Both codes are safe.';
const HANDS_OFF = 'This opens System Settings. Do not use the keyboard or mouse until it is done.';

const stateLabel = (screenTime: ScreenTime | undefined) => {
  if (screenTime === undefined) return 'Checking';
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
      return 'Ready to remove';
    case 'releaseInProgress':
      return 'Ending';
  }
};

const statusText = (screenTime: ScreenTime | undefined): string => {
  switch (screenTime?.phase) {
    case undefined:
      return 'Checking Screen Time…';
    case 'inactive':
      return BENEFITS;
    case 'pendingSetup':
      return 'The code is saved, but setup did not finish.';
    case 'active':
      if (screenTime.needed === 'repair') {
        return 'The Screen Time code or its websites were removed outside Hard Pause.';
      }
      if (screenTime.needed === 'replaceCode') return UNFINISHED_CODE;
      if (screenTime.needed === 'syncWebsites') {
        return 'The websites in Screen Time do not match your plans yet.';
      }
      return `Hard Pause set the Screen Time code and keeps it. ${
        screenTime.inUse
          ? 'It stays on until the last plan that needs it ends.'
          : 'No active plan needs it now.'
      }${
        screenTime.filtersWebsites
          ? ''
          : ' Hard Pause cannot notice by itself if the code is removed, so check it from time to time.'
      }`;
    case 'waitingForFullUnlock':
      return screenTime.remainingDelay === undefined
        ? 'You can remove the code after all plans that need it have ended.'
        : `You can remove the code in ${longDuration(screenTime.remainingDelay)}, after all plans that need it have ended.`;
    case 'readyForRelease':
    case 'releaseInProgress':
      return 'You can remove the Screen Time code now.';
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
          ? [muted(h, 'Your iCloud Keychain has a code from another device or an earlier setup.')]
          : []),
        h.div
          .class('actions')
          .children(
            button(h, 'Set up Screen Time', Message.ClickedScreenTimeSetup(), primary),
            screenTime.backup?.state === 'restorable' &&
              button(
                h,
                'Use the saved code',
                Message.ConfirmedScreenTime({ operation: { op: 'restoreBackup' } }),
                { disabled },
              ),
          ),
      ];
    case 'pendingSetup':
      return button(h, 'Continue setup', Message.ClickedScreenTimeSetup(), primary);
    case 'active':
    case 'waitingForFullUnlock':
      if (screenTime.needed === 'repair') {
        return button(h, 'Restore Screen Time', Message.ClickedScreenTimeUpdate(), primary);
      }
      if (screenTime.needed === 'replaceCode') {
        return button(h, 'Finish the new code', Message.ClickedScreenTimeUpdate(), primary);
      }
      if (screenTime.needed === 'syncWebsites') {
        return button(h, 'Update Screen Time', Message.ClickedScreenTimeUpdate(), primary);
      }
      return h.div.class('actions').children(
        checkScreenTime(h, model),
        button(
          h,
          'Replace the code',
          Message.ConfirmedScreenTime({ operation: { op: 'replaceCode' } }),
          { disabled },
        ),
        screenTime.phase === 'active' &&
          !screenTime.inUse &&
          button(h, 'Remove Screen Time protection', Message.ClickedScreenTimeRemove(), {
            disabled,
          }),
      );
    case 'readyForRelease':
    case 'releaseInProgress':
      return button(h, 'Remove the code', Message.ClickedScreenTimeRemove(), {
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
  const { screenTime } = model;
  const state = screenTimeState(model);
  if (screenTime === undefined && model.service !== 'ready') return false;
  const backup = screenTime === undefined ? undefined : backupText(screenTime);
  return panel(h).children(
    h.div
      .class('summary-line')
      .children(
        heading(h, 3, 'Screen Time protection'),
        h.span
          .class(
            'small strong',
            state.kind === 'on' ? 'accent' : state.kind === 'none' ? 'muted' : 'warn',
          )
          .children(
            state.kind === 'off'
              ? 'Off'
              : state.kind === 'unchecked'
                ? 'Cannot check'
                : stateLabel(screenTime),
          ),
      ),
    state.kind === 'unchecked' ? warningLine(h, state.message) : muted(h, statusText(screenTime)),
    screenTime?.codeConfirmedAt !== undefined &&
      muted(h, `Screen Time last accepted the code on ${dateTime(screenTime.codeConfirmedAt)}.`),
    actions(h, model, screenTime),
    h.details.class('disclosure small muted').children(
      h.summary('Details'),
      h.div.class('stack').children(
        h.p(
          'If Share Across Devices is on in Screen Time, the code applies to all your Apple devices.',
        ),
        backup !== undefined && h.p(backup),
        screenTime?.phase === 'inactive' && [
          h.p('If a device still asks for a code after removal, use the last removed code.'),
          h.div.children(
            button(h, 'Show last removed code', Message.ClickedLastScreenTimeCode(), {
              compact: true,
              disabled: isBusy(model),
            }),
          ),
        ],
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
      .children(open.needsCode ? 'Enter your Screen Time code' : 'Set up Screen Time?'),
    open.needsCode
      ? [
          h.p(
            'Screen Time already has a code. Hard Pause needs it once, to replace it with its own.',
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
            toggle(
              h,
              'Block websites in Screen Time',
              open.filter,
              Message.ToggledScreenTimeFilter(),
            ),
          model.screenTime?.phase !== 'pendingSetup' &&
            muted(
              h,
              'This blocks the websites of your plans, and turns on Apple’s adult website filter.',
            ),
          muted(
            h,
            'Hard Pause turns on Share Across Devices, so the code applies to all your Apple devices.',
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

const updateContent = (needed: ScreenTime['needed']) => {
  switch (needed) {
    case 'remove':
      return {
        title: 'Remove the Screen Time code?',
        text: 'All plans that need it have ended.',
        confirm: 'Remove the code',
      };
    case 'repair':
      return {
        title: 'Restore Screen Time protection?',
        text: 'It was removed outside Hard Pause. Your plan needs it.',
        confirm: 'Restore',
      };
    case 'replaceCode':
      return {
        title: 'Finish the new Screen Time code?',
        text: UNFINISHED_CODE,
        confirm: 'Finish',
      };
    default:
      return {
        title: 'Update Screen Time?',
        text: 'Your plans changed. The websites in Screen Time must change too.',
        confirm: 'Update',
      };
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
      .children('Replace the websites in Screen Time?'),
    h.p(
      'Screen Time has websites that are not in your plans. Hard Pause must remove them to keep both the same.',
    ),
    entries(h, 'Blocked', found.restricted),
    entries(h, 'Allowed', found.allowed),
    h.div
      .class('actions end')
      .children(
        button(h, 'Cancel', Message.ClosedDialog()),
        button(
          h,
          'Replace',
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
    case 'screenTimeUpdate': {
      const update = updateContent(model.screenTime?.needed);
      return sheet(h, 'screen-time-title', 'alert', Message.ClosedDialog()).children(
        h.h2.id('screen-time-title').class('display display-2').children(update.title),
        h.p(update.text),
        muted(h, HANDS_OFF),
        h.div.class('actions end').children(
          button(h, 'Not now', Message.ClosedDialog()),
          button(h, update.confirm, Message.ConfirmedScreenTimeUpdate(), {
            primary: true,
            disabled: isBusy(model),
          }),
        ),
      );
    }
    case 'screenTimeResult':
      return sheet(h, 'screen-time-title', 'alert', Message.ClosedDialog()).children(
        h.h2.id('screen-time-title').class('display display-2').children(open.title),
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
    h.h2.id('screen-time-title').class('display display-2').children('Updating Screen Time'),
    spinner(h, model.screenTime?.activity ?? 'Opening System Settings…'),
    muted(h, 'Do not use the keyboard or mouse until this is done.'),
  );
