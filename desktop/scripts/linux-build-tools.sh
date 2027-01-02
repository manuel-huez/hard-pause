#!/bin/bash
# Installs what build-linux.sh needs in an empty `ubuntu:22.04` container, as on GitHub.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends build-essential ca-certificates curl jq \
  libayatana-appindicator3-dev librsvg2-dev libwebkit2gtk-4.1-dev libxdo-dev pkg-config
curl -fsS https://sh.rustup.rs | sh -s -- -y --profile minimal --component clippy
[[ -z ${GITHUB_PATH:-} ]] || echo "$HOME/.cargo/bin" >> "$GITHUB_PATH"
