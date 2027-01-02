#!/bin/bash
# Finishes a release on the Mac that has the signing keys: builds the Mac app, signs the
# updates and publishes. Run it after the Release workflow, which makes the draft with the
# Windows installer and the Linux package.
#
#   release.sh vMAJOR.MINOR.PATCH
#
# IDENTITY and PROFILE select another signing identity and provisioning profile. With a
# Developer ID identity, set NOTARY_PROFILE to the saved `notarytool` credentials.
set -euo pipefail
cd "$(dirname "$0")/../.."
fail() { echo "$*" >&2; exit 1; }
tag=${1:-}
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'Usage: release.sh vMAJOR.MINOR.PATCH'
version=${tag#v}
[[ -z $(git status --porcelain) ]] || fail 'Commit all changes first'
[[ $(git ls-remote origin "refs/tags/$tag^{}" "refs/tags/$tag" | awk 'END {print $1}') == $(git rev-parse HEAD) ]] ||
  fail "Check out the commit of the pushed tag $tag"
[[ $(jq -r .version desktop/app/src-tauri/tauri.conf.json) == "$version" ]] || fail 'Tag and app version differ'
[[ $(gh release view "$tag" --json isDraft --jq .isDraft) == true ]] || fail "Run the Release workflow for $tag first"

identity=${IDENTITY:-$(security find-identity -v -p codesigning | sed -nE 's/^.*"(Apple Development: [^"]+)".*$/\1/p')}
[[ -n $identity && $identity != *$'\n'* ]] || fail 'Expected one Apple Development identity. Set IDENTITY.'
profile=${PROFILE:-}
if [[ -z $profile ]]; then
  # The newest team profile that Xcode made for this Mac.
  while IFS= read -r file; do
    if grep -qF 'Mac Team Provisioning Profile: *' <<< "$(security cms -D -i "$file" 2> /dev/null)"; then
      profile=$file
      break
    fi
  done < <(ls -t "$HOME/Library/Developer/Xcode/UserData/Provisioning Profiles/"*.provisionprofile)
fi
[[ -n $profile ]] || fail 'No provisioning profile found. Set PROFILE.'

out=$PWD/build/release/$tag
[[ ! -e $out ]] || fail "$out exists already"
(cd desktop/app/ui && npm ci)
HARD_PAUSE_UPDATE_PUBKEY=$(cat desktop/update-key.pub) \
  HARD_PAUSE_RELEASE_VERSION=$version HARD_PAUSE_RELEASE_BUILD=$(git rev-list --count HEAD) \
  desktop/scripts/build-mac.sh "$identity" "$out" "$profile"
archive=$out/HardPause_${version}_macos.zip
pack() { ditto -c -k --keepParent "$out/HardPause.app" "$archive"; }
pack
if [[ $identity == 'Developer ID'* ]]; then
  xcrun notarytool submit "$archive" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$out/HardPause.app"
  pack
fi
files=$out/files
mkdir "$files"
mv "$archive" "$files/"
gh release download "$tag" --pattern "HardPause_${version}_x64-setup.exe" \
  --pattern "HardPause_${version}_amd64.deb" --dir "$files"
# macOS can ask for permission to read the key.
security find-generic-password -s https://sparkle-project.org -a hard-pause -w |
  node desktop/scripts/sign-updates.mjs "$files" "$version"
# The website links to these names.
cp "$files/HardPause_${version}_macos.zip" "$files/HardPause-macOS.zip"
cp "$files/HardPause_${version}_x64-setup.exe" "$files/HardPause-Windows-setup.exe"
cp "$files/HardPause_${version}_amd64.deb" "$files/HardPause-Linux.deb"
gh release upload "$tag" "$files"/*.zip "$files"/*.sig "$files/latest.json" \
  "$files/HardPause-Windows-setup.exe" "$files/HardPause-Linux.deb"
gh release edit "$tag" --draft=false --latest
echo "Hard Pause $version is published."
