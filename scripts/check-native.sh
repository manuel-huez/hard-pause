#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v cargo >/dev/null 2>&1; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

# CI runs these actions on separate runners and supplies result bundle paths.
case ${1:-all} in
    macos)
        shift
        exec xcodebuild -project macos/HardPause.xcodeproj -scheme HardPause \
            -destination 'platform=macOS' -derivedDataPath build/macos \
            CODE_SIGNING_ALLOWED=NO SWIFT_TREAT_WARNINGS_AS_ERRORS=YES "$@" test
        ;;
    ios)
        device_id=${2:?Expected a simulator ID}
        shift 2
        exec xcodebuild -project ios/HardPause.xcodeproj -scheme HardPause \
            -destination "platform=iOS Simulator,id=$device_id" -derivedDataPath build/ios \
            CODE_SIGNING_ALLOWED=YES CODE_SIGN_IDENTITY=- SWIFT_TREAT_WARNINGS_AS_ERRORS=YES "$@" test
        ;;
    ios-device)
        exec xcodebuild -project ios/HardPause.xcodeproj -scheme HardPause \
            -destination 'generic/platform=iOS' -derivedDataPath build/ios-device \
            CODE_SIGNING_ALLOWED=NO SWIFT_TREAT_WARNINGS_AS_ERRORS=YES build
        ;;
    all) ;;
    *) echo "Unknown native check: $1" >&2; exit 2 ;;
esac

bash scripts/check-swift-deprecations.sh
xcrun swift-format lint --strict --recursive ios/App ios/Shared ios/Extensions ios/Tests ios/UITests macos/App macos/BrowserWorker macos/Core macos/Service macos/CLI macos/Tests macos/ServiceTests
cargo fmt --manifest-path core/rust/Cargo.toml --check
cargo clippy --manifest-path core/rust/Cargo.toml --locked --all-targets -- -D warnings
cargo test --manifest-path core/rust/Cargo.toml --locked
xcodegen generate --spec ios/project.yml
xcodegen generate --spec macos/project.yml
python3 scripts/check-project-settings.py
python3 scripts/test_project_settings.py

device_id=$(python3 scripts/select-simulator.py)
scripts/check-native.sh ios "$device_id" &
ios_pid=$!
trap 'wait "$ios_pid"' EXIT
scripts/check-native.sh macos
scripts/check-native.sh ios-device
trap - EXIT
wait "$ios_pid"
