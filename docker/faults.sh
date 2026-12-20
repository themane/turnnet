#!/usr/bin/env bash
# M11 multi-process fault scenarios (plan §7, Decisions TEST-010): one
# turnnet-peer process per container, network with no Internet route.
#
# Every peer saves its recovery blob to /tmp/blob (kept across a container
# restart). Scenarios, at each player count:
#   restart  a member is killed mid-game and restarted from its blob
#   hostkill the host is killed for good; the others elect a new host, which
#            removes the dead one after 10 s, and finish (2 players: the host
#            restarts from its blob instead, since one survivor cannot elect)
#   cut      a member is cut off from everyone for 3 s, then healed
#   isolate  the host is cut off from everyone for 20 s (past the election
#            timeout), then healed: the others elect; the old host follows
#   move     a member's address changes (it leaves the first network and
#            keeps only its address on a second one) in the middle of a game
#   big      1 MiB states under a 20 Mbit/s limit (2 peers: also 16 MiB at
#            50 Mbit/s); no false host change while states stream in
# Each passes when every surviving peer ends with `ENDED Ended` and all of
# them print the same DONE line.
#
# Usage: docker/faults.sh [scenario...] [-- players...]
#   default: all scenarios at 2 4 8 players
set -euo pipefail
source "$(dirname "$0")/lib.sh"
export TN_INTERNAL=1
trap tn_down EXIT

# Thinking time per move (ms), so each fault lands mid-game.
DELAY=${TN_MOVE_DELAY:-300}

FAILS=0
check() { # check "what" command...
  local what=$1; shift
  if "$@"; then echo "  ok   $what"; else echo "  FAIL $what"; FAILS=$((FAILS + 1)); fi
}

# Every peer in the list ends cleanly, and they all agree on the final head.
all_agree() { # moves peers...
  local moves=$1 i lines; shift
  for i in "$@"; do
    tn_peer_wait "$i" 180 "ENDED\|FAIL" || { echo "    peer $i: no result"; dump "$@"; return 1; }
    tn_peer_log "$i" | grep -qx "ENDED Ended" || { echo "    peer $i did not end cleanly"; dump "$@"; return 1; }
  done
  lines=$(for i in "$@"; do tn_peer_log "$i" | grep '^DONE'; done)
  [[ $(grep -c . <<<"$lines") == "$#" ]] || { echo "    expected $# DONE lines"; dump "$@"; return 1; }
  [[ $(sort -u <<<"$lines" | wc -l) == 1 ]] || { echo "    peers disagree:"; sort -u <<<"$lines" | sed 's/^/      /'; return 1; }
  grep -q "^DONE counter=$moves " <<<"$lines" || { echo "    $lines"; return 1; }
}

dump() {
  local i
  for i in "$@"; do
    echo "    -- peer $i"
    tn_peer_log "$i" | grep -v "^INVITE" | tail -${TN_DUMP_LINES:-8} | sed "s/^/       /"
  done
}

log_has() { tn_peer_log "$1" | grep -q "^$2"; }

seq_list() { seq -s ' ' "$1" "$2"; }

# Starts a game of n players; every peer keeps its blob at /tmp/blob.
start_game() { # n moves remove_after [pad bytes]
  local n=$1 moves=$2 rm=$3 pad=${4:-0} i inv
  tn_up "$n"
  tn_peer_run 1 host --players "$n" --moves "$moves" --bind 0.0.0.0:7000 \
    --invite-out /tmp/invite --blob /tmp/blob --remove-after "$rm" --timeout 240 --move-delay "$DELAY" \
    --pad "$pad" 
  tn_peer_wait 1 20 INVITE || { echo "    host gave no invite"; return 1; }
  inv=$(tn_exec 1 cat /tmp/invite)
  for ((i = 2; i <= n; i++)); do
    tn_peer_run "$i" join --invite "$inv" --moves "$moves" --bind 0.0.0.0:7000 \
      --blob /tmp/blob --remove-after "$rm" --timeout 240 --move-delay "$DELAY" --pad "$pad" 
  done
  for ((i = 1; i <= n; i++)); do tn_peer_wait "$i" 30 READY || { echo "    peer $i not ready"; dump 1; return 1; }; done
}

# Waits until peer i has moved at least k times.
wait_moves() { # i k
  local t
  for ((t = 0; t < 150; t++)); do
    (( $(tn_peer_log "$1" | grep -c '^MOVE') >= $2 )) && return 0
    sleep 0.2
  done
  return 1
}

restart_peer() { # i moves
  tn_peer_run "$1" restore --blob /tmp/blob --moves "$2" --bind 0.0.0.0:7000 --timeout 240 \
    --move-delay "$DELAY" 
}

sc_restart() { # n
  local n=$1 moves=$(($1 * 6))
  start_game "$n" "$moves" 30 || return 1
  wait_moves "$n" 1 || return 1
  tn_kill "$n"; sleep 3; tn_restart "$n"
  restart_peer "$n" "$moves"
  all_agree "$moves" $(seq_list 1 "$n") && log_has "$n" RECONNECTED
}

sc_hostkill() { # n
  local n=$1 moves=$(($1 * 6))
  start_game "$n" "$moves" 10 || return 1
  wait_moves 1 1 || return 1
  if (( n == 2 )); then
    tn_kill 1; sleep 3; tn_restart 1
    restart_peer 1 "$moves"
    all_agree "$moves" 1 2
  else
    tn_kill 1
    all_agree "$moves" $(seq_list 2 "$n") && log_has 2 HOST_CHANGED
  fi
}

sc_cut() { # n
  local n=$1 moves=$(($1 * 6))
  start_game "$n" "$moves" 30 || return 1
  wait_moves "$n" 1 || return 1
  tn_partition "$n" "$(seq_list 1 $((n - 1)))"
  sleep 3
  tn_heal "$n"
  all_agree "$moves" $(seq_list 1 "$n")
}

sc_isolate() { # n
  local n=$1 moves=$(($1 * 6))
  start_game "$n" "$moves" 60 || return 1
  wait_moves 1 1 || return 1
  tn_partition 1 "$(seq_list 2 "$n")"
  sleep 20
  tn_heal "$n"
  if (( n == 2 )); then
    all_agree "$moves" 1 2
  else
    all_agree "$moves" $(seq_list 1 "$n") && log_has 2 HOST_CHANGED
  fi
}

# Large states (plan P-4) under a bandwidth limit on every peer: 1 MiB
# states at 20 Mbit/s; at 2 peers also 16 MiB states at 50 Mbit/s. Nobody
# may suspect the host while a state streams in.
sc_big() { # n
  local n=$1 moves=$(($1 * 2)) i
  start_game "$n" "$moves" 60 $((1024 * 1024 - 4096)) || return 1
  for ((i = 1; i <= n; i++)); do tn_netem "$i" rate 20mbit delay 10ms; done
  all_agree "$moves" $(seq_list 1 "$n") || return 1
  for ((i = 1; i <= n; i++)); do log_has "$i" HOST_CHANGED && { echo "    peer $i: false host change"; return 1; }; done
  if (( n == 2 )); then
    tn_down
    start_game 2 2 60 $((16 * 1024 * 1024 - 4096)) || return 1
    tn_netem 1 rate 50mbit delay 10ms; tn_netem 2 rate 50mbit delay 10ms
    all_agree 2 1 2 || return 1
    ! log_has 1 HOST_CHANGED && ! log_has 2 HOST_CHANGED
  fi
}

sc_move() { # n
  local n=$1 moves=$(($1 * 6)) i mover
  mover=$n
  start_game "$n" "$moves" 60 || return 1
  tn_net2_join "$n"
  wait_moves "$mover" 1 || return 1
  tn_net1_leave "$mover"
  all_agree "$moves" $(seq_list 1 "$n") && log_has "$mover" ROUTE_CHANGED
}

# Negative control: the host is cut off for longer than the removal delay
# (5 s). Each side then removes the other (the cut-off host still thinks it
# hosts) and both finish on their own, with different heads. The agreement
# check must fail on that split, or it could pass by accident.
control() {
  start_game 3 18 5 || return 1
  wait_moves 1 1 || return 1
  tn_partition 1 "2 3"
  sleep 20
  tn_heal 3
  ! all_agree 18 1 2 3 >/dev/null
}

scenarios=()
counts=()
while (( $# )); do
  if [[ $1 == -- ]]; then shift; counts=("$@"); break; fi
  scenarios+=("$1"); shift
done
(( ${#scenarios[@]} )) || scenarios=(restart hostkill cut isolate move big)
(( ${#counts[@]} )) || counts=(2 4 8)

tn_build_peer
echo "== negative control"
check "a split game fails the agreement check" control
tn_down
for sc in "${scenarios[@]}"; do
  for n in "${counts[@]}"; do
    echo "== $sc, $n peers"
    check "$sc at $n peers" "sc_$sc" "$n"
    tn_down
  done
done

if (( FAILS )); then echo "faults: $FAILS check(s) failed"; exit 1; fi
echo "faults: all checks passed"
