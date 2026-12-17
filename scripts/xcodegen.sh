#!/bin/bash
# Runs the pinned XcodeGen. Every version writes the project differently, so all
# machines and CI must generate it with this one.
set -euo pipefail

version=2.49.1
sha256=85a9fc411a8d0c1679093b9cd56f6cc4d6b360758eb8a0819cc730e10730f63b
repo_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
tool="$repo_root/build/tools/xcodegen-$version"

if [[ ! -x "$tool/bin/xcodegen" ]]; then
    download=$(mktemp -d "${TMPDIR:-/tmp}/xcodegen.XXXXXXXX")
    trap 'rm -rf "$download"' EXIT
    curl --fail --silent --show-error --location --retry 3 \
        "https://github.com/yonaskolb/XcodeGen/releases/download/$version/xcodegen.zip" -o "$download/xcodegen.zip"
    echo "$sha256  $download/xcodegen.zip" | shasum -a 256 -c - >/dev/null
    unzip -q "$download/xcodegen.zip" -d "$download"
    rm -rf "$tool"
    mkdir -p "$(dirname "$tool")"
    mv "$download/xcodegen" "$tool"
fi
exec "$tool/bin/xcodegen" "$@"
