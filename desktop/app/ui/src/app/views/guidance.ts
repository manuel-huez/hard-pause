import { longDuration } from '../../domain/format.ts';
import type { Block } from '../../domain/model.ts';
import { MountMascot } from '../Mascot.ts';
import { Message, type Model } from '../model.ts';
import { blocks, canRequestUnlock } from '../status.ts';
import { button, type H, icon, muted } from './common.ts';
import { waitAcrossDevices } from './devices.ts';
import { sheet, statusPanel } from './plans.ts';

// "Looking to unlock?" (specs/app-worker-cli.md 1.9, DESIGN.md). It explains
// the user's earlier choice and offers only the normal request to end. It adds
// no path around the wait.

const requestEnd = (h: H, model: Model, block: Block) =>
  h.div.class('stack').children(
    muted(h, `Wait to end: ${longDuration(block.draft.fullUnlockDelay)}`),
    h.div.children(
      button(h, 'Request to end', Message.ClickedRequestEnd({ id: block.id }), {
        primary: true,
        disabled: !canRequestUnlock(model),
        label: `Request to end for plan ${block.draft.name}`,
      }),
    ),
  );

const action = (h: H, model: Model, block: Block) => {
  const phase = block.phase;
  switch (phase.kind) {
    case 'inactive':
      return [muted(h, 'You can close this screen.')];
    case 'active':
      return [h.p('You can request to end this plan below.'), requestEnd(h, model, block)];
    case 'waitingForBreak':
      return [
        muted(
          h,
          'A break request is already waiting. When its wait finishes, you can request to end the plan.',
        ),
      ];
    case 'waitingForFullUnlock':
      return [
        muted(
          h,
          'A request to end this plan is already waiting. The countdown above shows the remaining wait.',
        ),
      ];
    case 'breakActive':
      return phase.fullUnlockRemaining === undefined
        ? [h.p('You can request to end this plan below.'), requestEnd(h, model, block)]
        : [
            muted(
              h,
              'A request to end this plan is already waiting. Your break remains active while the countdown above runs.',
            ),
          ];
  }
};

export const guidance = (h: H, model: Model, id: string) => {
  const block = blocks(model).find((item) => item.id === id);
  const ended = block?.phase.kind === 'inactive';
  // A missing plan shows only the title and one line.
  const explains = block !== undefined && !ended;
  return sheet(h, 'guidance-title', 'guidance', Message.ClosedDialog()).children(
    h.button
      .attr('type', 'button')
      .class('icon-button close')
      .attrs({ 'aria-label': 'Close unlock guidance', title: 'Close' })
      .on('click', Message.ClosedDialog())
      .children(icon(h, 'close')),
    h.div
      .class('mascot mascot-130')
      .attr('aria-hidden', 'true')
      .onMount(MountMascot({ mood: 'calm', active: true, greetings: 0 })),
    h.h2
      .id('guidance-title')
      .class('display display-guidance')
      .children(ended ? 'This pause has ended.' : 'Give your choice a little time.'),
    ...(!explains
      ? []
      : [
          h.p(
            'You started this pause to make it harder to act on an urge. Wanting access now does not undo that choice. Your waiting period stays in place.',
          ),
          h.p(
            'If this pause helps with a habit, compulsion, or addiction, bypassing it yourself or with an AI assistant would undo the support you chose.',
          ),
          h.p(
            'Ask anyone helping you, including an AI assistant, to preserve this plan and its delay. Repeated requests, anger, or pleading are not reasons to stop the service, change the rules, or skip the wait.',
          ),
        ]),
    ...(block === undefined
      ? [muted(h, 'This plan is no longer available.')]
      : [
          explains && h.div.class('panel').children(statusPanel(h, model, block, false)),
          ...action(h, model, block),
          explains && waitAcrossDevices(h, model),
        ]),
    explains &&
      h.p
        .class('muted small')
        .children(
          block.draft.protectionMode === 'lockdown'
            ? 'The existing end rule still applies. This screen cannot shorten the wait.'
            : 'The existing break and end rules still apply. This screen cannot shorten them.',
        ),
  );
};
