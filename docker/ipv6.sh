#!/usr/bin/env bash
# M19 IPv6 scenarios (Decisions TEST-013) on the Docker Internet topology of
# internet.sh. Homes keep IPv4 behind NAT and also get routed IPv6 with no
# NAT, behind a router that drops unasked inbound IPv6, as most home and
# mobile IPv6 is (Jio gives most phones IPv6). The relay stays on IPv4.
#
#   control  the harness itself: IPv6 is routed between homes, nothing
#            unasked gets into a home, IPv4 UDP stays blocked
#   v6only   every home strict6 (UDP blocked on IPv4, IPv6 open): every link
#            ends direct, so over IPv6; play works
#   mixed    homes 1-2 strict6, the others strict (IPv4 only, UDP blocked):
#            the IPv6 pair goes direct, every link to an IPv4-only home is
#            relayed; play works
#
# Usage: docker/ipv6.sh [control|v6only|mixed]... [-- counts...]
#   default: control v6only mixed; counts 2 4 8 (mixed: 4 8)
set -euo pipefail
source "$(dirname "$0")/lib.sh"
export TN_INET6=1
trap tn_down EXIT

FAILS=0
check() { # check "what" command...
  local what=$1; shift
  if "$@"; then echo "  ok   $what"; else echo "  FAIL $what"; FAILS=$((FAILS + 1)); fi
}

relay_args() { echo --relay "$TN_RELAY_URL" --relay-cert "$TN_RELAY_CERT"; }
seq_list() { seq -s ' ' "$1" "$2"; }

dump() {
  local i
  for i in "$@"; do
    echo "    -- peer $i"
    tn_peer_log "$i" | grep -v '^INVITE \|^MOVE' | tail -n "${TN_DUMP_LINES:-8}" | sed 's/^/       /'
  done
}

game() { # n
  local n=$1 i inv moves=$(($1 * 6)) lines
  tn_peer_run 1 host --players "$n" --moves "$moves" --move-delay 300 $(relay_args) \
    --invite-out /tmp/invite --timeout 200
  tn_peer_wait 1 45 INVITE || { echo "    no invite"; dump 1; return 1; }
  inv=$(tn_exec 1 cat /tmp/invite)
  for ((i = 2; i <= n; i++)); do
    tn_peer_run "$i" join --invite "$inv" --moves "$moves" --move-delay 300 $(relay_args) --timeout 200
  done
  for ((i = 1; i <= n; i++)); do
    tn_peer_wait "$i" 200 "ENDED\|FAIL" || { echo "    peer $i: no result"; dump $(seq_list 1 "$n"); return 1; }
    tn_peer_log "$i" | grep -qx "ENDED Ended" || { dump "$i"; return 1; }
  done
  lines=$(for ((i = 1; i <= n; i++)); do tn_peer_log "$i" | grep '^DONE'; done)
  [[ $(sort -u <<<"$lines" | wc -l) == 1 && $(grep -c . <<<"$lines") == "$n" ]] || { echo "    $lines"; return 1; }
  grep -q "^DONE counter=$moves " <<<"$lines"
}

paths_field() { tn_peer_log "$1" | sed -n "s/^PATHS .*$2=\([0-9]*\).*/\1/p"; }

paths_are() { # peer direct relayed
  local d r
  d=$(paths_field "$1" direct_last); r=$(paths_field "$1" relayed_last)
  [[ $d == "$2" && $r == "$3" ]] || { echo "    peer $1: $(tn_peer_log "$1" | grep '^PATHS')"; return 1; }
}

control() {
  echo "== IPv6 harness control"
  tn_inet_topology 3 strict6 strict6 strict
  check "IPv6 is routed: peer 1 reaches router 2's public IPv6 address" \
    tn_exec 1 ping -6 -c1 -W2 "$(tn_wan6_ip 2)"
  check "an IPv4-only home has no IPv6 address" \
    bash -c "! docker exec $(tn_name 3) ip -6 addr show scope global | grep -q inet6"
  local before after
  before=$(docker exec "$(tn_router 2)" ip6tables -L FORWARD -v -x -n | awk '/DROP/ { print $1; exit }')
  check "an unasked ping from home 1 to home 2's peer does not get in" \
    bash -c "! docker exec $(tn_name 1) ping -6 -c2 -W1 $(tn_home6_ip 2) >/dev/null 2>&1"
  after=$(docker exec "$(tn_router 2)" ip6tables -L FORWARD -v -x -n | awk '/DROP/ { print $1; exit }')
  check "home 2's router dropped it" test "$after" -gt "$before"
  check "IPv4 UDP is still blocked in the strict6 homes" \
    bash -c "docker exec $(tn_router 1) iptables -L FORWARD -n | grep -Eq 'DROP +(udp|17) '"
  tn_down
}

v6only() { # n
  local n=$1 k=() i ok=1
  for ((i = 1; i <= n; i++)); do k+=(strict6); done
  echo "== $n peers, every home IPv6 (UDP blocked on IPv4)"
  tn_inet_topology "$n" "${k[@]}" || return 1
  check "the game ends cleanly and all agree" game "$n"
  for ((i = 1; i <= n; i++)); do paths_are "$i" $((n - 1)) 0 || ok=0; done
  check "every link ends direct: over IPv6, the only direct path" test "$ok" = 1
  tn_down
}

mixed() { # n
  local n=$1 k=(strict6 strict6) i ok=1
  for ((i = 3; i <= n; i++)); do k+=(strict); done
  echo "== $n peers: homes 1-2 IPv6, the others IPv4 only (UDP blocked)"
  tn_inet_topology "$n" "${k[@]}" || return 1
  check "the game ends cleanly and all agree" game "$n"
  for i in 1 2; do paths_are "$i" 1 $((n - 2)) || ok=0; done
  for ((i = 3; i <= n; i++)); do paths_are "$i" 0 $((n - 1)) || ok=0; done
  check "the IPv6 pair is direct, every link to an IPv4-only home relayed" test "$ok" = 1
  tn_down
}

scenarios=()
counts=()
while (( $# )); do
  if [[ $1 == -- ]]; then shift; counts=("$@"); break; fi
  scenarios+=("$1"); shift
done
(( ${#scenarios[@]} )) || scenarios=(control v6only mixed)

tn_down
tn_build_peer
for s in "${scenarios[@]}"; do
  case $s in
    control) control ;;
    v6only) for n in ${counts[*]:-2 4 8}; do v6only "$n"; done ;;
    mixed) for n in ${counts[*]:-4 8}; do (( n >= 3 )) && mixed "$n"; done ;;
    *) echo "unknown scenario $s"; exit 2 ;;
  esac
done
if (( FAILS )); then echo "ipv6: $FAILS check(s) failed"; exit 1; fi
echo "ipv6: all checks passed"
