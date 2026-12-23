import type { UpdateProgress } from '../../domain/model.ts';
import { Message, type Model } from '../model.ts';
import {
  activeBlocks,
  isBusy,
  type ProtectionAction,
  protectionStatus,
  screenTimeState,
  stillOn,
} from '../status.ts';
import { button, type H, heading, icon, muted, panel, spinner } from './common.ts';

// The card for an update or a problem, on Home and in Settings. Nothing shows when all is well.

const updateDetail = (progress: UpdateProgress): string => {
  if (progress.state === 'downloading') return `Downloading… ${progress.percent ?? 0}%`;
  switch (progress.step) {
    case 'prepare':
      return 'Checking for updates…';
    case 'download':
      return 'Downloading…';
    case 'install':
      return 'Installing…';
    case 'restart':
      return 'Restarting…';
  }
};

const update = (h: H, model: Model, progress: UpdateProgress) =>
  progress.state === 'failed'
    ? [
        problemTitle(h, 'The update did not finish'),
        h.p
          .attr('role', 'status')
          .children(progress.message ?? 'It took too long. Keep Hard Pause open and try again.'),
        model.busy === 'update'
          ? spinner(h, 'Checking for updates…')
          : h.div.class('actions').children(
              button(h, 'Try again', Message.ClickedCheckForUpdates(), {
                primary: true,
                disabled: isBusy(model),
              }),
              button(h, 'Not now', Message.DismissedUpdate()),
            ),
      ]
    : [
        heading(h, 2, 'Updating Hard Pause'),
        spinner(h, updateDetail(progress)),
        progress.state === 'downloading' &&
          h.progress
            .attrs({
              max: '100',
              value: String(progress.percent ?? 0),
              'aria-label': 'Download progress',
            })
            .class('bar'),
      ];

const problemTitle = (h: H, text: string) =>
  h.h2.class('display display-2 icon-text').children(icon(h, 'warning', 'warn'), h.span(text));

/** While the service does not answer. */
const connectionBanner = (h: H, model: Model) =>
  h.div
    .class('banner')
    .attr('role', 'status')
    .children(
      h.span.class('spinner').attr('aria-hidden', 'true'),
      h.div
        .class('grow')
        .children(
          h.p.class('strong').children('Cannot reach protection. Trying again…'),
          muted(
            h,
            model.snapshot === undefined
              ? 'You cannot see or change plans until it is back.'
              : 'These are the last known plans. You cannot change them until it is back.',
          ),
        ),
      button(h, 'Try again', Message.ClickedRetry(), { disabled: model.refreshing }),
    );

const title = (action: ProtectionAction): string => {
  switch (action.kind) {
    case 'retryService':
      return 'Protection has a problem';
    case 'finishUpdate':
      return 'Update Hard Pause';
    case 'updateProtection':
      return 'Update protection';
    case 'unreadableBrowser':
      return action.warning;
    case 'allowAccess':
      return 'Hard Pause cannot check your browsers';
    case 'retryBrowsers':
      return 'Browser checks are not running';
    case 'screenTimeOff':
      return 'Screen Time protection is off';
    case 'screenTimeUnchecked':
      return 'Hard Pause cannot check Screen Time';
    case 'browserPolicies':
      return 'Browser policies have a problem';
    case 'enableLogin':
      return 'Hard Pause does not start at sign-in';
  }
};

const detail = (model: Model, action: ProtectionAction): string => {
  switch (action.kind) {
    case 'retryService':
      return model.snapshot?.protection.issues[0]?.message ?? 'Some rules may not apply.';
    case 'finishUpdate':
      return 'This app is older than its protection.';
    case 'updateProtection':
      return 'A new version is ready. An administrator must approve it once.';
    case 'unreadableBrowser':
      return 'Some website rules may not work there. Open a webpage in that browser, and Hard Pause checks again.';
    case 'allowAccess':
      return `Turn on Hard Pause in the Accessibility list in System Settings.${
        activeBlocks(model).length > 0
          ? ' Until then, Hard Pause closes browsers after 30 seconds.'
          : ''
      }`;
    case 'retryBrowsers':
      return 'Some website rules do not work without them.';
    case 'screenTimeOff':
      return 'It was removed outside Hard Pause, but it must be on.';
    case 'screenTimeUnchecked':
    case 'browserPolicies':
      return action.message;
    case 'enableLogin':
      return 'Your plans need it after a restart.';
  }
};

/** Types the code in System Settings, and puts the protection back if it is gone. */
export const checkScreenTime = (h: H, model: Model) =>
  button(h, 'Check now', Message.ConfirmedScreenTime({ operation: { op: 'repair' } }), {
    disabled: isBusy(model),
  });

/** On Home, while Screen Time protection is on. */
export const screenTimeLine = (h: H, model: Model) =>
  protectionStatus(model).kind !== 'unknown' &&
  screenTimeState(model).kind === 'on' &&
  h.p
    .class('sync-line small accent')
    .children(icon(h, 'lock'), h.span('Screen Time is on. Hard Pause set the code and keeps it.'));

const actionButton = (
  h: H,
  model: Model,
  action: Exclude<ProtectionAction, { readonly kind: 'unreadableBrowser' }>,
) => {
  const disabled = isBusy(model);
  switch (action.kind) {
    case 'retryService':
    case 'browserPolicies':
      return button(h, 'Try again', Message.ClickedRetry(), { primary: true });
    case 'screenTimeOff':
      return button(h, 'Restore Screen Time', Message.ClickedScreenTimeUpdate(), {
        primary: true,
        disabled,
      });
    case 'screenTimeUnchecked':
      return checkScreenTime(h, model);
    case 'finishUpdate':
      return model.busy === 'update'
        ? spinner(h, 'Checking for updates…')
        : button(h, 'Update', Message.ClickedCheckForUpdates(), { primary: true, disabled });
    case 'updateProtection':
      return model.busy === 'installing'
        ? spinner(h, 'Updating protection…')
        : button(h, 'Update', Message.ClickedInstallService(), {
            primary: true,
            disabled,
          });
    case 'allowAccess':
      return button(h, 'Open Accessibility Settings', Message.ClickedOpenAccessSettings(), {
        primary: true,
        disabled,
      });
    case 'retryBrowsers':
      return button(h, 'Try again', Message.ClickedRetryBrowsers(), { primary: true });
    case 'enableLogin':
      return button(h, 'Turn on', Message.ClickedEnableAutostart(), {
        primary: true,
        disabled,
      });
  }
};

export const statusCard = (h: H, model: Model, showsAllActions: boolean) => {
  const status = protectionStatus(model);
  const card = panel(h).attr('aria-label', 'Protection status');
  switch (status.kind) {
    case 'updating':
      return card.children(...update(h, model, model.update!));
    case 'unknown':
      return card.children(connectionBanner(h, model));
    case 'protected':
      return false;
    case 'needsAction': {
      const still = stillOn(model);
      const shown = showsAllActions ? status.actions : status.actions.slice(0, 1);
      const more = status.actions.length - shown.length;
      return card.children(
        shown.map((action, index) =>
          h.div
            .key(`${action.kind}-${index}`)
            .class('stack')
            .children(
              problemTitle(h, title(action)),
              h.p.children(detail(model, action)),
              index === 0 && still !== undefined && muted(h, still),
              action.kind !== 'unreadableBrowser' && h.div.children(actionButton(h, model, action)),
            ),
        ),
        more > 0 &&
          h.div.children(
            h.button
              .attr('type', 'button')
              .class('link')
              .on('click', Message.SelectedPane({ pane: 'settings' }))
              .children(`${more} more in Settings`),
          ),
      );
    }
  }
};
