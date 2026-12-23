#!/bin/bash
# Builds and signs HardPause.app for both Mac processor types.
#
#   build-mac.sh <signing identity> <output folder> [provisioning profile]
#
# The profile allows the iCloud Keychain backup of the Screen Time code. Without it the app
# works, but Screen Time setup stops before it changes anything.
# TARGETS: the Rust targets, for a faster build for one processor type.
set -euo pipefail
identity=$1 output=$2 profile=${3:-}
root=$(cd "$(dirname "$0")/.." && pwd)
targets=${TARGETS:-aarch64-apple-darwin x86_64-apple-darwin}
export MACOSX_DEPLOYMENT_TARGET=26.0
cd "$root"
# All three programs show this version, and updates compare it.
HARD_PAUSE_RELEASE_VERSION=${HARD_PAUSE_RELEASE_VERSION:-$(python3 -c 'import json; print(json.load(open("app/src-tauri/tauri.conf.json"))["version"])')}
export HARD_PAUSE_RELEASE_VERSION HARD_PAUSE_RELEASE_BUILD=${HARD_PAUSE_RELEASE_BUILD:-1}

bundle_target=$targets
[[ $targets != *' '* ]] || bundle_target=universal-apple-darwin
mkdir -p app/src-tauri/binaries "$output"
for target in $targets; do
  cargo build --locked --release --target "$target" -p hard-pause-service -p hard-pause-cli
done
target_dir=$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
for name in hard-pause-service hard-pause; do
  slices=()
  for target in $targets; do
    # The Tauri build also wants each processor type by itself.
    cp "$target_dir/$target/release/$name" "app/src-tauri/binaries/$name-$target"
    slices+=("$target_dir/$target/release/$name")
  done
  lipo -create "${slices[@]}" -output "app/src-tauri/binaries/$name-$bundle_target"
done

config=$(printf '{"version":"%s","bundle":{"macOS":{"bundleVersion":"%s"}}}' "$HARD_PAUSE_RELEASE_VERSION" "$HARD_PAUSE_RELEASE_BUILD")
(cd app && ui/node_modules/.bin/tauri build --target "$bundle_target" --bundles app --no-sign --config "$config")

app=$output/HardPause.app
[[ ! -e $app ]] || { echo "$app exists already" >&2; exit 1; }
ditto "$target_dir/$bundle_target/release/bundle/macos/HardPause.app" "$app"

entitlements=$output/entitlements.plist
cp app/src-tauri/entitlements.plist "$entitlements"
if [[ -n $profile ]]; then
  cp "$profile" "$app/Contents/embedded.provisionprofile"
  details=$output/profile.plist
  security cms -D -i "$profile" > "$details"
  team=$(/usr/libexec/PlistBuddy -c 'Print :TeamIdentifier:0' "$details")
  rm "$details"
  /usr/libexec/PlistBuddy \
    -c "Add :com.apple.application-identifier string $team.org.hardpause.app" \
    -c "Add :com.apple.developer.team-identifier string $team" \
    -c 'Add :keychain-access-groups array' \
    -c "Add :keychain-access-groups:0 string $team.org.hardpause.screen-time-backup" \
    "$entitlements"
fi

# Apple gives a timestamp only to its own identities.
timestamp=--timestamp
[[ $identity == 'Developer ID'* ]] || timestamp=--timestamp=none
sign() { codesign --force --options runtime $timestamp --sign "$identity" "$@"; }
# The service checks these identifiers before it answers.
for name in hard-pause-service hard-pause; do
  sign --identifier "$name" "$app/Contents/MacOS/$name"
done
sign --identifier org.hardpause.app --entitlements "$entitlements" "$app"
rm "$entitlements"
codesign --verify --deep --strict "$app"
echo "Built $app"
