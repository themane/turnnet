# Docker multi-process harness

One container per peer on one Docker network, with network faults and process
death, for testing TurnNet as separate processes (Decisions TEST-006, TEST-010).

**Status:** the harness is built and its smoke test passes at every count from
2 to 8. Since M10 a real TurnNet peer runs in it: `turnnet-peer` (crate
`peer/`), a test program that plays a scripted turn-based counter game over
`turnnet-iroh` and prints one line per milestone (see `peer/src/main.rs`).

## Run

```bash
docker/smoke.sh          # the harness itself: 2, 4 and 8 peers, about one minute
docker/smoke.sh 3 5 6 7  # any counts from 2 to 8
docker/play.sh           # TurnNet peers play: 2, 4 and 8 peers, about 40 seconds
docker/play.sh 3 5       # any counts from 2 to 8
docker/faults.sh         # M11 fault scenarios at 2, 4 and 8 peers, about 10 minutes
docker/faults.sh restart cut -- 4   # chosen scenarios and counts
docker/discover.sh       # M14 discovery by mDNS, no invites, about 6 minutes
docker/offline.sh        # M15 offline LAN acceptance (2-8 peers) and fault soak
docker/offline.sh accept -- 4 8                  # chosen scenarios and counts
TN_SOAK_SEED=1734700000 TN_SOAK_ROUNDS=1 docker/offline.sh soak  # rerun one soak round
TN_PEER_DEBUG=1 TN_DUMP_LINES=60 docker/faults.sh isolate -- 2  # print every event of failing peers
docker/internet.sh       # M17 Internet: NAT routers and a relay, 2, 4 and 8 peers, about 8 minutes
docker/internet.sh direct relayed -- 4           # chosen scenarios and counts
docker/internet.sh faults                        # M18 Internet fault scenarios at 2, 4, 8, about 1.5 hours
TN_SOAK_SEED=4000 TN_SOAK_ROUNDS=24 docker/internet.sh soak   # M18 Internet fault soak
docker/ipv6.sh           # M19 IPv6 homes (routed, firewalled, no NAT), about 10 minutes
docker/measure.sh        # M19 8-player mesh measurements (Spec §61), about 15 minutes
```

These scripts are not part of `cargo test` and not in CI. They run before a
milestone is reported done (Decisions PLAN-P2-001, P-6).

Your user must be in the `docker` group. Until you log out and back in after
joining it, run through `sg docker -c "docker/smoke.sh"`.

## What it gives a test (`lib.sh`)

| Function | Effect |
|---|---|
| `tn_build` | Builds the placeholder image (`peer.Dockerfile`, Alpine with `iproute2`), used by the smoke test. |
| `tn_build_peer` | Release-builds `turnnet-peer` and the TurnNet peer image (`turnnet-peer.Dockerfile`, Ubuntu 24.04 to match the dev machine's glibc); sets `TN_IMAGE` to it. |
| `tn_peer_run i ARGS` | Starts `turnnet-peer ARGS` in peer i in the background; output goes to `/tmp/peer.log` in the container. |
| `tn_peer_log i` / `tn_peer_wait i SECS WORD` | Reads that log / waits for a line starting with `WORD`. |
| `tn_up N` | Network `turnnet-test` (`10.231.0.0/24`) and peers 1..N; refuses N outside 2–8. Peer i is `tn-peer-i` at `10.231.0.(10+i)`. |
| `tn_down` | Removes every harness container and the network. |
| `tn_netem i ARGS` / `tn_netem_clear i` | `tc netem` on peer i's outgoing traffic, e.g. `delay 100ms loss 10%`. |
| `tn_cut i j` | Cuts the link between two peers, both directions. |
| `tn_partition "1 2" "3 4"` | Cuts every pair across the two groups. |
| `tn_heal N` | Removes every cut and netem rule. |
| `tn_net2_join N` / `tn_net1_leave i` | Connect peers 1..N to a second network (`10.232.0.0/24`, peer i at `.(10+i)`); then take peer i off the first one, so its address changes while its process runs. |
| `tn_kill i` / `tn_restart i` | Process death and restart. The address stays the same; faults are cleared, as in a real restart. |
| `tn_drop_udp_port i PORT` | *(M14)* Drops peer i's outgoing UDP to `PORT` only (a `tc` filter): 7000 cuts TurnNet's QUIC in the scenarios, 5353 cuts mDNS. |
| `tn_reach i j`, `tn_rtt_ms i j` | Reachability and average round trip. |
| `tn_gateway_up N` / `tn_gw_route i` | *(M15)* A gateway container `tn-gw` at `.254` with no uplink (a Wi-Fi router with its Internet unplugged), made peer i's default route. It forwards nothing and counts, per sender, every IPv4 packet addressed off the LAN (not the subnet, not the second test network, not multicast), with `tc` ingress filters. |
| `tn_offlan i` | *(M15)* Packets peer i sent off the LAN so far (`tn_offlan 0`: from any other source). A route lookup alone, a UDP `connect()` that sends nothing, is not counted. |
| `tn_no_dns i` | *(M15)* Points peer i's DNS at `192.0.2.1` (off the LAN), so any name lookup reaches the gateway and is counted, instead of Docker's resolver answering it. |

Settings: `TN_IMAGE`, `TN_NET`, `TN_PREFIX` (change it if `10.231.0.0/24` is used on your network), `TN_INTERNAL=1` (the network gets no route to the Internet, like a Wi-Fi router with its uplink unplugged; `play.sh` always sets it).

## What the smoke test proves

At each count: every ordered pair connects; a 150 ms delay shows in the round
trip and clears; 100% loss stops traffic and clears; a half/half partition cuts
exactly the cross pairs (and the check fails when nothing is cut, so it cannot
pass by accident) and heals; a killed peer is unreachable, comes back at its
address, and has its faults cleared; teardown leaves no containers or network.

Not tested: partial loss rates and jitter (random, so not checked exactly);
asymmetric one-way cuts; anything about TurnNet itself.

## What the play test proves (M10)

On a network with no Internet route (checked with a ping that must fail), at
each count: the host creates a session and an invite; every other peer joins
by invite; all play 3 moves each in turn order; the host ends the session.
Every peer must end with `ENDED Ended` and all must print the same `DONE` line
(counter, commit index, state version, commit hash). Each count runs twice:
on a clean network and with `netem delay 40ms loss 2%` on every peer.

A negative control runs first: a peer is killed mid-game, so the game cannot
finish; the host must report `FAIL` and the agreement check must not pass.

## What the fault test proves (M11)

`docker/faults.sh`. Every peer saves its recovery blob to `/tmp/blob` (kept
across a container restart) and thinks 300 ms before each move
(`TN_MOVE_DELAY`), so each fault lands mid-game. At each count:

| Scenario | Fault | Must hold |
|---|---|---|
| `restart` | a member's container is killed and restarted; it restores from its blob (new Iroh identity) | it reconnects, and all peers finish with the same head |
| `hostkill` | the host's container is killed for good (2 peers: restarted from its blob instead) | the others elect a new host, remove the dead one after 10 s (app policy) and finish with the same head |
| `cut` | one member is cut off from everyone for 3 s | it reconnects and all finish with the same head |
| `isolate` | the host is cut off from everyone for 20 s, past the election timeout | the others elect; after healing the old host follows; all finish with the same head |
| `move` | a member's address changes mid-game (it leaves the first network) | everyone learns its new address; all finish with the same head |
| `big` *(M12)* | 1 MiB states with every peer limited to 20 Mbit/s; at 2 peers also 16 MiB states at 50 Mbit/s | no false host change while states stream in; all finish with the same head |

## What the discovery test proves (M14)

`docker/discover.sh`. Real mDNS between containers, no invites: joiners run
`turnnet-peer discover`. On `--internal` networks the harness adds a multicast
route (`224.0.0.0/4 dev eth0`) to each container: with no default route the
kernel cannot join the mDNS group, and nothing is found (seen in M14). A real
Wi-Fi router gives a gateway even with its uplink unplugged. The Internet
stays unreachable.

| Scenario | Setup | Must hold |
|---|---|---|
| `join` (2, 4, 8) | a host and n−1 discoverers, clean and with `netem delay 40ms loss 2%` | every joiner found the session by mDNS and joined; all end cleanly with the same head |
| `two` | three hosts on one LAN (`alice`, `bob` of one app, `carol` of another) | a scan of every app finds all three; a scan of one app finds exactly its two; a joiner that picks `bob` plays with bob, one that picks `alice` with alice |
| `decoys` (2, 4, 6) | a plain Iroh endpoint on the `turnnet-v2` service (other ALPN), and a `turnnet/2` endpoint on Iroh's default `irohv1` service | with only the decoys up a scan finds nothing; the first is probed and ignored, the second never probed; the game beside them finishes |
| `migrate` (4, 8 containers) | n−1 players found by mDNS; the host is killed mid-game | a survivor takes over, removes the dead host, and is found by a late joiner, which joins; all finish with the same head |
| `isolation` | QUIC (UDP 7000) from the client is dropped, mDNS passes | the scan reports `LAN_ISOLATION seen=1` and finds no session |
| `control` | negative control: mDNS (UDP 5353) dropped on both | nothing found, nobody joins, no isolation reported, so the join checks fail |

`decoys` runs at 2, 4 and 6 players because the two decoys need containers
too (8 at most). `migrate` needs a second survivor, so it starts at 3 players.

```bash
docker/discover.sh                       # all scenarios, about 6 minutes
docker/discover.sh join -- 3 5           # chosen scenarios and counts
```

Not tested here: real Wi-Fi routers, client isolation done by a real access
point (it is imitated by dropping one UDP port), and phones.

## What the offline acceptance test proves (M15)

`docker/offline.sh`. The LAN has a gateway with no uplink (`tn_gateway_up`),
relays are disabled (as in every Local LAN runtime) and DNS points off the
LAN. The gateway counts every packet a peer sends off the LAN; it must stay 0
in every scenario. Each peer also reports the path kinds it saw (`PATHS`);
none may be relayed.

| Scenario | Setup | Must hold |
|---|---|---|
| `control` | negative control: a name lookup from one peer, one UDP packet off the LAN from another, a ping inside the LAN | the lookup and the packet are counted for the right sender, the LAN ping is not, and the off-LAN check fails |
| `accept` (2–8) | one session, no invites: joiners find the host by mDNS; a member is killed and restored from its blob; the host is killed for good, a survivor takes over and removes it, and a fresh device in the dead host's container finds the new host by mDNS and joins. At 2 players the host is restored from its blob instead (one survivor cannot elect) | the gateway has no Internet route; every step happens; all peers end cleanly with the same head; every path was direct; nothing was sent off the LAN |
| `soak` | `TN_SOAK_ROUNDS` rounds (default 12) from `TN_SOAK_SEED` (default: the time, printed). Each round picks 2–8 players, joining by mDNS or by invite, and three faults: delay and loss on a peer, a member cut off for 2–10 s, the host cut off for 3–12 s (below and past the 8 s election timeout), a member killed and restored from its blob, a member's address change (every peer first gains and announces an address on a second network, then the mover leaves the first; no more faults after it), or, as the last fault with 3 or more players, the host killed for good | every survivor ends cleanly with the same head; every path was direct; nothing was sent off the LAN |

No fault is injected once the host has ended the game. Each soak round prints its seed and faults; `TN_LOG_DIR=dir` keeps every peer's full log of a failed round, and `TN_PEER_DEBUG=1` makes those logs show every event. Rerun one with
`TN_SOAK_SEED=<seed> TN_SOAK_ROUNDS=1 docker/offline.sh soak`. Cuts stay
below the 20 s removal delay: a longer cut is a real split, which the
`faults.sh` control shows the agreement check catches.

Not tested here: real Wi-Fi routers and phones; IPv6 (the containers have
none); off-LAN traffic from a peer that moved to the second network (that
network has no gateway, so such packets fail to send and are not counted).

## What the Internet test proves (M17)

`internet.sh` builds a small Internet out of Docker networks (Phase 4 plan
P-5). Every peer sits in its own home network behind its own NAT router; the
routers' public sides and a relay share an "Internet" network. Every network
is `--internal`, so nothing reaches the real Internet.

| Container | Network and address | Role |
|---|---|---|
| `tn-relay` | Internet, `10.240.0.2` | the official `iroh-relay` 1.7 (built from the local crate cache), HTTPS on 443 and QUIC address discovery on 7842, on a certificate for its IP signed by a throwaway test CA |
| `tn-nat-i` | home `10.241.i.254`, Internet `10.240.0.(10+i)` | NAT router of home i: Linux MASQUERADE and a home router's firewall (unasked inbound packets dropped) |
| `tn-peer-i` | home `10.241.i.10` | `turnnet-peer` with `--relay https://10.240.0.2/ --relay-cert <test CA>`; default route through its router |

Router kinds: `easy` (the above: Iroh can punch through it) and `strict`
(the same, plus every UDP packet leaving the home dropped: only the relay
works, like a firewall that blocks UDP).

| Scenario | Setup | Must hold |
|---|---|---|
| `control` | the relay stopped; then a 2-player game whose member is killed and never removed | the host prints `INVITE_NOT_READY direct=true` and makes no invite; the unfinished game is reported as `FAIL` |
| `smoke` | 4 homes, two of each kind | every peer reaches the relay through its router; no peer reaches another home's private address; every router masqueraded traffic; nothing reaches the real Internet |
| `direct` (2, 4, 8) | every home `easy` | the game ends cleanly with the same head everywhere; every link ends on a direct path |
| `relayed` (2, 4, 8) | every home `strict` | the same game; every link stays on the relay and none is ever direct |
| `mixed` | 4 homes: 1–2 `easy`, 3–4 `strict` | the link between the easy homes goes direct; every link to a strict home is relayed |

Each peer reports its paths at the end (`PATHS ... direct_last=<d>
relayed_last=<r>`: the last moment every other member was linked).

Found while building it: a NAT router that answers unasked packets itself
keeps a connection entry for each, and then gives the device's own packets
to that sender another port, which defeats hole punching. Real home routers
drop such packets, and so do these. Hole punching also needs the relay's
QUIC address discovery: through an HTTP-only relay every link stayed relayed.

Not tested here: real home routers, carrier-grade NAT, mobile networks,
IPv6, the public relays.

## What the Internet fault test proves (M18)

`internet.sh faults` runs every scenario below at 2, 4 and 8 peers on the
M17 topology. A game passes only if every surviving peer ends with
`ENDED Ended` and the same `DONE` line. The test peer also prints
`LINKS direct=<d> relayed=<r>` on each change of its path mix,
`PATH_CHANGED`, and at the end `GAP max_ms=<n>`, the longest time the
counter stood still (think time included), which the scenarios report.

| Scenario | Fault | Must hold |
|---|---|---|
| `pathswitch` | the last home starts dropping UDP mid-game, then stops | its links go relayed, then direct again; no host change |
| `hostudp` | the host's home starts dropping UDP | the host's links go relayed; no host change (NET-013) |
| `newip` | the last home's router gets a new public address | its links go relayed, then direct again; no host change |
| `move` | the last peer moves to another home (new private and public address) | its route changes; links direct again; no host change |
| `moveall` | every peer moves home at the same moment | the game goes on through the relay |
| `rehome` | two relays, UDP blocked everywhere; the last home loses relay 1 | that peer re-homes on relay 2 and the others reach it there (NET-010, REC-013) |
| `relaygone` | the last home is cut off and relay 1 stops for everyone meanwhile | everyone re-homes on relay 2; the game goes on |
| `relaydown` | UDP blocked everywhere; the relay stops for 5 s | the game goes on |
| `hostkill` | the host dies (2 peers: it restarts from its blob) | the others elect and finish |
| `restart` | the last member dies and restarts from its blob | it reconnects and finishes |
| `cut` | the last home is cut off for 3 s | all finish |
| `hostblip` | the host's home is cut off for 4 s | all finish |
| `isolate` | the host's home is cut off for 35 s, past the election timeout | the others elect; the old host follows |
| `soak` | seeded rounds: 2–8 players, random home kinds, up to three of the faults above | one agreed head every round |

Faults act on routers and relays (`lib.sh`: `tn_udp_block`, `tn_home_cut`,
`tn_router_new_ip`, `tn_move_home`, `tn_relay_block`, `tn_relay_stop` /
`tn_relay_start`, `tn_relay2_up`, `tn_inet_restart`), never inside TurnNet.

## IPv6 homes (M19, `ipv6.sh`)

With `TN_INET6=1` the Internet network also has `2001:db8:240::/64`, and a home
kind ending in `6` (`easy6`, `strict6`) adds routed IPv6 to that home
(`2001:db8:241:i::/64`; global-style documentation addresses, since Iroh
ignores unique local `fc00::/7` addresses when a device has others): no NAT, and the router drops unasked inbound IPv6, like
most home and mobile IPv6. Its IPv4 side is as for the kind without the 6,
so `strict6` blocks UDP on IPv4 only and any direct path there is IPv6.

| Scenario | Setup | Must hold |
|---|---|---|
| `control` | 2 IPv6 homes, 1 IPv4-only | IPv6 is routed; an unasked ping does not get in; the IPv4-only home has no IPv6 |
| `v6only` (2, 4, 8) | every home `strict6` | the game ends with one head; every link ends direct |
| `mixed` (4, 8) | homes 1–2 `strict6`, the others `strict` | the IPv6 pair direct, every link to an IPv4-only home relayed |

## Mesh measurements (M19, `measure.sh`)

Numbers for Spec §61, read from outside the process: links per peer from
its `LINKS` line; bytes on each home router's public side, split into
relay TCP, relay UDP (QUIC address discovery) and direct UDP; CPU, memory,
threads and sockets of each peer from `/proc`; migration and reconnect time
from the logs. Battery and phones are not measured here.

