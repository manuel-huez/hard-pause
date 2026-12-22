#!/bin/bash
# Builds the Mac app of a release on this Mac, where its signing identity is, and puts it in
# a draft GitHub release. The Release workflow then adds Windows and publishes both.
#
#   HARD_PAUSE_UPDATE_PUBKEY=<key> release-mac.sh vMAJOR.MINOR.PATCH
#
# IDENTITY and PROFILE select another signing identity and provisioning profile. With a
# Developer ID identity, set NOTARY_PROFILE to the saved `notarytool` credentials.
set -euo pipefail
cd "$(dirname "$0")/../.."
fail() { echo "$*" >&2; exit 1; }
tag=${1:-}
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'Usage: release-mac.sh vMAJOR.MINOR.PATCH'
version=${tag#v}
[[ -n ${HARD_PAUSE_UPDATE_PUBKEY:-} ]] || fail 'Set HARD_PAUSE_UPDATE_PUBKEY: without it the app cannot update.'
[[ -z $(git status --porcelain) ]] || fail 'Commit all changes first'
[[ $(git ls-remote origin "refs/tags/$tag^{}" "refs/tags/$tag" | awk 'END {print $1}') == $(git rev-parse HEAD) ]] ||
  fail "Check out the commit of the pushed tag $tag"
[[ $(jq -r .version desktop/app/src-tauri/tauri.conf.json) == "$version" ]] || fail 'Tag and app version differ'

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
gh release create "$tag" "$archive" --draft --verify-tag --title "Hard Pause $version" --generate-notes
echo "Now run the Release workflow for $tag."
