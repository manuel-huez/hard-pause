import { Clock, Effect, Layer, Queue, Stream } from 'effect';
import { validateDraft } from '../domain/editor.ts';
import { type Backend, BackendError, type BackendEvent, HardPauseBackend } from './Backend.ts';

// An in-memory stand-in for the service and the Tauri host, for `npm run dev`
// in a normal browser and for tests. It answers with the same JSON as the real
// service, follows the plan lifecycle in core/rust/src/lifecycle.rs, and runs on the
// Effect Clock, so tests can move time with TestClock.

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

interface WireDraft {
  readonly name: string;
  readonly rules: Record<string, unknown> & {
    readonly blockedDomains: ReadonlyArray<string>;
    readonly blockedAdultDomains: ReadonlyArray<string>;
    readonly blockedURLPatterns: ReadonlyArray<string>;
    readonly allowedDomains?: ReadonlyArray<string>;
    readonly blocksAdultWebsites?: boolean;
  };
  readonly protectionMode: 'softLock' | 'lockdown';
  readonly breakDelay: number;
  readonly fullUnlockDelay: number;
  readonly breakDuration: number;
  readonly elapsedDuration?: number;
}

interface Activation {
  readonly startedAt: number;
  pending?: { readonly kind: 'breakAccess' | 'fullUnlock'; readonly readyAt: number };
  breakEndsAt?: number;
}

interface Record_ {
  readonly id: string;
  revision: number;
  draft: WireDraft;
  activation?: Activation;
}

const fail = (code: string, message: string) => ({ error: { code, message } });

const asDraft = (input: unknown): WireDraft => {
  const draft = input as WireDraft;
  return {
    ...draft,
    name: draft.name.trim(),
    rules: { ...draft.rules, allowedDomains: draft.rules.allowedDomains ?? [] },
  };
};

const draftModel = (draft: WireDraft) => ({
  ...draft,
  rules: {
    blockedDomains: draft.rules.blockedDomains,
    allowedDomains: draft.rules.allowedDomains ?? [],
    blockedAdultDomains: draft.rules.blockedAdultDomains,
    blockedURLPatterns: draft.rules.blockedURLPatterns,
    blocksAdultWebsites: draft.rules.blocksAdultWebsites ?? false,
  },
});

const superset = (next: ReadonlyArray<string>, previous: ReadonlyArray<string>) =>
  previous.every((value) => next.includes(value));

/** `includes_all_rules` plus fixed name, mode and delays. */
const onlyGrows = (next: WireDraft, previous: WireDraft) =>
  next.name === previous.name &&
  next.protectionMode === previous.protectionMode &&
  next.breakDelay === previous.breakDelay &&
  next.fullUnlockDelay === previous.fullUnlockDelay &&
  next.breakDuration === previous.breakDuration &&
  next.elapsedDuration === previous.elapsedDuration &&
  superset(next.rules.blockedDomains, previous.rules.blockedDomains) &&
  superset(next.rules.blockedURLPatterns, previous.rules.blockedURLPatterns) &&
  superset(previous.rules.allowedDomains ?? [], next.rules.allowedDomains ?? []) &&
  (!(previous.rules.blocksAdultWebsites ?? false) || (next.rules.blocksAdultWebsites ?? false));

export const makeMockBackend = (options: MockOptions = {}) =>
  Effect.gen(function* () {
    const mac = options.platform === 'mac';
    const scale = options.timeScale ?? 1;
    const latency = options.latencyMs ?? 0;
    const records: Array<Record_> = [];
    let serviceInstalled = options.serviceInstalled ?? options.ready ?? false;
    let autostart = options.ready ?? false;
    let setupCompleted = options.ready ?? false;
    let nextId = 1;
    let browserPolicies: {
      phase: 'inactive' | 'active' | 'waitingForFullUnlock' | 'readyForRelease';
      safeSearch: boolean;
    } = { phase: 'inactive', safeSearch: false };
    let screenTime: { phase: 'inactive' | 'active'; filtersWebsites: boolean } = {
      phase: 'inactive',
      filtersWebsites: false,
    };
    const otherDevice = { id: 'mock-mac', name: 'Studio MacBook', platform: 'mac' };
    let paired = false;
    let pairing: 'compare' | 'confirmed' | undefined;
    const listeners = new Set<(event: BackendEvent) => void>();
    const emit = (event: BackendEvent) => listeners.forEach((listener) => listener(event));

    const wait = latency > 0 ? Effect.sleep(`${latency} millis`) : Effect.void;
    const elapsedOf = (activation: Activation, at: number) =>
      ((at - activation.startedAt) / 1000) * scale;

    /** Applies natural ends, ready requests and finished breaks (lifecycle.rs `reconcile`). */
    const reconcile = (at: number) => {
      let changed = false;
      for (const record of records) {
        const activation = record.activation;
        if (activation === undefined) continue;
        const elapsed = elapsedOf(activation, at);
        const end = record.draft.elapsedDuration;
        if (end !== undefined && elapsed >= end) {
          record.activation = undefined;
          record.revision += 1;
          changed = true;
          continue;
        }
        if (activation.pending !== undefined && elapsed >= activation.pending.readyAt) {
          if (activation.pending.kind === 'fullUnlock') {
            record.activation = undefined;
            record.revision += 1;
            changed = true;
            continue;
          }
          const breakEndsAt = activation.pending.readyAt + record.draft.breakDuration;
          activation.pending = undefined;
          if (elapsed < breakEndsAt) activation.breakEndsAt = breakEndsAt;
          changed = true;
        }
        if (activation.breakEndsAt !== undefined && elapsed >= activation.breakEndsAt) {
          activation.breakEndsAt = undefined;
          changed = true;
        }
      }
      if (
        browserPolicies.phase === 'waitingForFullUnlock' &&
        !records.some((record) => record.activation && record.draft.protectionMode === 'lockdown')
      ) {
        browserPolicies = { ...browserPolicies, phase: 'readyForRelease' };
      }
      return changed;
    };

    const phaseOf = (record: Record_, at: number) => {
      const activation = record.activation;
      if (activation === undefined) return { inactive: {} };
      const elapsed = elapsedOf(activation, at);
      const left = (value: number) => Math.max(0, (value - elapsed) / scale);
      const natural =
        record.draft.elapsedDuration === undefined
          ? {}
          : { naturalEndRemaining: left(record.draft.elapsedDuration) };
      const pending = activation.pending;
      if (activation.breakEndsAt !== undefined) {
        return {
          breakActive: {
            remaining: left(activation.breakEndsAt),
            ...(pending?.kind === 'fullUnlock'
              ? { fullUnlockRemaining: left(pending.readyAt) }
              : {}),
            ...natural,
          },
        };
      }
      if (pending?.kind === 'breakAccess') {
        return { waitingForBreak: { remaining: left(pending.readyAt), ...natural } };
      }
      if (pending?.kind === 'fullUnlock') {
        return { waitingForFullUnlock: { remaining: left(pending.readyAt), ...natural } };
      }
      return { active: natural };
    };

    const snapshot = (at: number) => {
      const active = records.filter((record) => record.activation !== undefined);
      const blockedDomains = [
        ...new Set(
          active.flatMap((record) =>
            record.activation?.breakEndsAt === undefined
              ? record.draft.rules.blockedDomains.filter(
                  (domain) => !(record.draft.rules.allowedDomains ?? []).includes(domain),
                )
              : [],
          ),
        ),
      ].sort();
      return {
        snapshot: {
          generatedAt: at / 1000 - 978_307_200,
          blocks: records.map((record) => ({
            id: record.id,
            revision: record.revision,
            draft: record.draft,
            phase: phaseOf(record, at),
          })),
          effectiveRestrictions: {
            blockedDomains,
            blockedURLPatterns: [],
            contributingBlockIDs: active.map((record) => record.id).sort(),
          },
          protection: {
            serviceVersion: '19',
            releaseVersion: '0.3.0',
            releaseBuild: '300',
            isEnforcing: true,
            lastAppliedAt: at / 1000 - 978_307_200,
            issues: [],
          },
        },
      };
    };

    const browserProtection = () => ({
      browserProtection: {
        phase: browserPolicies.phase,
        fullUnlockDelay: 0,
        enforcesSafeSearch: browserPolicies.safeSearch,
        browsers: [
          { id: 'msedge', name: 'Microsoft Edge', applied: browserPolicies.phase !== 'inactive' },
          { id: 'chrome', name: 'Google Chrome', applied: browserPolicies.phase !== 'inactive' },
        ],
        issues: [],
      },
    });

    const sync = (at: number) => ({
      sync: {
        device: mac
          ? { id: 'mock-this', name: 'My Mac', platform: 'mac' }
          : { id: 'mock-this', name: 'DESKTOP-4K2', platform: 'windows' },
        peers: paired
          ? [
              {
                ...otherDevice,
                state: 'synced',
                lastSyncedAt: at / 1000,
                waitingBlockIDs: records
                  .filter((record) => record.activation?.pending?.kind === 'fullUnlock')
                  .map((record) => record.id),
              },
            ]
          : [],
        nearby: paired ? [] : [otherDevice],
        ...(pairing === undefined
          ? {}
          : { pairing: { device: otherDevice, stage: pairing, code: '482913' } }),
      },
    });

    const find = (id: unknown) => records.find((record) => record.id === id);

    const call = (op: string, payload: unknown, at: number): unknown => {
      if (reconcile(at)) emit({ type: 'rules-changed' });
      const request = (payload ?? {}) as {
        id?: string;
        expectedRevision?: number;
        draft?: unknown;
        replaceForeign?: boolean;
        safeSearch?: boolean;
      };
      const record = find(request.id);
      const checkRevision = () =>
        record === undefined
          ? fail('block_not_found', 'This plan no longer exists.')
          : record.revision !== request.expectedRevision
            ? fail('revision_conflict', 'The plan changed. Look at it again, then try again.')
            : undefined;
      const changed = () => {
        emit({ type: 'rules-changed' });
        return snapshot(at);
      };
      switch (op) {
        case 'list':
          return snapshot(at);
        case 'create': {
          const draft = asDraft(request.draft);
          const problem = validateDraft(draftModel(draft));
          if (problem !== undefined) return fail('invalid_state', problem);
          if (records.length >= 128) {
            return fail('block_limit', 'You can save up to 128 plans.');
          }
          records.push({
            id: `00000000-0000-4000-8000-${String(nextId++).padStart(12, '0')}`,
            revision: 1,
            draft,
          });
          return snapshot(at);
        }
        case 'update': {
          const conflict = checkRevision();
          if (conflict) return conflict;
          const draft = asDraft(request.draft);
          const problem = validateDraft(draftModel(draft));
          if (problem !== undefined) return fail('invalid_state', problem);
          if (record!.activation && !onlyGrows(draft, record!.draft)) {
            return fail(
              'active_block_immutable',
              'You can only add rules to an active plan. You cannot delete it.',
            );
          }
          record!.draft = draft;
          record!.revision += 1;
          return record!.activation ? changed() : snapshot(at);
        }
        case 'delete': {
          const conflict = checkRevision();
          if (conflict) return conflict;
          if (record!.activation) {
            return fail(
              'active_block_immutable',
              'You can only add rules to an active plan. You cannot delete it.',
            );
          }
          records.splice(records.indexOf(record!), 1);
          return snapshot(at);
        }
        case 'activate': {
          const conflict = checkRevision();
          if (conflict) return conflict;
          if (record!.activation) {
            return fail(
              'active_block_immutable',
              'You can only add rules to an active plan. You cannot delete it.',
            );
          }
          if (
            record!.draft.protectionMode === 'lockdown' &&
            (mac ? screenTime : browserPolicies).phase !== 'active'
          ) {
            return fail(
              'service_error',
              'Turn on stronger website rules before starting a Hard Pause plan.',
            );
          }
          record!.activation = { startedAt: at };
          record!.revision += 1;
          return changed();
        }
        case 'requestBreak':
        case 'requestEnd': {
          if (record === undefined) return fail('block_not_found', 'This plan no longer exists.');
          const activation = record.activation;
          if (activation === undefined) return fail('block_inactive', 'This plan is not active.');
          if (op === 'requestBreak' && record.draft.protectionMode === 'lockdown') {
            return fail('invalid_state', 'Hard Pause plans do not allow breaks.');
          }
          if (activation.pending !== undefined) {
            return fail('request_pending', 'This plan already has a request that is waiting.');
          }
          const elapsed = elapsedOf(activation, at);
          if (op === 'requestBreak' && activation.breakEndsAt !== undefined) {
            return fail('break_active', 'A break is already active.');
          }
          activation.pending =
            op === 'requestBreak'
              ? { kind: 'breakAccess', readyAt: elapsed + record.draft.breakDelay }
              : { kind: 'fullUnlock', readyAt: elapsed + record.draft.fullUnlockDelay };
          record.revision += 1;
          return changed();
        }
        case 'cancelBreak': {
          if (record?.activation?.pending?.kind !== 'breakAccess') {
            return fail('break_request_not_pending', 'No break request is waiting.');
          }
          record.activation.pending = undefined;
          record.revision += 1;
          return changed();
        }
        case 'browserProtectionStatus':
          return browserProtection();
        case 'beginBrowserProtectionSetup':
          if (browserPolicies.phase !== 'inactive') return browserProtection();
          if (!request.replaceForeign) {
            return {
              error: {
                code: 'foreign_policies',
                message: 'Another program set browser policies that Hard Pause needs to change.',
                foreignPolicies: [
                  { browser: 'Google Chrome', policy: 'IncognitoModeAvailability', value: '0' },
                ],
              },
            };
          }
          browserPolicies = { phase: 'active', safeSearch: request.safeSearch ?? false };
          return browserProtection();
        case 'requestBrowserProtectionEnd':
          browserPolicies = {
            ...browserPolicies,
            phase: records.some(
              (item) => item.activation && item.draft.protectionMode === 'lockdown',
            )
              ? 'waitingForFullUnlock'
              : 'readyForRelease',
          };
          return browserProtection();
        case 'releaseBrowserProtection':
          if (browserPolicies.phase !== 'readyForRelease') {
            return fail('invalid_state', 'Browser protection policies are still needed by a plan.');
          }
          browserPolicies = { phase: 'inactive', safeSearch: false };
          return browserProtection();
        case 'syncStatus':
          if (pairing === 'confirmed') {
            pairing = undefined;
            paired = true;
          }
          return sync(at);
        case 'beginPairing':
          pairing = 'compare';
          return sync(at);
        case 'confirmPairing':
          pairing = 'confirmed';
          return sync(at);
        case 'cancelPairing':
          pairing = undefined;
          return sync(at);
        case 'removeDevice':
          paired = false;
          return sync(at);
        default:
          return fail('service_error', `Unknown operation ${op}.`);
      }
    };

    const backend: Backend = {
      serviceCall: (op, payload) =>
        serviceInstalled
          ? Effect.map(Clock.currentTimeMillis, (at) => call(op, payload, at))
          : Effect.fail(
              new BackendError({
                code: 'service_not_installed',
                message: 'Install and start the Hard Pause service before changing plans.',
              }),
            ),
      agentStatus: Effect.sync(() => ({
        running: true,
        ...(mac ? { access: true } : {}),
        browsers: [
          {
            id: 'msedge',
            name: 'Microsoft Edge',
            running: true,
            readable: true,
            status: 'Checking pages',
          },
          {
            id: 'chrome',
            name: 'Google Chrome',
            running: false,
            readable: true,
            status: 'Checked when it opens',
          },
        ],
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
        ...screenTime,
        fullUnlockDelay: 0,
        inUse: records.some(
          (record) => record.activation && record.draft.protectionMode === 'lockdown',
        ),
        backup: screenTime.phase === 'active' ? { state: 'saved' } : undefined,
      })),
      screenTimeRun: (operation) =>
        Effect.andThen(
          wait,
          Effect.sync(() => {
            switch (operation.op) {
              case 'setUp':
                if (operation.currentCode === undefined) return { needsCurrentCode: true };
                screenTime = { phase: 'active', filtersWebsites: operation.filterWebsites };
                return {
                  needsCurrentCode: false,
                  message: 'The Screen Time code is set. Hard Pause keeps it.',
                };
              case 'remove':
                screenTime = { phase: 'inactive', filtersWebsites: false };
                return { needsCurrentCode: false, message: 'The Screen Time code was removed.' };
              case 'lastCode':
                return { needsCurrentCode: false, lastCode: '4821' };
              default:
                return {
                  needsCurrentCode: false,
                  message: 'The websites in Screen Time match your plans.',
                };
            }
          }),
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
