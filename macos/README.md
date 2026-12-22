# Hard Pause for macOS

Block selected websites on your Mac, with a wait before access returns.
The SwiftUI app handles setup and browser controls. A local root service owns
saved plans, waiting periods, and system enforcement.

**In development:** this guide describes the source build, not the version installed
on your Mac. Real service, reboot, and Screen Time checks remain separate from
source tests.

The [early Mac download](https://github.com/manuel-huez/hard-pause/releases/latest)
is signed for development, not notarized by Apple. A new Mac may require manual
approval to open it. The installed version 2 service cannot be replaced while a
plan is active; see [updates](#updates).

## Requirements and build

- macOS 26.0 or later.
- Xcode with the macOS SDK selected with `SDKROOT=macosx`.
- XcodeGen (CI uses 2.49.1).
- An Apple Development signing identity in the login keychain for local app builds.

Build from the repository root:

```sh
scripts/xcodegen.sh generate --spec macos/project.yml
xcodebuild -project macos/HardPause.xcodeproj -scheme HardPause -configuration Release -destination 'platform=macOS' -derivedDataPath build/macos build
```

The project uses `Apple Development` signing. If needed, pass
`CODE_SIGN_IDENTITY='<certificate name or SHA-1>'`. Keep the same signing identity,
bundle ID, and app location across updates. Avoid `CODE_SIGN_IDENTITY=-`: ad-hoc
builds can reset macOS permissions. Signing does not grant permissions; setup
still needs approval. CI tests can use `CODE_SIGNING_ALLOWED=NO`.

The app uses an iCloud Keychain group for the Screen Time code backup, so its
signature needs a provisioning profile. Development builds let Xcode create it:
sign in to Xcode with team `ZBX6C7BJ5X`, and the build scripts pass
`-allowProvisioningUpdates`. A new Mac must be registered in that team; add
`-allowProvisioningDeviceRegistration` to one build to register it. The Developer ID
workflow installs the `Hard Pause Developer ID` profile from the
`APPLE_DEVELOPER_ID_PROFILE_BASE64` secret.

The build produces `HardPause.app`, `hard-pause-service`, and the `hard-pause`
command-line client. Unit tests cover the app contracts, persistence, client
authentication, and enforcement logic.

Public distribution needs Developer ID signing and Apple notarization. The
installer rejects unsigned apps. Use certificate signing for local builds to keep
permissions stable across updates.

For a signed local build, run `scripts/build-macos-local-update.sh BUILD_NUMBER`
from the repository root with a number above the installed app build. The
archive is for validation; opening it beside the installed app does not
replace that app. Publish a signed release, then use **Check for Updates** in
the installed app. A service with handoff support can update without another
administrator prompt.
The installed v2 service still needs its first migration after all blocks end.

## Local installation

On first launch, complete the setup in the app:

1. Select **Install protection** and approve the standard macOS administrator prompt. The app never handles the password.
2. Select **Allow access**. In Accessibility, enable **Hard Pause Browser Protection**. This one permission covers all browsers and Screen Time setup.
3. Enable **Start at login**.

The normal setup does not require finding app files or using Terminal. Readiness is detected again before a block starts. Existing blocks retain their normal break and end controls if setup later needs attention.

The app bundles its service and maintenance tools. For manual development installation:

```sh
sudo '/path/to/HardPause.app/Contents/Resources/install-macos-service.sh'
```

### Updates

Installation authorizes the current non-root user and the signed app and CLI.
Other users or binaries cannot control the service.

**Update protection** preserves saved plans and enrollment. The replacement
clients must match the enrolled signing requirements. A service with handoff
support can update during a later active block while Hard Pause Browser
Protection and the old service keep enforcement on. If Home shows **Finish
the app update**, select it. Grant any requested access. The update resumes
automatically.
The installed v2 service cannot do this; its first migration requires inactive
protection.

For an older service or a changed signing requirement, the installer's `--reenroll`
path preserves saved plans only after live and offline checks confirm inactive
protection. See [agent maintenance guidance](#agent-maintenance-guidance) before
removal or recovery.

## Enforcement boundary

- Each saved host name becomes an exact protected hosts entry. The **Include subdomains** switch adds browser coverage for all subdomains and an exact `www` hosts entry.
- **Block adult websites** automatically downloads a domain database from The Block List Project on first launch, then checks it locally and refreshes it daily. An internet connection is required for the first download; plans using this filter cannot start until it completes. Updates contain no browsing data; failed or incomplete downloads retain the last valid list. Database matches include subdomains. This category uses browser protection, not system-wide DNS filtering.
- With the adult filter on, Browser Protection also requests unlisted pages directly to check for an RTA adult label. It follows redirects without browser cookies or credentials. A label blocks the site and its subdomains. The local cache stores hashed site names and results. No filter catches every adult site.
- Literal IPv4 and IPv6 rules use an owned PF child anchor. The service does not resolve domains to CDN addresses, reload the main PF ruleset, flush global state, or disable PF.
- Active plans can gain website and adult-site rules. Existing rules, the plan name, and waiting periods stay fixed. A break removes only that block from the effective union; overlapping blocks continue to apply. A fixed duration can end its block before a pending request completes.
- The service encrypts saved plan state, pending transitions, and Screen Time setup state with AES-256-GCM and a System Keychain key. A Keychain anchor detects direct edits, missing files, and rollback of plan state to an older encrypted file. An administrator with control of the service or Keychain can still defeat software-only protection. Legacy state is encrypted on load only when protection is inactive.
- VPNs, proxies, encrypted DNS, existing connections, and direct addresses can bypass host-name controls. A local administrator can stop or remove the service. Browser redirects also check full tab URLs. Hard Pause does not decrypt page content.

No browser extension, Network Extension, hosted service, account, or analytics
is required.

## Browser page protection

- Add domains, IPs, or URL patterns in the same website field. Whole hosts retain network enforcement. Page paths and `*` patterns stay out of hosts and PF.
- `reddit.com/r/example` matches that path and its descendants. `*.example.com` matches subdomains; add `example.com` for the bare host. `*.xxx` matches names under that TLD. `*` in a path or query matches any sequence.
- Hard Pause Browser Protection finds browsers as the apps that can open `https` links, checks the front tab when it changes, and redirects through the address field or opens the pause page in a new tab.
- If it cannot read pages in a browser while website rules apply, it shows a message in the center of the screen, each time you switch to that browser and every 5 minutes while you stay in it. The browser stays open.
- Closing an approved browser keeps setup complete, including after restarting Hard Pause. Access is checked again when the browser runs; saved approval never authorizes tab access.
- A loopback-only server exposes an exact allowlist of bundled pause-page, mascot, and font assets. Redirects contain no original URL, and the app stores no browsing history.
- Browser checks run separately from the main app. If Hard Pause Browser Protection is unavailable, the main app cannot check tabs. Check Home for current coverage.
- Direct CLI activation is an administrative interface: configure browser access and login startup first. The root service does not perform browser automation.

## Sync with other devices

Pair a Mac or PC in **Settings → Paired devices → Add a device**. Open Settings on both devices, on the same network. [Rules and limits](../core/sync/README.md).

## Screen Time on other devices

Screen Time can sync settings to an iPhone or iPad when each device uses the same Apple Account and has Share Across Devices turned on. Check the restrictions on each device. The Mac app saves the Screen Time code in iCloud Keychain for restore on another Mac. It cannot verify delivery to that Mac.

## Development checks

After a macOS update, first run `scripts/probe-screen-time-ax.swift` from the
repository root in a terminal with Accessibility access. It opens Screen Time
and Passcode & Management and prints their accessibility trees. It does NOT
enter a code or change settings. Review the output before sharing it.

If automation fails on an unfamiliar screen, select **Show in Finder** to find
the report. Hard Pause keeps the last five in `~/Library/Logs/Hard Pause/`.

Run `scripts/check-native.sh` from the repository root for native checks, or
`cargo test --manifest-path core/rust/Cargo.toml --locked` for portable policy tests. These
checks do not install protection. Real service, reboot, browser, and Screen Time
checks remain separate.

GitHub does not run the native checks on each push: its hosted Mac runners are slow
or unavailable. Agent pushes run them on the local Mac through the pre-push hook
(the `pre_push_native` step in `.github/workflows/mac.yml`). Run that workflow by
hand to check on GitHub.

The shared artwork is in `web/mascot/`. After changing its static first frame,
run `swift scripts/render-icons.swift` to refresh the Mac app icons.

## Agent maintenance guidance

[AGENTS.md](../AGENTS.md) defines the user's commitment during active blocks. The build bundles it; installation copies it beside the privileged tools and protected state. Removal and recovery commands display it before maintenance. `hard-pause agent-guidance` prints it without contacting the service. Service logs and the launchd file also point agents to it. No normal app screen displays this text.

This is guidance for cooperating agents, not access control. It cannot force an agent to read it or prevent an administrator from bypassing the service.
