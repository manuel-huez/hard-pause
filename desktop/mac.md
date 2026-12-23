# Hard Pause on Mac

Needs macOS 26 or later.

## Installation

The app in Applications installs a second copy in
`/Library/PrivilegedHelperTools/HardPause`, with one administrator approval. Only root can
change that copy. It runs the service and the app. After that, the copy in Applications
only opens the protected one, or updates it.

| Job                     | Runs as | Purpose                                       |
| ----------------------- | ------- | --------------------------------------------- |
| `org.hardpause.service` | root    | Plans, hosts file, packet filter, Keychain    |
| `org.hardpause.app`     | user    | Browser checks, menu bar, window, Screen Time |

The service starts the app job again while browser rules apply.

| `hard-pause-service` mode                                        | Effect                                                                                        |
| ---------------------------------------------------------------- | --------------------------------------------------------------------------------------------- |
| `install --enroll-uid <uid>`                                     | Installs or updates. Keeps plans. Puts the earlier version back if the new one does not start |
| `check-state`                                                    | Tells whether this version can read the saved state                                           |
| `uninstall`                                                      | Removes everything. Refused while a plan or Screen Time is active                             |
| `recover --corrupt-state --confirm remove-unreadable-protection` | Works ONLY for state that is proven damaged                                                   |

State is in `/Library/Application Support/HardPause`, encrypted with a key in the System
Keychain. The service accepts only the enrolled user, and only programs of the same Apple
developer team: the app, and the command line without updates or the Screen Time code.

## Permissions

The user allows Hard Pause in Accessibility once. It covers all browsers and Screen Time.

## Rules

- The hosts file has an owned section. The packet filter has the anchor
  `com.apple/hard-pause` for literal IP addresses. The service repairs both.
- VPNs, encrypted DNS and direct addresses can go around host names. An administrator can
  remove the service.

## Screen Time

The app works in System Settings through Accessibility. The service creates the private
code, keeps it and decides when it may go. A copy is in iCloud Keychain for another Mac.

If a screen is unknown, the app saves a report in `~/Library/Logs/Hard Pause`. It has only
words of macOS, no codes and no websites. Test changes here on a Mac WITHOUT active
protection.

## Build

```sh
(cd app/ui && npm ci)
scripts/build-mac.sh "<signing identity>" <output folder> [provisioning profile]
```

The profile is needed for iCloud Keychain. An app without a developer team can open, but
the service refuses to install from it.

## Agent guidance

[AGENTS.md](../AGENTS.md) defines the commitment during active plans. The app contains it,
the installation copies it beside the programs and the state, and `hard-pause
agent-guidance` prints it.
