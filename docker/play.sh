#!/usr/bin/env bash
# M10 multi-process scenario (plan P-6, Decisions TEST-010): one turnnet-peer
# process per container on a Docker network with no Internet route.
#
# For each player count: the host creates a session and an invite, every
# other peer joins by invite, all play the counter game in turn order (3
# moves each), the host ends the session. Passes when every peer ends with
# `ENDED Ended` and all peers print the same DONE line (same counter, commit
# index, state version and commit hash). Each count runs on a clean network
# and again with netem delay and loss on every peer.
#
# Usage: docker/play.sh [players...]   (default: 2 4 8)
set -euo pipefail
source "$(dirname "$0")/lib.sh"
export TN_INTERNAL=1
trap tn_down EXIT

FAILS=0
check() { # check "what" command...
  local what=$1; shift
  if "$@"; then echo "  ok   $what"; else echo "  FAIL $what"; FAILS=$((FAILS + 1)); fi
}
not() { ! "$@"; }

all_ended() { # n
  local i
  for ((i = 1; i <= $1; i++)); do
    tn_peer_wait "$i" 150 "ENDED\|FAIL" || { echo "    peer $i: no result"; return 1; }
    tn_peer_log "$i" | grep -qx "ENDED Ended" || {
      echo "    peer $i:"; tn_peer_log "$i" | grep -v '^INVITE' | sed 's/^/      /'; return 1; }
  done
}

same_done() { # n moves
  local n=$1 moves=$2 i lines
  lines=$(for ((i = 1; i <= n; i++)); do tn_peer_log "$i" | grep '^DONE'; done)
  [[ $(grep -c . <<<"$lines") == "$n" ]] || { echo "    expected $n DONE lines"; return 1; }
  [[ $(sort -u <<<"$lines" | wc -l) == 1 ]] || { echo "    peers disagree:"; sort -u <<<"$lines" | sed 's/^/      /'; return 1; }
  grep -q "^DONE counter=$moves " <<<"$lines" || { echo "    $lines"; return 1; }
}

play() { # n "netem args or empty"
  local n=$1 netem=$2 i inv moves=$(($1 * 3))
  tn_up "$n"
  if [[ -n $netem ]]; then for ((i = 1; i <= n; i++)); do tn_netem "$i" $netem; done; fi
  tn_peer_run 1 host --players "$n" --moves "$moves" --bind 0.0.0.0:7000 \
    --invite-out /tmp/invite --timeout 120
  tn_peer_wait 1 20 INVITE || { echo "  FAIL host gave no invite"; tn_peer_log 1; FAILS=$((FAILS + 1)); tn_down; return; }
  inv=$(tn_exec 1 cat /tmp/invite)
  for ((i = 2; i <= n; i++)); do
    tn_peer_run "$i" join --invite "$inv" --moves "$moves" --bind 0.0.0.0:7000 --timeout 120
  done
  check "every peer ends cleanly" all_ended "$n"
  check "all $n peers agree on the final head ($moves moves)" same_done "$n" "$moves"
  tn_down
}

# Negative control: a peer dies mid-game, so the game cannot finish. The host
# must report FAIL (not ENDED), and the checks above must not pass.
control() {
  local inv
  tn_up 2
  tn_peer_run 1 host --players 2 --moves 1000 --bind 0.0.0.0:7000 --invite-out /tmp/invite --timeout 15
  tn_peer_wait 1 20 INVITE || return 1
  inv=$(tn_exec 1 cat /tmp/invite)
  tn_peer_run 2 join --invite "$inv" --moves 1000 --bind 0.0.0.0:7000 --timeout 15
  tn_peer_wait 2 20 READY || return 1
  tn_kill 2
  tn_peer_wait 1 30 "ENDED\|FAIL" || return 1
  tn_peer_log 1 | grep -q '^FAIL' && ! tn_peer_log 1 | grep -q '^ENDED' && ! same_done 2 1000 >/dev/null
  local rc=$?
  tn_down
  return $rc
}

counts=("$@")
(( ${#counts[@]} )) || counts=(2 4 8)
tn_build_peer
echo "== negative control"
check "a game that cannot finish is reported as a failure" control
for n in "${counts[@]}"; do
  echo "== $n peers"
  tn_up 2
  check "the network has no Internet route" not tn_exec 1 ping -c1 -W1 1.1.1.1 2>/dev/null
  tn_down
  play "$n" ""
  echo "== $n peers, netem delay 40ms loss 2%"
  play "$n" "delay 40ms loss 2%"
done

if (( FAILS )); then echo "play: $FAILS check(s) failed"; exit 1; fi
echo "play: all checks passed"
