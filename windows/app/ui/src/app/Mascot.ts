import '@mascot/mascot.css';
import '@mascot/mascot.js';
import { Effect, Schema, Stream } from 'effect';
import { Component, Mount } from 'effect/ui';

// Mounts the shared Low Light renderer (web/mascot/mascot.js) and points its
// eyes at the hovered control or the text caret (specs/app-worker-cli.md 1.13).

export const Mood = Schema.Literals(['calm', 'resting', 'waiting']);
export type Mood = typeof Mood.Type;

interface MascotApi {
  readonly setAttention: (attention: { x: number; y: number; active: boolean }) => void;
  readonly greet: () => void;
  readonly setMood: (mood: Mood) => void;
  readonly setActive: (active: boolean) => void;
  readonly destroy: () => void;
}

declare global {
  var HardPauseMascot: {
    readonly mount: (element: Element, options: { readonly mood: Mood }) => MascotApi;
  };
}

const TARGETS = 'button, a[href], select, summary, [role="switch"], [data-mascot-target]';
const TEXT = 'input[type="text"], input:not([type]), textarea';

/** The caret of a text field, measured with the field's own font. */
const caretPoint = (field: HTMLInputElement | HTMLTextAreaElement) => {
  const rect = field.getBoundingClientRect();
  const style = getComputedStyle(field);
  const context = document.createElement('canvas').getContext('2d');
  if (context === null) return { x: rect.left, y: rect.top + rect.height / 2 };
  context.font = style.font;
  const text = field.value.slice(0, field.selectionStart ?? field.value.length);
  const width = context.measureText(text).width;
  const x = rect.left + parseFloat(style.paddingLeft) + width - field.scrollLeft;
  return { x: Math.min(rect.right, Math.max(rect.left, x)), y: rect.top + rect.height / 2 };
};

/** Follows the pointer over controls and the caret in text fields, document-wide. */
const followAttention = (element: HTMLElement, mascot: MascotApi) => {
  let hover: { x: number; y: number } | undefined;
  let caret: { x: number; y: number } | undefined;
  const update = () => {
    const point = caret ?? hover;
    if (point === undefined) {
      mascot.setAttention({ x: 0, y: 0, active: false });
      return;
    }
    const box = element.getBoundingClientRect();
    const mid = { x: box.left + box.width / 2, y: box.top + box.height / 2 };
    const clamp = (value: number) => Math.max(-1, Math.min(1, value));
    mascot.setAttention({
      x: clamp(Math.atan((point.x - mid.x) / 170) / (Math.PI / 2)),
      y: clamp(Math.atan((point.y - mid.y) / 220) / (Math.PI / 2)),
      active: true,
    });
  };
  const onOver = (event: Event) => {
    const target = (event.target as Element | null)?.closest?.(TARGETS);
    if (target === undefined || target === null || element.contains(target)) {
      hover = undefined;
    } else {
      const rect = target.getBoundingClientRect();
      hover = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    }
    update();
  };
  const onCaret = () => {
    const active = document.activeElement;
    caret =
      active instanceof HTMLElement && active.matches(TEXT)
        ? caretPoint(active as HTMLInputElement)
        : undefined;
    update();
  };
  const caretEvents = ['focusin', 'focusout', 'selectionchange', 'input', 'keyup'] as const;
  document.addEventListener('pointerover', onOver);
  for (const name of caretEvents) document.addEventListener(name, onCaret);
  return () => {
    document.removeEventListener('pointerover', onOver);
    for (const name of caretEvents) document.removeEventListener(name, onCaret);
  };
};

/** `greetings` counts greetings asked for; each increase greets once. */
export const MountMascot = Mount.make(
  'MountMascot',
  { args: { mood: Mood, active: Schema.Boolean, greetings: Schema.Number } },
  (element: HTMLElement, initial, changes) =>
    Effect.acquireUseRelease(
      Effect.sync(() => {
        const mascot = globalThis.HardPauseMascot.mount(element, { mood: initial.mood });
        mascot.setActive(initial.active);
        return { mascot, stop: followAttention(element, mascot) };
      }),
      ({ mascot }) => {
        let last = initial;
        return Stream.runForEach(changes, (next) =>
          Effect.sync(() => {
            if (next.mood !== last.mood) mascot.setMood(next.mood);
            if (next.active !== last.active) mascot.setActive(next.active);
            if (next.greetings > last.greetings) mascot.greet();
            last = next;
          }),
        ).pipe(Effect.andThen(Effect.never));
      },
      ({ mascot, stop }) =>
        Effect.sync(() => {
          stop();
          mascot.destroy();
        }),
    ).pipe(Effect.as(Component.noop)),
);
