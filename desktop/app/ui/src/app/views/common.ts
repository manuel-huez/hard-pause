import type { Html } from 'effect/ui/html';
import { Message } from '../model.ts';

export type H = Html.H<Message>;

// Stroke icons on a 24-unit grid, hidden from screen readers.
const paths = {
  home: 'M3 11l9-7 9 7M5 10v10h5v-6h4v6h5V10',
  plans: 'M9 6h11M9 12h11M9 18h11M4 6h.5M4 12h.5M4 18h.5',
  settings:
    'M4 7h9M19 7h1M4 17h1M11 17h9M16 4a3 3 0 100 6 3 3 0 000-6zM8 14a3 3 0 100 6 3 3 0 000-6z',
  circle: 'M12 4a8 8 0 100 16 8 8 0 000-16z',
  shield: 'M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6z',
  hourglass: 'M7 3h10M7 21h10M8 3c0 5 8 5 8 9s-8 4-8 9M16 3c0 5-8 5-8 9s8 4 8 9',
  cup: 'M5 9h11v5a5 5 0 01-5 5h-1a5 5 0 01-5-5zM16 10h2a2 2 0 010 4h-2M8 3v3M11 3v3',
  globe: 'M12 4a8 8 0 100 16 8 8 0 000-16zM4 12h16M12 4c3 3 3 13 0 16M12 4c-3 3-3 13 0 16',
  link: 'M10 14a4 4 0 006 0l3-3a4 4 0 00-6-6l-1 1M14 10a4 4 0 00-6 0l-3 3a4 4 0 006 6l1-1',
  check: 'M12 4a8 8 0 100 16 8 8 0 000-16zM8.5 12l2.5 2.5 4.5-5',
  allowed: 'M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6zM9 12l2 2 4-4',
  warning: 'M12 4l9 16H3zM12 10v4M12 17v.5',
  remove: 'M12 4a8 8 0 100 16 8 8 0 000-16zM8 12h8',
  lock: 'M7 11V8a5 5 0 0110 0v3M5 11h14v10H5z',
  plus: 'M12 5v14M5 12h14',
  close: 'M6 6l12 12M18 6L6 18',
  power: 'M12 3v8M7 6a7 7 0 1010 0',
  desktop: 'M4 5h16v11H4zM9 20h6M12 16v4',
  laptop: 'M6 5h12v10H6zM3 19h18',
} as const;

export type IconName = keyof typeof paths;

export const icon = (h: H, name: IconName, extra?: string) =>
  h.svg
    .class('icon', extra)
    .attrs({ viewBox: '0 0 24 24', 'aria-hidden': 'true' })
    .children(h.path.attr('d', paths[name]));

export interface ButtonOptions {
  readonly primary?: boolean;
  readonly compact?: boolean;
  readonly disabled?: boolean;
  readonly label?: string;
}

export const button = (h: H, text: string, onClick: Message, options: ButtonOptions = {}) =>
  h.button
    .attr('type', 'button')
    .class('button', options.primary && 'primary', options.compact && 'compact')
    .attr('aria-label', options.label)
    .disabled(options.disabled ?? false)
    .on('click', onClick)
    .children(text);

export const panel = (h: H) => h.section.class('panel');

export const heading = (h: H, level: 1 | 2 | 3, text: string) =>
  (level === 1 ? h.h1 : level === 2 ? h.h2 : h.h3).class(`display display-${level}`).children(text);

export const muted = (h: H, text: string) => h.p.class('muted').children(text);

export const warningLine = (h: H, text: string) =>
  h.p.class('warning').attr('role', 'alert').children(icon(h, 'warning'), h.span(text));

/** An on/off switch with a visible label. */
export const toggle = (h: H, text: string, on: boolean, onClick: Message, label?: string) =>
  h.button
    .attr('type', 'button')
    .class('switch-row')
    .attrs({ role: 'switch', 'aria-checked': on ? 'true' : 'false', 'aria-label': label })
    .on('click', onClick)
    .children(h.span(text), h.span.class('switch').attr('aria-hidden', 'true'));

/** A modal sheet. Escape asks to close it; the Model decides. */
export const sheet = (h: H, id: string, className: string, onClose: Message | undefined) =>
  h.dialog
    .modal(true)
    .class('sheet', className)
    .attr('aria-labelledby', id)
    .on('cancel', onClose ?? Message.ClosedDialog());

/** Numbered steps with the current one marked. */
export const stepList = (h: H, label: string, titles: ReadonlyArray<string>, current: number) =>
  h.ol
    .class('steps')
    .attr('aria-label', label)
    .children(
      titles.map((title, index) =>
        h.li
          .key(title)
          .class(index === current && 'current')
          .attrs({
            'aria-current': index === current ? 'step' : undefined,
            'aria-label': `Step ${index + 1}: ${title}${index < current ? ', done' : ''}`,
          })
          .children(
            h.span
              .class('step-badge')
              .attr('aria-hidden', 'true')
              .children(index < current ? icon(h, 'check') : String(index + 1)),
            h.span.attr('aria-hidden', 'true').children(title),
          ),
      ),
    );

export const spinner = (h: H, text: string) =>
  h.p
    .class('progress')
    .attr('role', 'status')
    .children(h.span.class('spinner').attr('aria-hidden', 'true'), h.span(text));

/** A row of "Title ... value". */
export const summaryLine = (h: H, title: string, value: string) =>
  h.div.class('summary-line').children(h.span(title), h.span.class('muted').children(value));
