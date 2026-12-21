#!/usr/bin/env bash
# Docker multi-process harness for TurnNet (Decisions TEST-010).
# Source this file; every function works on peers 1..N of one test network.
#
# Environment (all optional):
#   TN_IMAGE   peer image            (default turnnet-netpeer:dev)
#   TN_NET     Docker network name   (default turnnet-test)
#   TN_PREFIX  first three octets    (default 10.231.0, subnet $TN_PREFIX.0/24)
#   TN_INTERNAL=1  make the network --internal: no route to the Internet,
#                  like a Wi-Fi router with its uplink unplugged (LAN-002)
#
# Peer i is container tn-peer-i at $TN_PREFIX.(10+i). Fixed addresses survive
# a kill and restart, like a device that comes back on the same Wi-Fi.
# Faults (netem, partitions) live in the container's network namespace, so a
# restart clears them, as a real process restart would.

TN_IMAGE=${TN_IMAGE:-turnnet-netpeer:dev}
TN_NET=${TN_NET:-turnnet-test}
TN_PREFIX=${TN_PREFIX:-10.231.0}
TN_LABEL=turnnet.harness=1
TN_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

tn_name() { echo "tn-peer-$1"; }
tn_ip() { echo "$TN_PREFIX.$((10 + $1))"; }
tn_exec() { local i=$1; shift; docker exec "$(tn_name "$i")" "$@"; }

# Build the placeholder peer image.
tn_build() {
  docker build -q -t "$TN_IMAGE" -f "$TN_DIR/peer.Dockerfile" "$TN_DIR" >/dev/null
}

# Build the TurnNet peer image from a release build of turnnet-peer and use
# it for this run (sets TN_IMAGE).
TN_PEER_IMAGE=${TN_PEER_IMAGE:-turnnet-peer:dev}
tn_build_peer() {
  local root ctx
  root=$(cd "$TN_DIR/.." && pwd)
  (cd "$root" && cargo build -q --release -p turnnet-peer) || return 1
  ctx=$(mktemp -d)
  cp "$root/target/release/turnnet-peer" "$ctx/"
  cp "$TN_DIR/turnnet-peer.Dockerfile" "$ctx/Dockerfile"
  docker build -q -t "$TN_PEER_IMAGE" "$ctx" >/dev/null 2>&1
  local rc=$?
  rm -r "$ctx"
  TN_IMAGE=$TN_PEER_IMAGE
  return $rc
}

# Start a network and peers 1..N (2..8).
tn_up() {
  local n=$1 i internal=()
  if (( n < 2 || n > 8 )); then echo "tn_up: players must be 2..8, got $n" >&2; return 1; fi
  [[ ${TN_INTERNAL:-0} == 1 ]] && internal=(--internal)
  docker network create "${internal[@]}" --subnet "$TN_PREFIX.0/24" --label "$TN_LABEL" "$TN_NET" >/dev/null
  for ((i = 1; i <= n; i++)); do
    docker run -d --name "$(tn_name "$i")" --hostname "$(tn_name "$i")" \
      --network "$TN_NET" --ip "$(tn_ip "$i")" --cap-add NET_ADMIN \
      --label "$TN_LABEL" "$TN_IMAGE" >/dev/null
    tn_mroute "$i"
  done
}

# An --internal network has no default route, so the kernel does not know
# where multicast goes and mDNS cannot join 224.0.0.251. A real Wi-Fi router
# gives a gateway even with its uplink unplugged; this route stands in for
# it (multicast only: the Internet stays unreachable). Found in M14.
tn_mroute() {
  [[ ${TN_INTERNAL:-0} == 1 ]] || return 0
  tn_exec "$1" ip route replace 224.0.0.0/4 dev eth0
}

# Remove every harness container and network. Safe to call twice.
tn_down() {
  local ids
  ids=$(docker ps -aq --filter "label=$TN_LABEL")
  [[ -n $ids ]] && docker rm -f $ids >/dev/null
  docker network rm "$TN_NET" >/dev/null 2>&1 || true
  docker network rm "$TN_NET2" >/dev/null 2>&1 || true
}

# A second network for address changes. Peer i gets $TN_PREFIX2.(10+i) on it.
TN_NET2=${TN_NET2:-turnnet-test2}
TN_PREFIX2=${TN_PREFIX2:-10.232.0}
tn_ip2() { echo "$TN_PREFIX2.$((10 + $1))"; }

# Connect peers 1..N to the second network too (every peer gains an address).
tn_net2_join() {
  local n=$1 i internal=()
  [[ ${TN_INTERNAL:-0} == 1 ]] && internal=(--internal)
  docker network create "${internal[@]}" --subnet "$TN_PREFIX2.0/24" --label "$TN_LABEL" "$TN_NET2" >/dev/null
  for ((i = 1; i <= n; i++)); do
    docker network connect --ip "$(tn_ip2 "$i")" "$TN_NET2" "$(tn_name "$i")"
  done
}

# Peer i leaves the first network: its first address is gone and it keeps
# only its second-network address, like a phone that moved to another Wi-Fi
# address. Its process keeps running.
tn_net1_leave() { docker network disconnect "$TN_NET" "$(tn_name "$1")"; }

# Shape peer i's outgoing traffic, e.g. tn_netem 3 delay 100ms loss 10%.
tn_netem() { local i=$1; shift; tn_exec "$i" tc qdisc replace dev eth0 root netem "$@"; }
tn_netem_clear() { tn_exec "$1" tc qdisc del dev eth0 root 2>/dev/null || true; }

# Cut the link between peers i and j, both directions.
tn_cut() {
  tn_exec "$1" ip route add blackhole "$(tn_ip "$2")/32"
  tn_exec "$2" ip route add blackhole "$(tn_ip "$1")/32"
}

# Split peers into groups: tn_partition "1 2" "3 4". Cuts every cross pair.
tn_partition() {
  local a b
  for a in $1; do for b in $2; do tn_cut "$a" "$b"; done; done
}

# Remove every cut and netem rule on peers 1..N.
tn_heal() {
  local n=$1 i
  for ((i = 1; i <= n; i++)); do
    tn_exec "$i" ip route flush type blackhole 2>/dev/null || true
    tn_netem_clear "$i"
  done
}

# Process death and restart of peer i.
tn_kill() { docker kill "$(tn_name "$1")" >/dev/null; }
tn_restart() { docker start "$(tn_name "$1")" >/dev/null; tn_mroute "$1"; }

# Drop peer i's outgoing UDP to port $2 (e.g. 7000, TurnNet's QUIC in the
# scenarios; 5353, mDNS), leaving everything else through. Like a Wi-Fi that
# isolates its clients but forwards multicast, or the other way round.
tn_drop_udp_port() {
  tn_exec "$1" tc qdisc replace dev eth0 root handle 1: prio
  tn_exec "$1" tc filter add dev eth0 parent 1: protocol ip prio 1 u32 \
    match ip protocol 17 0xff match ip dport "$2" 0xffff action drop
}

# True if peer i reaches peer j within one second.
tn_reach() { tn_exec "$1" ping -c1 -W1 "$(tn_ip "$2")" >/dev/null 2>&1; }

# Average round trip from i to j in whole milliseconds.
tn_rtt_ms() {
  tn_exec "$1" ping -c3 -i0.2 -W2 "$(tn_ip "$2")" |
    awk -F'/' '/^rtt|^round-trip/ { split($5, a, "."); print a[1] }'
}

# Start turnnet-peer in peer i in the background; its output goes to
# /tmp/peer.log inside the container. tn_peer_run 1 host --players 4 ...
tn_peer_run() {
  local i=$1; shift
  local args
  printf -v args '%q ' "$@"
  docker exec -d -e "TN_PEER_DEBUG=${TN_PEER_DEBUG:-0}" "$(tn_name "$i")" sh -c "turnnet-peer $args >/tmp/peer.log 2>&1"
}

# Peer i's turnnet-peer output so far.
tn_peer_log() { tn_exec "$1" cat /tmp/peer.log 2>/dev/null || true; }

# Wait up to $2 seconds until peer i's log has a line starting with $3.
tn_peer_wait() {
  local i=$1 secs=$2 word=$3 t
  for ((t = 0; t < secs * 5; t++)); do
    tn_peer_log "$i" | grep -q "^$word" && return 0
    sleep 0.2
  done
  return 1
}


# (M15) Point peer i's DNS at an address off the LAN (TEST-NET-1), so a name
# lookup, e.g. for a relay or a pkarr server, goes to the gateway and is
# counted, instead of being answered by Docker's resolver.
tn_no_dns() { tn_exec "$1" sh -c 'echo "nameserver 192.0.2.1" > /etc/resolv.conf'; }

# (M15) A gateway with no uplink, like a Wi-Fi router with its Internet
# unplugged: container tn-gw at $TN_PREFIX.254, the default route of every
# peer that calls tn_gw_route. It forwards nothing. It counts, per sender,
# every IPv4 packet it receives that is addressed off the LAN (not to the
# subnet or the second test network, not multicast): relays, DNS, STUN, the
# Internet. Peer i's count is tn_offlan i; packets from any other source are
# tn_offlan 0. A route lookup
# alone (a UDP connect() that sends nothing) is not counted.
TN_GW_IP=$TN_PREFIX.254
tn_gateway_up() { # n
  local n=$1 i gw=tn-gw
  docker run -d --name "$gw" --hostname "$gw" --network "$TN_NET" --ip "$TN_GW_IP" \
    --cap-add NET_ADMIN --label "$TN_LABEL" "$TN_IMAGE" >/dev/null
  docker exec "$gw" tc qdisc add dev eth0 ingress
  docker exec "$gw" tc filter add dev eth0 parent ffff: prio 1 protocol ip u32 match ip dst "$TN_PREFIX.0/24" action pass
  docker exec "$gw" tc filter add dev eth0 parent ffff: prio 2 protocol ip u32 match ip dst 224.0.0.0/4 action pass
  # The second test network (tn_net2_join) is part of the LAN too: a peer
  # that has just been told an address there may dial it before its own
  # second interface is up, and the packet then reaches the gateway.
  docker exec "$gw" tc filter add dev eth0 parent ffff: prio 3 protocol ip u32 match ip dst "$TN_PREFIX2.0/24" action pass
  for ((i = 1; i <= n; i++)); do
    docker exec "$gw" tc filter add dev eth0 parent ffff: prio $((10 + i)) protocol ip u32 match ip src "$(tn_ip "$i")/32" action pass
  done
  docker exec "$gw" tc filter add dev eth0 parent ffff: prio 99 protocol ip u32 match u32 0 0 action pass
}
tn_gw_route() { tn_exec "$1" ip route replace default via "$TN_GW_IP"; }
tn_offlan() { # i (0: any other source)
  local pref=$((10 + $1))
  (( $1 == 0 )) && pref=99
  docker exec tn-gw tc -s filter show dev eth0 ingress pref "$pref" | awk '/Sent/ { print $4; exit }'
}
