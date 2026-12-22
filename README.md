# Hard Pause

<p align="center"><img src="web/mascot/first-frame.svg" alt="Hard Pause mascot" width="220"></p>

**Choose what to block. Set the wait. Give yourself time before access returns.**

[Hard Pause](https://manuel-huez.github.io/hard-pause/) is a local Mac app that blocks selected websites.
Named plans let you keep separate commitments, each with its own rules
and waiting periods.

**In development.** Requires macOS 26 or later. A Windows version is in development: see the [Windows guide](windows/README.md).

## Two ways to pause

| Mode           | Breaks                           | How access returns                                            |
| -------------- | -------------------------------- | ------------------------------------------------------------- |
| **Pause**      | Available after the wait you set | A timed break, an optional fixed end, or the full-unlock wait |
| **Hard Pause** | No breaks                        | Only after the full-unlock wait                               |

- **Separate plans, shared protection.** If two plans block the same site, both must allow access before it opens.
- **A commitment that stays fixed.** Starting a plan fixes its name and timing. You can add rules while a plan is active, but you cannot remove existing rules.
- **Local by design.** No account, telemetry, hosted API, or browsing-history uploads. Mac adult-site lists download over HTTPS; matching stays on the device. While a plan is active, the service asks public time servers for the time.
- **In sync on your network.** Pair a Mac and a PC to keep plans and unlock requests the same on both. [They talk directly](core/sync/README.md), without a server.

## Start here

| I want to…                       | Guide                                       |
| -------------------------------- | ------------------------------------------- |
| Download or build the Mac app    | [macOS guide](macos/README.md)              |
| Build the Windows app            | [Windows guide](windows/README.md)          |
| Understand the protection limits | [Design and security boundaries](DESIGN.md) |
| Work on the shared lifecycle     | [Portable core](core/README.md)             |

## Development

```sh
npm ci
npm run check
cargo test --manifest-path core/rust/Cargo.toml --locked
```

For browser checks, run `npx playwright install chromium` then
`npm run test:browser`. Run `scripts/check-native.sh` for the full native checks.
These checks do not install the Mac service or enable real blocks.

| Folder              | Contents                                          |
| ------------------- | ------------------------------------------------- |
| [macos](macos/)     | Mac app, root service, command-line client        |
| [windows](windows/) | Windows app, service, command-line client         |
| [core](core/)       | Shared lifecycle, clocks, storage and device sync |
| [web](web/)         | Product website and shared mascot renderer        |
