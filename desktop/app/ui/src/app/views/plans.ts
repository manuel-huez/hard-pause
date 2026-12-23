import {
  allowsBreaks,
  blockWebsites,
  breakConfirmation,
  canCancelBreak,
  canRequestBreak,
  canRequestEnd,
  longDuration,
  modeName,
  phaseDetail,
  phaseIcon,
  phaseProgress,
  phaseStatus,
  ruleSummary,
} from '../../domain/format.ts';
import type { View } from 'effect/ui';
import type { Block, Draft } from '../../domain/model.ts';
import { Message, type Model } from '../model.ts';
import {
  activeBlocks,
  blocks,
  canChangeBlocks,
  canRequestUnlock,
  elapsed,
  isMac,
  protectionStatus,
} from '../status.ts';
import {
  button,
  type H,
  heading,
  icon,
  type IconName,
  muted,
  panel,
  sheet,
  summaryLine,
} from './common.ts';
import { alsoWaiting, syncLine } from './devices.ts';
import { screenTimeLine, statusCard } from './status.ts';

/** The name of a plan and what it does now. */
export const planStatus = (h: H, model: Model, block: Block) => {
  const seconds = elapsed(model);
  const detail = phaseDetail(block.phase, seconds);
  const progress = phaseProgress(block, seconds);
  return h.div.class('stack small-gap').children(
    h.h3.class('display plan-name').children(block.draft.name),
    h.p
      .class('icon-text', block.phase.kind === 'inactive' ? 'muted' : 'accent')
      .attr('role', 'timer')
      .attr('aria-live', 'off')
      .children(
        icon(h, phaseIcon(block.phase) as IconName),
        h.span(phaseStatus(block.phase, seconds)),
      ),
    detail !== undefined && h.p.class('muted small').children(detail),
    progress !== undefined &&
      h.progress
        .class('bar')
        .attrs({ max: '1', value: progress.toFixed(4), 'aria-hidden': 'true' }),
    alsoWaiting(h, model, block),
  );
};

const unlockButtons = (h: H, model: Model, block: Block) => {
  const disabled = !canRequestUnlock(model);
  const name = block.draft.name;
  return [
    canRequestBreak(block) &&
      button(h, 'Request a break', Message.ClickedRequestBreak({ id: block.id }), {
        disabled,
        label: `Request a break from plan ${name}`,
      }),
    canCancelBreak(block) &&
      button(h, 'Cancel break request', Message.ClickedCancelBreak({ id: block.id }), {
        disabled,
        label: `Cancel break request for plan ${name}`,
      }),
    canRequestEnd(block) &&
      button(h, 'Request to end', Message.ClickedRequestEnd({ id: block.id }), {
        disabled,
        label: `Request to end for plan ${name}`,
      }),
    h.button
      .attr('type', 'button')
      .class('link')
      .on('click', Message.ClickedGuidance({ id: block.id }))
      .children('Looking to unlock?'),
  ];
};

const waits = (h: H, draft: Draft) => {
  const breaks = allowsBreaks(draft);
  return [
    breaks &&
      summaryLine(
        h,
        'Duration',
        draft.elapsedDuration === undefined ? 'No end date' : longDuration(draft.elapsedDuration),
      ),
    breaks && summaryLine(h, 'Wait for a break', longDuration(draft.breakDelay)),
    breaks && summaryLine(h, 'Break length', longDuration(draft.breakDuration)),
    summaryLine(h, 'Wait to end the plan', longDuration(draft.fullUnlockDelay)),
  ];
};

export const fixedRules = (h: H, draft: Draft) => {
  const websites = blockWebsites(draft);
  return h.div.class('fixed-rules').children(
    websites.length > 0 && h.h4('Websites'),
    h.ul.class('rule-list').children(
      websites.map((website) =>
        h.li
          .key(website.title)
          .class('summary-line')
          .children(
            h.span.class('selectable').children(website.title),
            website.includesSubdomains &&
              h.span.class('muted small').children('Includes subdomains'),
          ),
      ),
    ),
    draft.rules.allowedDomains.length > 0 && [
      h.h4('Allowed websites'),
      h.ul
        .class('rule-list')
        .children(
          draft.rules.allowedDomains.map((domain) =>
            h.li.key(domain).class('selectable').children(domain),
          ),
        ),
    ],
    (websites.length > 0 || draft.rules.allowedDomains.length > 0) && h.hr,
    summaryLine(h, 'Adult websites', draft.rules.blocksAdultWebsites ? 'Blocked' : 'Not blocked'),
    summaryLine(h, 'Plan type', modeName(draft)),
    waits(h, draft),
  );
};

/** The tooltip and the announced shortcut of a button: Cmd on Mac, Ctrl on Windows. */
export const shortcut = (model: Model, text: string, key: string) =>
  isMac(model)
    ? { 'aria-keyshortcuts': `Meta+${key}`, title: `${text} (⌘${key === 'Enter' ? '↩' : key})` }
    : { 'aria-keyshortcuts': `Control+${key}`, title: `${text} (Ctrl+${key})` };

const noPlans = (h: H, model: Model) =>
  panel(h).children(
    heading(h, 2, 'No plans yet'),
    muted(h, 'A plan blocks the websites you choose, for as long as you choose.'),
    button(h, 'New plan', Message.ClickedNewPlan(), {
      primary: true,
      disabled: !canChangeBlocks(model),
    }),
  );

export const homePane = (h: H, model: Model) => {
  const active = activeBlocks(model);
  return h.div.class('pane').children(
    heading(h, 1, 'Home'),
    statusCard(h, model, false),
    active.length === 0 &&
      protectionStatus(model).kind === 'protected' &&
      (blocks(model).length === 0
        ? noPlans(h, model)
        : panel(h).children(
            heading(h, 2, 'No plan is active'),
            muted(h, 'Start one of your plans, or make a new one.'),
            button(h, 'Go to Plans', Message.SelectedPane({ pane: 'plans' }), { primary: true }),
          )),
    active.map((block) =>
      panel(h)
        .key(block.id)
        .children(
          planStatus(h, model, block),
          muted(h, ruleSummary(block.draft)),
          h.div.class('actions').children(unlockButtons(h, model, block)),
        ),
    ),
    screenTimeLine(h, model),
    syncLine(h, model),
  );
};

const planPanel = (h: H, model: Model, block: Block) => {
  const inactive = block.phase.kind === 'inactive';
  const name = block.draft.name;
  const disabled = !canChangeBlocks(model);
  return panel(h)
    .key(block.id)
    .children(
      planStatus(h, model, block),
      h.div.class('actions').children(
        inactive
          ? [
              button(h, 'Start', Message.ClickedStartPlan({ id: block.id }), {
                primary: true,
                disabled,
                label: `Start plan ${name}`,
              }),
              button(h, 'Edit', Message.ClickedEditPlan({ id: block.id }), {
                disabled,
                label: `Edit plan ${name}`,
              }),
              h.span.class('spacer'),
              button(h, 'Delete', Message.ClickedDeletePlan({ id: block.id }), {
                disabled,
                label: `Delete plan ${name}`,
              }),
            ]
          : [
              button(h, 'Add rules', Message.ClickedEditPlan({ id: block.id }), {
                disabled: !canRequestUnlock(model),
                label: `Add rules to plan ${name}`,
              }),
              ...unlockButtons(h, model, block),
            ],
      ),
      h.details
        .class('disclosure')
        .children(
          h.summary
            .attr('aria-label', `Rules and waits for plan ${name}`)
            .children(`Rules and waits · ${ruleSummary(block.draft)}`),
          fixedRules(h, block.draft),
        ),
    );
};

export const plansPane = (h: H, model: Model) => {
  const all = blocks(model);
  const ordered = [
    ...activeBlocks(model),
    ...all.filter((block) => block.phase.kind === 'inactive'),
  ];
  return h.div.class('pane').children(
    h.div.class('pane-header').children(
      heading(h, 1, 'Plans'),
      h.span.class('spacer'),
      all.length > 0 &&
        h.button
          .attr('type', 'button')
          .class('button primary')
          .attrs(shortcut(model, 'New plan', 'N'))
          .disabled(!canChangeBlocks(model))
          .on('click', Message.ClickedNewPlan())
          .children(icon(h, 'plus'), h.span('New plan')),
    ),
    all.length === 0 && model.service === 'ready' && noPlans(h, model),
    ordered.map((block) => planPanel(h, model, block)),
  );
};

interface Confirmation {
  readonly title: string;
  readonly body: View.Content<Message, never>;
  readonly cancel?: string;
  readonly confirm: string;
  readonly onConfirm: Message;
  readonly destructive?: boolean;
}

const confirmation = (h: H, options: Confirmation) =>
  sheet(h, 'confirm-title', 'alert', Message.ClosedDialog())
    .attr('role', 'alertdialog')
    .attr('aria-describedby', 'confirm-body')
    .children(
      h.h2.id('confirm-title').class('display display-2').children(options.title),
      h.div.id('confirm-body').children(options.body),
      h.div.class('actions end').children(
        button(h, options.cancel ?? 'Cancel', Message.ClosedDialog()),
        h.button
          .attr('type', 'button')
          .class('button', options.destructive ? 'destructive' : 'primary')
          .on('click', options.onConfirm)
          .children(options.confirm),
      ),
    );

const findBlock = (model: Model, id: string) => blocks(model).find((block) => block.id === id);

export const confirmBreak = (h: H, model: Model, id: string) => {
  const block = findBlock(model, id);
  return (
    block !== undefined &&
    confirmation(h, {
      title: 'Request a break?',
      body: h.p(breakConfirmation(block.draft)),
      confirm: 'Request a break',
      onConfirm: Message.ConfirmedBreak({ id }),
    })
  );
};

export const confirmStart = (h: H, model: Model, id: string) => {
  const block = findBlock(model, id);
  return (
    block !== undefined &&
    confirmation(h, {
      title: `Start “${block.draft.name}”?`,
      body: h.div
        .class('stack')
        .children(
          h.p(
            `While the plan is active, you can add rules but not remove them.${
              allowsBreaks(block.draft) ? '' : ' There are no breaks.'
            }`,
          ),
          h.div.class('stack small-gap').children(waits(h, block.draft)),
        ),
      confirm: 'Start plan',
      onConfirm: Message.ConfirmedStart({ id }),
    })
  );
};

export const confirmDelete = (h: H, model: Model, id: string) => {
  const block = findBlock(model, id);
  return (
    block !== undefined &&
    confirmation(h, {
      title: `Delete “${block.draft.name}”?`,
      body: h.p('You cannot undo this.'),
      confirm: 'Delete',
      onConfirm: Message.ConfirmedDelete({ id }),
      destructive: true,
    })
  );
};

export const confirmDiscard = (h: H, model: Model) => {
  const mode = model.editor?.mode;
  return (
    mode !== undefined &&
    confirmation(h, {
      title: mode === 'create' ? 'Discard this plan?' : 'Discard your changes?',
      body: h.p(mode === 'create' ? 'It is not saved.' : 'They are not saved.'),
      cancel: 'Keep editing',
      confirm: 'Discard',
      onConfirm: Message.ConfirmedDiscard(),
      destructive: true,
    })
  );
};

export const alert = (h: H, title: string, message: string) =>
  sheet(h, 'alert-title', 'alert', Message.ClosedDialog())
    .attr('role', 'alertdialog')
    .attr('aria-describedby', 'alert-body')
    .children(
      h.h2.id('alert-title').class('display display-2').children(title),
      h.p.id('alert-body').children(message),
      h.div
        .class('actions end')
        .children(button(h, 'OK', Message.ClosedDialog(), { primary: true })),
    );
