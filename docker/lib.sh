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
  # The official relay server of the locked Iroh version, built from the
  # local crate cache (M17, Decisions TEST-012). Skipped once installed.
  (cd "$root" && cargo install --offline -q iroh-relay --version 1.7.0 --features server \
    --root "$root/target/iroh-relay") || return 1
  ctx=$(mktemp -d)
  cp "$root/target/release/turnnet-peer" "$root/target/iroh-relay/bin/iroh-relay" "$ctx/"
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
  # The Internet topology's networks (M17).
  ids=$(docker network ls -q --filter "label=$TN_LABEL")
  [[ -n $ids ]] && docker network rm $ids >/dev/null 2>&1
  return 0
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

# ---------------------------------------------------------------------------
# (M17) Internet topology (Phase 4 plan P-5, Decisions TEST-012).
#
#   "Internet": network $TN_INET ($TN_INET_PREFIX.0/24, --internal, so
#   nothing reaches the real Internet). On it: the relay tn-relay at
#   $TN_RELAY_IP and every NAT router's public side, router i at
#   $(tn_wan_ip i).
#   Home i: network turnnet-home-i (10.241.i.0/24, --internal) holding peer
#   tn-peer-i at 10.241.i.10 and its router tn-nat-i at 10.241.i.254, the
#   peer's default route. The router masquerades the home behind its public
#   address, as a home router or a carrier NAT does.
#
# Router kinds:
#   easy    Linux MASQUERADE with a home router's firewall (unasked inbound
#           packets dropped): keeps the source port when it can, and lets in
#           replies to what went out. Iroh can punch through it: direct paths.
#   strict  the same, and every UDP packet leaving the home is dropped (TCP
#           passes, so the HTTP relay works): no direct path, only the relay,
#           like a firewall that blocks UDP.
# ---------------------------------------------------------------------------
TN_INET=${TN_INET:-turnnet-inet}
TN_INET_PREFIX=${TN_INET_PREFIX:-10.240.0}
TN_RELAY_IP=$TN_INET_PREFIX.2
TN_RELAY_URL=https://$TN_RELAY_IP/
# The test CA of the relay's certificate (DER), copied into every peer: the
# runtime trusts it through InternetConfig::relay_root_certs.
TN_RELAY_CERT=/tmp/relay-cert.der
tn_wan_ip() { echo "$TN_INET_PREFIX.$((10 + $1))"; }
tn_home_net() { echo "turnnet-home-$1"; }
tn_home_ip() { echo "10.241.$1.10"; }
tn_router() { echo "tn-nat-$1"; }

# The "Internet" network and the relay on it: the official iroh-relay with
# HTTPS on 443 and QUIC address discovery on 7842 (how a device learns its
# public address behind NAT, needed for hole punching), on a certificate
# for its IP signed by a throwaway test CA. The CA's DER copy is in this
# host's temp dir after the call, for tn_home_up to hand to the peers, which
# trust it through InternetConfig::relay_root_certs.
TN_RELAY_CERT_HOST=${TN_RELAY_CERT_HOST:-$(mktemp -u /tmp/tn-relay-cert.XXXXXX)}
tn_inet_up() {
  local v6=()
  [[ ${TN_INET6:-0} == 1 ]] && v6=(--ipv6 --subnet "$TN_INET6_PREFIX::/64")
  docker network create --internal --subnet "$TN_INET_PREFIX.0/24" "${v6[@]}" --label "$TN_LABEL" "$TN_INET" >/dev/null
  tn_relay_up tn-relay "$TN_RELAY_IP" "$TN_RELAY_CERT_HOST"
}

# (M18) A second relay of the game, with its own test CA (peers trust both):
# tn-relay2 at $TN_RELAY2_IP, CA at $TN_RELAY2_CERT in every peer.
TN_RELAY2_IP=$TN_INET_PREFIX.3
TN_RELAY2_URL=https://$TN_RELAY2_IP/
TN_RELAY2_CERT=/tmp/relay2-cert.der
TN_RELAY2_CERT_HOST=${TN_RELAY2_CERT_HOST:-$(mktemp -u /tmp/tn-relay2-cert.XXXXXX)}
tn_relay2_up() { # n: peers 1..n get its CA
  local i
  tn_relay_up tn-relay2 "$TN_RELAY2_IP" "$TN_RELAY2_CERT_HOST" || return 1
  for ((i = 1; i <= $1; i++)); do
    docker cp "$TN_RELAY2_CERT_HOST" "$(tn_name "$i"):$TN_RELAY2_CERT" >/dev/null
  done
}

# A relay container: name, IP on the Internet network, where to put its CA.
tn_relay_up() { # name ip ca_host_path
  local name=$1 ip=$2 ca=$3
  docker run -d --name "$name" --hostname "$name" --network "$TN_INET" --ip "$ip" \
    --cap-add NET_ADMIN --label "$TN_LABEL" "$TN_IMAGE" >/dev/null
  docker exec "$name" sh -c "mkdir -p /relay && cd /relay &&
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 7 \
      -subj /CN=tn-test-ca -keyout ca.key -out ca.pem 2>/dev/null &&
    openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
      -subj /CN=$name -keyout key.pem -out relay.csr 2>/dev/null &&
    printf 'basicConstraints=CA:FALSE\nkeyUsage=digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:$ip\n' > ext.cnf &&
    openssl x509 -req -in relay.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 7 \
      -extfile ext.cnf -out cert.pem 2>/dev/null &&
    openssl x509 -in ca.pem -outform DER -out cert.der &&
    cat > relay.toml <<EOF
enable_relay = true
http_bind_addr = \"0.0.0.0:80\"
enable_quic_addr_discovery = true
enable_metrics = false
relay_urls = [\"https://$ip/\"]
[tls]
https_bind_addr = \"0.0.0.0:443\"
quic_bind_addr = \"0.0.0.0:7842\"
cert_mode = \"Manual\"
manual_cert_path = \"/relay/cert.pem\"
manual_key_path = \"/relay/key.pem\"
EOF" || return 1
  docker cp "$name:/relay/cert.der" "$ca" >/dev/null
  tn_relay_start "$name"
}

# (M18) Stop and start the relay process of a relay container (tn-relay or
# tn-relay2); the container and its address stay. Start waits until it serves.
tn_relay_start() { # name
  local name=${1:-tn-relay} t
  docker exec -d "$name" sh -c 'echo $$ > /relay/pid; exec iroh-relay --config-path /relay/relay.toml >>/relay/log 2>&1'
  for ((t = 0; t < 50; t++)); do
    docker exec "$name" bash -c "exec 3<>/dev/tcp/127.0.0.1/443" 2>/dev/null && return 0
    sleep 0.2
  done
  echo "tn_relay_start: $name did not start" >&2
  docker exec "$name" cat /relay/log >&2
  return 1
}
tn_relay_stop() { # name
  docker exec "${1:-tn-relay}" sh -c 'kill $(cat /relay/pid) 2>/dev/null; while kill -0 $(cat /relay/pid) 2>/dev/null; do sleep 0.1; done'
}

# (M19, TEST-013) IPv6. With TN_INET6=1 the Internet network also has
# $TN_INET6_PREFIX::/64, router i's public side at $TN_INET6_PREFIX::(10+i).
# Addresses are global unicast from the documentation range 2001:db8::/32,
# as an ISP's are: Iroh ignores unique local addresses (fc00::/7) when a
# device has any other address (found in M19). A home kind ending in 6
# (easy6, strict6) adds IPv6 to that home: prefix 2001:db8:241:i::/64, the router at ::254 and the peer at ::10, routed with no
# NAT, and the router drops unasked inbound IPv6, as home and mobile IPv6
# do. The IPv4 side is as for the kind without the 6, so strict6 blocks UDP
# on IPv4 only: a direct path there can only be an IPv6 one.
TN_INET6_PREFIX=${TN_INET6_PREFIX:-2001:db8:240}
tn_wan6_ip() { echo "$TN_INET6_PREFIX::$((10 + $1))"; }
tn_home6_prefix() { echo "2001:db8:241:$1:"; }
tn_home6_ip() { echo "2001:db8:241:$1::10"; }

# Home i's network and router (kind easy, strict, easy6, strict6), no peer yet.
tn_router_up() { # i kind
  local i=$1 kind=${2:-easy} net router v6=() wan6=()
  net=$(tn_home_net "$i"); router=$(tn_router "$i")
  if [[ $kind == *6 ]]; then
    v6=(--ipv6 --subnet "$(tn_home6_prefix "$i"):/64")
    wan6=(--ip6 "$(tn_wan6_ip "$i")")
  fi
  docker network create --internal --subnet "10.241.$i.0/24" "${v6[@]}" --label "$TN_LABEL" "$net" >/dev/null
  local ip6=()
  [[ $kind == *6 ]] && ip6=(--ip6 "$(tn_home6_prefix "$i"):254")
  docker run -d --name "$router" --hostname "$router" --network "$net" --ip "10.241.$i.254" "${ip6[@]}" \
    --cap-add NET_ADMIN --sysctl net.ipv4.ip_forward=1 --sysctl net.ipv6.conf.all.forwarding=1 \
    --label "$TN_LABEL" "$TN_IMAGE" >/dev/null
  docker exec "$router" sh -c "echo $kind > /tmp/kind"
  docker network connect --ip "$(tn_wan_ip "$i")" "${wan6[@]}" "$TN_INET" "$router"
  tn_router_rules "$i"
}

# The router's public interface (the one on the Internet network).
tn_wan_if() { # i
  docker exec "$(tn_router "$1")" sh -c "ip -o -4 addr show | awk '/ $TN_INET_PREFIX\./ { print \$2 }'"
}

# NAT and firewall of router i, for its current public interface.
tn_router_rules() { # i
  local router wan
  router=$(tn_router "$1"); wan=$(tn_wan_if "$1")
  docker exec "$router" iptables -t nat -A POSTROUTING -o "$wan" -j MASQUERADE
  # A home router's firewall: drop what arrives from the Internet unasked.
  # Without it the router would answer such a packet itself and keep a
  # connection entry for it, and then give the device's own packets to that
  # sender another port, which defeats hole punching (found in M17).
  docker exec "$router" iptables -A INPUT -i "$wan" -m conntrack --ctstate NEW -j DROP
  local kind
  kind=$(docker exec "$router" cat /tmp/kind)
  if [[ ${kind%6} == strict ]]; then
    docker exec "$router" iptables -A FORWARD -o "$wan" -p udp -j DROP
  fi
  if [[ $kind == *6 ]]; then
    docker exec "$router" ip6tables -A FORWARD -i "$wan" -m conntrack --ctstate NEW -j DROP
  fi
}

# Home i with its router (kind easy or strict) and peer i in it.
tn_home_up() { # i kind
  local i=$1
  tn_router_up "$i" "${2:-easy}"
  docker run -d --name "$(tn_name "$i")" --hostname "$(tn_name "$i")" --network "$(tn_home_net "$i")" \
    --ip "$(tn_home_ip "$i")" --cap-add NET_ADMIN --label "$TN_LABEL" "$TN_IMAGE" >/dev/null
  tn_exec "$i" ip route replace default via "10.241.$i.254"
  docker cp "$TN_RELAY_CERT_HOST" "$(tn_name "$i"):$TN_RELAY_CERT" >/dev/null
  if [[ ${2:-easy} == *6 ]]; then
    # Docker picks the peer's IPv6 address itself; give it a fixed one too.
    tn_exec "$i" ip -6 addr add "$(tn_home6_ip "$i")/64" dev eth0 2>/dev/null || true
    tn_exec "$i" ip -6 route replace default via "$(tn_home6_prefix "$i"):254"
  fi
}

# (M19) Every IPv6 router learns the other IPv6 homes' prefixes: the
# Internet's routing, done by hand.
tn_inet6_routes() { # n
  local i j ki kj
  for ((i = 1; i <= $1; i++)); do
    ki=$(docker exec "$(tn_router "$i")" cat /tmp/kind)
    [[ $ki == *6 ]] || continue
    for ((j = 1; j <= $1; j++)); do
      (( i == j )) && continue
      kj=$(docker exec "$(tn_router "$j")" cat /tmp/kind)
      [[ $kj == *6 ]] || continue
      docker exec "$(tn_router "$i")" ip -6 route replace "$(tn_home6_prefix "$j"):/64" via "$(tn_wan6_ip "$j")"
    done
  done
}

# The whole topology: the Internet with the relay, and homes 1..n. Kinds
# per home, default easy: tn_inet_topology 4 easy strict easy easy
tn_inet_topology() { # n [kind...]
  local n=$1 i kinds
  shift
  kinds=("$@")
  if (( n < 2 || n > 8 )); then echo "tn_inet_topology: players must be 2..8, got $n" >&2; return 1; fi
  tn_inet_up || return 1
  for ((i = 1; i <= n; i++)); do
    tn_home_up "$i" "${kinds[i - 1]:-easy}"
  done
  [[ ${TN_INET6:-0} == 1 ]] && tn_inet6_routes "$n"
  return 0
}

# Peer i reaches the relay's HTTPS port (through its router).
tn_reaches_relay() { tn_exec "$1" bash -c "exec 3<>/dev/tcp/$TN_RELAY_IP/443" 2>/dev/null; }
# Peer i reaches another home's private address (it must not).
tn_reaches_home() { tn_exec "$1" ping -c1 -W1 "$(tn_home_ip "$2")" >/dev/null 2>&1; }
# Peer i reaches router j's public address (ICMP passes the NAT).
tn_reaches_wan() { tn_exec "$1" ping -c1 -W1 "$(tn_wan_ip "$2")" >/dev/null 2>&1; }
# Packets router i masqueraded so far (the NAT is in the path).
tn_nat_packets() {
  docker exec "$(tn_router "$1")" iptables -t nat -L POSTROUTING -v -n -x | awk '/MASQUERADE/ { print $1; exit }'
}


# ---------------------------------------------------------------------------
# (M18) Faults on the Internet topology. Each acts at a router or a relay,
# where a real network would fail, never inside TurnNet's process.

# Drop (or let through again) every UDP packet leaving home i: like a
# network that starts blocking UDP. Direct paths die; the relay (TCP) stays.
tn_udp_block() { docker exec "$(tn_router "$1")" iptables -I FORWARD 1 -o "$(tn_wan_if "$1")" -p udp -m comment --comment tn-udp -j DROP; }
tn_udp_unblock() { docker exec "$(tn_router "$1")" iptables -D FORWARD -o "$(tn_wan_if "$1")" -p udp -m comment --comment tn-udp -j DROP; }

# Cut home i off from everything, relays included (its uplink is down), and
# back. The peer's process and its private address stay.
tn_home_cut() { docker exec "$(tn_router "$1")" iptables -I FORWARD 1 -m comment --comment tn-cut -j DROP; }
tn_home_heal() { docker exec "$(tn_router "$1")" iptables -D FORWARD -m comment --comment tn-cut -j DROP; }

# Home i can no longer reach the relay at $2 (other traffic passes).
tn_relay_block() { docker exec "$(tn_router "$1")" iptables -I FORWARD 1 -d "$2" -m comment --comment tn-norelay -j DROP; }

# Router i gets a new public address, as when a provider hands out a new IP
# on reconnect. The device behind it sees no change of its own address;
# its NAT mappings are gone. Public addresses: $(tn_wan_ip i), then
# $TN_INET_PREFIX.(100+i), alternating.
tn_router_new_ip() { # i
  local i=$1 router old new
  router=$(tn_router "$i")
  old=$(docker exec "$router" sh -c "ip -o -4 addr show | awk '/ $TN_INET_PREFIX\./ { split(\$4, a, \"/\"); print a[1] }'")
  new=$(tn_wan_ip "$i"); [[ $old == "$new" ]] && new=$TN_INET_PREFIX.$((100 + i))
  docker exec "$router" sh -c 'iptables -t nat -F POSTROUTING; iptables -F INPUT; iptables -F FORWARD'
  docker network disconnect "$TN_INET" "$router"
  docker network connect --ip "$new" "$TN_INET" "$router"
  tn_router_rules "$i"
}

# Peer i moves from home $2 to home $3 (made here, kind $4): a new private
# address and a new public one, like a phone going from Wi-Fi to mobile
# data. It is on both for a moment, as a phone is, then leaves the old one.
# Its process keeps running.
tn_move_home() { # i from to kind
  local i=$1 from=$2 to=$3
  docker network inspect "$(tn_home_net "$to")" >/dev/null 2>&1 || tn_router_up "$to" "${4:-easy}"
  docker network connect --ip "10.241.$to.10" "$(tn_home_net "$to")" "$(tn_name "$i")"
  tn_exec "$i" ip route replace default via "10.241.$to.254"
  docker network disconnect "$(tn_home_net "$from")" "$(tn_name "$i")"
}

# Process death and restart of peer i, behind its router (home i). The
# container keeps its files (the blob, the relay CAs).
tn_inet_restart() { # i
  docker start "$(tn_name "$1")" >/dev/null
  tn_exec "$1" ip route replace default via "10.241.$1.254"
}
