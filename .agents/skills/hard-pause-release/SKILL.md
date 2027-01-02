---
name: hard-pause-release
description: Prepare, publish, and verify signed Hard Pause releases for Mac, Windows and Linux, with their in-app updates. Use for releases, not routine builds or website deployment.
---

# Hard Pause release

Read [AGENTS.md](../../../AGENTS.md) before installed-app or service work. A release can be published while a plan is active; do not change the installed service or interrupt enforcement. Use a test installation without active plans for update checks. Treat source tests, a published release, and the running app and service as separate results.

Follow [the release steps](../../../desktop/README.md#release). NEVER print or commit credentials.

- **Development signed Mac app:** the user accepted Apple Development signing while Developer ID credentials are unavailable. State that the download is not notarized: another Mac may need manual approval.
- **Developer ID:** set `IDENTITY`, `PROFILE` and `NOTARY_PROFILE` for `release.sh`.

## Before the tag

- Match `version` in `desktop/app/src-tauri/tauri.conf.json` to the `vMAJOR.MINOR.PATCH` tag.
- Increase `SERVICE_VERSION` in `core/engine/src/ipc.rs` when the service protocol changes.
- NEVER remove or retype a saved or wire field in the release that stops using it. Keep it for at least one more release. The service must read the state of every earlier release (`core/engine/tests`).
- All checks must pass for that exact commit.

## Verify

Check the published version, sizes and code signatures. Fetch `https://github.com/manuel-huez/hard-pause/releases/latest/download/latest.json` and confirm that it names the three files of the new release. Test one in-app update on each system. Read the versions of the running app and service separately. If only source tests ran, report the installed behavior as unverified.

Versions up to 0.2.41 on Mac looked for `appcast.xml`. They CANNOT update to later versions by themselves: the user downloads the app once.
