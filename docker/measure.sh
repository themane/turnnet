#!/usr/bin/env bash
# M19 mesh measurements at 8 players (Spec §61, Phase 4 plan "M19 work
# list"), on the Docker Internet topology of internet.sh. Nothing in TurnNet
# is changed for them: every number is read from outside the process.
#
#   idle     8 homes, all easy (direct) and then all strict (relayed): the
#            links each peer holds (7 each, 28 connections), idle bytes per
#            minute per peer split into relay and direct traffic (counters on
#            each home router), CPU, memory, threads and open sockets of each
#            peer process
#   migrate  8 alternating homes: host killed; time until every survivor
#            follows a new host
#   reconnect  8 alternating homes: a member killed and restored from its
#            blob; time from the restore until RECONNECTED
#   big      1 MiB states at 8 players and 16 MiB at 2, every home strict
#            (relay only): the game ends with one head, no host change
#
# Usage: docker/measure.sh [idle|migrate|reconnect|big]...   (default: all)
set -euo pipefail
source "$(dirname "$0")/lib.sh"
trap tn_down EXIT

FAILS=0
check() { # check "what" command...
  local what=$1; shift
  if "$@"; then echo "  ok   $what"; else echo "  FAIL $what"; FAILS=$((FAILS + 1)); fi
}

relay_args() { echo --relay "$TN_RELAY_URL" --relay-cert "$TN_RELAY_CERT"; }
seq_list() { seq -s ' ' "$1" "$2"; }
log_has() { tn_peer_log "$1" | grep -q "^$2"; }
kinds() { # n kind|alt
  local i
  for ((i = 1; i <= $1; i++)); do
    if [[ $2 == alt ]]; then (( i % 2 )) && echo easy || echo strict; else echo "$2"; fi
  done
}

# A game of n players; returns once every peer is READY.
start() { # n moves move_delay_ms remove_after [extra args...]
  local n=$1 moves=$2 delay=$3 rm=$4 i inv
  shift 4
  tn_peer_run 1 host --players "$n" --moves "$moves" $(relay_args) --invite-out /tmp/invite \
    --blob /tmp/blob --remove-after "$rm" --timeout 600 --move-delay "$delay" "$@"
  tn_peer_wait 1 45 INVITE || { echo "    no invite"; return 1; }
  inv=$(tn_exec 1 cat /tmp/invite)
  for ((i = 2; i <= n; i++)); do
    tn_peer_run "$i" join --invite "$inv" --moves "$moves" $(relay_args) \
      --blob /tmp/blob --remove-after "$rm" --timeout 600 --move-delay "$delay" "$@"
  done
  for ((i = 1; i <= n; i++)); do tn_peer_wait "$i" 90 READY || { echo "    peer $i not ready"; return 1; }; done
}

all_agree() { # moves peers...
  local moves=$1 i lines; shift
  for i in "$@"; do
    tn_peer_wait "$i" 600 "ENDED\|FAIL" || { echo "    peer $i: no result"; return 1; }
    tn_peer_log "$i" | grep -qx "ENDED Ended" || { echo "    peer $i: $(tn_peer_log "$i" | tail -n 3 | tr '\n' ' ')"; return 1; }
  done
  lines=$(for i in "$@"; do tn_peer_log "$i" | grep '^DONE'; done)
  [[ $(grep -c . <<<"$lines") == "$#" && $(sort -u <<<"$lines" | wc -l) == 1 ]] || { echo "    DONE lines differ"; return 1; }
  grep -q "^DONE counter=$moves " <<<"$lines"
}

# ---- process and router readings ----

# The turnnet-peer process id in peer i's container.
peer_pid() {
  tn_exec "$1" sh -c 'for p in /proc/[0-9]*; do [ "$(cat $p/comm 2>/dev/null)" = turnnet-peer ] && echo ${p#/proc/}; done; true' | head -n1
}
# CPU ticks used so far (user + system; 100 per second).
cpu_ticks() { tn_exec "$1" sh -c "awk '{ print \$14 + \$15 }' /proc/$2/stat"; }
rss_kib() { tn_exec "$1" sh -c "awk '/^VmRSS/ { print \$2 }' /proc/$2/status"; }
threads() { tn_exec "$1" sh -c "awk '/^Threads/ { print \$2 }' /proc/$2/status"; }
sockets() { tn_exec "$1" sh -c "ls -l /proc/$2/fd 2>/dev/null | grep -c socket: || true"; }

# Byte counters on home i's router, by kind of traffic crossing its public
# side: TCP with the relay (relayed game traffic and relay upkeep), UDP with
# the relay (QUIC address discovery), and UDP with anyone else (direct paths;
# in a strict home only what was sent before the drop rule).
TN_COUNTERS=(relay_out relay_in qad_out qad_in direct_out direct_in)
counters_on() { # i
  local r wan; r=$(tn_router "$1"); wan=$(tn_wan_if "$1")
  docker exec "$r" sh -c "
    iptables -I FORWARD 1 -o $wan -p tcp -d $TN_RELAY_IP -m comment --comment relay_out
    iptables -I FORWARD 1 -i $wan -p tcp -s $TN_RELAY_IP -m comment --comment relay_in
    iptables -I FORWARD 1 -o $wan -p udp -d $TN_RELAY_IP -m comment --comment qad_out
    iptables -I FORWARD 1 -i $wan -p udp -s $TN_RELAY_IP -m comment --comment qad_in
    iptables -I FORWARD 1 -o $wan -p udp ! -d $TN_RELAY_IP -m comment --comment direct_out
    iptables -I FORWARD 1 -i $wan -p udp ! -s $TN_RELAY_IP -m comment --comment direct_in"
}
# "relay_out relay_in qad_out qad_in direct_out direct_in" bytes so far.
counters() { # i
  docker exec "$(tn_router "$1")" iptables -L FORWARD -v -x -n |
    awk '{ for (k = 1; k <= NF; k++) if ($k == "/*") { b[$(k + 1)] = $2 } }
         END { print b["relay_out"]+0, b["relay_in"]+0, b["qad_out"]+0, b["qad_in"]+0, b["direct_out"]+0, b["direct_in"]+0 }'
}

idle() { # kind (easy|strict)
  local n=8 kind=$1 i
  echo "== idle mesh cost, 8 peers, every home $kind"
  tn_inet_topology "$n" $(kinds "$n" "$kind") || return 1
  for ((i = 1; i <= n; i++)); do counters_on "$i"; done
  # Two moves, 100 s apart: the first 100 s after READY nobody moves.
  start "$n" 2 100000 300 || return 1
  sleep 30 # let every pair finish hole punching (or give up on it)
  local -A c0 t0 pid
  for ((i = 1; i <= n; i++)); do
    pid[$i]=$(peer_pid "$i"); c0[$i]=$(counters "$i"); t0[$i]=$(cpu_ticks "$i" "${pid[$i]}")
  done
  local secs=60
  sleep "$secs"
  printf '    %-4s %-6s %-6s %-9s %-9s %-9s %-9s %-7s %-7s %-4s %-4s\n' \
    peer links direct relay_B/m direct_B/m qad_B/m total_B/m cpu_% rss_MiB thr sock
  local ok=1 sum=0
  for ((i = 1; i <= n; i++)); do
    local c1 t1 a b links last d r
    c1=$(counters "$i"); t1=$(cpu_ticks "$i" "${pid[$i]}")
    read -r -a a <<<"${c0[$i]}"; read -r -a b <<<"$c1"
    local relay=$(( (b[0] - a[0]) + (b[1] - a[1]) )) qad=$(( (b[2] - a[2]) + (b[3] - a[3]) ))
    local direct=$(( (b[4] - a[4]) + (b[5] - a[5]) ))
    local total=$(( relay + qad + direct ))
    sum=$((sum + total))
    last=$(tn_peer_log "$i" | grep '^LINKS' | tail -n1)
    d=${last#LINKS direct=}; d=${d%% *}; r=${last##*relayed=}
    links=$((d + r))
    (( links == n - 1 )) || ok=0
    printf '    %-4s %-6s %-6s %-9s %-9s %-9s %-9s %-7s %-7s %-4s %-4s\n' "$i" "$links" "$d" \
      $((relay * 60 / secs)) $((direct * 60 / secs)) $((qad * 60 / secs)) $((total * 60 / secs)) \
      "$(awk -v t=$((t1 - t0[$i])) -v s=$secs 'BEGIN { printf "%.2f", t / s }')" \
      "$(awk -v k="$(rss_kib "$i" "${pid[$i]}")" 'BEGIN { printf "%.1f", k / 1024 }')" \
      "$(threads "$i" "${pid[$i]}")" "$(sockets "$i" "${pid[$i]}")"
  done
  echo "    all 8 peers: $((sum * 60 / secs)) bytes per minute while idle"
  check "every peer holds 7 links (28 connections)" test "$ok" = 1
  check "the game still ends with one head" all_agree 2 $(seq_list 1 "$n")
  tn_down
}

migrate() {
  local n=8 moves=48 t i
  echo "== migration convergence, 8 peers, alternating homes"
  tn_inet_topology "$n" $(kinds "$n" alt) || return 1
  start "$n" "$moves" 300 10 || return 1
  tn_peer_wait 1 60 MOVE || return 1
  tn_kill 1
  local t0; t0=$(date +%s%N)
  for ((t = 0; t < 600; t++)); do
    local all=1
    for ((i = 2; i <= n; i++)); do log_has "$i" HOST_CHANGED || all=0; done
    (( all )) && break
    sleep 0.2
  done
  echo "    host killed: every survivor followed a new host after $(( ($(date +%s%N) - t0) / 1000000 )) ms"
  check "the survivors end with one head" all_agree "$moves" $(seq_list 2 "$n")
  tn_down
}

reconnect() {
  local n=8 moves=48 t
  echo "== reconnect time, 8 peers, alternating homes"
  tn_inet_topology "$n" $(kinds "$n" alt) || return 1
  start "$n" "$moves" 300 60 || return 1
  tn_peer_wait "$n" 60 MOVE || return 1
  tn_kill "$n"; sleep 3; tn_inet_restart "$n"
  local t0; t0=$(date +%s%N)
  tn_peer_run "$n" restore --blob /tmp/blob --moves "$moves" $(relay_args) --remove-after 60 \
    --timeout 600 --move-delay 300
  tn_peer_wait "$n" 120 RECONNECTED || { echo "    never reconnected"; return 1; }
  echo "    restored from its blob: RECONNECTED after $(( ($(date +%s%N) - t0) / 1000000 )) ms (process start included)"
  check "everyone ends with one head" all_agree "$moves" $(seq_list 1 "$n")
  tn_down
}

big_case() { # n pad_bytes
  local n=$1 pad=$2 moves=$(($1 * 2)) i t0
  tn_inet_topology "$n" $(kinds "$n" strict) || return 1
  t0=$(date +%s)
  start "$n" "$moves" 300 120 --pad "$pad" || return 1
  all_agree "$moves" $(seq_list 1 "$n") || return 1
  echo "    $n peers, $((pad / 1024)) KiB states, relay only: $moves moves in $(( $(date +%s) - t0 )) s"
  for ((i = 1; i <= n; i++)); do log_has "$i" HOST_CHANGED && { echo "    peer $i: host change"; return 1; }; done
  tn_down
}

big() {
  echo "== large states over the relay"
  check "1 MiB states at 8 peers, relay only" big_case 8 $((1024 * 1024 - 4096))
  check "16 MiB states at 2 peers, relay only" big_case 2 $((16 * 1024 * 1024 - 4096))
}

scenarios=("$@")
(( ${#scenarios[@]} )) || scenarios=(idle migrate reconnect big)
tn_down
tn_build_peer
for s in "${scenarios[@]}"; do
  case $s in
    idle) idle easy; idle strict ;;
    migrate | reconnect | big) "$s" ;;
    *) echo "unknown scenario $s"; exit 2 ;;
  esac
done
if (( FAILS )); then echo "measure: $FAILS check(s) failed"; exit 1; fi
echo "measure: all checks passed"
