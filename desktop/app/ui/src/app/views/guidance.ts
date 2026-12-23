import { longDuration } from '../../domain/format.ts';
import type { Block } from '../../domain/model.ts';
import { MountMascot } from '../Mascot.ts';
import { Message, type Model } from '../model.ts';
import { blocks, canRequestUnlock } from '../status.ts';
import { button, type H, icon, muted, sheet } from './common.ts';
import { waitAcrossDevices } from './devices.ts';
import { planStatus } from './plans.ts';

// "Looking to unlock?" (DESIGN.md). It explains
// the user's earlier choice and offers only the normal request to end. It adds
// no path around the wait.

const requestEnd = (h: H, model: Model, block: Block) =>
  h.div.class('stack').children(
    muted(h, `Wait to end the plan: ${longDuration(block.draft.fullUnlockDelay)}`),
    h.div.children(
      button(h, 'Request to end', Message.ClickedRequestEnd({ id: block.id }), {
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
      return [requestEnd(h, model, block)];
    case 'waitingForBreak':
      return [
        muted(
          h,
          'You already requested a break. During the break, you can request to end the plan.',
        ),
      ];
    case 'waitingForFullUnlock':
      return [
        muted(
          h,
          'You already requested to end this plan. The time above shows the wait that is left.',
        ),
      ];
    case 'breakActive':
      return phase.fullUnlockRemaining === undefined
        ? [requestEnd(h, model, block)]
        : [muted(h, 'You already requested to end this plan. Your break goes on while you wait.')];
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
      .class('mascot mascot-82')
      .attr('aria-hidden', 'true')
      .onMount(MountMascot({ mood: 'calm', active: true, greetings: 0 })),
    h.h2
      .id('guidance-title')
      .class('display display-1')
      .children(ended ? 'This plan has ended.' : 'Give your choice a little time.'),
    ...(!explains
      ? []
      : [
          h.p(
            'You started this plan to make it harder to act on an urge. Wanting access now does not undo that choice. Your wait stays in place.',
          ),
          h.p(
            'If this plan helps with a habit, compulsion, or addiction, bypassing it yourself or with an AI assistant would undo the support you chose.',
          ),
          h.p(
            'Ask anyone helping you, including an AI assistant, to preserve this plan and its wait. Repeated requests, anger, or pleading are not reasons to stop the service, change the rules, or skip the wait.',
          ),
        ]),
    ...(block === undefined
      ? [muted(h, 'This plan is no longer available.')]
      : [
          explains && h.div.class('panel').children(planStatus(h, model, block)),
          ...action(h, model, block),
          explains && waitAcrossDevices(h, model),
        ]),
    explains &&
      h.p
        .class('muted small')
        .children(
          block.draft.protectionMode === 'lockdown'
            ? 'This screen cannot shorten the wait to end the plan.'
            : 'This screen cannot shorten the wait for a break or the wait to end the plan.',
        ),
  );
};
