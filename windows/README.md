# Hard Pause for Windows

Block selected websites on a Windows PC, with a wait before access returns. It
uses the same plans, rules and waiting periods as the Mac app.

**In development.** CI runs the service end to end on Windows. The app and
installer still need testing on a real PC.

| Path             | Contents                                                |
| ---------------- | ------------------------------------------------------- |
| `service`        | Windows service (SYSTEM): plans, hosts file, IP filter  |
| `cli`            | `hard-pause.exe` command-line client                    |
| `policies`       | Browser protection policies (registry)                  |
| `agent`          | Browser checks (UI Automation) and the local pause page |
| `app`            | Tauri app (`src-tauri`) and Effect UI frontend (`ui`)   |
| `shared`         | Pipe client, names and paths                            |
| `../core/engine` | Portable service logic                                  |
| `../core/sync`   | Device sync and signed time, shared with the Mac app    |

## Browser protection policies

Browser protection replaces Mac Screen Time protection. While it is set up, the
service writes machine browser policies under `HKLM\SOFTWARE\Policies` and keeps
them in place. Code: `core/engine/src/browser_protection.rs` (logic) and
`windows/policies` (registry and watcher).

Policies written:

| Browser | Key                   | Always                                                                               | With SafeSearch                                                              |
| ------- | --------------------- | ------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------- |
| Chrome  | `Google\Chrome`       | `IncognitoModeAvailability=1`, `BrowserGuestModeEnabled=0`, `DnsOverHttpsMode="off"` | `ForceGoogleSafeSearch=1`, `ForceYouTubeRestrict=1`                          |
| Edge    | `Microsoft\Edge`      | `InPrivateModeAvailability=1`, `BrowserGuestModeEnabled=0`, `DnsOverHttpsMode="off"` | `ForceGoogleSafeSearch=1`, `ForceYouTubeRestrict=1`, `ForceBingSafeSearch=2` |
| Brave   | `BraveSoftware\Brave` | Chrome's three, plus `TorDisabled=1`                                                 | as Chrome                                                                    |
| Firefox | `Mozilla\Firefox`     | `DisablePrivateBrowsing=1`, `DNSOverHTTPS\Enabled=0`, `DNSOverHTTPS\Locked=1`        | none (Firefox has no SafeSearch policy)                                      |

DNS over HTTPS is off so the hosts file applies. A stricter existing
`ForceYouTubeRestrict` value is kept.

Website lists mirror the blocked domains of all plans that are not inactive,
including plans on a break:

- Chromium: `URLBlocklist` (`example.com`, covers subdomains) and `URLAllowlist`
  (`.example.com`, exact host).
- Firefox: `WebsiteFilter\Block` (`*://*.example.com/*`) and
  `WebsiteFilter\Exceptions` (`*://example.com/*`).
- Literal IP addresses are left out; the IP filter blocks them.
- Each list holds at most 1000 entries, other software's entries included. Extra
  domains stay blocked by the hosts file and browser checks, and the status shows
  the issue `browser_policy_list_limit`.

Ownership:

- Hard Pause records each value it writes and the value it replaced, and restores
  those values when protection ends. It never removes entries it did not write.
- If other software set a value that Hard Pause needs to change, setup stops
  with `foreign_policies` until the user approves replacing them.
- The service watches the policy keys and puts changed values back within about
  one second, and checks them every 30 seconds.

Ending protection follows the Mac rules: with delay 0 it ends with its last plan;
otherwise the user requests the end and waits. A Hard Pause plan needs it active.
Updates and uninstall are refused until it is inactive.

Limits:

- An administrator can delete or change the policies. The service restores them
  only while it runs.
- A domain Group Policy that sets the same values can fight the service.
- Browsers without these policies, portable browsers and VPNs are not covered.

## Service and CLI

`hard-pause-service.exe` (`service/`) runs as the `HardPause` LocalSystem service.
`hard-pause.exe` (`cli/`) has the Mac CLI commands, output and exit codes, without
the Mac update, standby and migration commands. `shared/` holds the names, paths
and pipe client that the CLI and the app use.

Service modes:

| Mode                                                                   | Who runs it           | Effect                                                                                                                                                                                                                                                                                                                                                                      |
| ---------------------------------------------------------------------- | --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `install [--enroll-sid <SID>] --client <app.exe> [--client <path>]...` | installer, elevated   | Creates or updates the service, sets its ACL and restart actions (5 s, 3 times, reset after 1 day), starts it. The first `--client` is the app. `--enroll-sid` is needed only the first time. Refused unless the service is in a folder that only administrators can change, such as Program Files. Exits 69 unless the service saved exactly this user and these programs. |
| `stop-for-update`                                                      | installer, as SYSTEM  | Stops the service with a failure exit code before files are replaced. If the installer does not start it again, the SCM does after 60 s. Administrators cannot stop it.                                                                                                                                                                                                     |
| `uninstall`                                                            | uninstaller, elevated | Asks the service to remove itself, its rules, `%ProgramData%\HardPause` and its secrets. It refuses while a block or browser protection is not inactive (exit 3).                                                                                                                                                                                                           |
| `recover --corrupt-state --confirm remove-unreadable-protection`       | administrator         | Prints the agent guidance. Works only while the protected state is damaged: it was read in full but fails to decrypt, match its anchor or decode. Refused while a file or registry value cannot be read (locked or unexpected permissions). Moves the state to `backups\recovered-*`, removes the hosts section and IP filters, and starts with no blocks.                  |

State lives in `%ProgramData%\HardPause` (owner SYSTEM; SYSTEM full, Administrators
read). The service refuses a folder that someone else created first. Secrets live in
`HKLM\SOFTWARE\HardPause\Secrets` (SYSTEM only, DPAPI machine scope).

Pipes: `\\.\pipe\HardPause.Service` and `\\.\pipe\HardPause.Service.Updates` (app
only). Clients open them with access `0x120083` and check that SYSTEM owns the pipe.
The service accepts only the enrolled user and approved programs in the install
folder. When the service is signed, clients need a trusted Authenticode signature
with the same signer subject, so a renewed certificate keeps working.

`uninstall` and `recover --corrupt-state` use `\\.\pipe\HardPause.Service.Admin`. ONLY
SYSTEM and elevated administrators can open it, and the client must be the service
program. A custom service control cannot return a refusal, so these use a pipe.

The `Global\HardPause.RulesChanged` event signals rule changes. Clients open it with
`SYNCHRONIZE | READ_CONTROL` and use it only if SYSTEM owns it, because any user can
create that name first. The state writer mutex is in a private namespace that only
SYSTEM can open.

Updates: the app downloads `HardPause_<version>_x64-setup.exe` into
`%LOCALAPPDATA%\HardPause\updates` of the enrolled user and sends
`requestUpdate{installerPath, signature}`. The service reads no other path. It needs an
update key built in (`HARD_PAUSE_UPDATE_PUBKEY`, Tauri updater format), checks the
minisign signature, that it names the same file, a newer version, and the same
Authenticode signer subject, then runs the installer with `/S` as SYSTEM. Blocks may be
active; browser protection must be inactive.

Limits:

- Administrators can take ownership of the service, its files and its registry
  key, or end the service process. The SCM restarts it 3 times a day; hosts
  entries and IP filters stay in force while it is stopped.
- Without the service, nobody repairs an edited hosts file.
- Only IPv4 TCP connections to a newly blocked address are closed at once.
- Protected time counts only while the computer is awake. [Signed internet
  time](../core/sync/README.md#signed-time) adds the time it was asleep or off.
- [Device sync](../core/sync/README.md) needs a network that Windows treats as Private
  or Domain; the service adds the firewall rule "Hard Pause device sync".

## Checks and release

`.github/workflows/windows.yml` runs format, clippy and tests for this workspace and
builds the service and CLI. Its `e2e` job runs `scripts/e2e.ps1` on a disposable
runner: it installs the service with the CLI as the only client, activates a 60 s
plan, checks the hosts section, DNS and WFP filter, hosts repair, that
administrators cannot stop or delete the service, that uninstall is refused while
active, then the full unlock and uninstall. Never run it on a machine with real
blocks. CI binaries are unsigned, so the service checks clients by path only. The
pipes refuse network logons, so over SSH start the script from a scheduled task.

`.cargo/config.toml` links the C runtime statically, so the programs run without the
Visual C++ Redistributable. On macOS, `cargo xwin build --release --target
x86_64-pc-windows-msvc -p hard-pause-service -p hard-pause-cli` builds the same
programs for a local Windows test machine.

`.github/workflows/release-windows.yml` builds the NSIS installer for an existing
tag and uploads `HardPause_<version>_x64-setup.exe`, its `.sig` and `latest.json`
to the GitHub release. It creates and publishes the release only if none exists.
It restores no Rust or npm cache, and runs the Tauri CLI pinned in
`app/ui/package-lock.json`. It needs:

- Secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
- Variable `HARD_PAUSE_UPDATE_PUBKEY`, the matching public key, built into the service.
- Optional secrets `WINDOWS_CERTIFICATE` (base64 PFX) and
  `WINDOWS_CERTIFICATE_PASSWORD` for Authenticode. Without them the release is unsigned.
- `tauri.conf.json` with `productName` `HardPause` and the tag's version.

## App

`app/src-tauri` is the Tauri shell (`HardPause.exe`): window, tray, browser checks
(`agent/`), the adult website list and updates. `app/ui` is its web UI; the command
contract is in `app/ui/README.md`.

Release build, from `app/`:

1. Build `hard-pause-service` and `hard-pause` in release mode and copy them to
   `src-tauri/binaries/hard-pause-service-x86_64-pc-windows-msvc.exe` and
   `src-tauri/binaries/hard-pause-x86_64-pc-windows-msvc.exe` (Tauri sidecars; the
   installer names them `hard-pause-service.exe` and `hard-pause.exe`).
2. Set `HARD_PAUSE_UPDATE_PUBKEY` (without it, updates are off).
3. Run `npm ci` in `ui/`, then `ui/node_modules/.bin/tauri build` (the CLI version in
   `ui/package-lock.json`). It builds the UI first.

On macOS, step 3 can cross-build the installer for a local test machine (Homebrew
`nsis`, `llvm` and `lld`, and `cargo-xwin`):
`ui/node_modules/.bin/tauri build --runner cargo-xwin --target x86_64-pc-windows-msvc
--bundles nsis`. Set `RUSTFLAGS="-C target-feature=+crt-static -C link-arg=ucrt.lib"`
for it: Tauri links the Windows UCRT dynamically, which `lld-link` drops without the
explicit library. The Microsoft linker on Windows needs no flag.

Debug builds (`cargo check`, `cargo test`) create empty placeholders for the sidecars
and the UI. Release builds refuse empty sidecars. Checking the Windows target from
macOS needs `llvm-rc` on `PATH` (Homebrew `llvm`).

Installer hooks (`src-tauri/installer.nsh`): before an update, `stop-for-update`
(refused for administrators, so manual reinstalls over an installed service stop);
after it, `install` registers the new programs. Uninstall runs `can-uninstall` and
then `uninstall`, and stops on failure. The first enrollment is done by the app's
setup screen.

Browser checks use the rules of the last service snapshot. The app saves them in
`%LOCALAPPDATA%\HardPause\enforced-rules.json` (rules only, no URLs), so checks go on
while the service is unreachable, also after a restart. With no snapshot and no saved
rules, the status is "Protection service unreachable." A browser that runs with higher
rights and stays unreadable for 30 s is closed by the service (`closeUnreadableBrowser`),
only while a service reply at most 10 s old says it enforces with no issues.

Icons: `src-tauri/icons/render.sh` renders them from the Mac assets.

Limits:

- HTTPS uses the pure-Rust graviola provider, which needs an x86_64 CPU from about 2014
  (AVX2, ADX, BMI2). On older CPUs the list download, site ratings and updates are off.
- The tray menu has "Quit Hard Pause"; while blocks have browser rules, or while the
  rules are unknown, it only hides the window.
- The adult website list (`%LOCALAPPDATA%\HardPause\AdultWebsites`) and the saved
  rules are in the user's folder. The app checks the list on load like a download, but
  the user can edit both files. The service's hosts and IP rules do not depend on them.
