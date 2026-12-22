# Hard Pause for Windows: GUI

The app's web UI, built with Effect UI (`effect/ui`). Tauri loads `dist/`.

## Commands

```sh
npm install
npm run dev        # in a browser, against the in-memory mock; add ?ready to skip setup
npm run typecheck
npm test
npm run build      # writes dist/
```

The mascot and font come from `web/mascot` and `web/fonts` through Vite aliases. The build copies their licenses to `dist/licenses/`.

## Host contract

`src/backend/TauriBackend.ts` calls these Tauri commands. `src/backend/MockBackend.ts` gives the same answers in memory.

| Command                               | Arguments         | Returns                                                                                                |
| ------------------------------------- | ----------------- | ------------------------------------------------------------------------------------------------------ |
| `service_call`                        | `{ op, payload }` | The service's JSON reply: `{ snapshot }`, `{ browserProtection }` or `{ error: { code, message } }`    |
| `agent_status`                        | —                 | `{ running, browsers: [{ id, name, running, readable, status }], browserReadWarning?, pausePageURL? }` |
| `install_service`                     | —                 | Nothing. Installs or updates the service with one Windows administrator approval                       |
| `autostart_get`                       | —                 | `boolean`                                                                                              |
| `autostart_set`                       | `{ enabled }`     | `boolean`, the new state                                                                               |
| `app_info`                            | —                 | `{ version, build, serviceVersion }`; `serviceVersion` is the bundled service contract                 |
| `update_check`                        | —                 | `{ available, version? }`                                                                              |
| `update_install`                      | —                 | Nothing. Progress comes as `update-progress` events                                                    |
| `adult_db_status`, `adult_db_refresh` | —                 | `{ ready, status }`                                                                                    |
| `close_notice`                        | —                 | Nothing. Closes the unreadable-browser message, `index.html?notice=<browser>&closes=<true or false>`   |

A rejected command returns `{ code, message }`. The UI reads these codes:

- `service_not_installed`: setup shows "Install protection".
- `service_unavailable`: the UI shows "Reconnecting to protection…".
- `cancelled`: the user declined the administrator approval. The UI shows no error.

Events:

| Event             | Payload                                                                                                  | Effect                          |
| ----------------- | -------------------------------------------------------------------------------------------------------- | ------------------------------- |
| `rules-changed`   | —                                                                                                        | Refresh                         |
| `agent-status`    | The `agent_status` reply                                                                                 | Updates only the browser checks |
| `update-progress` | `{ step: prepare\|download\|install\|restart, state: running\|downloading\|failed, percent?, message? }` | Update stepper                  |
| `navigate`        | `{ pane: home\|plans\|settings, action?: "check-for-updates" }`                                          | Tray items and deep links       |

### Service operations

`service_call` sends `{ op, request }` to the service: `payload` becomes `request`, and ops without a body omit it. The host accepts only the ops listed here and rejects others with `invalid_request`. Plans use the ops in `specs/service.md`: `list`, `create`, `update`, `delete`, `activate`, `requestBreak`, `cancelBreak` and `requestEnd`.

Browser protection policies (they replace Screen Time) use these ops. Each returns `{ browserProtection }`:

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
