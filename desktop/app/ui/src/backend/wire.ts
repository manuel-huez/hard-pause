import { Effect, Schema } from 'effect';
import {
  AdultDatabase,
  AgentStatus,
  AppInfo,
  BrowserProtection,
  type Draft,
  ForeignPolicy,
  type Phase,
  type Snapshot,
  ScreenTime,
  ScreenTimeOutcome,
  SyncStatus,
  UpdateProgress,
} from '../domain/model.ts';
import { BackendError } from './Backend.ts';

// The service speaks the Mac IPC JSON (specs/service.md): camelCase keys,
// dates as seconds since 2001-01-01, enum cases as single-key objects, and
// nil optionals omitted.

const APPLE_EPOCH_MS = 978_307_200_000;

const WireRules = Schema.Struct({
  blockedDomains: Schema.Array(Schema.String),
  allowedDomains: Schema.optional(Schema.Array(Schema.String)),
  blockedAdultDomains: Schema.Array(Schema.String),
  adultRulesVersion: Schema.optional(Schema.Number),
  blockedURLPatterns: Schema.Array(Schema.String),
  blocksAdultWebsites: Schema.optional(Schema.Boolean),
});

const WireDraft = Schema.Struct({
  name: Schema.String,
  rules: WireRules,
  protectionMode: Schema.Literals(['softLock', 'lockdown']),
  breakDelay: Schema.Number,
  fullUnlockDelay: Schema.Number,
  breakDuration: Schema.Number,
  elapsedDuration: Schema.optional(Schema.Number),
});

const Remaining = {
  remaining: Schema.optional(Schema.Number),
  fullUnlockRemaining: Schema.optional(Schema.Number),
  naturalEndRemaining: Schema.optional(Schema.Number),
};

const WirePhase = Schema.Struct({
  inactive: Schema.optional(Schema.Struct({})),
  active: Schema.optional(Schema.Struct(Remaining)),
  waitingForBreak: Schema.optional(Schema.Struct(Remaining)),
  waitingForFullUnlock: Schema.optional(Schema.Struct(Remaining)),
  breakActive: Schema.optional(Schema.Struct(Remaining)),
});

const WireSnapshot = Schema.Struct({
  blocks: Schema.Array(
    Schema.Struct({
      id: Schema.String,
      revision: Schema.Number,
      draft: WireDraft,
      phase: WirePhase,
    }),
  ),
  effectiveRestrictions: Schema.Struct({ blockedDomains: Schema.Array(Schema.String) }),
  protection: Schema.Struct({
    serviceVersion: Schema.String,
    releaseVersion: Schema.optional(Schema.String),
    releaseBuild: Schema.optional(Schema.String),
    isEnforcing: Schema.Boolean,
    lastAppliedAt: Schema.optional(Schema.Number),
    issues: Schema.Array(Schema.Struct({ code: Schema.String, message: Schema.String })),
  }),
});

const WireReply = Schema.Struct({
  snapshot: Schema.optional(Schema.Unknown),
  browserProtection: Schema.optional(Schema.Unknown),
  sync: Schema.optional(Schema.Unknown),
  error: Schema.optional(
    Schema.Struct({
      code: Schema.String,
      message: Schema.optional(Schema.String),
      foreignPolicies: Schema.optional(Schema.Array(ForeignPolicy)),
    }),
  ),
});

const invalid = (what: string) =>
  new BackendError({ code: 'invalid_reply', message: `The ${what} reply could not be read.` });

const decode =
  <S extends Schema.Constraint & { readonly DecodingServices: never }>(schema: S, what: string) =>
  (input: unknown): Effect.Effect<S['Type'], BackendError> =>
    Schema.decodeUnknownEffect(schema)(input).pipe(Effect.mapError(() => invalid(what)));

const phaseOf = (wire: typeof WirePhase.Type): Phase | undefined => {
  const count = Object.keys(wire).length;
  if (count !== 1) return undefined;
  if (wire.inactive) return { kind: 'inactive' };
  if (wire.active) return { kind: 'active', naturalEndRemaining: wire.active.naturalEndRemaining };
  const timed = wire.waitingForBreak ?? wire.waitingForFullUnlock ?? wire.breakActive;
  if (timed?.remaining === undefined) return undefined;
  if (wire.waitingForBreak) {
    return {
      kind: 'waitingForBreak',
      remaining: timed.remaining,
      naturalEndRemaining: timed.naturalEndRemaining,
    };
  }
  if (wire.waitingForFullUnlock) {
    return {
      kind: 'waitingForFullUnlock',
      remaining: timed.remaining,
      naturalEndRemaining: timed.naturalEndRemaining,
    };
  }
  return {
    kind: 'breakActive',
    remaining: timed.remaining,
    fullUnlockRemaining: timed.fullUnlockRemaining,
    naturalEndRemaining: timed.naturalEndRemaining,
  };
};

const snapshotOf = (wire: typeof WireSnapshot.Type): Effect.Effect<Snapshot, BackendError> => {
  const blocks = wire.blocks.map((block) => {
    const phase = phaseOf(block.phase);
    const { rules } = block.draft;
    return phase === undefined
      ? undefined
      : {
          id: block.id,
          revision: block.revision,
          phase,
          draft: {
            ...block.draft,
            rules: {
              blockedDomains: rules.blockedDomains,
              allowedDomains: rules.allowedDomains ?? [],
              blockedAdultDomains: rules.blockedAdultDomains,
              adultRulesVersion: rules.adultRulesVersion,
              blockedURLPatterns: rules.blockedURLPatterns,
              blocksAdultWebsites: rules.blocksAdultWebsites ?? false,
            },
          },
        };
  });
  if (blocks.some((block) => block === undefined)) return Effect.fail(invalid('plan'));
  const { lastAppliedAt, ...protection } = wire.protection;
  return Effect.succeed({
    blocks: blocks.filter((block) => block !== undefined),
    blockedDomainCount: wire.effectiveRestrictions.blockedDomains.length,
    protection: {
      ...protection,
      lastAppliedAt:
        lastAppliedAt === undefined ? undefined : APPLE_EPOCH_MS + lastAppliedAt * 1000,
    },
  });
};

const reply = (input: unknown) =>
  decode(
    WireReply,
    'service',
  )(input).pipe(
    Effect.flatMap((value) =>
      value.error === undefined
        ? Effect.succeed(value)
        : Effect.fail(
            new BackendError({
              code: value.error.code,
              message: value.error.message ?? 'The protection service reported a problem.',
              foreignPolicies: value.error.foreignPolicies,
            }),
          ),
    ),
  );

/** A protected-block reply: `{snapshot}` or `{error}`. */
export const decodeSnapshotReply = (input: unknown): Effect.Effect<Snapshot, BackendError> =>
  reply(input).pipe(
    Effect.flatMap((value) => decode(WireSnapshot, 'service')(value.snapshot)),
    Effect.flatMap(snapshotOf),
  );

/** A browser protection reply: `{browserProtection}` or `{error}`. */
export const decodeBrowserProtectionReply = (input: unknown) =>
  reply(input).pipe(
    Effect.flatMap((value) =>
      decode(BrowserProtection, 'browser protection')(value.browserProtection),
    ),
  );

/** A device sync reply: `{sync}` or `{error}`. */
export const decodeSyncReply = (input: unknown) =>
  reply(input).pipe(Effect.flatMap((value) => decode(SyncStatus, 'device sync')(value.sync)));

export const decodeAgentStatus = decode(AgentStatus, 'browser checks');
export const decodeScreenTime = decode(ScreenTime, 'Screen Time');
export const decodeScreenTimeOutcome = decode(ScreenTimeOutcome, 'Screen Time');
export const decodeAppInfo = decode(AppInfo, 'app');
export const decodeAdultDatabase = decode(AdultDatabase, 'adult website list');
export const decodeUpdateProgress = decode(UpdateProgress, 'update');
export const decodeUpdateCheck = decode(
  Schema.Struct({ available: Schema.Boolean, version: Schema.optional(Schema.String) }),
  'update',
);

/** The draft as the service decodes it: nil optionals and empty allowed lists are omitted. */
export const encodeDraft = (draft: Draft): unknown => {
  const { rules } = draft;
  return {
    name: draft.name,
    rules: {
      blockedDomains: rules.blockedDomains,
      ...(rules.allowedDomains.length > 0 ? { allowedDomains: rules.allowedDomains } : {}),
      blockedAdultDomains: rules.blockedAdultDomains,
      ...(rules.adultRulesVersion === undefined
        ? {}
        : { adultRulesVersion: rules.adultRulesVersion }),
      blockedURLPatterns: rules.blockedURLPatterns,
      ...(rules.blocksAdultWebsites ? { blocksAdultWebsites: true } : {}),
    },
    protectionMode: draft.protectionMode,
    breakDelay: draft.breakDelay,
    fullUnlockDelay: draft.fullUnlockDelay,
    breakDuration: draft.breakDuration,
    ...(draft.elapsedDuration === undefined ? {} : { elapsedDuration: draft.elapsedDuration }),
  };
};
