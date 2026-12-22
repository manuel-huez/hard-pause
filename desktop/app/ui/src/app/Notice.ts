import { invoke } from '@tauri-apps/api/core';
import { Effect, Schema } from 'effect';
import { Command, Component, UiSchema } from 'effect/ui';
import { Html } from 'effect/ui/html';
import { MountMascot } from './Mascot.ts';

// The message about a browser that Hard Pause cannot read. It is its own small
// window (`index.html?notice=<browser>`), above every other window.

const Message = UiSchema.TaggedEnum({ ClickedOk: {}, Closed: {} });

class Close extends Command.Service<Close>()('hardpause/CloseNotice', { success: Message }) {
  static readonly layer = this.toLayer(
    Effect.succeed(() =>
      Effect.promise(() => invoke('close_notice')).pipe(Effect.as(Message.Closed())),
    ),
  );
}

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
  Html.component({ name: 'BrowserNotice', model: Schema.Struct({}), message: Message })
    .make({
      init: ($) => $.set({}),
      update: {
        ClickedOk: ($) => $.set({}).run(Close.make()),
        Closed: ($) => $.model,
      },
      view: (h) =>
        h.main.class('notice').children(
          h.div
            .class('mascot mascot-130')
            .attr('aria-hidden', 'true')
            .onMount(MountMascot({ mood: 'calm', active: true, greetings: 0 })),
          h.h1.class('display').children(`Hard Pause cannot check pages in ${browser}`),
          h.p
            .class('muted')
            .children(
              lockout in details ? details[lockout as keyof typeof details] : unreadable,
            ),
          h.button
            .attr('type', 'button')
            .class('button', 'primary')
            .on('click', Message.ClickedOk())
            .children('OK'),
        ),
    })
    .pipe(Component.provide([Close.layer]));
