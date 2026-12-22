#!/bin/bash
set -euo pipefail

repo_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cargo=${HARD_PAUSE_CARGO:-}
if [[ -z "$cargo" ]]; then
    cargo=$(command -v cargo || true)
fi
if [[ -z "$cargo" && -x "$HOME/.cargo/bin/cargo" ]]; then
    cargo="$HOME/.cargo/bin/cargo"
fi
[[ -n "$cargo" ]] || { echo 'Rust cargo is required to build Hard Pause' >&2; exit 1; }

platform=${PLATFORM_NAME:?Xcode PLATFORM_NAME is required}
read -r -a architectures <<< "${ARCHS:?Xcode ARCHS is required}"
[[ ${#architectures[@]} -gt 0 ]] || { echo 'Xcode ARCHS is empty' >&2; exit 1; }

target_for() {
    case "$platform:$1" in
        macosx:arm64) echo aarch64-apple-darwin ;;
        macosx:x86_64) echo x86_64-apple-darwin ;;
        *) echo "Unsupported Rust core target: $platform:$1" >&2; return 1 ;;
    esac
}

export CARGO_TARGET_DIR="${HARD_PAUSE_RUST_TARGET_DIR:-$repo_root/build/rust-target}"
output_dir="$repo_root/build/rust-core/$platform"
mkdir -p "$output_dir"
temporary=
trap '[[ -z "$temporary" ]] || rm -f "$temporary"' EXIT

# Builds core/<crate> for every architecture into one static library.
build_library() {
    local crate=$1 name=$2 arch target
    local libraries=()
    for arch in "${architectures[@]}"; do
        target=$(target_for "$arch")
        "$cargo" build --manifest-path "$repo_root/core/$crate/Cargo.toml" \
            --locked --release --target "$target" --quiet
        libraries+=("$CARGO_TARGET_DIR/$target/release/$name.a")
    done
    temporary=$(/usr/bin/mktemp "$output_dir/$name.XXXXXXXX")
    if [[ ${#libraries[@]} -eq 1 ]]; then
        /bin/cp "${libraries[0]}" "$temporary"
    else
        /usr/bin/lipo -create "${libraries[@]}" -output "$temporary"
    fi
    /bin/mv -f "$temporary" "$output_dir/$name.a"
    temporary=
}

build_library rust libhard_pause_core
# The service links this one. It contains the portable core.
build_library sync libhard_pause_sync
