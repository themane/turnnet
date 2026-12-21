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
# M18 fault scenarios (plan §4, steps 30-32), at each count. Every game
# passes only if every surviving peer ends cleanly with the same DONE line.
#   pathswitch  the last home starts blocking UDP mid-game: its links go
#               relayed; unblocked, they go direct again; no host change
#   newip       the last home's router gets a new public address mid-game
#   move        the last peer moves to another home (new private and public
#               address), as a phone going from Wi-Fi to mobile data
#   moveall     every peer moves to another home at the same moment
#   rehome      two relays, UDP blocked everywhere: the last home loses
#               relay 1, so that peer re-homes on relay 2 while the others
#               still hold relay 1 in its route (NET-010)
#   relaydown   UDP blocked everywhere, the relay stops for 5 s mid-game
#   hostkill    the host dies for good (2 peers: it restarts from its blob)
#   restart     the last member dies and restarts from its blob
#   cut         the last member's home is cut off for 3 s
#   hostudp     the host's home starts blocking UDP: no host change (NET-013)
#   relaygone   the last member is cut off and relay 1 goes away for
#               everyone meanwhile: all re-home on relay 2 (NET-010)
#   hostblip    the host's home is cut off for 4 s, well below the time after
#               which members suspect a host (21 s on the Internet, NET-013, NET-014)
#   isolate     the host's home is cut off for 35 s, past the election
#               timeout (23 s): the others elect, the old host follows
#   soak        seeded random rounds of the faults above (TN_SOAK_ROUNDS,
#               TN_SOAK_SEED, TN_LOG_DIR), as M15's LAN soak
# The kill, restart and cut scenarios use alternating homes (odd easy, even
# strict), so a game has direct and relayed links at once.
#
# Each game: the host creates the session and an invite (made once it has
# reached the relay), every other peer joins by invite, all play the counter
# game in turn order, and the host ends it. A game passes when every peer
# ends with `ENDED Ended` and prints the same DONE line.
#
# Usage: docker/internet.sh [scenario]... [-- counts...]
#   default: control smoke direct relayed mixed, counts 2 4 8
#   faults:  docker/internet.sh faults  (every M18 scenario above)
set -euo pipefail
source "$(dirname "$0")/lib.sh"
trap tn_down EXIT

FAILS=0
check() { # check "what" command...
  local what=$1; shift
  if "$@"; then echo "  ok   $what"; else echo "  FAIL $what"; FAILS=$((FAILS + 1)); fi
}

# RELAYS=2: the game lists both relays (rehome).
RELAYS=1
relay_args() {
  echo --relay "$TN_RELAY_URL" --relay-cert "$TN_RELAY_CERT"
  (( RELAYS == 2 )) && echo --relay "$TN_RELAY2_URL" --relay-cert "$TN_RELAY2_CERT"
  return 0
}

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

# ---------------------------------------------------------------------------
# M18 fault scenarios.

# Thinking time per move (ms), so each fault lands mid-game.
DELAY=${TN_MOVE_DELAY:-300}

log_has() { tn_peer_log "$1" | grep -q "^$2"; }
seq_list() { seq -s ' ' "$1" "$2"; }

alt_kinds() { # n: easy strict easy ...
  local i
  for ((i = 1; i <= $1; i++)); do (( i % 2 )) && echo easy || echo strict; done
}
all_kinds() { # n kind
  local i
  for ((i = 1; i <= $1; i++)); do echo "$2"; done
}

dump() {
  local i
  for i in "$@"; do
    # TN_LOG_DIR=dir also keeps every listed peer's full log there.
    if [[ -n ${TN_LOG_DIR:-} ]]; then mkdir -p "$TN_LOG_DIR"; tn_peer_log "$i" >"$TN_LOG_DIR/peer$i.log"; fi
    echo "    -- peer $i"
    tn_peer_log "$i" | grep -v '^INVITE \|^MOVE\|^LINKS\|^PATH_CHANGED' | tail -n "${TN_DUMP_LINES:-8}" | sed 's/^/       /'
  done
}

# A game of n players, every peer keeping its blob at /tmp/blob; returns
# once every peer is READY.
fgame() { # n moves remove_after
  local n=$1 moves=$2 rm=$3 i inv
  tn_peer_run 1 host --players "$n" --moves "$moves" $(relay_args) --invite-out /tmp/invite \
    --blob /tmp/blob --remove-after "$rm" --timeout 400 --move-delay "$DELAY"
  tn_peer_wait 1 45 INVITE || { echo "    host gave no invite"; dump 1; return 1; }
  inv=$(tn_exec 1 cat /tmp/invite)
  for ((i = 2; i <= n; i++)); do
    tn_peer_run "$i" join --invite "$inv" --moves "$moves" $(relay_args) \
      --blob /tmp/blob --remove-after "$rm" --timeout 400 --move-delay "$DELAY"
  done
  for ((i = 1; i <= n; i++)); do
    tn_peer_wait "$i" 60 READY || { echo "    peer $i not ready"; dump $(seq_list 1 "$n"); return 1; }
  done
}

restart_peer() { # i moves
  tn_peer_run "$1" restore --blob /tmp/blob --moves "$2" $(relay_args) --remove-after 30 \
    --timeout 400 --move-delay "$DELAY"
}

# Every listed peer ends cleanly and they all print the same DONE line.
all_agree() { # moves peers...
  local moves=$1 i lines; shift
  for i in "$@"; do
    tn_peer_wait "$i" 400 "ENDED\|FAIL" || { echo "    peer $i: no result"; dump "$@"; return 1; }
    tn_peer_log "$i" | grep -qx "ENDED Ended" || { echo "    peer $i did not end cleanly"; dump "$@"; return 1; }
  done
  lines=$(for i in "$@"; do tn_peer_log "$i" | grep '^DONE'; done)
  [[ $(grep -c . <<<"$lines") == "$#" ]] || { echo "    expected $# DONE lines"; dump "$@"; return 1; }
  [[ $(sort -u <<<"$lines" | wc -l) == 1 ]] || { echo "    peers disagree:"; sort -u <<<"$lines" | sed 's/^/      /'; return 1; }
  grep -q "^DONE counter=$moves " <<<"$lines" || { echo "    $lines"; return 1; }
}

# Waits until peer i has moved at least k times.
wait_moves() { # i k
  local t
  for ((t = 0; t < 300; t++)); do
    (( $(tn_peer_log "$1" | grep -c '^MOVE') >= $2 )) && return 0
    sleep 0.2
  done
  return 1
}

# Waits up to $4 s until peer i's latest LINKS line is direct=$2 relayed=$3;
# prints how long it took (WAITED=<s>).
WAITED=0
wait_links() { # i direct relayed secs
  local t last
  for ((t = 0; t < $4 * 5; t++)); do
    last=$(tn_peer_log "$1" | grep '^LINKS' | tail -n1)
    if [[ $last == "LINKS direct=$2 relayed=$3" ]]; then WAITED=$((t / 5)); return 0; fi
    sleep 0.2
  done
  echo "    peer $1: still '$last' after $4 s (want direct=$2 relayed=$3)"
  return 1
}

no_host_change() { # peers...
  local i
  for i in "$@"; do
    log_has "$i" HOST_CHANGED && { echo "    peer $i: $(tn_peer_log "$i" | grep '^HOST_CHANGED' | head -n1)"; return 1; }
  done
  return 0
}

# One line with every listed peer's longest pause between moves.
gaps() { # peers...
  local i out=""
  for i in "$@"; do out+=" $i=$(tn_peer_log "$i" | sed -n 's/^GAP max_ms=//p')ms"; done
  echo "    longest pause:$out"
}

host_changes() { # peers...
  local i c=0
  for i in "$@"; do log_has "$i" HOST_CHANGED && c=$((c + 1)); done
  echo "    peers that saw a host change: $c of $#"
}

# Long games for the path scenarios: the fault and its recovery fit inside.
LONG=${TN_LONG_MOVES:-240}

sc_pathswitch() { # n
  local n=$1 all
  all=$(seq_list 1 "$n")
  tn_inet_topology "$n" || return 1
  fgame "$n" "$LONG" 60 || return 1
  wait_links "$n" $((n - 1)) 0 60 || return 1
  tn_udp_block "$n"
  wait_links "$n" 0 $((n - 1)) 60 || return 1
  echo "    UDP blocked: every link of peer $n relayed after ${WAITED} s"
  sleep 5
  tn_udp_unblock "$n"
  wait_links "$n" $((n - 1)) 0 90 || return 1
  echo "    UDP back: every link of peer $n direct again after ${WAITED} s"
  all_agree "$LONG" $all || return 1
  gaps $all
  no_host_change $all
}

sc_newip() { # n
  local n=$1 all
  all=$(seq_list 1 "$n")
  tn_inet_topology "$n" || return 1
  fgame "$n" "$LONG" 60 || return 1
  wait_links "$n" $((n - 1)) 0 60 || return 1
  wait_moves "$n" 1 || return 1
  tn_router_new_ip "$n"
  # The device sees no change of its own; its direct paths die silently.
  wait_links "$n" 0 $((n - 1)) 60 || return 1
  echo "    new public address: every link of peer $n relayed after ${WAITED} s"
  wait_links "$n" $((n - 1)) 0 90 || return 1
  echo "    new public address: every link of peer $n direct again after ${WAITED} s"
  all_agree "$LONG" $all || return 1
  gaps $all
  no_host_change $all
}

sc_move() { # n
  local n=$1 all
  all=$(seq_list 1 "$n")
  tn_inet_topology "$n" || return 1
  fgame "$n" "$LONG" 60 || return 1
  wait_links "$n" $((n - 1)) 0 60 || return 1
  wait_moves "$n" 1 || return 1
  tn_move_home "$n" "$n" $((n + 10)) easy
  sleep 1
  wait_links "$n" $((n - 1)) 0 90 || return 1
  echo "    moved home: every link of peer $n direct again after ${WAITED} s"
  all_agree "$LONG" $all || return 1
  log_has "$n" ROUTE_CHANGED || { echo "    peer $n never saw its route change"; return 1; }
  gaps $all
  no_host_change $all
}

sc_moveall() { # n
  local n=$1 all i
  all=$(seq_list 1 "$n")
  tn_inet_topology "$n" || return 1
  fgame "$n" "$LONG" 60 || return 1
  for i in $all; do wait_links "$i" $((n - 1)) 0 60 || return 1; done
  wait_moves 1 1 || return 1
  # The new homes first, then every device joins its new home, takes its
  # route, and leaves the old one: the old addresses all die within about
  # a second.
  for i in $all; do tn_router_up $((i + 10)) easy; done
  for i in $all; do docker network connect --ip "10.241.$((i + 10)).10" "$(tn_home_net $((i + 10)))" "$(tn_name "$i")"; done
  for i in $all; do tn_exec "$i" ip route replace default via "10.241.$((i + 10)).254"; done
  for i in $all; do docker network disconnect "$(tn_home_net "$i")" "$(tn_name "$i")" & done
  wait
  all_agree "$LONG" $all || return 1
  gaps $all
  host_changes $all
}

sc_rehome() { # n
  local n=$1 all
  all=$(seq_list 1 "$n")
  RELAYS=2
  tn_inet_topology "$n" $(all_kinds "$n" strict) || return 1
  tn_relay2_up "$n" || return 1
  # Relay 2 is farther away, so every device makes relay 1 its home.
  docker exec tn-relay2 tc qdisc replace dev eth0 root netem delay 40ms
  fgame "$n" "$LONG" 60 || return 1
  wait_moves "$n" 1 || return 1
  local t before
  before=$(tn_peer_log "$n" | grep -c '^ROUTE_CHANGED' || true)
  tn_relay_block "$n" "$TN_RELAY_IP"
  for ((t = 0; t < 300; t++)); do
    (( $(tn_peer_log "$n" | grep -c '^ROUTE_CHANGED' || true) > before )) && break
    sleep 0.2
  done
  (( t < 300 )) || { echo "    peer $n never re-homed"; dump "$n"; RELAYS=1; return 1; }
  echo "    peer $n re-homed on relay 2 after $((t / 5)) s"
  all_agree "$LONG" $all || { RELAYS=1; return 1; }
  RELAYS=1
  gaps $all
  host_changes $all
}

# The plan's NET-010 case: the last member is cut off, and while it is, relay
# 1 goes away for everyone, so every device re-homes on relay 2. When the
# member comes back its links can only form through relay 2.
sc_relaygone() { # n
  local n=$1 all t
  all=$(seq_list 1 "$n")
  RELAYS=2
  tn_inet_topology "$n" $(all_kinds "$n" strict) || return 1
  tn_relay2_up "$n" || return 1
  docker exec tn-relay2 tc qdisc replace dev eth0 root netem delay 40ms
  fgame "$n" "$LONG" 60 || { RELAYS=1; return 1; }
  wait_moves "$n" 1 || { RELAYS=1; return 1; }
  tn_home_cut "$n"
  docker stop tn-relay >/dev/null
  sleep 15
  tn_home_heal "$n"
  all_agree "$LONG" $all || { RELAYS=1; return 1; }
  RELAYS=1
  gaps $all
  host_changes $all
}

# The host's home starts blocking UDP: every link of the host goes relayed.
sc_hostudp() { # n
  local n=$1 all
  all=$(seq_list 1 "$n")
  tn_inet_topology "$n" || return 1
  fgame "$n" "$LONG" 60 || return 1
  wait_links 1 $((n - 1)) 0 60 || return 1
  tn_udp_block 1
  wait_links 1 0 $((n - 1)) 60 || return 1
  echo "    UDP blocked at the host: every link of the host relayed after ${WAITED} s"
  all_agree "$LONG" $all || return 1
  gaps $all
  # NET-013: the Internet timers outlast Iroh's 15 s silent-path timeout.
  no_host_change $all
}

sc_relaydown() { # n
  local n=$1 all
  all=$(seq_list 1 "$n")
  tn_inet_topology "$n" $(all_kinds "$n" strict) || return 1
  fgame "$n" $((n * 8)) 60 || return 1
  wait_moves 1 1 || return 1
  tn_relay_stop tn-relay
  sleep 5
  tn_relay_start tn-relay || return 1
  all_agree $((n * 8)) $all || return 1
  gaps $all
  host_changes $all
}

sc_hostkill() { # n
  local n=$1 moves=$(($1 * 6))
  tn_inet_topology "$n" $(alt_kinds "$n") || return 1
  fgame "$n" "$moves" 10 || return 1
  wait_moves 1 1 || return 1
  if (( n == 2 )); then
    tn_kill 1; sleep 3; tn_inet_restart 1
    restart_peer 1 "$moves"
    all_agree "$moves" 1 2
  else
    tn_kill 1
    all_agree "$moves" $(seq_list 2 "$n") && log_has 2 HOST_CHANGED
  fi
}

sc_restart() { # n
  local n=$1 moves=$(($1 * 6))
  tn_inet_topology "$n" $(alt_kinds "$n") || return 1
  fgame "$n" "$moves" 30 || return 1
  wait_moves "$n" 1 || return 1
  tn_kill "$n"; sleep 3; tn_inet_restart "$n"
  restart_peer "$n" "$moves"
  all_agree "$moves" $(seq_list 1 "$n") && log_has "$n" RECONNECTED
}

sc_cut() { # n
  local n=$1 moves=$(($1 * 6))
  tn_inet_topology "$n" $(alt_kinds "$n") || return 1
  fgame "$n" "$moves" 30 || return 1
  wait_moves "$n" 1 || return 1
  tn_home_cut "$n"; sleep 3; tn_home_heal "$n"
  all_agree "$moves" $(seq_list 1 "$n") || return 1
  gaps $(seq_list 1 "$n")
}

sc_hostblip() { # n
  local n=$1 moves=$(($1 * 6))
  tn_inet_topology "$n" $(alt_kinds "$n") || return 1
  fgame "$n" "$moves" 30 || return 1
  wait_moves 1 1 || return 1
  tn_home_cut 1; sleep 4; tn_home_heal 1
  all_agree "$moves" $(seq_list 1 "$n") || return 1
  gaps $(seq_list 1 "$n")
  host_changes $(seq_list 1 "$n")
}

sc_isolate() { # n
  local n=$1 moves=$(($1 * 6))
  tn_inet_topology "$n" $(alt_kinds "$n") || return 1
  fgame "$n" "$moves" 60 || return 1
  wait_moves 1 1 || return 1
  # Past the Internet election timeout (23 s, NET-013, NET-014).
  tn_home_cut 1; sleep 35; tn_home_heal 1
  if (( n == 2 )); then
    all_agree "$moves" 1 2
  else
    all_agree "$moves" $(seq_list 1 "$n") && log_has 2 HOST_CHANGED
  fi
}

# ---------------------------------------------------------------------------
# Internet fault soak (plan §4 "Soak", as M15's on the LAN). Each round, from
# its seed: 2-8 players, each home easy or strict at random, and up to three
# faults. No cut is longer than the removal delay (20 s), so a correct
# TurnNet always ends with one agreed head. TN_LOG_DIR keeps every peer's
# full log of a failed round.
soak_round() { # seed
  local seed=$1 n moves=60 rm=20 k f i j killed="" moved="" kinds=() desc=()
  RANDOM=$seed
  n=$((2 + RANDOM % 7))
  for ((i = 1; i <= n; i++)); do if ((RANDOM % 2)); then kinds+=(easy); else kinds+=(strict); fi; done
  echo "    seed=$seed players=$n homes=${kinds[*]}"
  tn_inet_topology "$n" "${kinds[@]}" || { tn_down; return 1; }
  fgame "$n" "$moves" "$rm" || { tn_down; return 1; }
  for k in 1 2 3; do
    wait_moves 1 $((k * 2)) || true
    if log_has 1 DONE || log_has 1 ENDED; then
      desc+=("(the game was over before fault $k)"); break
    fi
    # The host is killed for good only as the last fault, and only when two
    # or more would survive (one survivor cannot elect, HM-011).
    f=$((RANDOM % 9))
    if (( f == 8 && (k < 3 || n < 3) )); then f=$((RANDOM % 8)); fi
    i=$((2 + RANDOM % (n - 1)))
    # A moved peer is in another home: faults on home i would miss it.
    if [[ " $moved " == *" $i "* ]] && (( f != 2 && f != 7 && f != 8 )); then f=2; fi
    case $f in
      0) local ms=$((20 + RANDOM % 80)) pct=$((1 + RANDOM % 5)) secs=$((3 + RANDOM % 8))
         desc+=("loss: peer $i delay ${ms}ms loss ${pct}% for ${secs}s")
         tn_netem "$i" delay "${ms}ms" loss "${pct}%"; sleep "$secs"; tn_netem_clear "$i" ;;
      1) local secs=$((2 + RANDOM % 9))
         desc+=("cut: home $i off for ${secs}s")
         tn_home_cut "$i"; sleep "$secs"; tn_home_heal "$i" ;;
      2) local secs=$((3 + RANDOM % 10))
         desc+=("isolate: the host's home off for ${secs}s")
         tn_home_cut 1; sleep "$secs"; tn_home_heal 1 ;;
      3) desc+=("restart: peer $i from its blob")
         tn_kill "$i"; sleep $((1 + RANDOM % 4)); tn_inet_restart "$i"
         tn_peer_run "$i" restore --blob /tmp/blob --moves "$moves" $(relay_args) --remove-after "$rm" \
           --timeout 400 --move-delay "$DELAY"
         tn_peer_wait "$i" 60 "RECONNECTED\|FAIL" || true ;;
      4) desc+=("move: peer $i to another home")
         tn_move_home "$i" "$i" $((i + 10)) "${kinds[i - 1]}"; moved+=" $i" ;;
      5) local secs=$((3 + RANDOM % 13))
         desc+=("udp: home $i blocks UDP for ${secs}s")
         tn_udp_block "$i"; sleep "$secs"; tn_udp_unblock "$i" ;;
      6) desc+=("newip: home $i gets a new public address")
         tn_router_new_ip "$i" ;;
      7) local secs=$((2 + RANDOM % 7))
         desc+=("relay: down for ${secs}s")
         tn_relay_stop tn-relay; sleep "$secs"; tn_relay_start tn-relay ;;
      8) desc+=("hostkill: the host killed for good")
         tn_kill 1; killed=1 ;;
    esac
  done
  printf '      %s\n' "${desc[@]}"
  local alive=()
  for ((i = 1; i <= n; i++)); do [[ $i == "$killed" ]] || alive+=("$i"); done
  local rc=0
  all_agree "$moves" "${alive[@]}" || rc=1
  (( rc )) || { gaps "${alive[@]}"; host_changes "${alive[@]}"; }
  if (( rc )) && [[ -n ${TN_LOG_DIR:-} ]]; then
    mkdir -p "$TN_LOG_DIR"
    for ((i = 1; i <= n; i++)); do tn_peer_log "$i" >"$TN_LOG_DIR/inet-soak-$seed-peer$i.log"; done
  fi
  tn_down
  return $rc
}

soak() {
  local rounds=${TN_SOAK_ROUNDS:-12} seed=${TN_SOAK_SEED:-$(date +%s)} r
  echo "== Internet soak: $rounds rounds from seed $seed"
  for ((r = 0; r < rounds; r++)); do
    check "round $((r + 1))" soak_round $((seed + r))
  done
}

FAULTS=(pathswitch hostudp newip move moveall rehome relaygone relaydown hostkill restart cut hostblip isolate)

scenarios=()
counts=()
while (( $# )); do
  if [[ $1 == -- ]]; then shift; counts=("$@"); break; fi
  scenarios+=("$1"); shift
done
(( ${#scenarios[@]} )) || scenarios=(control smoke direct relayed mixed)
if [[ ${scenarios[*]} == faults ]]; then scenarios=("${FAULTS[@]}"); fi
(( ${#counts[@]} )) || counts=(2 4 8)

tn_down
tn_build_peer
for s in "${scenarios[@]}"; do
  case $s in
    control | smoke | mixed | soak) "$s" ;;
    direct | relayed) for n in "${counts[@]}"; do "$s" "$n"; done ;;
    pathswitch | hostudp | newip | move | moveall | rehome | relaygone | relaydown | hostkill | restart | cut | hostblip | isolate)
      for n in "${counts[@]}"; do
        echo "== $s, $n peers"
        check "$s at $n peers" "sc_$s" "$n"
        tn_down
      done ;;
    *) echo "unknown scenario $s"; exit 2 ;;
  esac
done
if (( FAILS )); then echo "internet: $FAILS check(s) failed"; exit 1; fi
echo "internet: all checks passed"
