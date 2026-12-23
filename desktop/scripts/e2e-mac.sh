#!/bin/bash
# End-to-end test of the installed Hard Pause service on a throwaway Mac.
#
#   e2e-mac.sh <HardPause.app>
#
# Installs the app as root, then checks one plan from its start to its full unlock, a
# second install while the plan is active, and the uninstall. It changes /etc/hosts, the
# packet filter and launchd jobs, so it runs ONLY on a CI runner.
set -euo pipefail
[[ ${CI:-} == true ]] || { echo 'Run this only on a CI runner.' >&2; exit 1; }
app=$1
domain=e2e-blocked.example address=203.0.113.7 delay=60
tools=/Library/PrivilegedHelperTools/HardPause
data='/Library/Application Support/HardPause'
cli=$tools/hard-pause
service=$tools/HardPause.app/Contents/MacOS/hard-pause-service

step() { echo "==> $*"; }
ok() { echo "    ok: $1"; }
# check <message> <command>...
check() { local message=$1; shift; "$@" || { echo "FAILED: $message" >&2; exit 1; }; ok "$message"; }
refused() { ! "$@" > /dev/null 2>&1; }
# wait_for <seconds> <message> <command>...
wait_for() {
  local end=$((SECONDS + $1)) message=$2; shift 2
  until "$@" > /dev/null 2>&1; do
    ((SECONDS < end)) || { echo "FAILED after the wait: $message" >&2; exit 1; }
    sleep 0.5
  done
  ok "$message"
}
exits() { local expected=$1 code=0; shift; "$@" || code=$?; [[ $code == "$expected" ]]; }

plan() { "$cli" list | jq -e ".blocks[] | select(.draft.name == \"E2E plan\") | $1"; }
phase_is() { [[ $(plan ".phase | keys[0]") == "\"$1\"" ]]; }
hosts_on() { grep -qE "^0\.0\.0\.0[[:space:]]+$domain" /etc/hosts && grep -qE "^::[[:space:]]+$domain" /etc/hosts; }
hosts_off() { ! grep -q "$domain" /etc/hosts && ! grep -q 'BEGIN HARD PAUSE' /etc/hosts; }
filter() { sudo pfctl -a com.apple/hard-pause -sr 2> /dev/null; sudo pfctl -a com.apple/hard-pause -s Tables 2> /dev/null; }
filter_on() { [[ -n $(filter) ]]; }
filter_off() { [[ -z $(filter) ]]; }
resolves_to_nothing() { grep -qE 'ip_address: 0\.0\.0\.0|ipv6_address: ::' <<< "$(dscacheutil -q host -a name "$domain")"; }
running() { grep -q 'state = running' <<< "$(sudo launchctl print system/org.hardpause.service)"; }

diagnose() {
  local code=$?
  ((code == 0)) && return
  echo '==> Diagnostics'
  "$cli" list || true
  sudo launchctl print system/org.hardpause.service || true
  cat /etc/hosts
  sudo pfctl -sr || true
  filter || true
  sudo ls -la "$tools" "$data" || true
  log show --last 10m --style compact --predicate 'process == "hard-pause-service"' | tail -60 || true
}
trap diagnose EXIT

step 'Check the machine'
check 'no Hard Pause service exists yet' test ! -e /Library/LaunchDaemons/org.hardpause.service.plist
check 'the hosts file has no Hard Pause section yet' hosts_off

step 'Install'
sudo "$app/Contents/MacOS/hard-pause-service" install --enroll-uid "$(id -u)"
check 'the service runs' running
check 'only root can change the installed app' refused touch "$tools/HardPause.app/Contents/test"
wait_for 15 'the command line reaches the service' "$cli" list
check 'there are no plans' test "$("$cli" list | jq '.blocks | length')" = 0

step 'Create and start a plan'
"$cli" create - > /dev/null <<JSON
{"draft": {"name": "E2E plan", "protectionMode": "softLock",
  "rules": {"blockedDomains": ["$domain", "$address"], "blockedAdultDomains": [], "blockedURLPatterns": []},
  "breakDelay": $delay, "fullUnlockDelay": $delay, "breakDuration": $delay}}
JSON
id=$(plan .id | tr -d '"')
"$cli" activate "$id" "$(plan .revision)" > /dev/null
check 'the plan is active' phase_is active

step 'Check the rules'
wait_for 10 "the hosts file blocks $domain" hosts_on
wait_for 10 "$domain resolves to nothing" resolves_to_nothing
wait_for 10 'the packet filter has the address rule' filter_on

step 'Check that changes are repaired'
sudo sed -i '' "/$domain/d" /etc/hosts
wait_for 10 'the service restores the hosts file' hosts_on
# The service does not watch the packet filter. It loads the rules again when it starts.
sudo pfctl -a com.apple/hard-pause -F rules 2> /dev/null
check 'the packet filter rule is gone' filter_off
sudo pkill -9 -x hard-pause-service
wait_for 20 'the service starts again' running
wait_for 15 'the plan is still active' phase_is active
wait_for 10 'the service restores the packet filter' filter_on

step 'Install again while the plan is active'
sudo "$app/Contents/MacOS/hard-pause-service" install --enroll-uid "$(id -u)"
check 'the plan is still active' phase_is active
check 'the hosts file still blocks' hosts_on

step 'Check that uninstall is refused'
check 'the command line refuses' exits 3 "$cli" can-uninstall
check 'the service refuses' exits 3 sudo "$service" uninstall
check 'the service still runs' running

step 'End the plan'
"$cli" end "$id" > /dev/null
started=$SECONDS
sleep 10
check 'the plan waits' phase_is waitingForFullUnlock
check 'the rules stay while it waits' hosts_on
wait_for $((delay + 30)) 'the plan ends' phase_is inactive
check 'the wait was complete' test $((SECONDS - started)) -ge $((delay - 5))
wait_for 10 'the hosts file is clean' hosts_off
wait_for 10 'the packet filter is clean' filter_off

step 'Uninstall'
check 'the command line agrees' "$cli" can-uninstall
sudo "$service" uninstall
check 'the programs are gone' test ! -e "$tools"
check 'the state is gone' sudo test ! -e "$data"
check 'the jobs are gone' test ! -e /Library/LaunchDaemons/org.hardpause.service.plist -a ! -e /Library/LaunchAgents/org.hardpause.app.plist
check 'the hosts file is clean' hosts_off
echo 'End-to-end test passed.'
