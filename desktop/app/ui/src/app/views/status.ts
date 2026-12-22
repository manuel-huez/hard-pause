import type { UpdateProgress, UpdateStep } from '../../domain/model.ts';
import { Message, type Model } from '../model.ts';
import {
  activeBlocks,
  isBusy,
  needsAppUpdate,
  type ProtectionAction,
  protectionStatus,
  stillOn,
} from '../status.ts';
import { button, type H, heading, icon, muted, panel, spinner } from './common.ts';
import { syncLine } from './devices.ts';

// ProtectionStatusCard (specs/app-worker-cli.md 1.11) for Home and Settings.

const steps: ReadonlyArray<readonly [UpdateStep, string]> = [
  ['prepare', 'Prepare'],
  ['download', 'Download'],
  ['install', 'Install'],
  ['restart', 'Restart'],
];

const stepName = (step: UpdateStep) => steps.find(([id]) => id === step)![1];

const updateTitle = (progress: UpdateProgress) =>
  progress.state === 'failed' ? `${stepName(progress.step)} failed` : 'Updating Hard Pause';

const updateDetail = (progress: UpdateProgress): string => {
  if (progress.state === 'failed') {
    return progress.message ?? 'This step took too long. Keep Hard Pause open and try again.';
  }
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

const update = (h: H, model: Model, progress: UpdateProgress) => {
  const current = steps.findIndex(([id]) => id === progress.step);
  const marker = (index: number) => {
    if (index < current) return icon(h, 'check', 'accent');
    if (index > current) return icon(h, 'circle', 'faint');
    if (progress.state === 'failed') return icon(h, 'warning', 'warn');
    return h.span.class('spinner').attr('aria-hidden', 'true');
  };
  return [
    heading(h, 2, updateTitle(progress)),
    h.p.class('muted').attr('role', 'status').children(updateDetail(progress)),
    h.ol
      .class('stepper')
      .attr('aria-label', 'Update steps')
      .children(
        steps.map(([id, name], index) =>
          h.li
            .key(id)
            .class(index <= current && 'done', index === current && 'current')
            .attr('aria-current', index === current ? 'step' : undefined)
            .children(marker(index), h.span.class('step-name').children(name)),
        ),
      ),
    progress.state === 'downloading' &&
      h.progress
        .attrs({
          max: '100',
          value: String(progress.percent ?? 0),
          'aria-label': 'Download progress',
        })
        .class('bar'),
    progress.state === 'failed' && needsAppUpdate(model) && h.p('Finish the app update'),
    progress.state === 'failed' &&
      h.div.children(
        button(h, 'Retry update', Message.ClickedCheckForUpdates(), { primary: true }),
      ),
  ];
};

/** "Reconnecting to protection…" while the service does not answer. */
export const connectionBanner = (h: H, model: Model) =>
  h.div
    .class('banner')
    .attr('role', 'status')
    .children(
      h.span.class('spinner').attr('aria-hidden', 'true'),
      h.div
        .class('grow')
        .children(
          h.p.class('strong').children('Reconnecting to protection…'),
          muted(
            h,
            model.snapshot === undefined
              ? 'Plan status is unavailable. Changes are paused until the connection returns.'
              : 'Showing the last known plan state. Changes are paused until the connection returns.',
          ),
        ),
      button(h, 'Retry', Message.ClickedRetry(), { disabled: model.refreshing }),
    );

const title = (action: ProtectionAction): string => {
  switch (action.kind) {
    case 'retryService':
      return 'Protection needs a check';
    case 'finishUpdate':
      return 'Finish the app update';
    case 'updateProtection':
      return 'Protection needs an update';
    case 'unreadableBrowser':
      return action.warning;
    case 'allowAccess':
      return 'Hard Pause cannot check browser pages';
    case 'retryBrowsers':
      return 'Browser checks could not be confirmed';
    case 'browserPolicies':
      return 'Browser protection policies need a check';
    case 'enableLogin':
      return 'Hard Pause does not start at sign-in';
  }
};

const detail = (model: Model, action: ProtectionAction): string => {
  switch (action.kind) {
    case 'retryService':
      return (
        model.snapshot?.protection.issues[0]?.message ??
        'The protection service reported a problem.'
      );
    case 'finishUpdate':
      return 'The protection service is newer than this app.';
    case 'updateProtection':
      return 'This app has a newer protection service. One administrator approval is needed.';
    case 'unreadableBrowser':
      return 'Some website rules may not apply. Return to the browser and open a webpage. Hard Pause will check again.';
    case 'allowAccess':
      return 'Turn on Hard Pause in the Accessibility list in System Settings.';
    case 'retryBrowsers':
      return 'Hard Pause Browser Protection did not answer.';
    case 'browserPolicies':
      return action.message;
    case 'enableLogin':
      return 'Turn it on so protection starts again after a restart.';
  }
};

const actionButton = (h: H, model: Model, action: ProtectionAction) => {
  const disabled = isBusy(model);
  switch (action.kind) {
    case 'retryService':
    case 'browserPolicies':
      return button(h, 'Retry protection check', Message.ClickedRetry(), { primary: true });
    case 'finishUpdate':
      return button(h, 'Finish the app update', Message.ClickedCheckForUpdates(), {
        primary: true,
        disabled,
      });
    case 'updateProtection':
      return model.busy === 'installing'
        ? spinner(h, 'Updating protection…')
        : button(h, 'Update protection', Message.ClickedInstallService(), {
            primary: true,
            disabled,
          });
    case 'unreadableBrowser':
      return false;
    case 'allowAccess':
      return button(h, 'Open Accessibility Settings', Message.ClickedOpenAccessSettings(), {
        primary: true,
        disabled,
      });
    case 'retryBrowsers':
      return button(h, 'Retry browser checks', Message.ClickedRetryBrowsers(), { primary: true });
    case 'enableLogin':
      return button(h, 'Start at sign-in', Message.ClickedEnableAutostart(), {
        primary: true,
        disabled,
      });
  }
};

const readyTitle = (model: Model) => {
  const active = activeBlocks(model);
  if (active.length === 0) return 'Protection is ready.';
  return active.some((block) => block.phase.kind === 'breakActive')
    ? 'A break is active.'
    : 'Your pause is active.';
};

export const statusCard = (h: H, model: Model, showsAllActions: boolean) => {
  const status = protectionStatus(model);
  const card = panel(h).class('status-card').attr('aria-label', 'Protection status');
  switch (status.kind) {
    case 'updating':
      return card.children(...update(h, model, model.update!));
    case 'unknown':
      return card.children(connectionBanner(h, model));
    case 'protected':
      return card.children(
        heading(h, 2, readyTitle(model)),
        activeBlocks(model).length === 0 && muted(h, 'No plans are active.'),
        syncLine(h, model),
      );
    case 'needsAction': {
      const [first] = status.actions;
      const still = stillOn(model);
      const shown = showsAllActions ? status.actions : status.actions.slice(0, 1);
      return card.children(
        h.h2
          .class('display display-2 problem')
          .children(icon(h, 'warning', 'warn'), h.span(title(first!))),
        h.p.children(detail(model, first!)),
        still !== undefined && muted(h, still),
        shown.map((action, index) =>
          h.div
            .key(`${action.kind}-${index}`)
            .class('action-row')
            .children(
              index > 0 && h.p.class('small strong').children(title(action)),
              index > 0 && muted(h, detail(model, action)),
              actionButton(h, model, action),
            ),
        ),
      );
    }
  }
};
