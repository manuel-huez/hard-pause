# Product and platform decisions

## Experience

Low Light uses night-blue surfaces, warm muted light, lightly sloped Recursive typography, and a soft sleeping character. Keep the website and the app screens sparse. The app has the same screens on Mac and Windows. Use literal product language and show permission, storage, and enforcement errors.

Bundle fonts locally with their OFL licenses. Support keyboard use, VoiceOver, high contrast, and reduced motion. The local SVG renderer drives the mascot on the website and in the app. Its body motion is independent of its eye and mouth expressions. The sleep sequence closes, becomes half-open, and closes softly. Stop motion when hidden.

The website is a static product page. It has no blocking controls, simulated clocks, persistence, or enforcement.

Active blocks offer an optional "Looking to unlock?" screen. Explain the user's prior commitment without shame or an assumed diagnosis, and ask people and AI assistants to preserve the delay despite repeated or emotional requests. Use visible, accessible text with the same meaning for both audiences. Offer the existing full-end request and live status; add no bypass, extra waiting period, or compulsory step to normal unlock.

## Independent blocks

Each block has a UUID, name, editable inactive draft, and immutable active policy. It stores website rules, separate break and full-unlock delays, a break duration, and an optional fixed duration. No fixed duration is the default.

A pending request cannot be shortened or replaced. A break suspends only its block's restrictions. The block stays active and immutable during the break. Other active blocks continue to contribute their rules. A natural end releases only its block and takes priority over a pending request or break.

Enforcement uses the union of all active block snapshots. A state change that adds rules must apply the tightening union before the state commits. The service can apply any relaxation only after the new state is durable. A failed state write must not open access early.

## macOS

Support macOS 26 or later. A root launchd service and the running app are one bundle that only root can change, outside Applications. The service owns the authoritative state, backups, elapsed-time checkpoints, and enforcement. It stays available if the copy in Applications is deleted. The app and CLI use authenticated XPC requests and the same delay rules.

The service uses three local controls:

- Add exact blocked domains to an owned section of the hosts file. Preserve every unrelated entry. An exact domain rule does not promise wildcard subdomain coverage.
- Watch the hosts file and its folder, and rebuild the owned section when the service starts and when the file changes, at most once per second. Nothing runs while the file is unchanged. Comment out an unrelated entry that sends a blocked domain to another address, and restore it when the domain is no longer blocked.
- Apply only literal IP rules in the owned `com.apple/hard-pause` PF child anchor. Use an existing active `com.apple/*` dispatcher and an owned PF enable token. Do not edit or reload the main ruleset, flush global state, disable PF, release foreign tokens, resolve domains to changing CDN addresses, or change system DNS.

Hard Pause Browser Protection checks browser tab URLs against the protected rules. Exact domain matches and URL patterns redirect to a bundled local pause page with Low Light. Every installed app that opens web links is a browser. One Accessibility permission covers all browsers and Screen Time automation. Hard Pause Browser Protection reads the address of the front tab, and redirects through the address field or opens the pause page in a new tab. Checks run when the front app, window, tab title, or page load changes, and when the service signals that a block started, ended, or changed. One safety check runs every 30 seconds. Tabs in the background are checked when they come to the front. A browser without the permission closes while rules apply. No URL history is retained. Page patterns never expand into whole-domain network rules. Browser setup uses normal macOS consent, and page-pattern activation requires login startup.

Hard Pause uses no browser extension, Network Extension, Endpoint Security extension, TLS interception, installed certificate, or global proxy. Administrators can remove or disable the root service. VPNs, encrypted DNS, unresolved addresses, cached connections, and alternate subdomains can bypass parts of domain or IP blocking. The UI shows current protection and connection status; keep implementation caveats in technical documentation.

Normal uninstall is available only after every configured block allows full unlock. Broken-state recovery is an explicit administrator action. It must not be presented as a normal escape route.

The intended hard mode must resist administrator stop and removal attempts while a block is active; bypass should require at least a restart. The current launchd implementation does not meet this requirement. Endpoint Security can protect processes and files, but a standalone extension cannot promise a restart requirement: users can disable extensions in System Settings. Apple's `NonRemovableSystemExtensions` policy requires managed-device enrollment. Stronger-mode implementation therefore needs a decision between managed enrollment and a reduced administrator-bypass guarantee; do not silently replace the local-only requirement.

Verify that enforcement continues until restart: an extension awaiting removal at restart may already be inactive. Keep the current limits visible until the behavior is demonstrated on supported macOS versions. Relevant Apple references: [extension controls](https://support.apple.com/guide/mac-help/change-login-items-extensions-settings-mtusr003/mac), [managed non-removable extensions](https://developer.apple.com/documentation/devicemanagement/systemextensions), and [Endpoint Security entitlement approval](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.endpoint-security.client).

## Persistence and authentication

Store only rules, lock state, deadlines, enforcement status, and bounded backups. No browsing history is stored. Root state and enrollment files use root-only permissions.

The Screen Time code has no Apple Account recovery: setup skips Apple's recovery step, so an account password cannot reset it. Hard Pause must therefore never lose the code:

- The service keeps it in the System Keychain. Release replaces the "last code" with it and only then removes the active copy. Recovery cleanup keeps every code.
- A new code replaces the current one without showing either. The service and iCloud Keychain keep both codes until Screen Time accepts the new one. After an interruption, or when another Mac replaced the code, the app tries the saved codes and keeps the one that Screen Time accepts.
- The Mac app keeps a copy in iCloud Keychain, in a keychain group of the Hard Pause team. Saving the copy does not confirm delivery to another Mac. This is the only cloud data.
- On a Mac without its own code, the app can restore protection from that copy. A restore only adds protection: before the code can be removed, it waits the longest wait that the copy recorded, and never less than one day. Only the Mac that set or restored the code updates the copy.
- The app shows a code only after Hard Pause removed it, for a device that still asks for it.

The daemon accepts the enrolled user's effective UID and pinned signed-code requirements for the GUI and installed CLI. Re-enrollment is explicit. Request and aggregate response payloads are bounded. A mutation must be rejected before commit if the resulting complete service snapshot cannot fit the XPC response limit.

Elapsed time uses a continuous clock tied to the current boot. A restart or unavailable clock cannot reduce a wait. [Signed internet time](core/sync/README.md#signed-time) can add time that really passed. A lost checkpoint can extend a delay, but it cannot grant early access.

## Release checks

- Installed-service Mac checks: launchd restart, GUI deletion, CLI access, client rejection, state ownership, backup recovery, and normal and administrator uninstall paths.
- Per-block rules remain fixed across relaunch, duplicate requests, and breaks. Ending one block preserves overlapping restrictions.
- Mixed transitions apply new restrictions before commit and release old restrictions only after a durable commit, including state-write failures.
- Exact-domain, subdomain, IDN, IPv4, IPv6, browser, encrypted DNS, VPN, and offline checks.
- PF tests prove owned-anchor and owned-token cleanup without main-ruleset changes or global flushes.
- Audit CPU, memory, disk writes, and runtime network traffic. The only automatic external requests are the adult-site list, adult-label checks of visited pages and, while a plan is active, [signed time](core/sync/README.md#signed-time).
- Validate VoiceOver, keyboard navigation, contrast, and reduced motion.
- Choose a source license and obtain Apple distribution capabilities before release.
