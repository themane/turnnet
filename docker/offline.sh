#!/usr/bin/env bash
# M15 offline Local LAN acceptance (Spec §64 steps 25-26, §65 "Local LAN";
# plan §8 M15). One turnnet-peer process per container on a LAN whose
# gateway has no uplink (a Wi-Fi router with its Internet unplugged), relays
# disabled, DNS pointed off the LAN. The gateway counts every packet any peer
# sends off the LAN (lib.sh tn_gateway_up); the count must stay 0.
#
#   control  negative control: a name lookup and a packet sent off the LAN
#            are counted per sender, LAN traffic is not, so the off-LAN
#            check can fail
#   accept   one game per count, everything in one session, no invites:
#              every joiner finds the host by mDNS and joins;
#              a member is killed mid-game and restored from its blob;
#              the host is killed for good, a survivor takes over, removes
#              it, and a fresh device finds the new host by mDNS and joins
#              (2 players: the host is restored from its blob instead, since
#              one survivor cannot elect, HM-011);
#            passes when every peer ends cleanly with the same head, every
#            path was direct (none relayed) and no peer sent a single packet
#            off the LAN                                        n = 2..8
#   soak     randomized fault schedules: each round picks a player count
#            (2-8), how the joiners join (mDNS or invite) and three faults
#            (loss, member cut, host isolation below or past the election
#            timeout, member restart from its blob, address change, host
#            death); passes when every survivor ends with the same head and
#            nothing left the LAN. Seeded: TN_SOAK_SEED, TN_SOAK_ROUNDS;
#            TN_LOG_DIR keeps the full peer logs of a failed round.
#
# Usage: docker/offline.sh [scenario...] [-- counts...]
#   default: control accept soak; accept at 2 3 4 5 6 7 8
set -euo pipefail
source "$(dirname "$0")/lib.sh"
export TN_INTERNAL=1
trap tn_down EXIT

DELAY=${TN_MOVE_DELAY:-250}
FAILS=0
check() { # check "what" command...
  local what=$1; shift
  if "$@"; then echo "  ok   $what"; else echo "  FAIL $what"; FAILS=$((FAILS + 1)); fi
}
not() { ! "$@"; }

dump() { # peers...
  local i
  for i in "$@"; do
    echo "    -- peer $i"
    tn_peer_log "$i" | grep -v '^INVITE' | tail -n "${TN_DUMP_LINES:-10}" | sed 's/^/       /'
  done
}

seq_list() { seq -s ' ' "$1" "$2"; }
log_has() { tn_peer_log "$1" | grep -q "^$2"; }
count_lines() { tn_peer_log "$1" | grep -c "^$2" || true; }

# Every listed peer ends with `ENDED Ended` and all print the same DONE line.
all_agree() { # moves peers...
  local moves=$1 i lines; shift
  for i in "$@"; do
    tn_peer_wait "$i" 300 "ENDED\|FAIL" || { echo "    peer $i: no result"; dump "$@"; return 1; }
    tn_peer_log "$i" | grep -qx "ENDED Ended" || { echo "    peer $i did not end cleanly"; dump "$@"; return 1; }
  done
  lines=$(for i in "$@"; do tn_peer_log "$i" | grep '^DONE'; done)
  [[ $(grep -c . <<<"$lines") == "$#" ]] || { echo "    expected $# DONE lines"; dump "$@"; return 1; }
  [[ $(sort -u <<<"$lines" | wc -l) == 1 ]] || { echo "    peers disagree:"; sort -u <<<"$lines" | sed 's/^/      /'; return 1; }
  grep -q "^DONE counter=$moves " <<<"$lines" || { echo "    $lines"; return 1; }
}

# Every listed peer saw at least one direct LAN path and never a relayed one.
direct_only() { # peers...
  local i line
  for i in "$@"; do
    line=$(tn_peer_log "$i" | grep '^PATHS' || true)
    [[ $line =~ ^PATHS\ direct_max=([0-9]+)\ relayed=0( |$) ]] && (( BASH_REMATCH[1] >= 1 )) ||
      { echo "    peer $i: '${line:-no PATHS line}'"; return 1; }
  done
}

# Packets sent off the LAN, counted per sender by the gateway (lib.sh).
nothing_left_lan() { # n
  local i v bad=0
  for ((i = 0; i <= $1; i++)); do
    v=$(tn_offlan "$i")
    (( ${v:-1} == 0 )) || { echo "    peer $i sent ${v:-?} packet(s) off the LAN"; bad=1; }
  done
  return $bad
}

# A LAN with no Internet: the gateway forwards nothing, DNS points off the LAN.
lan_up() { # n
  local i
  tn_up "$1"
  tn_gateway_up "$1"
  for ((i = 1; i <= $1; i++)); do tn_gw_route "$i"; tn_no_dns "$i"; done
}
kill_peer() { tn_kill "$1"; }
restart_container() { tn_restart "$1"; tn_gw_route "$1"; tn_no_dns "$1"; }

COMMON=(--bind 0.0.0.0:7000 --timeout 400 --move-delay "$DELAY")

# Waits until peer i has moved at least k times.
wait_moves() { # i k [secs]
  local t
  for ((t = 0; t < ${3:-60} * 5; t++)); do
    (( $(count_lines "$1" MOVE) >= $2 )) && return 0
    sleep 0.2
  done
  return 1
}

# Waits until any of the listed peers has a line starting with WORD.
wait_any() { # secs word peers...
  local secs=$1 word=$2 t i; shift 2
  for ((t = 0; t < secs * 5; t++)); do
    for i in "$@"; do log_has "$i" "$word" && return 0; done
    sleep 0.2
  done
  return 1
}

# Host on peer 1, joiners 2..n by mDNS (or invite); everyone keeps a blob.
start_game() { # n moves remove_after mode(mdns|invite)
  local n=$1 moves=$2 rm=$3 mode=$4 i inv
  tn_peer_run 1 host --players "$n" --moves "$moves" --name lan --blob /tmp/blob \
    --remove-after "$rm" --invite-out /tmp/invite "${COMMON[@]}"
  tn_peer_wait 1 20 INVITE || { echo "    host gave no invite"; dump 1; return 1; }
  inv=$(tn_exec 1 cat /tmp/invite)
  for ((i = 2; i <= n; i++)); do
    if [[ $mode == mdns ]]; then
      tn_peer_run "$i" discover --moves "$moves" --blob /tmp/blob --remove-after "$rm" "${COMMON[@]}"
    else
      tn_peer_run "$i" join --invite "$inv" --moves "$moves" --blob /tmp/blob --remove-after "$rm" "${COMMON[@]}"
    fi
  done
  for ((i = 1; i <= n; i++)); do
    tn_peer_wait "$i" 60 READY || { echo "    peer $i not ready"; dump "$i"; return 1; }
  done
}

restore_peer() { # i moves remove_after
  tn_peer_run "$1" restore --blob /tmp/blob --moves "$2" --remove-after "$3" "${COMMON[@]}"
}

# --- negative controls ----------------------------------------------------

control() {
  local rc=0 v
  lan_up 2
  tn_exec 1 getent hosts relay.example.org >/dev/null 2>&1 || true
  v=$(tn_offlan 1)
  (( v > 0 )) || { echo "    a name lookup was not counted"; rc=1; }
  tn_exec 2 bash -c 'echo x > /dev/udp/203.0.113.7/3478' 2>/dev/null || true
  v=$(tn_offlan 2)
  (( v == 1 )) || { echo "    one UDP packet off the LAN counted as $v"; rc=1; }
  tn_exec 1 ping -c1 -W1 "$(tn_ip 2)" >/dev/null || { echo "    the LAN itself does not work"; rc=1; }
  (( $(tn_offlan 0) == 0 )) || { echo "    LAN traffic counted as off-LAN"; rc=1; }
  nothing_left_lan 2 >/dev/null && { echo "    the off-LAN check passed after off-LAN traffic"; rc=1; }
  tn_down
  return $rc
}

# --- acceptance -----------------------------------------------------------

accept() { # n
  local n=$1 moves=100 rm=12 i mvs survivor
  lan_up "$n"
  check "the gateway has no route to the Internet" not docker exec tn-gw ping -c1 -W1 1.1.1.1
  if ! start_game "$n" "$moves" "$rm" mdns; then
    check "all $n peers found the host by mDNS and the mesh came up" false; tn_down; return
  fi
  check "the $((n - 1)) joiner(s) found the host by mDNS, no invite" \
    sh -c "for i in $(seq_list 2 "$n"); do docker exec tn-peer-\$i cat /tmp/peer.log | grep -q '^DISCOVERED name=lan ' || exit 1; done"

  # A member dies mid-game and comes back from its blob (new Iroh identity).
  wait_moves "$n" 1 || true
  kill_peer "$n"; sleep 3; restart_container "$n"
  restore_peer "$n" "$moves" "$rm"
  tn_peer_wait "$n" 60 RECONNECTED || true
  check "a killed member restored from its blob reconnected" log_has "$n" RECONNECTED

  # The host dies.
  mvs=$(count_lines 2 MOVE)
  wait_moves 2 $((mvs + 1)) || true
  kill_peer 1
  if (( n == 2 )); then
    sleep 3; restart_container 1
    restore_peer 1 "$moves" "$rm"
    tn_peer_wait 1 60 RECONNECTED || tn_peer_wait 2 5 RECONNECTED || true
    check "the game finishes after the host is restored" all_agree "$moves" 1 2
    check "every path was direct, none relayed" direct_only 1 2
  else
    wait_any 60 HOST_CHANGED $(seq_list 2 "$n") || true
    check "a survivor took over as host" wait_any 1 HOST_CHANGED $(seq_list 2 "$n")
    check "the new host removed the dead one" wait_any 40 REMOVED_PEER $(seq_list 2 "$n")
    # A fresh device on the same container finds the new host by mDNS.
    restart_container 1
    tn_peer_run 1 discover --moves "$moves" --blob /tmp/blob2 --remove-after "$rm" "${COMMON[@]}"
    tn_peer_wait 1 60 JOINED || true
    check "a fresh device found the new host by mDNS and joined" \
      sh -c "docker exec tn-peer-1 cat /tmp/peer.log | grep -q '^DISCOVERED ' && docker exec tn-peer-1 cat /tmp/peer.log | grep -qx JOINED"
    check "all $n peers finish with the same head ($moves moves)" all_agree "$moves" $(seq_list 1 "$n")
    check "every path was direct, none relayed" direct_only $(seq_list 1 "$n")
  fi
  check "no peer sent a packet off the LAN (relays, DNS, Internet)" nothing_left_lan "$n"
  tn_down
}

# --- randomized fault soak ------------------------------------------------

# One round. Faults never make a cut longer than the removal delay (20 s),
# so a correct TurnNet always ends with one agreed head (a longer cut is a
# real split; faults.sh `control` shows the check catches it).
soak_round() { # seed
  local seed=$1 n mode moves=60 rm=20 k f i j killed="" desc=()
  RANDOM=$seed
  n=$((2 + RANDOM % 7))
  if ((RANDOM % 2)); then mode=mdns; else mode=invite; fi
  lan_up "$n"
  echo "    seed=$seed players=$n join=$mode"
  start_game "$n" "$moves" "$rm" "$mode" || { tn_down; return 1; }
  for k in 1 2 3; do
    wait_moves 1 $((k * 2)) 60 || true
    # A fault after the host has ended the game tests nothing: a device
    # restored then finds no one (seed 1023 did this before the guard).
    if log_has 1 DONE || log_has 1 ENDED; then
      desc+=("(the game was over before fault $k)"); break
    fi
    # The host is killed for good only as the last fault, and only when two
    # or more would survive (one survivor cannot elect, HM-011).
    f=$((RANDOM % 6))
    if (( f == 5 && (k < 3 || n < 3) )); then f=$((RANDOM % 5)); fi
    i=$((2 + RANDOM % (n - 1)))
    case $f in
      0) local ms=$((20 + RANDOM % 80)) pct=$((1 + RANDOM % 5)) secs=$((3 + RANDOM % 8))
         desc+=("loss: peer $i delay ${ms}ms loss ${pct}% for ${secs}s")
         tn_netem "$i" delay "${ms}ms" loss "${pct}%"; sleep "$secs"; tn_netem_clear "$i" ;;
      1) local secs=$((2 + RANDOM % 9))
         desc+=("cut: peer $i off for ${secs}s")
         tn_partition "$i" "$(for ((j = 1; j <= n; j++)); do (( j != i )) && echo -n "$j "; done)"
         sleep "$secs"; tn_heal "$n" ;;
      2) local secs=$((3 + RANDOM % 10))
         desc+=("isolate: host off for ${secs}s")
         tn_partition 1 "$(seq_list 2 "$n")"; sleep "$secs"; tn_heal "$n" ;;
      3) desc+=("restart: peer $i from its blob")
         kill_peer "$i"; sleep $((1 + RANDOM % 4)); restart_container "$i"
         restore_peer "$i" "$moves" "$rm"
         tn_peer_wait "$i" 60 "RECONNECTED\|FAIL" || true ;;
      4) desc+=("move: peer $i changes address")
         # Everyone gains an address on a second network first, and waits
         # until the others have it, as in faults.sh `move`; only then does
         # the mover leave the first one. (Everyone changing address at the
         # same moment is a different case: plan, "M15 as built".)
         tn_net2_join "$n"
         for ((j = 1; j <= n; j++)); do tn_peer_wait "$j" 30 ROUTE_CHANGED || true; done
         sleep 3
         # The wait above can outlast the game (seed 2041).
         if log_has 1 DONE || log_has 1 ENDED; then
           desc+=("(the game was over before the mover left)"); break
         fi
         tn_net1_leave "$i" ;;
      5) desc+=("hostkill: container 1 killed for good")
         kill_peer 1; killed=1 ;;
    esac
    # A moved peer is no longer on the first network, so cuts and netem on
    # it would act on the wrong interface: stop here after a move.
    [[ $f == 4 ]] && break
  done
  printf '      %s\n' "${desc[@]}"
  local alive=()
  for ((i = 1; i <= n; i++)); do [[ $i == "$killed" ]] || alive+=("$i"); done
  local rc=0
  all_agree "$moves" "${alive[@]}" || rc=1
  direct_only "${alive[@]}" || rc=1
  nothing_left_lan "$n" || rc=1
  # TN_LOG_DIR=dir keeps every peer's full log of a failed round there.
  if (( rc )) && [[ -n ${TN_LOG_DIR:-} ]]; then
    mkdir -p "$TN_LOG_DIR"
    for ((i = 1; i <= n; i++)); do tn_peer_log "$i" >"$TN_LOG_DIR/soak-$seed-peer$i.log"; done
  fi
  tn_down
  return $rc
}

soak() {
  local rounds=${TN_SOAK_ROUNDS:-12} seed=${TN_SOAK_SEED:-$(date +%s)} r
  echo "== soak: $rounds rounds from seed $seed"
  for ((r = 0; r < rounds; r++)); do
    check "round $((r + 1))" soak_round $((seed + r))
  done
}

scenarios=() counts=()
while (($#)); do
  if [[ $1 == -- ]]; then shift; counts=("$@"); break; fi
  scenarios+=("$1"); shift
done
(( ${#scenarios[@]} )) || scenarios=(control accept soak)

tn_build_peer
for s in "${scenarios[@]}"; do
  case $s in
    control) echo "== negative control: off-LAN traffic is counted"; check "a lookup and a packet off the LAN fail the check" control ;;
    accept) for n in ${counts[*]:-2 3 4 5 6 7 8}; do echo "== accept: $n peers"; accept "$n"; done ;;
    soak) soak ;;
    *) echo "unknown scenario $s"; exit 2 ;;
  esac
done

if (( FAILS )); then echo "offline: $FAILS check(s) failed"; exit 1; fi
echo "offline: all checks passed"
