# Hard Pause

<p align="center"><img src="web/mascot/first-frame.svg" alt="Hard Pause mascot" width="220"></p>

**Choose what to block. Set the wait. Give yourself time before access returns.**

[Hard Pause](https://hard-pause.com/) is a free, private Mac, Windows and Linux app that blocks websites
to help with distractions and addictions, from doomscrolling to adult sites. Named plans let you keep separate commitments, each with its own rules
and waiting periods.

**In development.** Requires macOS 26 or later, 64-bit Windows ([guide](desktop/windows.md)), or 64-bit Ubuntu 22.04, Debian 12 and newer ([guide](desktop/linux.md)).

## Two ways to pause

| Mode           | Breaks                           | How access returns                                            |
| -------------- | -------------------------------- | ------------------------------------------------------------- |
| **Pause**      | Available after the wait you set | A timed break, an optional fixed end, or the full-unlock wait |
| **Hard Pause** | No breaks                        | Only after the full-unlock wait                               |

- **Separate plans, shared protection.** If two plans block the same site, both must allow access before it opens.
- **A commitment that stays fixed.** Starting a plan fixes its name and timing. You can add rules while a plan is active, but you cannot remove existing rules.
- **Local by design.** No account, telemetry, hosted API, or browsing-history uploads. Mac adult-site lists download over HTTPS; matching stays on the device. While a plan is active, the service asks public time servers for the time.
- **In sync on your network.** Pair your computers to keep plans and unlock requests the same on all of them. [They talk directly](core/sync/README.md), without a server.

## Start here

| I want to…                       | Guide                                       |
| -------------------------------- | ------------------------------------------- |
| Build the app                    | [Desktop app](desktop/README.md)            |
| Know how it works on Mac         | [Mac guide](desktop/mac.md)                 |
| Know how it works on Windows     | [Windows guide](desktop/windows.md)         |
| Know how it works on Linux       | [Linux guide](desktop/linux.md)             |
| Understand the protection limits | [Design and security boundaries](DESIGN.md) |
| Work on the shared lifecycle     | [Portable core](core/README.md)             |

## Development

```sh
npm ci
npm run check
cargo test --manifest-path core/rust/Cargo.toml --locked
```

For browser checks, run `npx playwright install chromium` then
`npm run test:browser`. The app has [its own checks](desktop/README.md#checks). None of
these install the service or start real blocks.

Before you push, run [`slopelint ./...`](https://github.com/manuel-huez/slopelint). CI runs it
too, but takes the model results from your run.

| Folder              | Contents                                          |
| ------------------- | ------------------------------------------------- |
| [desktop](desktop/) | Desktop app, service and command line             |
| [core](core/)       | Shared lifecycle, clocks, storage and device sync |
| [web](web/)         | Product website and shared mascot renderer        |
