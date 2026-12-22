import { invoke } from '@tauri-apps/api/core';
import { Effect, Schema } from 'effect';
import { Command, Component, UiSchema } from 'effect/ui';
import { Html } from 'effect/ui/html';
import { MountMascot } from './Mascot.ts';

// Messages in their own small window, above every other window: a browser that
// Hard Pause cannot read (`index.html?notice=<browser>`), and removed Screen
// Time protection on Mac (`index.html?reminder=screen-time`).

const Message = UiSchema.TaggedEnum({ Chose: { restore: Schema.Boolean }, Closed: {} });

/** Tells the host the answer. The host closes the window. */
class Answer extends Command.Service<Answer>()('hardpause/AnswerNotice', {
  args: { command: Schema.String, restore: Schema.Boolean },
  success: Message,
}) {
  static readonly layer = this.toLayer(
    Effect.succeed(({ command, restore }: { command: string; restore: boolean }) =>
      Effect.promise(() => invoke(command, { restore })).pipe(Effect.as(Message.Closed())),
    ),
  );
}

interface Content {
  readonly command: string;
  readonly title: string;
  readonly detail: string;
  readonly later?: string;
  readonly confirm: string;
}

const message = ({ command, title, detail, later, confirm }: Content) =>
  Html.component({ name: 'Notice', model: Schema.Struct({}), message: Message })
    .make({
      init: ($) => $.set({}),
      update: {
        Chose: ($, { restore }) => $.set({}).run(Answer.make({ command, restore })),
        Closed: ($) => $.model,
      },
      view: (h) => {
        const choice = (text: string, restore: boolean) =>
          h.button
            .attr('type', 'button')
            .class('button', restore && 'primary')
            .on('click', Message.Chose({ restore }))
            .children(text);
        return h.main.class('notice').children(
          h.div
            .class('mascot mascot-130')
            .attr('aria-hidden', 'true')
            .onMount(MountMascot({ mood: 'calm', active: true, greetings: 0 })),
          h.h1.class('display').children(title),
          h.p.class('muted').children(detail),
          h.div
            .class('actions')
            .children(later !== undefined && choice(later, false), choice(confirm, true)),
        );
      },
    })
    .pipe(Component.provide([Answer.layer]));

const details = {
  administrator:
    'It runs as administrator, so Hard Pause closes it after 30 seconds. Open it again without administrator rights.',
  accessibility:
    'Hard Pause has no Accessibility access, so it closes this browser after 30 seconds. Allow Hard Pause in System Settings, Privacy & Security, Accessibility.',
};
const unreadable =
  'Some website rules may not work there. Your plan is still active. Use another browser.';

/** `lockout`: why Hard Pause cannot read the browser at all, or empty. */
export const Notice = (browser: string, lockout: string) =>
  message({
    command: 'close_notice',
    title: `Hard Pause cannot check pages in ${browser}`,
    detail: lockout in details ? details[lockout as keyof typeof details] : unreadable,
    confirm: 'OK',
  });

export const Reminder = message({
  command: 'screen_time_answer',
  title: 'Screen Time protection was removed outside Hard Pause',
  detail: 'You set up this protection. Restore it to keep your plan working.',
  later: 'Remind me in 10 minutes',
  confirm: 'Restore now',
});
