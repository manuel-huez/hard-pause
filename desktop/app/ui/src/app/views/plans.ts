import {
  blockWebsites,
  breakConfirmation,
  canCancelBreak,
  canRequestBreak,
  canRequestEnd,
  longDuration,
  modeName,
  phaseDetail,
  phaseIcon,
  phaseStatus,
  ruleSummary,
  startConfirmation,
} from '../../domain/format.ts';
import type { Block, Draft } from '../../domain/model.ts';
import { Message, type Model } from '../model.ts';
import {
  activeBlocks,
  blocks,
  canChangeBlocks,
  canRequestUnlock,
  elapsed,
  protectionStatus,
} from '../status.ts';
import {
  button,
  type H,
  heading,
  icon,
  type IconName,
  iconButton,
  muted,
  panel,
  summaryLine,
} from './common.ts';
import { alsoWaiting } from './devices.ts';
import { statusCard } from './status.ts';

export const statusPanel = (h: H, model: Model, block: Block, guidance: boolean) => {
  const seconds = elapsed(model);
  const detail = phaseDetail(block.phase, seconds);
  const inactive = block.phase.kind === 'inactive';
  return h.div.class('status-panel').children(
    h.h3.class('display plan-name').children(block.draft.name),
    h.div.class('status-line').children(
      h.span
        .class('status', inactive ? 'muted' : 'accent')
        .attr('role', 'timer')
        .attr('aria-live', 'off')
        .children(
          icon(h, phaseIcon(block.phase) as IconName),
          h.span(phaseStatus(block.phase, seconds)),
        ),
      !inactive &&
        guidance &&
        iconButton(
          h,
          'info',
          'Looking to unlock sooner?',
          Message.ClickedGuidance({ id: block.id }),
        ),
    ),
    detail !== undefined && h.p.class('muted small').children(detail),
    alsoWaiting(h, model, block),
  );
};

const unlockButtons = (h: H, model: Model, block: Block) => {
  const disabled = !canRequestUnlock(model);
  const name = block.draft.name;
  return [
    canRequestBreak(block) &&
      button(h, 'Request a break', Message.ClickedRequestBreak({ id: block.id }), {
        primary: true,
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
  ];
};

export const fixedRules = (h: H, draft: Draft) => {
  const websites = blockWebsites(draft);
  const breaks = draft.protectionMode === 'softLock';
  return h.div.class('fixed-rules').children(
    h.h4('Websites'),
    websites.length === 0 && muted(h, 'None'),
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
    draft.rules.allowedDomains.length > 0 &&
      h.div.children(
        h.h4('Allowed websites'),
        h.ul
          .class('rule-list')
          .children(
            draft.rules.allowedDomains.map((domain) =>
              h.li.key(domain).class('muted').children(domain),
            ),
          ),
      ),
    h.h4('Adult websites'),
    muted(
      h,
      draft.rules.blocksAdultWebsites ? 'Block adult websites' : 'Do not block adult websites',
    ),
    h.hr,
    summaryLine(h, 'Plan type', modeName(draft)),
    breaks && summaryLine(h, 'Wait for a break', longDuration(draft.breakDelay)),
    summaryLine(h, 'Wait to end the plan', longDuration(draft.fullUnlockDelay)),
    breaks && summaryLine(h, 'Break length', longDuration(draft.breakDuration)),
    breaks &&
      summaryLine(
        h,
        'Ends automatically',
        draft.elapsedDuration === undefined ? 'No' : longDuration(draft.elapsedDuration),
      ),
  );
};

export const homePane = (h: H, model: Model) => {
  const active = activeBlocks(model);
  return h.div.class('pane').children(
    statusCard(h, model, false),
    active.length === 0 &&
      protectionStatus(model).kind === 'protected' &&
      h.div.children(
        button(h, 'Go to Plans', Message.SelectedPane({ pane: 'plans' }), { primary: true }),
      ),
    active.map((block) =>
      panel(h)
        .key(block.id)
        .children(
          statusPanel(h, model, block, true),
          h.div.class('actions').children(...unlockButtons(h, model, block)),
        ),
    ),
    h.footer
      .class('privacy')
      .attr(
        'title',
        'Hard Pause stores plans on this computer. Paired devices get plans directly over your network. Public time servers prove how long a wait took; they get no plan data. Browser settings stay on this computer. Adult website list updates contact a public provider. Browser checks read tab addresses only when page protection is active. Hard Pause does not upload browsing history.',
      )
      .children(
        icon(h, 'lock'),
        h.div.children(
          h.p.class('small strong').children('Private on this computer'),
          h.p
            .class('small')
            .children(
              'No account. No tracking. Checks stay on this computer. Paired devices sync directly.',
            ),
        ),
      ),
  );
};

const planPanel = (h: H, model: Model, block: Block) => {
  const inactive = block.phase.kind === 'inactive';
  const name = block.draft.name;
  const disabled = !canChangeBlocks(model);
  return panel(h)
    .key(block.id)
    .children(
      statusPanel(h, model, block, true),
      h.div.class('actions').children(
        ...(inactive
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
              h.details.class('menu').children(
                h.summary
                  .class('icon-button')
                  .attrs({ 'aria-label': `More actions for plan ${name}`, title: 'More actions' })
                  .children(icon(h, 'more')),
                h.div.class('menu-items').children(
                  h.button
                    .attr('type', 'button')
                    .class('menu-item destructive')
                    .disabled(disabled)
                    .on('click', Message.ClickedDeletePlan({ id: block.id }))
                    .children('Delete plan'),
                ),
              ),
            ]
          : [
              button(h, 'Add rules', Message.ClickedEditPlan({ id: block.id }), {
                disabled: !canRequestUnlock(model),
                label: `Add rules to plan ${name}`,
              }),
              ...unlockButtons(h, model, block),
            ]),
      ),
      h.details
        .class('disclosure')
        .children(
          h.summary
            .attr('aria-label', `Rules and delays for plan ${name}`)
            .children(
              h.span('Rules and delays'),
              h.span.class('muted').children(ruleSummary(block.draft)),
            ),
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
    h.div
      .class('pane-header')
      .children(
        heading(h, 1, 'Plans'),
        h.button
          .attr('type', 'button')
          .class('button primary')
          .attrs({ 'aria-keyshortcuts': 'Control+N', title: 'New plan (Ctrl+N)' })
          .disabled(!canChangeBlocks(model))
          .on('click', Message.ClickedNewPlan())
          .children(icon(h, 'plus'), h.span('New plan')),
      ),
    all.length === 0 &&
      model.service === 'ready' &&
      muted(h, 'Create a plan, choose its boundaries, and start it when you are ready.'),
    ordered.map((block) => planPanel(h, model, block)),
  );
};

/** A modal sheet. Escape asks to close it; the Model decides. */
export const sheet = (h: H, id: string, className: string, onClose: Message | undefined) =>
  h.dialog
    .modal(true)
    .class('sheet', className)
    .attr('aria-labelledby', id)
    .on('cancel', onClose ?? Message.ClosedDialog());

const confirmation = (
  h: H,
  title: string,
  body: string,
  cancel: string,
  confirm: string,
  onConfirm: Message,
  destructive = false,
) =>
  sheet(h, 'confirm-title', 'alert', Message.ClosedDialog())
    .attr('role', 'alertdialog')
    .attr('aria-describedby', 'confirm-body')
    .children(
      h.h2.id('confirm-title').class('display display-2').children(title),
      h.p.id('confirm-body').children(body),
      h.div.class('actions end').children(
        button(h, cancel, Message.ClosedDialog()),
        h.button
          .attr('type', 'button')
          .class('button', destructive ? 'destructive' : 'primary')
          .on('click', onConfirm)
          .children(confirm),
      ),
    );

const findBlock = (model: Model, id: string) => blocks(model).find((block) => block.id === id);

export const confirmBreak = (h: H, model: Model, id: string) => {
  const block = findBlock(model, id);
  return (
    block !== undefined &&
    confirmation(
      h,
      'Request a break?',
      breakConfirmation(block.draft),
      'Keep blocking',
      'Request a break',
      Message.ConfirmedBreak({ id }),
    )
  );
};

export const confirmStart = (h: H, model: Model, id: string) => {
  const block = findBlock(model, id);
  return (
    block !== undefined &&
    confirmation(
      h,
      `Start ${block.draft.name}?`,
      startConfirmation(block.draft),
      'Cancel',
      'Start plan',
      Message.ConfirmedStart({ id }),
    )
  );
};

export const confirmDelete = (h: H, model: Model, id: string) => {
  const block = findBlock(model, id);
  return (
    block !== undefined &&
    confirmation(
      h,
      `Delete ${block.draft.name}?`,
      'This removes the saved plan. This action cannot be undone.',
      'Cancel',
      'Delete',
      Message.ConfirmedDelete({ id }),
      true,
    )
  );
};

export const alert = (h: H, message: string) =>
  sheet(h, 'alert-title', 'alert', Message.ClosedDialog())
    .attr('role', 'alertdialog')
    .attr('aria-describedby', 'alert-body')
    .children(
      h.h2.id('alert-title').class('display display-2').children('Hard Pause'),
      h.p.id('alert-body').children(message),
      h.div
        .class('actions end')
        .children(button(h, 'OK', Message.ClosedDialog(), { primary: true })),
    );
