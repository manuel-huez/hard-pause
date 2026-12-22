import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Effect, Layer, Queue, Stream } from 'effect';
import { type Backend, BackendError, type BackendEvent, HardPauseBackend } from './Backend.ts';

// The Tauri host. Command and event names are the contract in README.md.

const SETUP_KEY = 'hard-pause.setup-completed';

const errorOf = (cause: unknown): BackendError => {
  if (typeof cause === 'object' && cause !== null && 'code' in cause) {
    const { code, message } = cause as { code: unknown; message?: unknown };
    return new BackendError({
      code: String(code),
      message: typeof message === 'string' ? message : 'Hard Pause could not finish this action.',
    });
  }
  return new BackendError({
    code: 'host_error',
    message: typeof cause === 'string' ? cause : 'Hard Pause could not finish this action.',
  });
};

const call = <A>(command: string, args?: Record<string, unknown>) =>
  Effect.tryPromise({ try: () => invoke<A>(command, args), catch: errorOf });

const on = (name: string, toEvent: (payload: unknown) => BackendEvent | undefined) =>
  Stream.callback<BackendEvent>((queue) =>
    Effect.acquireRelease(
      Effect.promise(() =>
        listen<unknown>(name, ({ payload }) => {
          const event = toEvent(payload);
          if (event !== undefined) Queue.offerUnsafe(queue, event);
        }),
      ),
      (unlisten) => Effect.sync(unlisten),
    ),
  );

const navigation = (payload: unknown): BackendEvent | undefined => {
  if (typeof payload !== 'object' || payload === null) return undefined;
  const { pane, action } = payload as { pane?: unknown; action?: unknown };
  return typeof pane === 'string'
    ? { type: 'navigate', pane, action: typeof action === 'string' ? action : undefined }
    : undefined;
};

export const tauriBackend: Backend = {
  serviceCall: (op, payload) => call('service_call', { op, payload: payload ?? {} }),
  agentStatus: call('agent_status'),
  installService: Effect.asVoid(call('install_service')),
  autostartGet: call<boolean>('autostart_get'),
  autostartSet: (enabled) => call<boolean>('autostart_set', { enabled }),
  openAccessSettings: Effect.asVoid(call('open_access_settings')),
  screenTimeStatus: call('screen_time_status'),
  screenTimeRun: (operation) => call('screen_time_run', { operation }),
  screenTimeShowReport: Effect.asVoid(call('screen_time_show_report')),
  appInfo: call('app_info'),
  updateCheck: call('update_check'),
  updateInstall: Effect.asVoid(call('update_install')),
  adultDbStatus: call('adult_db_status'),
  adultDbRefresh: call('adult_db_refresh'),
  setupCompleted: Effect.sync(() => globalThis.localStorage.getItem(SETUP_KEY) === 'true'),
  markSetupCompleted: Effect.sync(() => globalThis.localStorage.setItem(SETUP_KEY, 'true')),
  events: Stream.mergeAll(
    [
      on('rules-changed', () => ({ type: 'rules-changed' })),
      on('agent-status', (status) => ({ type: 'agent-status', status })),
      on('screen-time', (status) => ({ type: 'screen-time', status })),
      on('update-progress', (progress) => ({ type: 'update-progress', progress })),
      on('navigate', navigation),
    ],
    { concurrency: 'unbounded' },
  ),
};

export const TauriBackend = Layer.succeed(HardPauseBackend, tauriBackend);

/** True inside the Tauri webview. */
export const isTauri = (): boolean => '__TAURI_INTERNALS__' in globalThis;
