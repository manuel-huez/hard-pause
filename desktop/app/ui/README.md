# Hard Pause: app UI

The app's web UI, built with Effect UI (`effect/ui`). Tauri loads `dist/`.

## Commands

```sh
npm install
npm run dev        # in a browser, against the in-memory mock; add ?ready to skip setup, ?mac for Mac
npm run typecheck
npm test
npm run build      # writes dist/
```

The mascot and font come from `web/mascot` and `web/fonts` through Vite aliases. The build copies their licenses to `dist/licenses/`.

## Host contract

`src/backend/TauriBackend.ts` calls these Tauri commands. `src/backend/MockBackend.ts` gives the same answers in memory.

| Command                               | Arguments         | Returns                                                                                                         |
| ------------------------------------- | ----------------- | --------------------------------------------------------------------------------------------------------------- |
| `service_call`                        | `{ op, payload }` | The service's JSON reply: `{ snapshot }`, `{ browserProtection }` or `{ error: { code, message } }`             |
| `agent_status`                        | —                 | `{ running, browsers: [{ id, name, running, readable, status }], browserReadWarning?, pausePageURL?, access? }` |
| `install_service`                     | —                 | Nothing. Installs or updates the service with one administrator approval                                        |
| `autostart_get`                       | —                 | `boolean`                                                                                                       |
| `autostart_set`                       | `{ enabled }`     | `boolean`, the new state                                                                                        |
| `app_info`                            | —                 | `{ version, build, serviceVersion, platform: mac\|windows }`; `serviceVersion` is the bundled service contract  |
| `update_check`                        | —                 | `{ available, version? }`                                                                                       |
| `update_install`                      | —                 | Nothing. Progress comes as `update-progress` events                                                             |
| `adult_db_status`, `adult_db_refresh` | —                 | `{ ready, status }`                                                                                             |
| `close_notice`                        | —                 | Nothing. Closes the unreadable-browser message, `index.html?notice=<browser>&lockout=<reason>`                  |

On Mac there are also these commands. The types are in `src/domain/model.ts`.

| Command                   | Arguments       | Returns                                                                                                                                     |
| ------------------------- | --------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| `open_access_settings`    | —               | Nothing. Opens the Accessibility list                                                                                                       |
| `screen_time_status`      | —               | `ScreenTime`                                                                                                                                |
| `screen_time_run`         | `{ operation }` | `ScreenTimeOutcome`, after the work in System Settings                                                                                      |
| `screen_time_show_report` | —               | Nothing. Shows the last problem report in Finder                                                                                            |
| `access_answer`           | —               | Nothing. Answers the missing-access message, `index.html?reminder=access`. Opens System Settings                                            |
| `screen_time_answer`      | `{ restore }`   | Nothing. Answers the Screen Time messages, `index.html?reminder=screen-time` (removed) and `?reminder=screen-time-unchecked` (cannot check) |

A rejected command returns `{ code, message }`. The UI reads these codes:

- `service_not_installed`: setup shows "Install protection".
- `service_unavailable`: the UI shows "Cannot reach protection".
- `screen_time_report`: the UI offers the report of a failed Screen Time operation.
- `cancelled`: the user declined the administrator approval. The UI shows no error.

Events:

| Event             | Payload                                                                                                  | Effect                          |
| ----------------- | -------------------------------------------------------------------------------------------------------- | ------------------------------- |
| `rules-changed`   | —                                                                                                        | Refresh                         |
| `agent-status`    | The `agent_status` reply                                                                                 | Updates only the browser checks |
| `screen-time`     | `ScreenTime`                                                                                             | Updates the Screen Time state   |
| `update-progress` | `{ step: prepare\|download\|install\|restart, state: running\|downloading\|failed, percent?, message? }` | Update progress                 |
| `navigate`        | `{ pane: home\|plans\|settings, action?: "check-for-updates"\|"restore-screen-time" }`                   | Tray items and deep links       |

### Service operations

`service_call` sends `{ op, request }` to the service: `payload` becomes `request`, and ops without a body omit it. The host accepts only the ops listed here and rejects others with `invalid_request`. Plans use the ops in `core/engine/src/ipc.rs`: `list`, `create`, `update`, `delete`, `activate`, `requestBreak`, `cancelBreak` and `requestEnd`.

Browser protection policies (Windows) use these ops. Each returns `{ browserProtection }`:

| Op                            | Payload                          |
| ----------------------------- | -------------------------------- |
| `browserProtectionStatus`     | —                                |
| `beginBrowserProtectionSetup` | `{ replaceForeign, safeSearch }` |
| `requestBrowserProtectionEnd` | —                                |
| `releaseBrowserProtection`    | —                                |

`browserProtection` is `{ phase: inactive|active|waitingForFullUnlock|readyForRelease|releaseInProgress, fullUnlockDelay, remainingDelay?, enforcesSafeSearch, browsers: [{ id, name, applied }], issues: [{ code, message }] }`.

If another program already set a policy that Hard Pause needs, `beginBrowserProtectionSetup` without `replaceForeign` returns `{ error: { code: "foreign_policies", message, foreignPolicies: [{ browser, policy, value }] } }`. The UI lists them and asks before it sends `replaceForeign: true`.

Device sync uses `syncStatus` `{ looking }`, `beginPairing` `{ id }`, `confirmPairing`, `cancelPairing` and `removeDevice` `{ id }`. Each returns `{ sync }`; `core/engine/src/sync.rs` defines it.

The UI keeps "setup completed" in `localStorage` (`hard-pause.setup-completed`).
