#!/usr/bin/env bash
# M17 Internet scenarios (Phase 4 plan P-5, Decisions TEST-012): every peer
# in its own home network behind its own NAT router, a relay on a shared
# "Internet" network, nothing reaching the real Internet.
#
#   control   negative controls: with the relay stopped the host reports
#             INVITE_NOT_READY; a game that cannot finish is a failure
#   smoke     the topology itself, before any TurnNet traffic
#   direct    easy NATs at each count: every link ends on a direct
#             (hole-punched) path
#   relayed   strict NATs (UDP blocked) at each count: every link stays on
#             the relay, none is ever direct
#   mixed     4 peers, homes 1-2 easy and 3-4 strict: links between the easy
#             homes go direct, every link touching a strict home is relayed
#
# Each game: the host creates the session and an invite (made once it has
# reached the relay), every other peer joins by invite, all play the counter
# game in turn order, and the host ends it. A game passes when every peer
# ends with `ENDED Ended` and prints the same DONE line.
#
# Usage: docker/internet.sh [control|smoke|direct|relayed|mixed]... [-- counts...]
#   default: control smoke direct relayed mixed, counts 2 4 8
set -euo pipefail
source "$(dirname "$0")/lib.sh"
trap tn_down EXIT

FAILS=0
check() { # check "what" command...
  local what=$1; shift
  if "$@"; then echo "  ok   $what"; else echo "  FAIL $what"; FAILS=$((FAILS + 1)); fi
}

relay_args() { echo --relay "$TN_RELAY_URL" --relay-cert "$TN_RELAY_CERT"; }

all_ended() { # n
  local i
  for ((i = 1; i <= $1; i++)); do
    tn_peer_wait "$i" 180 "ENDED\|FAIL" || { echo "    peer $i: no result"; return 1; }
    tn_peer_log "$i" | grep -qx "ENDED Ended" || {
      echo "    peer $i:"; tn_peer_log "$i" | grep -v '^INVITE \|^MOVE' | sed 's/^/      /'; return 1; }
  done
}

same_done() { # n moves
  local n=$1 moves=$2 i lines
  lines=$(for ((i = 1; i <= n; i++)); do tn_peer_log "$i" | grep '^DONE'; done)
  [[ $(grep -c . <<<"$lines") == "$n" ]] || { echo "    expected $n DONE lines"; return 1; }
  [[ $(sort -u <<<"$lines" | wc -l) == 1 ]] || { echo "    peers disagree:"; sort -u <<<"$lines" | sed 's/^/      /'; return 1; }
  grep -q "^DONE counter=$moves " <<<"$lines" || { echo "    $lines"; return 1; }
}

# Field $2 of peer $1's PATHS line.
paths_field() { tn_peer_log "$1" | sed -n "s/^PATHS .*$2=\([0-9]*\).*/\1/p"; }

# Every peer's last paths: $2 direct and $3 relayed members.
paths_are() { # n direct relayed
  local i d r
  for ((i = 1; i <= $1; i++)); do
    d=$(paths_field "$i" direct_last); r=$(paths_field "$i" relayed_last)
    [[ $d == "$2" && $r == "$3" ]] || { echo "    peer $i: $(tn_peer_log "$i" | grep '^PATHS')"; return 1; }
  done
}

never_direct() { # n
  local i
  for ((i = 1; i <= $1; i++)); do
    [[ $(paths_field "$i" direct_max) == 0 ]] || { echo "    peer $i: $(tn_peer_log "$i" | grep '^PATHS')"; return 1; }
  done
}

# Host in home 1, joiners in homes 2..n. Long enough for every pair to punch.
game() { # n
  local n=$1 i inv moves=$(($1 * 4))
  tn_peer_run 1 host --players "$n" --moves "$moves" --move-delay 300 $(relay_args) \
    --invite-out /tmp/invite --timeout 150
  tn_peer_wait 1 45 INVITE || { echo "    host gave no invite:"; tn_peer_log 1 | sed 's/^/      /'; return 1; }
  inv=$(tn_exec 1 cat /tmp/invite)
  for ((i = 2; i <= n; i++)); do
    tn_peer_run "$i" join --invite "$inv" --moves "$moves" --move-delay 300 $(relay_args) --timeout 150
  done
  all_ended "$n" && same_done "$n" "$moves"
}

control() {
  echo "== negative controls"
  # No relay: the host must not make an invite, and must say so.
  tn_inet_topology 2 easy easy
  docker stop tn-relay >/dev/null
  tn_peer_run 1 host --players 2 --moves 4 $(relay_args) --invite-wait 3000 --timeout 30
  check "with no relay the host reports INVITE_NOT_READY and no invite" \
    bash -c "source '$TN_DIR/lib.sh'; tn_peer_wait 1 20 'FAIL' && tn_peer_log 1 | grep -q '^INVITE_NOT_READY direct=true' && ! tn_peer_log 1 | grep -q '^INVITE [0-9a-f]'"
  tn_down
  # A peer dies mid-game: the host must report FAIL, not ENDED.
  tn_inet_topology 2 easy easy
  # --remove-after past the timeout: the host keeps waiting for the dead peer
  # instead of removing it and finishing alone.
  tn_peer_run 1 host --players 2 --moves 1000 $(relay_args) --invite-out /tmp/invite \
    --timeout 25 --remove-after 60
  local ok=1 inv
  tn_peer_wait 1 45 INVITE || ok=0
  if (( ok )); then
    inv=$(tn_exec 1 cat /tmp/invite)
    tn_peer_run 2 join --invite "$inv" --moves 1000 $(relay_args) --timeout 25
    tn_peer_wait 2 30 READY || ok=0
    tn_kill 2
    tn_peer_wait 1 40 "ENDED\|FAIL" || ok=0
    tn_peer_log 1 | grep -q '^FAIL' && ! tn_peer_log 1 | grep -q '^ENDED' || ok=0
  fi
  check "a game that cannot finish is reported as a failure" test "$ok" = 1
  tn_down
}

smoke() {
  echo "== topology smoke test (4 homes)"
  tn_inet_topology 4 easy easy strict strict
  local i j ok=1
  for ((i = 1; i <= 4; i++)); do tn_reaches_relay "$i" || { echo "    peer $i cannot reach the relay"; ok=0; }; done
  check "every peer reaches the relay through its router" test "$ok" = 1
  ok=1
  for ((i = 1; i <= 4; i++)); do for ((j = 1; j <= 4; j++)); do
    (( i == j )) && continue
    tn_reaches_home "$i" "$j" && { echo "    peer $i reaches home $j's private address"; ok=0; }
  done; done
  check "no peer reaches another home's private address" test "$ok" = 1
  ok=1
  for ((i = 1; i <= 4; i++)); do (( $(tn_nat_packets "$i") > 0 )) || { echo "    router $i masqueraded nothing"; ok=0; }; done
  check "every peer's traffic went through its NAT" test "$ok" = 1
  ok=1
  for ((i = 1; i <= 4; i++)); do
    tn_exec "$i" ping -c1 -W1 1.1.1.1 >/dev/null 2>&1 && { echo "    peer $i reaches the real Internet"; ok=0; }
  done
  check "nothing reaches the real Internet" test "$ok" = 1
  tn_down
}

direct() { # n
  echo "== $1 peers behind easy NATs"
  tn_inet_topology "$1"
  check "the game ends cleanly and all agree" game "$1"
  check "every link ends on a direct path" paths_are "$1" $(($1 - 1)) 0
  tn_down
}

relayed() { # n
  local kinds=() i
  for ((i = 1; i <= $1; i++)); do kinds+=(strict); done
  echo "== $1 peers behind strict NATs (UDP blocked)"
  tn_inet_topology "$1" "${kinds[@]}"
  check "the game ends cleanly and all agree" game "$1"
  check "every link stays on the relay" paths_are "$1" 0 $(($1 - 1))
  check "no link was ever direct" never_direct "$1"
  tn_down
}

mixed() {
  echo "== 4 peers: homes 1-2 easy, 3-4 strict"
  tn_inet_topology 4 easy easy strict strict
  check "the game ends cleanly and all agree" game 4
  local ok=1
  for i in 1 2; do
    [[ $(paths_field "$i" direct_last) == 1 && $(paths_field "$i" relayed_last) == 2 ]] ||
      { echo "    peer $i: $(tn_peer_log "$i" | grep '^PATHS')"; ok=0; }
  done
  for i in 3 4; do
    [[ $(paths_field "$i" direct_max) == 0 && $(paths_field "$i" relayed_last) == 3 ]] ||
      { echo "    peer $i: $(tn_peer_log "$i" | grep '^PATHS')"; ok=0; }
  done
  check "easy-easy links go direct, every link to a strict home is relayed" test "$ok" = 1
  tn_down
}

scenarios=()
counts=()
while (( $# )); do
  if [[ $1 == -- ]]; then shift; counts=("$@"); break; fi
  scenarios+=("$1"); shift
done
(( ${#scenarios[@]} )) || scenarios=(control smoke direct relayed mixed)
(( ${#counts[@]} )) || counts=(2 4 8)

tn_down
tn_build_peer
for s in "${scenarios[@]}"; do
  case $s in
    control | smoke | mixed) "$s" ;;
    direct | relayed) for n in "${counts[@]}"; do "$s" "$n"; done ;;
    *) echo "unknown scenario $s"; exit 2 ;;
  esac
done
if (( FAILS )); then echo "internet: $FAILS check(s) failed"; exit 1; fi
echo "internet: all checks passed"
