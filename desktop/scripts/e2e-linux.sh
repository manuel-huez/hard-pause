#!/bin/bash
# End-to-end test of the installed Hard Pause service on a throwaway Linux machine.
#
#   e2e-linux.sh <HardPause_<version>_amd64.deb>
#
# Installs the package, then checks one plan from its start to its full unlock, a second
# install while the plan is active, and the removal. It changes /etc/hosts, the packet
# filter and systemd units, so it runs ONLY on a CI runner.
set -euo pipefail
[[ ${CI:-} == true ]] || { echo 'Run this only on a CI runner.' >&2; exit 1; }
package=$(realpath "$1")
domain=e2e-blocked.example address=203.0.113.7 delay=60
unit=hard-pause.service data=/var/lib/hard-pause secrets=/etc/hard-pause
cli=/usr/bin/hard-pause service=/usr/bin/hard-pause-service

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
filter_on() { sudo nft list table inet hard_pause | grep -qF "$address"; }
filter_off() { refused sudo nft list table inet hard_pause; }
resolves_to_nothing() { getent ahosts "$domain" | grep -qE '^(0\.0\.0\.0|::) '; }
running() { systemctl is-active --quiet "$unit"; }
main_pid() { systemctl show --value --property MainPID "$unit"; }
restarted() { running && [[ $(main_pid) != "$1" ]]; }
apt_install() { sudo DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 apt-get install -y --reinstall "$package" > /dev/null; }
apt_remove() { sudo DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 apt-get remove -y hard-pause; }

diagnose() {
  local code=$?
  ((code == 0)) && return
  echo '==> Diagnostics'
  "$cli" list || true
  systemctl status "$unit" --no-pager || true
  cat /etc/hosts
  sudo nft list ruleset || true
  sudo ls -la "$data" "$secrets" /run/hard-pause || true
  sudo journalctl --unit "$unit" --no-pager --lines 60 || true
}
trap diagnose EXIT

step 'Check the machine'
check 'no Hard Pause service exists yet' refused systemctl cat "$unit"
check 'the hosts file has no Hard Pause section yet' hosts_off

step 'Install'
sudo apt-get update > /dev/null
apt_install
check 'the service waits for the setup' refused running
sudo "$service" install --enroll-uid "$(id -u)"
check 'the service runs' running
check 'only root can read the state' refused ls "$data"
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
sudo sed -i "/$domain/d" /etc/hosts
wait_for 10 'the service restores the hosts file' hosts_on
# The service does not watch the packet filter. It loads the rules again when it starts.
sudo nft delete table inet hard_pause
pid=$(main_pid)
sudo kill -9 "$pid"
wait_for 20 'the service starts again' restarted "$pid"
wait_for 15 'the plan is still active' phase_is active
wait_for 10 'the service restores the packet filter' filter_on

step 'Check that administrators cannot stop it by mistake'
check 'systemctl stop is refused' refused sudo systemctl stop "$unit"
sudo systemctl disable "$unit" > /dev/null 2>&1 || true
check 'the service still starts at boot' grep -qF "$unit" <<< "$(systemctl show --value --property Wants multi-user.target)"
check 'the service still runs' running

step 'Install again while the plan is active'
pid=$(main_pid)
apt_install
wait_for 20 'the new service runs' restarted "$pid"
wait_for 15 'the plan is still active' phase_is active
check 'the hosts file still blocks' hosts_on

step 'Check that the removal is refused'
check 'the command line refuses' exits 3 "$cli" can-uninstall
check 'the service refuses' exits 3 sudo "$service" uninstall
check 'the package manager refuses' refused apt_remove
check 'the service still runs' running
check 'the package is still installed' test -x "$service"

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
apt_remove > /dev/null
check 'the programs are gone' test ! -e "$service"
check 'the state is gone' sudo test ! -e "$data" -a ! -e "$secrets"
check 'the service is gone' refused systemctl cat "$unit"
check 'the hosts file is clean' hosts_off
echo 'End-to-end test passed.'
