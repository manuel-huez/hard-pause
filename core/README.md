# Portable core

The Rust library handles clocks, plan transitions, domain lists, encryption, website policy, and active rules. The Mac app links it through `macos/Core/CoreBridge/` and `macos/Core/ProtectedPolicy.swift`.

Run `cargo test --manifest-path core/rust/Cargo.toml --locked`. The lifecycle tests check that requesting a full unlock during a break keeps the break open until it expires.

State envelope v1 is JSON with `format`, `purpose`, and base64 `nonce`, `ciphertext`, and `tag`. Derive the 32-byte AES key from a 32-byte master key using HKDF-SHA256, salt `HardPause/state-key/v1`, and info `AES-256-GCM`. Use a 12-byte nonce, a 16-byte tag, and UTF-8 associated data `HardPause/state/v1/<purpose>`. Keys and rollback anchors stay outside the envelope.

## Engine

`core/engine` (`hard-pause-engine`) holds the portable protected-service logic: state and mutations, the IPC contract, the commit engine, journal recovery, the hosts section transform and browser URL rules. Platform code plugs in through traits. Run `cargo test --manifest-path core/engine/Cargo.toml --locked`.

## Sync

[`core/sync`](sync/README.md) pairs devices, syncs them on the local network and gets signed internet time. The Mac and Windows services both use it.
