import { invoke } from '@tauri-apps/api/core';
import { Effect, Schema } from 'effect';
import { Command, Component, UiSchema } from 'effect/ui';
import { Html } from 'effect/ui/html';
import { MountMascot } from './Mascot.ts';

// Messages in their own small window, above every other window: a browser that
// Hard Pause cannot read (`index.html?notice=<browser>`), and on Mac missing
// Accessibility access (`?reminder=access`) and Screen Time protection that was
// removed (`?reminder=screen-time`) or cannot be checked (`?reminder=screen-time-unchecked`).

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
        const choice = (text: string) => h.button.attr('type', 'button').children(text);
        return h.main.class('notice').children(
          h.div
            .class('mascot mascot-130')
            .attr('aria-hidden', 'true')
            .onMount(MountMascot({ mood: 'calm', active: true, greetings: 0 })),
          h.h1.class('display display-1').children(title),
          h.p.class('muted').children(detail),
          h.div.class('actions').children(
            later !== undefined &&
              choice(later)
                .class('button')
                .on('click', Message.Chose({ restore: false })),
            choice(confirm)
              .class('button', 'primary')
              .on('click', Message.Chose({ restore: true })),
          ),
        );
      },
    })
    .pipe(Component.provide([Answer.layer]));

const administrator =
  'It runs as administrator, so Hard Pause closes it after 30 seconds. Open it again without administrator rights.';
const unexposed =
  'It started without accessibility support, so Hard Pause closes it after 30 seconds. Open it again. If this message comes back, use another browser.';
const unreadable =
  'Some website rules may not work there. Your plan is still active, so use another browser.';

/** `lockout`: why Hard Pause cannot read the browser at all, or empty. */
export const Notice = (browser: string, lockout: string) =>
  message({
    command: 'close_notice',
    title: `Hard Pause cannot check pages in ${browser}`,
    detail:
      lockout === 'administrator'
        ? administrator
        : lockout === 'unexposed'
          ? unexposed
          : unreadable,
    confirm: 'OK',
  });

export const AccessReminder = message({
  command: 'access_answer',
  title: 'Hard Pause needs Accessibility access',
  detail:
    'Without it, Hard Pause cannot check your browsers, so it closes them after 30 seconds. Turn on Hard Pause in the Accessibility list.',
  confirm: 'Open Accessibility Settings',
});

export const ScreenTimeReminder = message({
  command: 'screen_time_answer',
  title: 'Screen Time protection was removed',
  detail: 'It was removed outside Hard Pause. Your plan needs it.',
  later: 'Remind me in 10 minutes',
  confirm: 'Restore',
});

export const ScreenTimeUnchecked = message({
  command: 'screen_time_answer',
  title: 'Hard Pause cannot check Screen Time',
  detail: 'Screen Time protection must be on, but Hard Pause cannot tell if it is.',
  later: 'Remind me in 10 minutes',
  confirm: 'Check now',
});
