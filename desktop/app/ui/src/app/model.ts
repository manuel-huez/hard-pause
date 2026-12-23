import { Schema } from 'effect';
import { UiSchema } from 'effect/ui';
import { DurationField, Editor, Intention } from '../domain/editor.ts';
import {
  AdultDatabase,
  AgentStatus,
  AppInfo,
  BrowserProtection,
  Draft,
  ForeignPolicy,
  Pane,
  ProtectionMode,
  ScreenTime,
  ScreenTimeOperation,
  ScreenTimeOutcome,
  Snapshot,
  SyncStatus,
  UpdateProgress,
  WebsiteEntries,
} from '../domain/model.ts';

export const ServiceState = Schema.Literals(['checking', 'ready', 'unavailable', 'notInstalled']);
export type ServiceState = typeof ServiceState.Type;

export const Busy = Schema.Literals([
  'mutating',
  'installing',
  'autostart',
  'adultList',
  'browserProtection',
  'screenTime',
  'update',
  'sync',
]);
export type Busy = typeof Busy.Type;

export const Dialog = Schema.Union([
  Schema.Struct({ kind: Schema.Literal('guidance'), id: Schema.String }),
  Schema.Struct({ kind: Schema.Literal('confirmBreak'), id: Schema.String }),
  Schema.Struct({ kind: Schema.Literal('confirmStart'), id: Schema.String }),
  Schema.Struct({ kind: Schema.Literal('confirmDelete'), id: Schema.String }),
  Schema.Struct({ kind: Schema.Literal('confirmDiscard') }),
  Schema.Struct({ kind: Schema.Literal('addDevice') }),
  Schema.Struct({ kind: Schema.Literal('confirmRemoveDevice'), id: Schema.String }),
  Schema.Struct({ kind: Schema.Literal('alert'), title: Schema.String, message: Schema.String }),
  Schema.Struct({
    kind: Schema.Literal('browserProtectionSetup'),
    safeSearch: Schema.Boolean,
    /** Policies another program set; non-empty once the service asked to replace them. */
    foreign: Schema.Array(ForeignPolicy),
  }),
  Schema.Struct({
    kind: Schema.Literal('screenTimeSetup'),
    filter: Schema.Boolean,
    needsCode: Schema.Boolean,
    code: Schema.String,
  }),
  Schema.Struct({ kind: Schema.Literal('screenTimeUpdate') }),
  Schema.Struct({ kind: Schema.Literal('screenTimeOverwrite'), found: WebsiteEntries }),
  Schema.Struct({
    kind: Schema.Literal('screenTimeResult'),
    title: Schema.String,
    message: Schema.String,
    failed: Schema.Boolean,
    hasReport: Schema.Boolean,
    lastCode: Schema.optional(Schema.String),
  }),
]);
export type Dialog = typeof Dialog.Type;

export const Model = Schema.Struct({
  /** Clock time in milliseconds, updated every second. */
  now: Schema.Number,
  /** When the snapshot arrived; countdowns subtract the time since. */
  snapshotAt: Schema.Number,
  service: ServiceState,
  serviceMessage: Schema.optional(Schema.String),
  snapshot: Schema.optional(Snapshot),
  agent: Schema.optional(AgentStatus),
  autostart: Schema.optional(Schema.Boolean),
  appInfo: Schema.optional(AppInfo),
  browserProtection: Schema.optional(BrowserProtection),
  screenTime: Schema.optional(ScreenTime),
  /** The needed step that the app already offered, so that "Not now" is respected. */
  offered: Schema.optional(Schema.String),
  adultDb: Schema.optional(AdultDatabase),
  sync: Schema.optional(SyncStatus),
  setupCompleted: Schema.Boolean,
  refreshing: Schema.Boolean,
  busy: Schema.optional(Busy),
  pane: Pane,
  editor: Schema.optional(Editor),
  dialog: Schema.optional(Dialog),
  update: Schema.optional(UpdateProgress),
});
export type Model = typeof Model.Type;

export const MutationOp = Schema.Literals([
  'update',
  'delete',
  'activate',
  'requestBreak',
  'cancelBreak',
  'requestEnd',
]);
export type MutationOp = typeof MutationOp.Type;

/** Work for the host, run one at a time in order. */
export const Request = UiSchema.TaggedEnum({
  /** `looking` lets other devices find this one while Settings is open. */
  Refresh: { looking: Schema.Boolean },
  Create: { draft: Draft },
  CreateAndStart: { draft: Draft },
  Mutate: {
    op: MutationOp,
    id: Schema.String,
    expectedRevision: Schema.optional(Schema.Number),
    draft: Schema.optional(Draft),
  },
  InstallService: {},
  SetAutostart: { enabled: Schema.Boolean },
  BrowserProtection: {
    op: Schema.Literals(['begin', 'requestEnd', 'release']),
    replaceForeign: Schema.Boolean,
    safeSearch: Schema.Boolean,
  },
  Sync: {
    op: Schema.Literals(['beginPairing', 'confirmPairing', 'cancelPairing', 'removeDevice']),
    id: Schema.optional(Schema.String),
  },
  OpenAccessSettings: {},
  ShowScreenTimeReport: {},
  RefreshAdultList: {},
  MarkSetupCompleted: {},
  CheckForUpdate: {},
});
export type Request = typeof Request.Type;

export const Message = UiSchema.TaggedEnum({
  // Time and host events
  Ticked: { now: Schema.Number },
  PollDue: {},
  RulesChanged: {},
  AgentChanged: { agent: AgentStatus },
  ScreenTimeChanged: { value: ScreenTime },
  Navigated: { pane: Schema.String, action: Schema.optional(Schema.String) },
  UpdateProgressed: { progress: UpdateProgress },
  // Replies
  Refreshed: {
    at: Schema.Number,
    service: ServiceState,
    serviceMessage: Schema.optional(Schema.String),
    snapshot: Schema.optional(Snapshot),
    agent: Schema.optional(AgentStatus),
    autostart: Schema.optional(Schema.Boolean),
    appInfo: Schema.optional(AppInfo),
    browserProtection: Schema.optional(BrowserProtection),
    screenTime: Schema.optional(ScreenTime),
    adultDb: Schema.optional(AdultDatabase),
    sync: Schema.optional(SyncStatus),
    setupCompleted: Schema.Boolean,
  },
  Mutated: {
    at: Schema.Number,
    snapshot: Schema.optional(Snapshot),
    closeEditor: Schema.Boolean,
    message: Schema.optional(Schema.String),
  },
  HostDone: { message: Schema.optional(Schema.String) },
  AutostartChanged: { enabled: Schema.Boolean },
  BrowserProtectionChanged: { value: BrowserProtection },
  BrowserProtectionConflict: { foreign: Schema.Array(ForeignPolicy) },
  ScreenTimeFinished: { operation: ScreenTimeOperation, outcome: ScreenTimeOutcome },
  ScreenTimeFailed: { message: Schema.String, hasReport: Schema.Boolean },
  SyncChanged: { value: SyncStatus },
  AdultListChanged: { value: AdultDatabase },
  DismissedUpdate: {},
  UpdateChecked: { available: Schema.Boolean },
  // Navigation and dialogs
  SelectedPane: { pane: Pane },
  ClosedDialog: {},
  ClickedRetry: {},
  ClickedInstallService: {},
  ClickedEnableAutostart: {},
  ClickedRetryBrowsers: {},
  ClickedOpenAccessSettings: {},
  ClickedGuidance: { id: Schema.String },
  // Plans
  ClickedNewPlan: {},
  ClickedEditPlan: { id: Schema.String },
  ClickedStartPlan: { id: Schema.String },
  ConfirmedStart: { id: Schema.String },
  ClickedDeletePlan: { id: Schema.String },
  ConfirmedDelete: { id: Schema.String },
  ClickedRequestBreak: { id: Schema.String },
  ConfirmedBreak: { id: Schema.String },
  ClickedCancelBreak: { id: Schema.String },
  ClickedRequestEnd: { id: Schema.String },
  // Editor
  EditorCancelled: {},
  ConfirmedDiscard: {},
  EditorSelectedIntention: { intention: Intention },
  EditorChangedName: { value: Schema.String },
  EditorChangedWebsite: { value: Schema.String },
  EditorAddedWebsite: {},
  EditorAddedPreset: { name: Schema.String },
  EditorRemovedDomain: { domain: Schema.String },
  EditorRemovedPattern: { pattern: Schema.String },
  EditorToggledSubdomains: { domain: Schema.String },
  EditorChangedAllowed: { value: Schema.String },
  EditorAddedAllowed: {},
  EditorRemovedAllowed: { domain: Schema.String },
  EditorToggledAdult: {},
  EditorSelectedMode: { mode: ProtectionMode },
  EditorChangedDuration: { field: DurationField, seconds: Schema.Number },
  EditorPaged: { list: Schema.String, first: Schema.Number },
  EditorContinued: {},
  EditorWentBack: {},
  EditorSaved: { startNow: Schema.Boolean },
  EditorSavedAdded: {},
  // Settings
  ClickedRefreshAdultList: {},
  ClickedCheckForUpdates: {},
  ClickedBrowserProtectionSetup: {},
  ToggledSafeSearch: {},
  ConfirmedBrowserProtectionSetup: {},
  ClickedBrowserProtectionEnd: {},
  ClickedBrowserProtectionRelease: {},
  // Screen Time
  ClickedScreenTimeSetup: {},
  ToggledScreenTimeFilter: {},
  ChangedScreenTimeCode: { value: Schema.String },
  ConfirmedScreenTimeSetup: {},
  ClickedScreenTimeUpdate: {},
  ConfirmedScreenTimeUpdate: {},
  ClickedScreenTimeRemove: {},
  ConfirmedScreenTime: { operation: ScreenTimeOperation },
  ClickedLastScreenTimeCode: {},
  ClickedScreenTimeReport: {},
  // Devices
  ClickedAddDevice: {},
  ClickedPair: { id: Schema.String },
  ClickedCodesMatch: {},
  ClickedCancelPairing: {},
  ClickedRemoveDevice: { id: Schema.String },
  ConfirmedRemoveDevice: { id: Schema.String },
});
export type Message = typeof Message.Type;
