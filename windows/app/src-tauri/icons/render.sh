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

# Tray icons: the menu bar mascots in white for a dark taskbar and in black for a light
# taskbar. The warning icon replaces the active dot with an amber triangle.
mascot() { sed "s/<svg /<svg fill=\"$1\" /; s/\"black\"/\"$1\"/g" "$2"; }
for color in white black; do
  mascot $color "$assets/MenuBarInactive.imageset/mascot.svg" > "$work/inactive-$color.svg"
  mascot $color "$assets/MenuBarActive.imageset/mascot.svg" > "$work/active-$color.svg"
  sed 's|<circle cx="17.75" cy="16.75" r="2.75"/>|<path d="M17.75 12.75L21.75 20.5H13.75Z" fill="#F5A623"/>|' \
    "$work/active-$color.svg" > "$work/warning-$color.svg"
  for kind in inactive active warning; do
    tauri "$work/$kind-$color.svg" -o "$work/$kind-$color" --png 32
    cp "$work/$kind-$color/32x32.png" "$here/tray-$kind-$color.png"
  done
done
