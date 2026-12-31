# Device sync and signed time

Paired Macs and PCs keep the same plans, websites, schedules and requests. They talk
directly on the local network; there is no account or server. The merge itself is in
[`core/engine/src/replica.rs`](../engine/src/replica.rs).

Not synced: Screen Time and start at sign-in.

## Merge rules

- Another device can add or start a plan, add rules, and start a break or unlock request.
- It can NOT end, delete or weaken an active plan, or shorten a wait.
- Each device checks the whole wait itself. Elapsed times are never sent.

## Pairing and transport

- Devices find each other with mDNS (`_hardpause._tcp.local.`), ONLY while Settings is
  open or a device is paired.
- Links use Noise XX (`Noise_XX_25519_ChaChaPoly_BLAKE2s`) with one key pair per device.
- Both users confirm the same 6-digit code. After that, only the saved keys can connect.
- Removing a device stops the sync. Plans stay as they are. It is NOT possible while a plan
  is active on this device, or on the other one while it is connected.

## Signed time

A wait ends when the device's own counter or signed internet time proves that it passed.
Internet is optional: without it, time spent off (and asleep, on Windows) does not count.

- Time comes from three public Roughtime servers (UDP 2002). Two must agree.
- A stamp proves when a request was made, so a device that was away can credit the wait.
- Changing the system clock does not change a wait.

## Limits

- An administrator can still attack the service or its files.
- A modified program on a paired device could stamp a request early and send it later.
- Networks that block mDNS or device-to-device traffic, such as guest Wi-Fi, stop the sync.
- Sync pauses while a Screen Time release, or a website update, is pending.

## Checks

```sh
cargo test --manifest-path core/sync/Cargo.toml --locked
```

The Mac service links the static library through `include/hard_pause_sync.h`;
`scripts/build-rust-core.sh` builds it. The Windows service uses the crate directly.
