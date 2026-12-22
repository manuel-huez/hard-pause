import { Schema } from 'effect';

// The app's view of the service snapshot and local status. `backend/wire.ts`
// decodes the service's JSON into these shapes.

export const ProtectionMode = Schema.Literals(['softLock', 'lockdown']);
export type ProtectionMode = typeof ProtectionMode.Type;

export const Rules = Schema.Struct({
  blockedDomains: Schema.Array(Schema.String),
  allowedDomains: Schema.Array(Schema.String),
  blockedAdultDomains: Schema.Array(Schema.String),
  adultRulesVersion: Schema.optional(Schema.Number),
  blockedURLPatterns: Schema.Array(Schema.String),
  blocksAdultWebsites: Schema.Boolean,
});
export type Rules = typeof Rules.Type;

export const Draft = Schema.Struct({
  name: Schema.String,
  rules: Rules,
  protectionMode: ProtectionMode,
  breakDelay: Schema.Number,
  fullUnlockDelay: Schema.Number,
  breakDuration: Schema.Number,
  elapsedDuration: Schema.optional(Schema.Number),
});
export type Draft = typeof Draft.Type;

/** Remaining times are seconds at the moment the snapshot was received. */
export const Phase = Schema.Union([
  Schema.Struct({ kind: Schema.Literal('inactive') }),
  Schema.Struct({
    kind: Schema.Literal('active'),
    naturalEndRemaining: Schema.optional(Schema.Number),
  }),
  Schema.Struct({
    kind: Schema.Literal('waitingForBreak'),
    remaining: Schema.Number,
    naturalEndRemaining: Schema.optional(Schema.Number),
  }),
  Schema.Struct({
    kind: Schema.Literal('waitingForFullUnlock'),
    remaining: Schema.Number,
    naturalEndRemaining: Schema.optional(Schema.Number),
  }),
  Schema.Struct({
    kind: Schema.Literal('breakActive'),
    remaining: Schema.Number,
    fullUnlockRemaining: Schema.optional(Schema.Number),
    naturalEndRemaining: Schema.optional(Schema.Number),
  }),
]);
export type Phase = typeof Phase.Type;

export const Block = Schema.Struct({
  id: Schema.String,
  revision: Schema.Number,
  draft: Draft,
  phase: Phase,
});
export type Block = typeof Block.Type;

export const Issue = Schema.Struct({ code: Schema.String, message: Schema.String });

export const Protection = Schema.Struct({
  serviceVersion: Schema.String,
  releaseVersion: Schema.optional(Schema.String),
  releaseBuild: Schema.optional(Schema.String),
  isEnforcing: Schema.Boolean,
  /** Unix milliseconds. */
  lastAppliedAt: Schema.optional(Schema.Number),
  issues: Schema.Array(Issue),
});
export type Protection = typeof Protection.Type;

export const Snapshot = Schema.Struct({
  blocks: Schema.Array(Block),
  blockedDomainCount: Schema.Number,
  protection: Protection,
});
export type Snapshot = typeof Snapshot.Type;

export const AgentBrowser = Schema.Struct({
  id: Schema.String,
  name: Schema.String,
  running: Schema.Boolean,
  /** False when a running browser's address could not be read. */
  readable: Schema.Boolean,
  status: Schema.String,
});

/** The tray agent that checks browser tabs (the Windows "browser worker"). */
export const AgentStatus = Schema.Struct({
  running: Schema.Boolean,
  browsers: Schema.Array(AgentBrowser),
  browserReadWarning: Schema.optional(Schema.String),
  pausePageURL: Schema.optional(Schema.String),
});
export type AgentStatus = typeof AgentStatus.Type;

export const AppInfo = Schema.Struct({
  version: Schema.String,
  build: Schema.Number,
  /** The service contract version bundled with this app, such as "19". */
  serviceVersion: Schema.String,
});
export type AppInfo = typeof AppInfo.Type;

export const AdultDatabase = Schema.Struct({
  ready: Schema.Boolean,
  status: Schema.String,
});
export type AdultDatabase = typeof AdultDatabase.Type;

export const BrowserProtectionPhase = Schema.Literals([
  'inactive',
  'active',
  'waitingForFullUnlock',
  'readyForRelease',
  'releaseInProgress',
]);
export type BrowserProtectionPhase = typeof BrowserProtectionPhase.Type;

export const ForeignPolicy = Schema.Struct({
  browser: Schema.String,
  policy: Schema.String,
  value: Schema.String,
});
export type ForeignPolicy = typeof ForeignPolicy.Type;

/** Windows replacement for Screen Time protection: machine browser policies the service owns. */
export const BrowserProtection = Schema.Struct({
  phase: BrowserProtectionPhase,
  /** 0 means protection ends with its last dependent plan. */
  fullUnlockDelay: Schema.Number,
  remainingDelay: Schema.optional(Schema.Number),
  enforcesSafeSearch: Schema.Boolean,
  browsers: Schema.Array(
    Schema.Struct({ id: Schema.String, name: Schema.String, applied: Schema.Boolean }),
  ),
  issues: Schema.Array(Issue),
});
export type BrowserProtection = typeof BrowserProtection.Type;

export const Device = Schema.Struct({
  id: Schema.String,
  name: Schema.String,
  platform: Schema.Literals(['mac', 'windows']),
});
export type Device = typeof Device.Type;

export const Peer = Schema.Struct({
  ...Device.fields,
  state: Schema.Literals(['synced', 'syncing', 'away']),
  /** Unix seconds. */
  lastSyncedAt: Schema.optional(Schema.Number),
  /** Plans that also wait for their end on that device. */
  waitingBlockIDs: Schema.Array(Schema.String),
});
export type Peer = typeof Peer.Type;

export const Pairing = Schema.Struct({
  device: Device,
  /** `confirmed` here; the other device must still confirm. */
  stage: Schema.Literals(['connecting', 'compare', 'confirmed', 'failed']),
  code: Schema.optional(Schema.String),
  message: Schema.optional(Schema.String),
});
export type Pairing = typeof Pairing.Type;

export const SyncStatus = Schema.Struct({
  device: Device,
  peers: Schema.Array(Peer),
  /** Devices on this network that can be paired. */
  nearby: Schema.Array(Device),
  pairing: Schema.optional(Pairing),
  issue: Schema.optional(Schema.String),
});
export type SyncStatus = typeof SyncStatus.Type;

export const UpdateStep = Schema.Literals(['prepare', 'download', 'install', 'restart']);
export type UpdateStep = typeof UpdateStep.Type;

export const UpdateProgress = Schema.Struct({
  step: UpdateStep,
  state: Schema.Literals(['running', 'downloading', 'failed']),
  percent: Schema.optional(Schema.Number),
  message: Schema.optional(Schema.String),
});
export type UpdateProgress = typeof UpdateProgress.Type;

export const Pane = Schema.Literals(['home', 'plans', 'settings']);
export type Pane = typeof Pane.Type;
