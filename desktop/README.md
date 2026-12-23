# Hard Pause for Mac and Windows

One app for both systems. The same Rust code keeps plans and waits, and the same
Effect UI screens show them.

| Path             | Contents                                                         |
| ---------------- | ---------------------------------------------------------------- |
| `app/ui`         | The screens (Effect UI). [Host contract](app/ui/README.md)       |
| `app/src-tauri`  | The app around them: window, menu bar or tray, updates           |
| `agent`          | Browser checks, the local pause page, and Screen Time on Mac     |
| `service`        | The protected service: plans, hosts file, IP rules, installation |
| `cli`            | The `hard-pause` command-line client                             |
| `policies`       | Browser policies on Windows                                      |
| `shared`         | Names, paths and the connection to the service                   |
| `../core/engine` | Rules, waits and saved state. No system calls                    |
| `../core/sync`   | Device sync and signed time                                      |

What differs is in `mac` and `win` modules: [Mac](mac.md), [Windows](windows.md).

## Checks

```sh
cd app/ui && npm ci && npm run typecheck && npm test
cd ../.. && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

`npm run dev` in `app/ui` shows the screens in a browser with sample data. Debug builds
create empty placeholders for the bundled programs and the UI. Release builds refuse them.

On GitHub, the `Mac` and `Windows` workflows also install the real service on a throwaway
machine. They check one plan from its start to its full unlock, repairs after changes, and
the uninstall. NEVER run `scripts/e2e*` on a computer with real plans. The `Mac` workflow
runs ONLY on request, because GitHub often has no free Mac. A macOS virtual machine on an
Apple silicon Mac can run `scripts/e2e-mac.sh` as well.

## Updates

The app reads `latest.json` from the newest GitHub release and downloads the file for its
system. The service checks the update signature, the name, a newer version and the
developer signature. Then it installs the update and restarts. Plans stay active.

## Release

One version tag is one release for both systems. The version is in
`app/src-tauri/tauri.conf.json`.

1. Push the tag. Run `scripts/release-mac.sh <tag>` on the Mac with the signing identity.
   It makes a draft release.
2. Run the `Release` workflow for the tag. It adds the Windows installer, signs both
   updates, writes `latest.json` and publishes.

The GitHub environment `release` needs:

- Secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, from
  `app/ui/node_modules/.bin/tauri signer generate`. A lost key means that installed apps
  can NEVER update again.
- Variable `HARD_PAUSE_UPDATE_PUBKEY`, the matching public key. Use the same value for
  `release-mac.sh`.
- Optional secrets `WINDOWS_CERTIFICATE` (base64 PFX) and `WINDOWS_CERTIFICATE_PASSWORD`.
  Without them the Windows release is unsigned.

## Icons

`app/src-tauri/icons/render.sh` renders all icons from `icons/source/`.
