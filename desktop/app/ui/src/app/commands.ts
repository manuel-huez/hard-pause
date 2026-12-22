import { Clock, Effect, Option } from 'effect';
import { Command } from 'effect/ui';
import { type BackendError, HardPauseBackend } from '../backend/Backend.ts';
import {
  decodeAdultDatabase,
  decodeAgentStatus,
  decodeAppInfo,
  decodeBrowserProtectionReply,
  decodeScreenTime,
  decodeScreenTimeOutcome,
  decodeSnapshotReply,
  decodeSyncReply,
  decodeUpdateCheck,
  encodeDraft,
} from '../backend/wire.ts';
import { type Draft, ScreenTimeOperation, type Snapshot } from '../domain/model.ts';
import { Message, Request, type ServiceState } from './model.ts';

const serviceState = (error: BackendError): ServiceState =>
  error.code === 'service_not_installed' ? 'notInstalled' : 'unavailable';

const messageOf = (error: BackendError): string => {
  switch (error.code) {
    case 'service_not_installed':
      return 'Install and start the Hard Pause service before changing plans.';
    case 'service_unavailable':
      return 'The protection service is unavailable. Retry the connection before changing plans.';
    default:
      return error.message;
  }
};

const sorted = (values: ReadonlyArray<string>) => [...values].sort().join('\n');

/** Whether the service's copy of a new plan holds the draft that was sent. */
const sameDraft = (a: Draft, b: Draft) =>
  a.name === b.name &&
  a.protectionMode === b.protectionMode &&
  a.breakDelay === b.breakDelay &&
  a.fullUnlockDelay === b.fullUnlockDelay &&
  a.breakDuration === b.breakDuration &&
  a.elapsedDuration === b.elapsedDuration &&
  a.rules.blocksAdultWebsites === b.rules.blocksAdultWebsites &&
  sorted(a.rules.blockedDomains) === sorted(b.rules.blockedDomains) &&
  sorted(a.rules.allowedDomains) === sorted(b.rules.allowedDomains) &&
  sorted(a.rules.blockedURLPatterns) === sorted(b.rules.blockedURLPatterns);

/**
 * Runs host requests one at a time, in order, so a refresh never lands between
 * a mutation and its reply (specs/app-worker-cli.md 1.8 "Mutation rules").
 */
export class Call extends Command.Service<Call>()('hardpause/Call', {
  args: { request: Request },
  success: Message,
  mode: 'queue',
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const backend = yield* HardPauseBackend;
      const service = (op: string, payload?: unknown) =>
        backend.serviceCall(op, payload).pipe(Effect.flatMap(decodeSnapshotReply));
      const failed = (message: string) =>
        Effect.map(Clock.currentTimeMillis, (at) =>
          Message.Mutated({ at, closeEditor: false, message }),
        );
      const mutated = (snapshot: Snapshot, closeEditor: boolean, message?: string) =>
        Effect.map(Clock.currentTimeMillis, (at) =>
          Message.Mutated({ at, snapshot, closeEditor, message }),
        );
      const optional = <A>(effect: Effect.Effect<A, BackendError>) =>
        Effect.map(Effect.option(effect), Option.getOrUndefined);

      const appInfo = Effect.flatMap(backend.appInfo, decodeAppInfo);
      const onlyOn = <A>(platform: 'mac' | 'windows', effect: Effect.Effect<A, BackendError>) =>
        Effect.flatMap(optional(appInfo), (info) =>
          info?.platform === platform ? optional(effect) : Effect.succeed(undefined),
        );

      const refresh = (looking: boolean) =>
        Effect.gen(function* () {
          const [
            list,
            agent,
            autostart,
            info,
            browserProtection,
            screenTime,
            adultDb,
            sync,
            setupCompleted,
          ] = yield* Effect.all(
            [
              Effect.result(service('list')),
              optional(Effect.flatMap(backend.agentStatus, decodeAgentStatus)),
              optional(backend.autostartGet),
              optional(appInfo),
              onlyOn(
                'windows',
                backend
                  .serviceCall('browserProtectionStatus')
                  .pipe(Effect.flatMap(decodeBrowserProtectionReply)),
              ),
              onlyOn('mac', Effect.flatMap(backend.screenTimeStatus, decodeScreenTime)),
              optional(Effect.flatMap(backend.adultDbStatus, decodeAdultDatabase)),
              optional(
                backend
                  .serviceCall('syncStatus', { looking })
                  .pipe(Effect.flatMap(decodeSyncReply)),
              ),
              backend.setupCompleted,
            ],
            { concurrency: 'unbounded' },
          );
          const at = yield* Clock.currentTimeMillis;
          const state = list._tag === 'Success' ? 'ready' : serviceState(list.failure);
          return Message.Refreshed({
            at,
            service: state,
            serviceMessage: list._tag === 'Success' ? undefined : list.failure.message,
            snapshot: list._tag === 'Success' ? list.success : undefined,
            agent,
            autostart,
            appInfo: info,
            browserProtection,
            screenTime,
            adultDb,
            sync,
            setupCompleted,
          });
        });

      /** Creates the plan, finds it in the reply, and starts it with its revision. */
      const createAndStart = (draft: Draft) =>
        Effect.gen(function* () {
          if (draft.rules.blocksAdultWebsites) {
            const adult = yield* Effect.flatMap(backend.adultDbStatus, decodeAdultDatabase);
            if (!adult.ready) {
              return yield* failed(
                'The adult website list must finish downloading before adult-site blocking can be enabled. Check the download in Settings.',
              );
            }
          }
          const before = yield* service('list');
          const known = new Set(before.blocks.map((block) => block.id));
          const created = yield* service('create', { draft: encodeDraft(draft) });
          const matches = created.blocks.filter(
            (block) =>
              !known.has(block.id) &&
              block.phase.kind === 'inactive' &&
              sameDraft(block.draft, draft),
          );
          if (matches.length !== 1) {
            return yield* mutated(
              created,
              true,
              'Your plan was saved, but it could not be identified safely to start it. Check Plans before trying again.',
            );
          }
          const [plan] = matches;
          return yield* service('activate', {
            id: plan!.id,
            expectedRevision: plan!.revision,
          }).pipe(
            Effect.matchEffect({
              onSuccess: (snapshot) => mutated(snapshot, true),
              onFailure: (error) =>
                mutated(
                  created,
                  true,
                  `Your plan was saved, but its start could not be confirmed. Check Plans before trying again. ${messageOf(error)}`,
                ),
            }),
          );
        }).pipe(Effect.catch((error: BackendError) => failed(messageOf(error))));

      const browserProtection = (
        request: Extract<Request, { readonly _tag: 'BrowserProtection' }>,
      ) => {
        const [op, payload] =
          request.op === 'begin'
            ? [
                'beginBrowserProtectionSetup',
                { replaceForeign: request.replaceForeign, safeSearch: request.safeSearch },
              ]
            : request.op === 'requestEnd'
              ? ['requestBrowserProtectionEnd', {}]
              : ['releaseBrowserProtection', {}];
        return backend.serviceCall(op, payload).pipe(
          Effect.flatMap(decodeBrowserProtectionReply),
          Effect.map((value) => Message.BrowserProtectionChanged({ value })),
          Effect.catch((error: BackendError) =>
            Effect.succeed(
              error.code === 'foreign_policies' && error.foreignPolicies !== undefined
                ? Message.BrowserProtectionConflict({ foreign: error.foreignPolicies })
                : Message.HostDone({ message: error.message }),
            ),
          ),
        );
      };

      return ({ request }: { readonly request: Request }): Effect.Effect<Message> => {
        switch (request._tag) {
          case 'Refresh':
            return refresh(request.looking);
          case 'Create':
            return service('create', { draft: encodeDraft(request.draft) }).pipe(
              Effect.flatMap((snapshot) => mutated(snapshot, true)),
              Effect.catch((error: BackendError) => failed(messageOf(error))),
            );
          case 'CreateAndStart':
            return createAndStart(request.draft);
          case 'Mutate':
            return service(request.op, {
              id: request.id,
              ...(request.expectedRevision === undefined
                ? {}
                : { expectedRevision: request.expectedRevision }),
              ...(request.draft === undefined ? {} : { draft: encodeDraft(request.draft) }),
            }).pipe(
              Effect.flatMap((snapshot) => mutated(snapshot, request.draft !== undefined)),
              Effect.catch((error: BackendError) => failed(messageOf(error))),
            );
          case 'InstallService':
            return backend.installService.pipe(
              Effect.as(Message.HostDone({})),
              Effect.catch((error: BackendError) =>
                // A cancelled approval is not an error.
                Effect.succeed(
                  Message.HostDone({
                    message: error.code === 'cancelled' ? undefined : error.message,
                  }),
                ),
              ),
            );
          case 'SetAutostart':
            return backend.autostartSet(request.enabled).pipe(
              Effect.map((enabled) => Message.AutostartChanged({ enabled })),
              Effect.catch((error: BackendError) =>
                Effect.succeed(Message.HostDone({ message: error.message })),
              ),
            );
          case 'BrowserProtection':
            return browserProtection(request);
          case 'Sync':
            return backend
              .serviceCall(request.op, request.id === undefined ? {} : { id: request.id })
              .pipe(
                Effect.flatMap(decodeSyncReply),
                Effect.map((value) => Message.SyncChanged({ value })),
                Effect.catch((error: BackendError) =>
                  Effect.succeed(Message.HostDone({ message: messageOf(error) })),
                ),
              );
          case 'OpenAccessSettings':
          case 'ShowScreenTimeReport':
            return (
              request._tag === 'OpenAccessSettings'
                ? backend.openAccessSettings
                : backend.screenTimeShowReport
            ).pipe(
              Effect.as(Message.HostDone({})),
              Effect.catch((error: BackendError) =>
                Effect.succeed(Message.HostDone({ message: error.message })),
              ),
            );
          case 'RefreshAdultList':
            return backend.adultDbRefresh.pipe(
              Effect.flatMap(decodeAdultDatabase),
              Effect.map((value) => Message.AdultListChanged({ value })),
              Effect.catch((error: BackendError) =>
                Effect.succeed(Message.HostDone({ message: error.message })),
              ),
            );
          case 'MarkSetupCompleted':
            return backend.markSetupCompleted.pipe(Effect.as(Message.HostDone({})));
          case 'CheckForUpdate':
            return backend.updateCheck.pipe(
              Effect.flatMap(decodeUpdateCheck),
              Effect.map(({ available }) => Message.UpdateChecked({ available })),
              Effect.catch((error: BackendError) =>
                Effect.succeed(Message.HostDone({ message: error.message })),
              ),
            );
        }
      };
    }),
  );
}

/** Runs the service-first update. Progress arrives as host events, not as this result. */
export class RunUpdate extends Command.Service<RunUpdate>()('hardpause/RunUpdate', {
  success: Message,
  mode: 'switch',
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const backend = yield* HardPauseBackend;
      return () =>
        backend.updateInstall.pipe(
          Effect.as(Message.HostDone({})),
          Effect.catch((error: BackendError) =>
            Effect.succeed(
              Message.UpdateProgressed({
                progress: { step: 'prepare', state: 'failed', message: error.message },
              }),
            ),
          ),
        );
    }),
  );
}

/** Runs one Screen Time operation beside `Call`, so that refreshes go on meanwhile. */
export class RunScreenTime extends Command.Service<RunScreenTime>()('hardpause/RunScreenTime', {
  args: { operation: ScreenTimeOperation },
  success: Message,
  mode: 'queue',
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const backend = yield* HardPauseBackend;
      return ({ operation }: { readonly operation: ScreenTimeOperation }) =>
        backend.screenTimeRun(operation).pipe(
          Effect.flatMap(decodeScreenTimeOutcome),
          Effect.map((outcome) =>
            Message.ScreenTimeFinished({
              filter: operation.op === 'setUp' && operation.filterWebsites,
              outcome,
            }),
          ),
          Effect.catch((error: BackendError) =>
            Effect.succeed(
              Message.ScreenTimeFailed({
                message: error.message,
                hasReport: error.code === 'screen_time_report',
              }),
            ),
          ),
        );
    }),
  );
}
