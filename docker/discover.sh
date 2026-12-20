#!/usr/bin/env bash
# M14 discovery scenarios (plan P-5, Decisions LAN-003 to LAN-008): real mDNS
# between containers on a network with no Internet route. No invites: every
# joiner finds its session with `turnnet-peer discover`.
#
#   join       host + (n-1) discoverers play to the end, clean and with netem
#              delay 40ms loss 2%                                  n = 2 4 8
#   two        three hosts on one LAN (two of one app, one of another): a
#              scan of every app finds all three, a scan of one app finds its
#              two; one joiner picks each of the two, both games finish
#   decoys     a plain Iroh endpoint on the TurnNet service (probed, ignored)
#              and a turnnet/2 endpoint on Iroh's default service (never
#              probed) beside a real game                         n = 2 4 6
#   migrate    the host is killed mid-game; the members elect a new host,
#              remove the dead one, and a late joiner discovers and joins
#              the new host; the game finishes                    n = 4 8
#   isolation  QUIC to the host is dropped but mDNS passes: the scanner
#              reports LAN_ISOLATION and finds nothing
#   control    negative control: mDNS (UDP 5353) is dropped, so nothing is
#              found, no isolation is reported, and the join check fails
#
# Usage: docker/discover.sh [scenario...] [-- counts...]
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

dump() { # i
  echo "    peer $1:"; tn_peer_log "$1" | grep -v '^INVITE' | tail -n "${TN_DUMP_LINES:-15}" | sed 's/^/      /'
}

ended_ok() { # peers...
  local i
  for i in "$@"; do
    tn_peer_wait "$i" 180 "ENDED\|FAIL" || { echo "    peer $i: no result"; dump "$i"; return 1; }
    tn_peer_log "$i" | grep -qx "ENDED Ended" || { dump "$i"; return 1; }
  done
}

same_done() { # moves peers...
  local moves=$1 i lines; shift
  lines=$(for i in "$@"; do tn_peer_log "$i" | grep '^DONE'; done)
  [[ $(grep -c . <<<"$lines") == "$#" ]] || { echo "    expected $# DONE lines"; return 1; }
  [[ $(sort -u <<<"$lines" | wc -l) == 1 ]] || { echo "    peers disagree:"; sort -u <<<"$lines" | sed 's/^/      /'; return 1; }
  grep -q "^DONE counter=$moves " <<<"$lines" || { echo "    $lines"; return 1; }
}

discovered_via_mdns() { # peers...  (each joined with no invite)
  local i
  for i in "$@"; do
    tn_peer_log "$i" | grep -q '^DISCOVERED' && tn_peer_log "$i" | grep -qx JOINED || { dump "$i"; return 1; }
  done
}

seq_from() { seq "$1" "$2" | tr '\n' ' '; }

host_and_discoverers() { # n moves name [extra args]
  local n=$1 moves=$2 name=$3 i; shift 3
  tn_peer_run 1 host --players "$n" --moves "$moves" --bind 0.0.0.0:7000 --name "$name" --timeout 150 "$@"
  for ((i = 2; i <= n; i++)); do
    tn_peer_run "$i" discover --moves "$moves" --bind 0.0.0.0:7000 --timeout 150 "$@"
  done
}

join() { # n netem
  local n=$1 netem=$2 i moves=$(($1 * 3))
  tn_up "$n"
  if [[ -n $netem ]]; then for ((i = 1; i <= n; i++)); do tn_netem "$i" $netem; done; fi
  host_and_discoverers "$n" "$moves" host
  check "every peer ends cleanly" ended_ok $(seq_from 1 "$n")
  check "the $((n - 1)) joiners found the session by mDNS, no invite" discovered_via_mdns $(seq_from 2 "$n")
  check "all $n peers agree on the final head ($moves moves)" same_done "$moves" $(seq_from 1 "$n")
  tn_down
}

found_names() { # i -> sorted names of FOUND lines
  tn_peer_log "$1" | sed -n 's/^FOUND name=\([^ ]*\) .*/\1/p' | sort | tr '\n' ' '
}

two() {
  tn_up 7
  tn_peer_run 1 host --players 2 --moves 6 --bind 0.0.0.0:7000 --name alice --timeout 150
  tn_peer_run 2 host --players 2 --moves 6 --bind 0.0.0.0:7000 --name bob --timeout 150
  tn_peer_run 3 host --players 2 --moves 6 --bind 0.0.0.0:7000 --name carol --app other.game --timeout 40
  sleep 1
  tn_peer_run 4 scan --app any --timeout 20
  tn_peer_run 5 scan --timeout 20
  tn_peer_wait 4 30 ENDED || true
  tn_peer_wait 5 30 ENDED || true
  check "a scan of every app finds all three hosts" test "$(found_names 4)" = "alice bob carol "
  check "a scan of one app finds exactly its two" test "$(found_names 5)" = "alice bob "
  tn_peer_run 6 discover --pick bob --moves 6 --bind 0.0.0.0:7000 --timeout 150
  tn_peer_run 7 discover --pick alice --moves 6 --bind 0.0.0.0:7000 --timeout 150
  check "both games finish" ended_ok 1 2 6 7
  check "the joiner that picked bob played with bob" same_done 6 2 6
  check "the joiner that picked alice played with alice" same_done 6 1 7
  check "each joiner saw the host it picked" \
    sh -c "tn() { docker exec tn-peer-\$1 cat /tmp/peer.log; }; tn 6 | grep -q '^DISCOVERED name=bob ' && tn 7 | grep -q '^DISCOVERED name=alice '"
  tn_down
}

decoys() { # n players; containers 1 and 2 are decoys
  local n=$1 i moves=$(($1 * 3)) total=$(($1 + 2))
  tn_up "$total"
  tn_peer_run 1 decoy --service turnnet-v2 --alpn other/1 --timeout 120
  tn_peer_run 2 decoy --service irohv1 --alpn turnnet/2 --timeout 120
  tn_peer_wait 1 20 DECOY_UP || { echo "  FAIL decoy 1 did not publish"; FAILS=$((FAILS + 1)); }
  tn_peer_wait 2 20 DECOY_UP || { echo "  FAIL decoy 2 did not publish"; FAILS=$((FAILS + 1)); }
  # First only the decoys are up: a scan must probe the one on the TurnNet
  # service, never the other, and report no session.
  tn_peer_run 4 scan --app any --timeout 16
  tn_peer_wait 4 30 ENDED || true
  check "a scan with only decoys up finds no session" \
    sh -c "docker exec tn-peer-4 cat /tmp/peer.log | grep -qx 'ENDED scan' && ! docker exec tn-peer-4 cat /tmp/peer.log | grep -q '^FOUND'"
  check "the endpoint on the TurnNet service was probed (and ignored)" \
    sh -c "docker exec tn-peer-1 cat /tmp/peer.log | grep -q '^DECOY_INCOMING'"
  tn_peer_run 3 host --players "$n" --moves "$moves" --bind 0.0.0.0:7000 --name host --timeout 150
  for ((i = 4; i <= total; i++)); do
    tn_peer_run "$i" discover --moves "$moves" --bind 0.0.0.0:7000 --timeout 150
  done
  check "the game ends cleanly beside the decoys" ended_ok $(seq_from 3 "$total")
  check "every joiner joined the real host" sh -c "for i in $(seq_from 4 "$total"); do docker exec tn-peer-\$i cat /tmp/peer.log | grep -q '^DISCOVERED name=host ' || exit 1; done"
  check "all $n players agree on the final head" same_done "$moves" $(seq_from 3 "$total")
  check "the endpoint on Iroh's default service was never probed" \
    not sh -c "docker exec tn-peer-2 cat /tmp/peer.log | grep -q '^DECOY_INCOMING'"
  tn_down
}

migrate() { # n containers: n-1 players at the start, then one late joiner
  local n=$1 k=$(($1 - 1)) i moves=60 late=$1
  tn_up "$n"
  host_and_discoverers "$k" "$moves" first --move-delay 300 --remove-after 5
  for ((i = 1; i <= k; i++)); do
    tn_peer_wait "$i" 60 READY || { echo "  FAIL peer $i never ready"; dump "$i"; FAILS=$((FAILS + 1)); tn_down; return; }
  done
  sleep 2
  tn_kill 1
  # A survivor wins the election and removes the dead host after 5 s.
  check "a survivor takes over as host" \
    sh -c "for t in \$(seq 60); do for i in $(seq_from 2 "$k"); do docker exec tn-peer-\$i cat /tmp/peer.log | grep -q '^HOST_CHANGED' && exit 0; done; sleep 0.5; done; exit 1"
  tn_peer_run "$late" discover --moves "$moves" --bind 0.0.0.0:7000 --timeout 150 --move-delay 300 --remove-after 5
  tn_peer_wait "$late" 60 JOINED || true
  check "the late joiner discovered the new host and joined" discovered_via_mdns "$late"
  check "the game finishes without the old host" ended_ok $(seq_from 2 "$n")
  check "all $((n - 1)) remaining players agree ($moves moves)" same_done "$moves" $(seq_from 2 "$n")
  tn_down
}

isolation() {
  tn_up 2
  tn_drop_udp_port 2 7000
  tn_peer_run 1 host --players 2 --moves 2 --bind 0.0.0.0:7000 --name alice --timeout 60
  sleep 1
  tn_peer_run 2 scan --timeout 30
  tn_peer_wait 2 40 ENDED || true
  check "the scanner reports LAN isolation" sh -c "docker exec tn-peer-2 cat /tmp/peer.log | grep -q '^LAN_ISOLATION seen=1 '"
  check "and found no session" not sh -c "docker exec tn-peer-2 cat /tmp/peer.log | grep -q '^FOUND'"
  check "the scan itself ended normally" sh -c "docker exec tn-peer-2 cat /tmp/peer.log | grep -qx 'ENDED scan'"
  tn_down
}

# Negative control: mDNS is dropped, so a joiner can never find the host.
# The join checks must fail, and nothing is reported as isolation (no
# endpoint was ever seen).
control() {
  tn_up 2
  tn_drop_udp_port 1 5353
  tn_drop_udp_port 2 5353
  tn_peer_run 1 host --players 2 --moves 6 --bind 0.0.0.0:7000 --name host --timeout 30
  tn_peer_run 2 discover --moves 6 --bind 0.0.0.0:7000 --timeout 30
  tn_peer_wait 2 40 "ENDED\|FAIL" || true
  local rc=0
  ended_ok 1 2 >/dev/null && rc=1
  discovered_via_mdns 2 >/dev/null && rc=1
  tn_peer_log 2 | grep -q '^LAN_ISOLATION' && rc=1
  tn_down
  return $rc
}

scenarios=() counts=()
while (($#)); do
  if [[ $1 == -- ]]; then shift; counts=("$@"); break; fi
  scenarios+=("$1"); shift
done
(( ${#scenarios[@]} )) || scenarios=(control join two decoys migrate isolation)

tn_build_peer
for s in "${scenarios[@]}"; do
  case $s in
    control)
      echo "== negative control (mDNS dropped)"
      check "nothing is found, nobody joins, no isolation is reported" control ;;
    join)
      for n in ${counts[*]:-2 4 8}; do
        echo "== join: $n peers"; join "$n" ""
        echo "== join: $n peers, netem delay 40ms loss 2%"; join "$n" "delay 40ms loss 2%"
      done ;;
    two) echo "== two: three hosts on one LAN"; two ;;
    decoys)
      for n in ${counts[*]:-2 4 6}; do
        (( n + 2 <= 8 )) || { echo "== decoys: $n players do not fit beside 2 decoys in 8 containers, skipped"; continue; }
        echo "== decoys: $n players + 2 decoys"; decoys "$n"
      done ;;
    migrate)
      for n in ${counts[*]:-4 8}; do
        (( n >= 4 )) || { echo "== migrate: needs 4 containers or more, $n skipped"; continue; }
        echo "== migrate: $((n - 1)) players, host killed, 1 late joiner"; migrate "$n"
      done ;;
    isolation) echo "== isolation: QUIC dropped, mDNS passes"; isolation ;;
    *) echo "unknown scenario $s"; exit 2 ;;
  esac
done

if (( FAILS )); then echo "discover: $FAILS check(s) failed"; exit 1; fi
echo "discover: all checks passed"
