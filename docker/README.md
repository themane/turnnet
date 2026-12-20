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
TN_PEER_DEBUG=1 TN_DUMP_LINES=60 docker/faults.sh isolate -- 2  # print every event of failing peers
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

