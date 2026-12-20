# Docker multi-process harness

One container per peer on one Docker network, with network faults and process
death, for testing TurnNet as separate processes (Decisions TEST-006, TEST-010).

**Status:** the harness is built and its smoke test passes at every count from
2 to 8. No TurnNet peer runs in it yet: the containers hold only network tools.
The first Phase 2 step that links peers over Iroh replaces the image with a
TurnNet peer binary (`TN_IMAGE`) and adds the real multi-process tests.

## Run

```bash
docker/smoke.sh          # 2, 4 and 8 peers, about one minute
docker/smoke.sh 3 5 6 7  # any counts from 2 to 8
```

Your user must be in the `docker` group. Until you log out and back in after
joining it, run through `sg docker -c "docker/smoke.sh"`.

## What it gives a test (`lib.sh`)

| Function | Effect |
|---|---|
| `tn_build` | Builds the peer image (`peer.Dockerfile`, Alpine with `iproute2`). |
| `tn_up N` | Network `turnnet-test` (`10.231.0.0/24`) and peers 1..N; refuses N outside 2–8. Peer i is `tn-peer-i` at `10.231.0.(10+i)`. |
| `tn_down` | Removes every harness container and the network. |
| `tn_netem i ARGS` / `tn_netem_clear i` | `tc netem` on peer i's outgoing traffic, e.g. `delay 100ms loss 10%`. |
| `tn_cut i j` | Cuts the link between two peers, both directions. |
| `tn_partition "1 2" "3 4"` | Cuts every pair across the two groups. |
| `tn_heal N` | Removes every cut and netem rule. |
| `tn_kill i` / `tn_restart i` | Process death and restart. The address stays the same; faults are cleared, as in a real restart. |
| `tn_reach i j`, `tn_rtt_ms i j` | Reachability and average round trip. |

Settings: `TN_IMAGE`, `TN_NET`, `TN_PREFIX` (change it if `10.231.0.0/24` is used on your network).

## What the smoke test proves

At each count: every ordered pair connects; a 150 ms delay shows in the round
trip and clears; 100% loss stops traffic and clears; a half/half partition cuts
exactly the cross pairs (and the check fails when nothing is cut, so it cannot
pass by accident) and heals; a killed peer is unreachable, comes back at its
address, and has its faults cleared; teardown leaves no containers or network.

Not tested: partial loss rates and jitter (random, so not checked exactly);
asymmetric one-way cuts; anything about TurnNet itself.
