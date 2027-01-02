# Hard Pause for Mac, Windows and Linux

One app for all systems. The same Rust code keeps plans and waits, and the same
Effect UI screens show them.

| Path             | Contents                                                         |
| ---------------- | ---------------------------------------------------------------- |
| `app/ui`         | The screens (Effect UI). [Host contract](app/ui/README.md)       |
| `app/src-tauri`  | The app around them: window, menu bar or tray, updates           |
| `agent`          | Browser checks, the local pause page, and Screen Time on Mac     |
| `service`        | The protected service: plans, hosts file, IP rules, installation |
| `cli`            | The `hard-pause` command-line client                             |
| `shared`         | Names, paths and the connection to the service                   |
| `../core/engine` | Rules, waits and saved state. No system calls                    |
| `../core/sync`   | Device sync and signed time                                      |

What differs is in `mac`, `win` and `linux` modules: [Mac](mac.md), [Windows](windows.md),
[Linux](linux.md).

## Checks

```sh
cd app/ui && npm ci && npm run typecheck && npm test
cd ../.. && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

`npm run dev` in `app/ui` shows the screens in a browser with sample data. Debug builds
create empty placeholders for the bundled programs and the UI. Release builds refuse them.

On GitHub, the `Mac`, `Windows` and `Linux` workflows also install the real service on a throwaway
machine. They check one plan from its start to its full unlock, repairs after changes, and
the uninstall. NEVER run `scripts/e2e*` on a computer with real plans. The `Mac` workflow
runs ONLY on request, because GitHub often has no free Mac. A macOS virtual machine on an
Apple silicon Mac can run `scripts/e2e-mac.sh` as well.

## Updates

The app reads `latest.json` from the newest GitHub release and downloads the file for its
system. The service checks the update signature, the name and a newer version, and on the
Mac and Windows also the developer signature. Then it installs the update and restarts. Plans stay active.

## Release

One version tag is one release for all systems. The version is in
`app/src-tauri/tauri.conf.json`.

1. Push the tag.
2. Run the `Release` workflow for the tag. It makes a draft release with the Windows
   installer and the Linux package.
3. Run `scripts/release.sh <tag>` on the Mac with the signing keys. It builds the Mac app,
   signs the updates, writes `latest.json` and publishes.

The update key is in the login Keychain of that Mac: service `https://sparkle-project.org`,
account `hard-pause`. Its public half is `update-key.pub`, which release builds contain. A
lost key means that installed apps can NEVER update again.

The optional repository secrets `WINDOWS_CERTIFICATE` (base64 PFX) and
`WINDOWS_CERTIFICATE_PASSWORD` sign the Windows release. Without them it is unsigned.

## Icons

`app/src-tauri/icons/render.sh` renders all icons from `icons/source/`.
