#!/bin/sh
# Renders the committed app and tray icons from the Mac assets. Needs Node.js.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
assets=$here/../../../../macos/App/Assets.xcassets
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tauri() { npx --yes @tauri-apps/cli@2.13.1 icon "$@"; }

tauri "$assets/AppIcon.appiconset/icon-512@2x.png" -o "$work/app"
for file in 32x32.png 128x128.png 128x128@2x.png icon.ico icon.png; do
  cp "$work/app/$file" "$here/$file"
done

# Tray icons: the menu bar mascots in white for the dark taskbar. The warning icon
# replaces the active dot with an amber triangle.
white() { sed 's/<svg /<svg fill="white" /; s/"black"/"white"/g' "$1"; }
white "$assets/MenuBarInactive.imageset/mascot.svg" > "$work/inactive.svg"
white "$assets/MenuBarActive.imageset/mascot.svg" > "$work/active.svg"
sed 's|<circle cx="17.75" cy="16.75" r="2.75"/>|<path d="M17.75 12.75L21.75 20.5H13.75Z" fill="#F5A623"/>|' \
  "$work/active.svg" > "$work/warning.svg"
for kind in inactive active warning; do
  tauri "$work/$kind.svg" -o "$work/$kind" --png 32
  cp "$work/$kind/32x32.png" "$here/tray-$kind.png"
done
