#!/usr/bin/env bash
# Proves the harness itself works, before any TurnNet peer runs in it
# (Decisions TEST-010). For each player count it checks: every pair connects;
# netem delay and total loss take effect and clear; a partition cuts exactly
# the cross-group pairs and heals; a killed peer is unreachable and comes back
# at the same address with its faults cleared.
#
# Usage: docker/smoke.sh [players...]   (default: 2 4 8)
set -euo pipefail
source "$(dirname "$0")/lib.sh"

FAILS=0
check() { # check "what" command...
  local what=$1; shift
  if "$@"; then echo "  ok   $what"; else echo "  FAIL $what"; FAILS=$((FAILS + 1)); fi
}
not() { ! "$@"; }

all_pairs() { # all_pairs N expect(reach|cut) — every ordered pair
  local n=$1 i j
  for ((i = 1; i <= n; i++)); do for ((j = 1; j <= n; j++)); do
    (( i == j )) && continue
    tn_reach "$i" "$j" || { echo "    $i -> $j unreachable"; return 1; }
  done; done
}

partition_ok() { # left right: cross pairs cut both ways, same-side pairs reach
  local left=$1 right=$2 a b
  for a in $left; do for b in $right; do
    tn_reach "$a" "$b" && { echo "    $a -> $b crossed the partition"; return 1; }
    tn_reach "$b" "$a" && { echo "    $b -> $a crossed the partition"; return 1; }
  done; done
  for a in $left; do for b in $left; do
    (( a != b )) && ! tn_reach "$a" "$b" && { echo "    $a -> $b cut on one side"; return 1; }
  done; done
  for a in $right; do for b in $right; do
    (( a != b )) && ! tn_reach "$a" "$b" && { echo "    $a -> $b cut on one side"; return 1; }
  done; done
  return 0
}

rtt_at_least() { local r; r=$(tn_rtt_ms "$1" "$2"); echo "    rtt $1 -> $2: ${r}ms"; (( r >= $3 )); }
rtt_below() { local r; r=$(tn_rtt_ms "$1" "$2"); echo "    rtt $1 -> $2: ${r}ms"; (( r < $3 )); }
others_cannot_reach() { # victim n
  local v=$1 n=$2 i
  for ((i = 1; i <= n; i++)); do
    (( i == v )) && continue
    tn_reach "$i" "$v" && { echo "    $i still reaches killed $v"; return 1; }
  done
  return 0
}

trap tn_down EXIT
tn_build

counts=("$@"); (( ${#counts[@]} > 0 )) || counts=(2 4 8)
net_gone() { ! docker network inspect "$TN_NET" >/dev/null 2>&1; }

for n in "${counts[@]}"; do
    echo "== $n peers"
    tn_down
    tn_up "$n"
    check "all $((n * (n - 1))) ordered pairs connect" all_pairs "$n"

    tn_netem 1 delay 150ms
    check "150 ms netem delay on peer 1 shows in its round trip" rtt_at_least 1 2 150
    tn_netem_clear 1
    check "delay clears" rtt_below 1 2 50

    tn_netem 1 loss 100%
    check "100% loss on peer 1 stops its traffic" not tn_reach 1 2
    tn_netem_clear 1
    check "loss clears" tn_reach 1 2

    half=$((n / 2)); left=$(seq -s' ' 1 "$half"); right=$(seq -s' ' $((half + 1)) "$n")
    check "partition check fails when nothing is cut (no false pass)" not partition_ok "$left" "$right"
    tn_partition "$left" "$right"
    check "partition {$left} | {$right} cuts exactly the cross pairs" partition_ok "$left" "$right"
    tn_heal "$n"
    check "partition heals" all_pairs "$n"

    tn_netem "$n" delay 150ms
    tn_kill "$n"
    check "killed peer $n is unreachable" others_cannot_reach "$n" "$n"
    tn_restart "$n"
    check "restarted peer $n is back at $(tn_ip "$n")" all_pairs "$n"
    check "restart cleared peer $n's netem" rtt_below "$n" 1 50
done

tn_down
check "teardown leaves no harness containers" test -z "$(docker ps -aq --filter "label=$TN_LABEL")"
check "teardown removes the network" net_gone

if (( FAILS > 0 )); then echo "smoke: $FAILS check(s) failed"; exit 1; fi
echo "smoke: all checks passed"
