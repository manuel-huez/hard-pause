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
import {
  button,
  type H,
  heading,
  icon,
  type IconName,
  muted,
  spinner,
  stepList,
} from './common.ts';

// The "Checking protection…" screen, setup and the sidebar.

export const checkingScreen = (h: H) =>
  h.main.class('center-screen').children(spinner(h, 'Checking protection…'));

type SetupStep = 'service' | 'browsers' | 'autostart';

const nextStep = (model: Model): SetupStep => {
  if (!setupServiceReady(model)) return 'service';
  if (!browserChecksReady(model)) return 'browsers';
  return 'autostart';
};

/** On Mac the protection itself starts the app at login. */
const stepTitles = (model: Model) => [
  'Protection',
  'Browsers',
  ...(isMac(model) ? [] : ['Start at sign-in']),
];

const stepIndex: Record<SetupStep, number> = { service: 0, browsers: 1, autostart: 2 };

const stepCard = (h: H, model: Model, step: SetupStep) => {
  const busy = isBusy(model);
  switch (step) {
    case 'service': {
      const update = model.service === 'ready' && serviceVersion(model) === 'older';
      const name = update ? 'Update protection' : 'Install protection';
      return [
        heading(h, 2, name),
        muted(
          h,
          'This installs the part of Hard Pause that keeps your plans active. An administrator must approve it once.',
        ),
        model.busy === 'installing'
          ? spinner(h, 'Installing protection…')
          : button(h, name, Message.ClickedInstallService(), { primary: true, disabled: busy }),
      ];
    }
    case 'browsers':
      if (model.agent?.access === false) {
        return [
          heading(h, 2, 'Allow Accessibility'),
          muted(
            h,
            'Turn on Hard Pause in the Accessibility list, so it can read the address of the open tab. Addresses stay on this computer.',
          ),
          button(h, 'Open Accessibility Settings', Message.ClickedOpenAccessSettings(), {
            primary: true,
            disabled: busy,
          }),
        ];
      }
      if (
        model.agent?.running === true &&
        model.agent.pausePageURL !== undefined &&
        model.agent.browserReadWarning === undefined
      ) {
        return [
          heading(h, 2, 'Browser checks'),
          muted(
            h,
            'Hard Pause checks open tabs while a plan is active. Addresses stay on this computer.',
          ),
          spinner(h, 'Checking your browsers…'),
        ];
      }
      return [
        heading(h, 2, 'Browser checks'),
        muted(
          h,
          model.agent?.browserReadWarning === undefined
            ? 'Browser checks are not running.'
            : `${model.agent.browserReadWarning}. Open a webpage in that browser, then try again.`,
        ),
        button(h, 'Try again', Message.ClickedRetryBrowsers(), {
          primary: true,
          disabled: model.refreshing,
        }),
      ];
    case 'autostart':
      return [
        heading(h, 2, 'Start at sign-in'),
        muted(h, 'Your plans need Hard Pause after a restart.'),
        button(h, 'Turn on', Message.ClickedEnableAutostart(), { primary: true, disabled: busy }),
      ];
  }
};

export const setupScreen = (h: H, model: Model) => {
  const step = nextStep(model);
  return h.main.class('setup').children(
    h.header.class('setup-header').children(
      h.div
        .class('mascot mascot-82')
        .attr('aria-hidden', 'true')
        .onMount(MountMascot({ mood: 'resting', active: true, greetings: 0 })),
      h.div.children(
        heading(h, 1, 'Set up Hard Pause'),
        muted(h, 'A few steps before your first plan.'),
      ),
    ),
    model.refreshing && model.snapshot === undefined
      ? spinner(h, 'Checking setup…')
      : h.div.class('setup-body').children(
          stepList(h, 'Setup steps', stepTitles(model), stepIndex[step]),
          h.section
            .class('panel setup-step')
            .attr('aria-live', 'polite')
            .children(...stepCard(h, model, step)),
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
        h.p.class('display wordmark').children('hard pause'),
      ),
    );
