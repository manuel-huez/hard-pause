import { Context, Data, type Effect, type Stream } from 'effect';
import type { ForeignPolicy, ScreenTimeOperation } from '../domain/model.ts';

/** A failed call. `code` is the service or host error code, such as `revision_conflict`. */
export class BackendError extends Data.TaggedError('BackendError')<{
  readonly code: string;
  readonly message: string;
  /** With `foreign_policies`: browser policies another program set, which setup would replace. */
  readonly foreignPolicies?: ReadonlyArray<ForeignPolicy> | undefined;
}> {}

/**
 * Pushed by the host: the service changed rules, browser checks changed, update progress,
 * or a deep link or tray item.
 */
export type BackendEvent =
  | { readonly type: 'rules-changed' }
  | { readonly type: 'agent-status'; readonly status: unknown }
  | { readonly type: 'screen-time'; readonly status: unknown }
  | { readonly type: 'update-progress'; readonly progress: unknown }
  | { readonly type: 'navigate'; readonly pane: string; readonly action?: string | undefined };

/**
 * Everything the GUI asks of the host. Replies are the raw JSON the host
 * returns; `wire.ts` decodes them. See README.md for the command contract.
 */
export interface Backend {
  /** One request to the protected service. The reply is the service's JSON reply object. */
  readonly serviceCall: (op: string, payload?: unknown) => Effect.Effect<unknown, BackendError>;
  readonly agentStatus: Effect.Effect<unknown, BackendError>;
  /** Installs or updates the service. One administrator approval. */
  readonly installService: Effect.Effect<void, BackendError>;
  readonly autostartGet: Effect.Effect<boolean, BackendError>;
  readonly autostartSet: (enabled: boolean) => Effect.Effect<boolean, BackendError>;
  /** The calls below are only for Mac. */
  readonly openAccessSettings: Effect.Effect<void, BackendError>;
  readonly screenTimeStatus: Effect.Effect<unknown, BackendError>;
  /** Works in System Settings for up to some minutes. */
  readonly screenTimeRun: (operation: ScreenTimeOperation) => Effect.Effect<unknown, BackendError>;
  readonly screenTimeShowReport: Effect.Effect<void, BackendError>;
  readonly appInfo: Effect.Effect<unknown, BackendError>;
  readonly updateCheck: Effect.Effect<unknown, BackendError>;
  /** Runs the service-first update. Progress arrives as `update-progress` events. */
  readonly updateInstall: Effect.Effect<void, BackendError>;
  readonly adultDbStatus: Effect.Effect<unknown, BackendError>;
  readonly adultDbRefresh: Effect.Effect<unknown, BackendError>;
  readonly setupCompleted: Effect.Effect<boolean>;
  readonly markSetupCompleted: Effect.Effect<void>;
  readonly events: Stream.Stream<BackendEvent>;
}

export class HardPauseBackend extends Context.Service<HardPauseBackend, Backend>()(
  'hardpause/Backend',
) {}
