import type { Pane } from '../../domain/model.ts';
import { MountMascot } from '../Mascot.ts';
import { Message, type Model } from '../model.ts';
import {
  activeBlocks,
  browserChecksReady,
  isBusy,
  isMac,
  serviceVersion,
  setupServiceReady,
} from '../status.ts';
import { button, type H, heading, icon, type IconName, muted, spinner } from './common.ts';

// The "Checking protection…" screen, mandatory setup (specs/app-worker-cli.md 1.3)
// and the workspace sidebar (1.4).

export const checkingScreen = (h: H) =>
  h.main.class('center-screen').children(spinner(h, 'Checking protection…'));

type SetupStep = 'service' | 'browsers' | 'autostart' | 'ready';

const nextStep = (model: Model): SetupStep => {
  if (!setupServiceReady(model)) return 'service';
  if (!browserChecksReady(model)) return 'browsers';
  if (model.autostart !== true) return 'autostart';
  return 'ready';
};

/** On Mac the protection itself starts the app at login. */
const stepCount = (model: Model) => (isMac(model) ? 2 : 3);

const stepCard = (h: H, model: Model, step: SetupStep) => {
  const busy = isBusy(model);
  const count = stepCount(model);
  switch (step) {
    case 'service': {
      const update = model.service === 'ready' && serviceVersion(model) === 'older';
      const name = update ? 'Update protection' : 'Install protection';
      return [
        h.p.class('eyebrow').children(`Step 1 of ${count}`),
        heading(h, 2, name),
        muted(h, 'Hard Pause needs one administrator approval to protect this computer.'),
        model.busy === 'installing'
          ? spinner(h, 'Installing protection…')
          : button(h, name, Message.ClickedInstallService(), { primary: true, disabled: busy }),
      ];
    }
    case 'browsers':
      if (model.agent?.access === false) {
        return [
          h.p.class('eyebrow').children(`Step 2 of ${count}`),
          heading(h, 2, 'Allow Accessibility'),
          muted(
            h,
            'Hard Pause reads the address of the open browser tab. Turn on Hard Pause in the Accessibility list. Addresses stay on this computer.',
          ),
          button(h, 'Open Accessibility Settings', Message.ClickedOpenAccessSettings(), {
            primary: true,
            disabled: busy,
          }),
        ];
      }
      return [
        h.p.class('eyebrow').children(`Step 2 of ${count}`),
        heading(h, 2, 'Browser checks'),
        muted(
          h,
          model.agent?.running === true
            ? (model.agent.browserReadWarning ??
                'Hard Pause Browser Protection checks open browser tabs while a plan is active. It reads tab addresses only on this computer.')
            : 'Hard Pause Browser Protection is unavailable. Try again.',
        ),
        button(h, 'Try again', Message.ClickedRetryBrowsers(), {
          primary: true,
          disabled: model.refreshing,
        }),
      ];
    case 'autostart':
      return [
        h.p.class('eyebrow').children(`Step 3 of ${count}`),
        heading(h, 2, 'Start at sign-in'),
        muted(h, 'Keep protection available when you sign in to this computer.'),
        button(h, 'Enable', Message.ClickedEnableAutostart(), { primary: true, disabled: busy }),
      ];
    case 'ready':
      return [
        h.p.class('eyebrow').children('Ready'),
        heading(h, 2, 'Hard Pause is ready'),
        muted(h, 'You can create your first plan now.'),
      ];
  }
};

const chip = (h: H, text: string, done: boolean) =>
  h.li
    .class('chip', done && 'done')
    .attr('aria-label', `${text}: ${done ? 'done' : 'not done'}`)
    .children(icon(h, done ? 'check' : 'circle'), h.span(text));

export const setupScreen = (h: H, model: Model) => {
  const step = nextStep(model);
  const done = [
    setupServiceReady(model),
    browserChecksReady(model),
    !isMac(model) && model.autostart === true,
  ].filter(Boolean).length;
  const count = stepCount(model);
  return h.main.class('setup').children(
    h.header.class('setup-header').children(
      h.div
        .class('mascot mascot-82')
        .attr('aria-hidden', 'true')
        .onMount(MountMascot({ mood: 'resting', active: true, greetings: 0 })),
      h.div.children(
        heading(h, 1, 'Set up Hard Pause'),
        muted(h, 'A few local steps before your first plan.'),
      ),
    ),
    model.refreshing && model.snapshot === undefined
      ? spinner(h, 'Checking local setup…')
      : h.div.class('setup-body').children(
          h.div
            .class('summary-line')
            .children(
              h.span('Getting ready'),
              h.span.class('muted').children(`${done} of ${count}`),
            ),
          h.progress
            .class('bar')
            .attrs({ max: String(count), value: String(done), 'aria-label': 'Setup progress' }),
          h.section
            .class('panel setup-step')
            .attr('aria-live', 'polite')
            .children(...stepCard(h, model, step)),
          h.ul
            .class('chips')
            .children(
              chip(h, 'Protection', setupServiceReady(model)),
              chip(h, 'Browsers', browserChecksReady(model)),
              !isMac(model) && chip(h, 'Start at sign-in', model.autostart === true),
            ),
        ),
  );
};

const panes: ReadonlyArray<readonly [Pane, string, IconName]> = [
  ['home', 'Home', 'home'],
  ['plans', 'Plans', 'plans'],
  ['settings', 'Settings', 'settings'],
];

export const sidebar = (h: H, model: Model) =>
  h.nav
    .class('sidebar')
    .attr('aria-label', 'Hard Pause')
    .children(
      h.ul.class('nav').children(
        panes.map(([pane, name, iconName]) =>
          h.li.key(pane).children(
            h.button
              .attr('type', 'button')
              .class('nav-item', model.pane === pane && 'selected')
              .attr('aria-current', model.pane === pane ? 'page' : undefined)
              .on('click', Message.SelectedPane({ pane }))
              .children(icon(h, iconName), h.span(name)),
          ),
        ),
      ),
      h.div.class('sidebar-footer').children(
        h.div
          .class('mascot mascot-144')
          .attr('aria-hidden', 'true')
          .onMount(
            MountMascot({
              mood: activeBlocks(model).length > 0 ? 'calm' : 'resting',
              active: model.dialog === undefined && model.editor === undefined,
              greetings: 0,
            }),
          ),
        h.p.class('wordmark').children('hard pause'),
      ),
    );
