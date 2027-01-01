# Hard Pause on Linux

## Supported systems

| What     | Supported                                                                                            |
| -------- | ---------------------------------------------------------------------------------------------------- |
| System   | 64-bit Intel or AMD with systemd: Ubuntu 22.04, Debian 12 and newer, and their relatives             |
| Package  | `.deb` ONLY                                                                                          |
| Desktop  | X11 and Wayland. Tested on GNOME (Wayland) and Xfwm (X11)                                            |
| Browsers | Chrome, Chromium and Firefox, also as Snap or Flatpak, and browsers made from them. Falkon works too |

There is no Flatpak, Snap or AppImage of Hard Pause: these cannot install a service that
runs as root. Fedora, Arch and ARM computers are not supported yet.

GNOME shows the tray icon ONLY with the AppIndicator extension, which Ubuntu includes.

## Service

`hard-pause-service` runs as root in the systemd unit `hard-pause.service`. The app asks for
the administrator password once to set it up for one user.

- The package starts the unit at each boot, so `systemctl disable` has no effect.
- systemd starts it again one second after it ends. `systemctl stop` is refused.
- The package manager CANNOT remove the package while a plan is active.
- State is in `/var/lib/hard-pause` and secrets are in `/etc/hard-pause`. Only root can read them.
- Clients connect to sockets in `/run/hard-pause`. The service accepts only the user who set
  it up, and only the installed app and command line.

| Mode                                                             | Who runs it             | Effect                                                                  |
| ---------------------------------------------------------------- | ----------------------- | ----------------------------------------------------------------------- |
| `install --enroll-uid <uid>`                                     | the app, through Polkit | Sets up the service for one user and starts it                          |
| `finish-update`                                                  | the package             | Starts the new version. Before the setup it does nothing                |
| `uninstall`                                                      | the package             | Removes the rules and the state. Exits 3 while a plan is active         |
| `recover --corrupt-state --confirm remove-unreadable-protection` | administrator           | Starts with no plans. Works ONLY when the saved state is proven damaged |

Websites are blocked in `/etc/hosts`, which the service repairs each second. Addresses are
blocked in the nftables table `inet hard_pause`.

Updates: the service checks the signature, the name and a newer version, then `apt-get`
installs the package. Plans stay active.

## Browser checks

The app reads the address of the current tab through AT-SPI, the accessibility service of
Linux desktops. It works the same on X11 and Wayland. Hard Pause turns accessibility on for
the user, and only browsers are read.

- Wayland lets no app type into another one. So the pause page opens in a new tab, and the
  blocked tab is closed.
- A browser decides when it starts if it takes part. One that does not is closed after 30
  seconds, with a message to open it again. This can happen once, after the first setup.
- GNOME Web shows no address to other programs. Hard Pause says that it cannot check it.

## Limits

- Root can mask the unit, delete its files or remove the rules. No program can prevent that.
- The browser checks run as the user, as on the other systems. A user who works around them
  still meets the hosts file and the address rules.
- The service does not watch nftables. Another program that clears all rules, such as
  `nftables.service` when it restarts, removes the address rules until the service starts
  again. The hosts file is not affected.
- Browsers with encrypted DNS ignore `/etc/hosts`. The browser checks still see the address.
- A browser that is not in the list of [known browsers](agent/src/linux/process.rs) is
  blocked only by the hosts file and the address rules.
- Inside a container or a virtual machine, only the address rules apply.
- Pairing with a Mac or a PC needs a version with Linux support on every device.
- A local firewall must allow mDNS (UDP 5353) and the Hard Pause service for device sync.

## Checks

`.github/workflows/linux.yml` runs clippy and the tests, builds the package in an Ubuntu 22.04
container and runs `scripts/e2e-linux.sh` on a disposable runner. NEVER run that script on a
computer with real plans. The browser checks are tested by hand.

Build the package with `scripts/linux-build-tools.sh` in an empty container, then `npm ci` in
`app/ui`, then `scripts/build-linux.sh <output folder>`.
