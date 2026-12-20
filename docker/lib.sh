#!/usr/bin/env bash
# Docker multi-process harness for TurnNet (Decisions TEST-010).
# Source this file; every function works on peers 1..N of one test network.
#
# Environment (all optional):
#   TN_IMAGE   peer image            (default turnnet-netpeer:dev)
#   TN_NET     Docker network name   (default turnnet-test)
#   TN_PREFIX  first three octets    (default 10.231.0, subnet $TN_PREFIX.0/24)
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

# Start a network and peers 1..N (2..8).
tn_up() {
  local n=$1 i
  if (( n < 2 || n > 8 )); then echo "tn_up: players must be 2..8, got $n" >&2; return 1; fi
  docker network create --subnet "$TN_PREFIX.0/24" --label "$TN_LABEL" "$TN_NET" >/dev/null
  for ((i = 1; i <= n; i++)); do
    docker run -d --name "$(tn_name "$i")" --hostname "$(tn_name "$i")" \
      --network "$TN_NET" --ip "$(tn_ip "$i")" --cap-add NET_ADMIN \
      --label "$TN_LABEL" "$TN_IMAGE" >/dev/null
  done
}

# Remove every harness container and the network. Safe to call twice.
tn_down() {
  local ids
  ids=$(docker ps -aq --filter "label=$TN_LABEL")
  [[ -n $ids ]] && docker rm -f $ids >/dev/null
  docker network rm "$TN_NET" >/dev/null 2>&1 || true
}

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
tn_restart() { docker start "$(tn_name "$1")" >/dev/null; }

# True if peer i reaches peer j within one second.
tn_reach() { tn_exec "$1" ping -c1 -W1 "$(tn_ip "$2")" >/dev/null 2>&1; }

# Average round trip from i to j in whole milliseconds.
tn_rtt_ms() {
  tn_exec "$1" ping -c3 -i0.2 -W2 "$(tn_ip "$2")" |
    awk -F'/' '/^rtt|^round-trip/ { split($5, a, "."); print a[1] }'
}
