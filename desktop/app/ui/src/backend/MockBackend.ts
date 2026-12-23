import { Clock, Effect, Layer, Queue, Stream } from 'effect';
import { type Backend, BackendError, type BackendEvent, HardPauseBackend } from './Backend.ts';
import type { ScreenTimeOperation } from '../domain/model.ts';
import { MockService } from './MockService.ts';

// An in-memory stand-in for the service and the Tauri host, for `npm run dev`
// in a normal browser and for tests. It runs on the Effect Clock, so tests can
// move time with TestClock.

export interface MockOptions {
  readonly platform?: 'mac' | 'windows';
  /** Start with the service installed, sign-in start on and setup completed. */
  readonly ready?: boolean;
  /** Real seconds per plan second; 60 makes a 5-minute wait last 5 seconds. */
  readonly timeScale?: number;
  /** Delay for slow host actions such as installing the service. */
  readonly latencyMs?: number;
  readonly updateAvailable?: boolean;
  /** Overrides `ready` for the service only, for example after a reinstall. */
  readonly serviceInstalled?: boolean;
}

const agentBrowsers = [
  { id: 'msedge', name: 'Microsoft Edge', running: true, readable: true, status: 'Checking pages' },
  {
    id: 'chrome',
    name: 'Google Chrome',
    running: false,
    readable: true,
    status: 'Checked when it opens',
  },
];

class MockScreenTime {
  phase: 'inactive' | 'active' = 'inactive';
  filtersWebsites = false;

  run(operation: ScreenTimeOperation) {
    switch (operation.op) {
      case 'setUp':
        if (operation.currentCode === undefined) return { needsCurrentCode: true };
        this.phase = 'active';
        this.filtersWebsites = operation.filterWebsites;
        return {
          needsCurrentCode: false,
          message: 'The Screen Time code is set. Hard Pause keeps it.',
        };
      case 'remove':
        this.phase = 'inactive';
        this.filtersWebsites = false;
        return { needsCurrentCode: false, message: 'The Screen Time code was removed.' };
      case 'lastCode':
        return { needsCurrentCode: false, lastCode: '4821' };
      case 'replaceCode':
        return {
          needsCurrentCode: false,
          message: 'Screen Time has a new code. Hard Pause tested it and keeps it.',
        };
      default:
        return {
          needsCurrentCode: false,
          message: 'The websites in Screen Time match your plans.',
        };
    }
  }
}

export const makeMockBackend = (options: MockOptions = {}) =>
  Effect.gen(function* () {
    const mac = options.platform === 'mac';
    const latency = options.latencyMs ?? 0;
    let serviceInstalled = options.serviceInstalled ?? options.ready ?? false;
    let autostart = options.ready ?? false;
    let setupCompleted = options.ready ?? false;
    const screenTime = new MockScreenTime();
    const listeners = new Set<(event: BackendEvent) => void>();
    const emit = (event: BackendEvent) => listeners.forEach((listener) => listener(event));

    const wait = latency > 0 ? Effect.sleep(`${latency} millis`) : Effect.void;
    const service = new MockService({
      mac,
      timeScale: options.timeScale ?? 1,
      screenTimeOn: () => screenTime.phase === 'active',
      onRulesChanged: () => emit({ type: 'rules-changed' }),
    });

    const backend: Backend = {
      serviceCall: (op, payload) =>
        serviceInstalled
          ? Effect.map(Clock.currentTimeMillis, (at) => service.call(op, payload, at))
          : Effect.fail(
              new BackendError({
                code: 'service_not_installed',
                message: 'Install and start the Hard Pause service before changing plans.',
              }),
            ),
      agentStatus: Effect.sync(() => ({
        running: true,
        ...(mac ? { access: true } : {}),
        browsers: agentBrowsers,
        pausePageURL: 'http://127.0.0.1:49152/BlockedPage/index.html',
      })),
      installService: Effect.andThen(
        wait,
        Effect.sync(() => {
          serviceInstalled = true;
        }),
      ),
      autostartGet: Effect.sync(() => mac || autostart),
      autostartSet: (enabled) =>
        Effect.sync(() => {
          autostart = enabled;
          return autostart;
        }),
      appInfo: Effect.succeed({
        version: '0.3.0',
        build: 300,
        serviceVersion: '19',
        platform: mac ? 'mac' : 'windows',
      }),
      openAccessSettings: Effect.void,
      screenTimeStatus: Effect.sync(() => ({
        phase: screenTime.phase,
        filtersWebsites: screenTime.filtersWebsites,
        fullUnlockDelay: 0,
        inUse: service.plans.hardPauseActive(),
        unchecked: false,
        backup: screenTime.phase === 'active' ? { state: 'saved' } : undefined,
      })),
      screenTimeRun: (operation) =>
        Effect.andThen(
          wait,
          Effect.sync(() => screenTime.run(operation)),
        ),
      screenTimeShowReport: Effect.void,
      updateCheck: Effect.andThen(
        wait,
        Effect.succeed({
          available: options.updateAvailable ?? false,
          ...(options.updateAvailable ? { version: '0.3.1' } : {}),
        }),
      ),
      updateInstall: Effect.gen(function* () {
        for (const step of ['prepare', 'download', 'install'] as const) {
          emit({ type: 'update-progress', progress: { step, state: 'running' } });
          yield* wait;
        }
        emit({
          type: 'update-progress',
          progress: {
            step: 'restart',
            state: 'failed',
            message: 'The preview cannot restart Hard Pause.',
          },
        });
      }),
      adultDbStatus: Effect.succeed({
        ready: true,
        status: '412,318 websites. Updated 23 Dec 2026.',
      }),
      adultDbRefresh: Effect.andThen(
        wait,
        Effect.succeed({
          ready: true,
          status: '412,318 websites. Updated 24 Dec 2026.',
        }),
      ),
      setupCompleted: Effect.sync(() => setupCompleted),
      markSetupCompleted: Effect.sync(() => {
        setupCompleted = true;
      }),
      events: Stream.callback<BackendEvent>((queue) =>
        Effect.acquireRelease(
          Effect.sync(() => {
            const listener = (event: BackendEvent) => {
              Queue.offerUnsafe(queue, event);
            };
            listeners.add(listener);
            return listener;
          }),
          (listener) => Effect.sync(() => listeners.delete(listener)),
        ),
      ),
    };
    return backend;
  });

export const MockBackend = (options?: MockOptions) =>
  Layer.effect(HardPauseBackend, makeMockBackend(options));
