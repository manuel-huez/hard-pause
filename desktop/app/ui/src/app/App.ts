import { Clock, Effect, Schema, Stream } from 'effect';
import { Component, Subscription } from 'effect/ui';
import { Html, HtmlKeyboard, HtmlSubscription } from 'effect/ui/html';
import { type BackendEvent, HardPauseBackend } from '../backend/Backend.ts';
import { decodeAgentStatus, decodeScreenTime, decodeUpdateProgress } from '../backend/wire.ts';
import {
  addAllowed,
  addPreset,
  addWebsite,
  advance,
  type Editor,
  editorFor,
  goBack,
  hasChanges,
  newEditor,
  removeAllowed,
  removeDomain,
  removePattern,
  selectIntention,
  setDuration,
  submit,
  submitAdded,
  toggleSubdomains,
} from '../domain/editor.ts';
import { Pane, type ScreenTimeOperation } from '../domain/model.ts';
import { Call, RunScreenTime, RunUpdate } from './commands.ts';
import { Message, Model, Request } from './model.ts';
import {
  blocks,
  canChangeBlocks,
  canStartNow,
  checking,
  endingText,
  isMac,
  lockdownReady,
  needsAppUpdate,
  serviceVersion,
  setupReady,
  showsSetup,
} from './status.ts';
import type { H } from './views/common.ts';
import { addDevice, confirmRemoveDevice, pairingSheet } from './views/devices.ts';
import { editorSheet } from './views/editor.ts';
import { guidance } from './views/guidance.ts';
import {
  alert,
  confirmBreak,
  confirmDelete,
  confirmDiscard,
  confirmStart,
  homePane,
  plansPane,
} from './views/plans.ts';
import { screenTimeDialog, screenTimeProgress } from './views/screen-time.ts';
import { browserProtectionSetup, settingsPane } from './views/settings.ts';
import { checkingScreen, setupScreen, sidebar } from './views/shell.ts';

// The app's state machine: "Checking protection…",
// mandatory setup, then the workspace. All host work goes through `Call`, one
// request at a time.

const call = (request: Request) => Call.make({ request });

const refresh = (model: Model) => call(Request.Refresh({ looking: model.pane === 'settings' }));

const sync = (op: Extract<Request, { readonly _tag: 'Sync' }>['op'], id?: string) =>
  call(Request.Sync({ op, id }));

const isPane = Schema.is(Pane);

const findBlock = (model: Model, id: string) => blocks(model).find((block) => block.id === id);

const withEditor = (model: Model, change: (editor: Editor) => Editor): Model =>
  model.editor === undefined ? model : { ...model, editor: change(model.editor) };

const alerted = (model: Model, message: string, title = 'Something went wrong'): Model => ({
  ...model,
  dialog: { kind: 'alert', title, message },
});

/** A Hard Pause plan needs Screen Time or browser policies first; offer to turn them on. */
const needsStrongerRules = (model: Model, mode: string) =>
  mode === 'lockdown' && !lockdownReady(model);

const strongerRulesSetup = (model: Model): Model => ({
  ...model,
  dialog: isMac(model)
    ? { kind: 'screenTimeSetup', filter: true, needsCode: false, code: '' }
    : { kind: 'browserProtectionSetup', safeSearch: false, foreign: [] },
});

/** Offers a newly needed Screen Time step once, when nothing else is open. */
const offerScreenTime = (model: Model): Model => {
  const needed = model.screenTime?.needed;
  if (needed === undefined) {
    return {
      ...model,
      offered: undefined,
      dialog: model.dialog?.kind === 'screenTimeUpdate' ? undefined : model.dialog,
    };
  }
  return model.offered === needed ||
    model.busy !== undefined ||
    model.update !== undefined ||
    model.dialog !== undefined ||
    model.editor !== undefined
    ? model
    : { ...model, offered: needed, dialog: { kind: 'screenTimeUpdate' } };
};

const working = (model: Model): Model => ({ ...model, busy: 'screenTime', dialog: undefined });

const run = (operation: ScreenTimeOperation) => RunScreenTime.make({ operation });

const eventMessages = (event: BackendEvent): Effect.Effect<ReadonlyArray<Message>> => {
  switch (event.type) {
    case 'rules-changed':
      return Effect.succeed([Message.RulesChanged()]);
    case 'agent-status':
      return decodeAgentStatus(event.status).pipe(
        Effect.map((agent) => [Message.AgentChanged({ agent })]),
        Effect.orElseSucceed(() => []),
      );
    case 'screen-time':
      return decodeScreenTime(event.status).pipe(
        Effect.map((value) => [Message.ScreenTimeChanged({ value })]),
        Effect.orElseSucceed(() => []),
      );
    case 'navigate':
      return Effect.succeed([Message.Navigated({ pane: event.pane, action: event.action })]);
    case 'update-progress':
      return decodeUpdateProgress(event.progress).pipe(
        Effect.map((progress) => [Message.UpdateProgressed({ progress })]),
        Effect.orElseSucceed(() => []),
      );
  }
};

const hostEvents: Stream.Stream<Message, never, HardPauseBackend> = Stream.unwrap(
  Effect.gen(function* () {
    const backend = yield* HardPauseBackend;
    return backend.events.pipe(Stream.mapEffect(eventMessages), Stream.flattenIterable);
  }),
);

const ticks = Stream.tick('1 second').pipe(
  Stream.mapEffect(() => Effect.map(Clock.currentTimeMillis, (now) => Message.Ticked({ now }))),
);

const newPlanShortcut = HtmlKeyboard.shortcuts([
  { key: 'n', mod: true, message: Message.ClickedNewPlan() },
]);

const pane = (h: H, model: Model) => {
  switch (model.pane) {
    case 'home':
      return homePane(h, model);
    case 'plans':
      return plansPane(h, model);
    case 'settings':
      return settingsPane(h, model);
  }
};

const dialog = (h: H, model: Model) => {
  const open = model.dialog;
  if (model.busy === 'screenTime') return screenTimeProgress(h, model);
  if (open?.kind === 'alert') return alert(h, open.title, open.message);
  if (model.sync?.pairing !== undefined) return pairingSheet(h, model, model.sync.pairing);
  switch (open?.kind) {
    case undefined:
      return false;
    case 'addDevice':
      return addDevice(h, model);
    case 'confirmRemoveDevice':
      return confirmRemoveDevice(h, model, open.id);
    case 'guidance':
      return guidance(h, model, open.id);
    case 'confirmBreak':
      return confirmBreak(h, model, open.id);
    case 'confirmStart':
      return confirmStart(h, model, open.id);
    case 'confirmDelete':
      return confirmDelete(h, model, open.id);
    case 'confirmDiscard':
      return confirmDiscard(h, model);
    case 'browserProtectionSetup':
      return browserProtectionSetup(h, model, open.safeSearch, open.foreign);
    case 'screenTimeSetup':
    case 'screenTimeUpdate':
    case 'screenTimeOverwrite':
    case 'screenTimeResult':
      return screenTimeDialog(h, model, open);
  }
};

const isAboutMissingPlan = (model: Model) => {
  switch (model.dialog?.kind) {
    case 'confirmBreak':
    case 'confirmStart':
    case 'confirmDelete':
      return findBlock(model, model.dialog.id) === undefined;
    default:
      return false;
  }
};

const finishesSetup = (model: Model) => !model.setupCompleted && setupReady(model);

const AppNoDeps = Html.component({ name: 'HardPause', model: Model, message: Message }).make({
  init: ($) =>
    $.set({
      now: 0,
      snapshotAt: 0,
      service: 'checking',
      setupCompleted: false,
      refreshing: true,
      pane: 'home',
    }).run(call(Request.Refresh({ looking: false }))),

  update: {
    Ticked: ($, { now }) => $.evolve({ now }),

    PollDue: ($) =>
      $.model.refreshing ? $.model : $.evolve({ refreshing: true }).run(refresh($.model)),

    RulesChanged: ($) =>
      $.model.refreshing ? $.model : $.evolve({ refreshing: true }).run(refresh($.model)),

    AgentChanged: ($, { agent }) => {
      const next: Model = { ...$.model, agent };
      return finishesSetup(next)
        ? $.set({ ...next, setupCompleted: true }).run(call(Request.MarkSetupCompleted()))
        : next;
    },

    ScreenTimeChanged: ($, { value }) => offerScreenTime({ ...$.model, screenTime: value }),

    Navigated: ($, { pane, action }) => {
      const next = isPane(pane) ? { ...$.model, pane } : $.model;
      if (action === 'restore-screen-time' && $.model.busy === undefined) {
        return $.set(working(next)).run(run({ op: 'repair' }));
      }
      return action === 'check-for-updates' && $.model.busy === undefined
        ? $.set({ ...next, pane: 'home', busy: 'update' }).run(call(Request.CheckForUpdate()))
        : next;
    },

    UpdateProgressed: ($, { progress }) =>
      $.evolve({
        update: progress,
        busy: undefined,
        pane: (pane) => (pane === 'plans' ? 'home' : pane),
      }),

    Refreshed: ($, reply) => {
      const current: Model = {
        ...$.model,
        now: reply.at,
        refreshing: false,
        service: reply.service,
        serviceMessage: reply.serviceMessage,
        // Keep the last known plans while the service does not answer.
        snapshot: reply.snapshot ?? $.model.snapshot,
        snapshotAt: reply.snapshot === undefined ? $.model.snapshotAt : reply.at,
        agent: reply.agent,
        autostart: reply.autostart,
        appInfo: reply.appInfo ?? $.model.appInfo,
        browserProtection: reply.browserProtection,
        screenTime: reply.screenTime,
        adultDb: reply.adultDb ?? $.model.adultDb,
        sync: reply.sync,
        setupCompleted: $.model.setupCompleted || reply.setupCompleted,
      };
      // Another device can delete the plan that a confirmation is about.
      const next: Model = {
        ...current,
        dialog: isAboutMissingPlan(current) ? undefined : current.dialog,
      };
      return finishesSetup(next)
        ? $.set({ ...next, setupCompleted: true }).run(call(Request.MarkSetupCompleted()))
        : offerScreenTime(next);
    },

    Mutated: ($, { at, snapshot, closeEditor, message }) => {
      const next: Model = {
        ...$.model,
        busy: undefined,
        snapshot: snapshot ?? $.model.snapshot,
        snapshotAt: snapshot === undefined ? $.model.snapshotAt : at,
        now: at,
        editor:
          closeEditor || $.model.editor === undefined
            ? undefined
            : { ...$.model.editor, submitting: false },
      };
      return message === undefined ? next : alerted(next, message);
    },

    HostDone: ($, { message }) => {
      const next = withEditor({ ...$.model, busy: undefined, refreshing: true }, (editor) => ({
        ...editor,
        submitting: false,
      }));
      return $.set(message === undefined ? next : alerted(next, message)).run(refresh($.model));
    },

    AutostartChanged: ($, { enabled }) => {
      const next: Model = { ...$.model, autostart: enabled, busy: undefined };
      return finishesSetup(next)
        ? $.set({ ...next, setupCompleted: true }).run(call(Request.MarkSetupCompleted()))
        : next;
    },

    BrowserProtectionChanged: ($, { value }) =>
      $.evolve({
        browserProtection: value,
        busy: undefined,
        dialog: (open) => (open?.kind === 'browserProtectionSetup' ? undefined : open),
      }),

    BrowserProtectionConflict: ($, { foreign }) =>
      $.evolve({
        busy: undefined,
        dialog: (open) => ({
          kind: 'browserProtectionSetup' as const,
          safeSearch: open?.kind === 'browserProtectionSetup' ? open.safeSearch : false,
          foreign,
        }),
      }),

    SyncChanged: ($, { value }) => $.evolve({ sync: value, busy: undefined }),

    AdultListChanged: ($, { value }) => $.evolve({ adultDb: value, busy: undefined }),

    UpdateChecked: ($, { available }) =>
      available
        ? $.evolve({
            busy: undefined,
            pane: (pane) => (pane === 'plans' ? 'home' : pane),
            update: { step: 'prepare', state: 'running' },
          }).run(RunUpdate.make())
        : $.set(
            alerted(
              { ...$.model, busy: undefined, update: undefined },
              $.model.appInfo === undefined
                ? 'You have the latest version.'
                : `Version ${$.model.appInfo.version} is the latest.`,
              'Hard Pause is up to date',
            ),
          ),

    DismissedUpdate: ($) => $.evolve({ update: undefined }),

    // Navigation and dialogs

    SelectedPane: ($, { pane }) => $.evolve({ pane }),

    ClosedDialog: ($) => $.evolve({ dialog: undefined }),

    ClickedRetry: ($) =>
      $.model.refreshing ? $.model : $.evolve({ refreshing: true }).run(refresh($.model)),

    ClickedRetryBrowsers: ($) =>
      $.model.refreshing ? $.model : $.evolve({ refreshing: true }).run(refresh($.model)),

    ClickedInstallService: ($) =>
      $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'installing' }).run(call(Request.InstallService())),

    ClickedEnableAutostart: ($) =>
      $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'autostart' }).run(call(Request.SetAutostart({ enabled: true }))),

    ClickedOpenAccessSettings: ($) => $.set($.model).run(call(Request.OpenAccessSettings())),

    ClickedGuidance: ($, { id }) => $.evolve({ dialog: { kind: 'guidance', id } }),

    // Plans

    ClickedNewPlan: ($) =>
      canChangeBlocks($.model) && $.model.editor === undefined
        ? $.evolve({ editor: newEditor(), pane: 'plans' })
        : $.model,

    ClickedEditPlan: ($, { id }) => {
      const block = findBlock($.model, id);
      return block === undefined ? $.model : $.evolve({ editor: editorFor(block) });
    },

    ClickedStartPlan: ($, { id }) => {
      const block = findBlock($.model, id);
      if (block === undefined || !canChangeBlocks($.model)) return $.model;
      if (!canStartNow($.model, block.draft)) {
        return alerted($.model, endingText($.model), 'You cannot start this plan yet');
      }
      if (needsStrongerRules($.model, block.draft.protectionMode)) {
        return strongerRulesSetup($.model);
      }
      return $.evolve({ dialog: { kind: 'confirmStart', id } });
    },

    ConfirmedStart: ($, { id }) => {
      const block = findBlock($.model, id);
      return block === undefined || $.model.busy !== undefined
        ? $.evolve({ dialog: undefined })
        : $.evolve({ dialog: undefined, busy: 'mutating' }).run(
            call(Request.Mutate({ op: 'activate', id, expectedRevision: block.revision })),
          );
    },

    ClickedDeletePlan: ($, { id }) => $.evolve({ dialog: { kind: 'confirmDelete', id } }),

    ConfirmedDelete: ($, { id }) => {
      const block = findBlock($.model, id);
      return block === undefined || $.model.busy !== undefined
        ? $.evolve({ dialog: undefined })
        : $.evolve({ dialog: undefined, busy: 'mutating' }).run(
            call(Request.Mutate({ op: 'delete', id, expectedRevision: block.revision })),
          );
    },

    ClickedRequestBreak: ($, { id }) => $.evolve({ dialog: { kind: 'confirmBreak', id } }),

    ConfirmedBreak: ($, { id }) =>
      $.model.busy !== undefined
        ? $.evolve({ dialog: undefined })
        : $.evolve({ dialog: undefined, busy: 'mutating' }).run(
            call(Request.Mutate({ op: 'requestBreak', id })),
          ),

    ClickedCancelBreak: ($, { id }) => {
      if (needsAppUpdate($.model)) {
        return alerted($.model, 'Then you can cancel the request.', 'Update Hard Pause first');
      }
      if (serviceVersion($.model) === 'older') {
        return alerted($.model, 'Then you can cancel the request.', 'Update protection first');
      }
      return $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'mutating' }).run(call(Request.Mutate({ op: 'cancelBreak', id })));
    },

    ClickedRequestEnd: ($, { id }) =>
      $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'mutating' }).run(call(Request.Mutate({ op: 'requestEnd', id }))),

    // Editor

    EditorCancelled: ($) => {
      const { editor } = $.model;
      if (editor === undefined || editor.submitting) return $.model;
      return hasChanges(editor)
        ? $.evolve({ dialog: { kind: 'confirmDiscard' } })
        : $.evolve({ editor: undefined });
    },
    ConfirmedDiscard: ($) => $.evolve({ dialog: undefined, editor: undefined }),
    EditorSelectedIntention: ($, { intention }) =>
      withEditor($.model, (editor) => selectIntention(editor, intention)),
    EditorChangedName: ($, { value }) =>
      withEditor($.model, (editor) => ({ ...editor, name: value })),
    EditorChangedWebsite: ($, { value }) =>
      withEditor($.model, (editor) => ({ ...editor, websiteInput: value })),
    EditorAddedWebsite: ($) => withEditor($.model, addWebsite),
    EditorAddedPreset: ($, { name }) => withEditor($.model, (editor) => addPreset(editor, name)),
    EditorRemovedDomain: ($, { domain }) =>
      withEditor($.model, (editor) => removeDomain(editor, domain)),
    EditorRemovedPattern: ($, { pattern }) =>
      withEditor($.model, (editor) => removePattern(editor, pattern)),
    EditorToggledSubdomains: ($, { domain }) =>
      withEditor($.model, (editor) => toggleSubdomains(editor, domain)),
    EditorChangedAllowed: ($, { value }) =>
      withEditor($.model, (editor) => ({ ...editor, allowedInput: value })),
    EditorAddedAllowed: ($) => withEditor($.model, addAllowed),
    EditorRemovedAllowed: ($, { domain }) =>
      withEditor($.model, (editor) => removeAllowed(editor, domain)),
    EditorToggledAdult: ($) =>
      withEditor($.model, (editor) =>
        editor.mode === 'add'
          ? { ...editor, enableAdultWebsites: !editor.enableAdultWebsites }
          : { ...editor, blocksAdultWebsites: !editor.blocksAdultWebsites },
      ),
    EditorSelectedMode: ($, { mode }) =>
      withEditor($.model, (editor) => ({ ...editor, protectionMode: mode })),
    EditorChangedDuration: ($, { field, seconds }) =>
      withEditor($.model, (editor) => setDuration(editor, field, seconds)),
    EditorPaged: ($, { list, first }) =>
      withEditor($.model, (editor) => ({ ...editor, pages: { ...editor.pages, [list]: first } })),
    EditorContinued: ($) => withEditor($.model, advance),
    EditorWentBack: ($) => withEditor($.model, goBack),

    EditorSaved: ($, { startNow }) => {
      const current = $.model.editor;
      if (current === undefined || current.submitting || !canChangeBlocks($.model)) return $.model;
      if (startNow && !canStartNow($.model, current)) return $.model;
      const result = submit(current);
      if (result.kind === 'invalid') return $.evolve({ editor: result.editor });
      if (startNow && needsStrongerRules($.model, result.draft.protectionMode)) {
        return strongerRulesSetup({ ...$.model, editor: result.editor });
      }
      const request =
        current.mode === 'create'
          ? startNow
            ? Request.CreateAndStart({ draft: result.draft })
            : Request.Create({ draft: result.draft })
          : Request.Mutate({
              op: 'update',
              id: current.blockId!,
              expectedRevision: current.revision,
              draft: result.draft,
            });
      return $.evolve({ busy: 'mutating', editor: { ...result.editor, submitting: true } }).run(
        call(request),
      );
    },

    EditorSavedAdded: ($) => {
      const current = $.model.editor;
      if (current === undefined || current.submitting || $.model.busy !== undefined) return $.model;
      const result = submitAdded(current);
      if (result.kind === 'invalid') return $.evolve({ editor: result.editor });
      return $.evolve({ busy: 'mutating', editor: { ...result.editor, submitting: true } }).run(
        call(
          Request.Mutate({
            op: 'update',
            id: current.blockId!,
            expectedRevision: current.revision,
            draft: result.draft,
          }),
        ),
      );
    },

    // Settings

    ClickedRefreshAdultList: ($) =>
      $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'adultList' }).run(call(Request.RefreshAdultList())),

    ClickedCheckForUpdates: ($) =>
      $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'update' }).run(call(Request.CheckForUpdate())),

    ClickedBrowserProtectionSetup: ($) => strongerRulesSetup($.model),

    ToggledSafeSearch: ($) =>
      $.evolve({
        dialog: (open) =>
          open?.kind === 'browserProtectionSetup'
            ? { ...open, safeSearch: !open.safeSearch }
            : open,
      }),

    ConfirmedBrowserProtectionSetup: ($) => {
      const open = $.model.dialog;
      if (open?.kind !== 'browserProtectionSetup' || $.model.busy !== undefined) return $.model;
      return $.evolve({ busy: 'browserProtection' }).run(
        call(
          Request.BrowserProtection({
            op: 'begin',
            replaceForeign: open.foreign.length > 0,
            safeSearch: open.safeSearch,
          }),
        ),
      );
    },

    ClickedBrowserProtectionEnd: ($) =>
      $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'browserProtection' }).run(
            call(
              Request.BrowserProtection({
                op: 'requestEnd',
                replaceForeign: false,
                safeSearch: false,
              }),
            ),
          ),

    ClickedBrowserProtectionRelease: ($) =>
      $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'browserProtection' }).run(
            call(
              Request.BrowserProtection({
                op: 'release',
                replaceForeign: false,
                safeSearch: false,
              }),
            ),
          ),

    // Screen Time

    ClickedScreenTimeSetup: ($) => strongerRulesSetup($.model),

    ToggledScreenTimeFilter: ($) =>
      $.evolve({
        dialog: (open) =>
          open?.kind === 'screenTimeSetup' ? { ...open, filter: !open.filter } : open,
      }),

    ChangedScreenTimeCode: ($, { value }) =>
      $.evolve({
        dialog: (open) => (open?.kind === 'screenTimeSetup' ? { ...open, code: value } : open),
      }),

    ConfirmedScreenTimeSetup: ($) => {
      const open = $.model.dialog;
      if (open?.kind !== 'screenTimeSetup' || $.model.busy !== undefined) return $.model;
      return $.set(working($.model)).run(
        run({
          op: 'setUp',
          filterWebsites: open.filter,
          currentCode: open.needsCode ? open.code : undefined,
        }),
      );
    },

    ClickedScreenTimeUpdate: ($) => $.evolve({ dialog: { kind: 'screenTimeUpdate' } }),

    ConfirmedScreenTimeUpdate: ($) => {
      const needed = $.model.screenTime?.needed;
      return needed === undefined || $.model.busy !== undefined
        ? $.evolve({ dialog: undefined })
        : $.set(working($.model)).run(run({ op: needed }));
    },

    ClickedScreenTimeRemove: ($) =>
      $.model.busy !== undefined ? $.model : $.set(working($.model)).run(run({ op: 'remove' })),

    ConfirmedScreenTime: ($, { operation }) =>
      $.model.busy !== undefined ? $.model : $.set(working($.model)).run(run(operation)),

    ClickedLastScreenTimeCode: ($) =>
      $.model.busy !== undefined ? $.model : $.set(working($.model)).run(run({ op: 'lastCode' })),

    ClickedScreenTimeReport: ($) => $.set($.model).run(call(Request.ShowScreenTimeReport())),

    ScreenTimeFinished: ($, { operation, outcome }) => {
      const next: Model = { ...$.model, busy: undefined, refreshing: true };
      if (outcome.needsCurrentCode) {
        return $.set({
          ...next,
          dialog: {
            kind: 'screenTimeSetup',
            filter: operation.op === 'setUp' && operation.filterWebsites,
            needsCode: true,
            code: '',
          },
        }).run(refresh(next));
      }
      if (outcome.overwrite !== undefined) {
        return $.set({
          ...next,
          dialog: { kind: 'screenTimeOverwrite', found: outcome.overwrite },
        }).run(refresh(next));
      }
      const [title, message] =
        operation.op !== 'lastCode'
          ? ['Done', outcome.message ?? '']
          : outcome.lastCode === undefined
            ? ['No removed code', 'Hard Pause has not removed a Screen Time code on this Mac.']
            : ['Last removed code', 'Use it only on a device that still asks for a code.'];
      return $.set({
        ...next,
        dialog: {
          kind: 'screenTimeResult',
          title,
          message,
          failed: false,
          hasReport: false,
          lastCode: outcome.lastCode,
        },
      }).run(refresh(next));
    },

    ScreenTimeFailed: ($, { message, hasReport }) => {
      const next: Model = {
        ...$.model,
        busy: undefined,
        refreshing: true,
        dialog: {
          kind: 'screenTimeResult',
          title: 'Screen Time has a problem',
          message,
          failed: true,
          hasReport,
        },
      };
      return $.set(next).run(refresh(next));
    },

    // Devices

    ClickedAddDevice: ($) => $.evolve({ dialog: { kind: 'addDevice' } }),

    ClickedPair: ($, { id }) =>
      $.model.busy !== undefined
        ? $.model
        : $.evolve({ busy: 'sync', dialog: undefined }).run(sync('beginPairing', id)),

    ClickedCodesMatch: ($) =>
      $.model.busy !== undefined ? $.model : $.evolve({ busy: 'sync' }).run(sync('confirmPairing')),

    ClickedCancelPairing: ($) =>
      $.model.busy !== undefined ? $.model : $.evolve({ busy: 'sync' }).run(sync('cancelPairing')),

    ClickedRemoveDevice: ($, { id }) => $.evolve({ dialog: { kind: 'confirmRemoveDevice', id } }),

    ConfirmedRemoveDevice: ($, { id }) =>
      $.model.busy !== undefined
        ? $.evolve({ dialog: undefined })
        : $.evolve({ dialog: undefined, busy: 'sync' }).run(sync('removeDevice', id)),
  },

  subscriptions: ({ model }) => [
    Subscription.make('tick', ticks),
    Subscription.make('poll', Stream.tick('2 seconds').pipe(Stream.as(Message.PollDue()))),
    Subscription.make('host-events', hostEvents),
    !showsSetup(model) &&
      model.editor === undefined &&
      model.dialog === undefined &&
      model.sync?.pairing === undefined &&
      HtmlSubscription.onDocument('keydown', newPlanShortcut, { preventDefault: true }),
  ],

  view: (h, model) => {
    if (checking(model) && !model.setupCompleted && model.update === undefined) {
      return checkingScreen(h);
    }
    if (showsSetup(model))
      return h.div.class('app').children(setupScreen(h, model), dialog(h, model));
    return h.div
      .class('app workspace')
      .children(
        sidebar(h, model),
        h.main.class('detail').children(pane(h, model)),
        model.editor !== undefined && editorSheet(h, model, model.editor),
        dialog(h, model),
      );
  },
});

export const App = AppNoDeps.pipe(
  Component.provide([Call.layer, RunUpdate.layer, RunScreenTime.layer]),
);
