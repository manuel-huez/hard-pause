#!/bin/bash
# Builds the Linux package in a folder.
#
#   build-linux.sh <output folder>
#
# A package works ONLY on systems with the same glibc as this one or a newer one. Releases
# are built on Ubuntu 22.04. Run `npm ci` in `app/ui` first.
set -euo pipefail
mkdir -p "$1"
output=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
# All three programs show this version, and updates compare it.
HARD_PAUSE_RELEASE_VERSION=${HARD_PAUSE_RELEASE_VERSION:-$(jq -r .version app/src-tauri/tauri.conf.json)}
export HARD_PAUSE_RELEASE_VERSION HARD_PAUSE_RELEASE_BUILD=${HARD_PAUSE_RELEASE_BUILD:-1}
target=x86_64-unknown-linux-gnu
target_dir=$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)

cargo build --locked --release -p hard-pause-service -p hard-pause-cli
mkdir -p app/src-tauri/binaries
for name in hard-pause-service hard-pause; do
  install -m 755 "$target_dir/release/$name" "app/src-tauri/binaries/$name-$target"
done
(cd app && ui/node_modules/.bin/tauri build --bundles deb --config "{\"version\":\"$HARD_PAUSE_RELEASE_VERSION\"}")
name=HardPause_${HARD_PAUSE_RELEASE_VERSION}_amd64.deb
cp "$target_dir/release/bundle/deb/$name" "$output/"
echo "Built $output/$name"
