---
document: turnnet_v2_phase4_implementation_plan
version: 1.0
status: approved
date: 2026-12-21
working_name: TurnNet
derived_from:
  - Turn_Based_Multiplayer_Harness_V2_Decisions.md
  - Turn_Based_Multiplayer_Harness_V2_Implementation_Spec.md
  - Turn_Based_Multiplayer_Harness_V2_AI_Context.md
  - Phase2_3_Implementation_Plan.md
scope: phase_4_internet
---

# TurnNet V2 - Phase 4 Implementation Plan (Internet)

This plan covers **Phase 4 (Internet)**, Implementation Spec §64 steps 27–32. The owner moved it ahead of Android on 2026-12-21 (Decisions ROAD-004, amending ROAD-001). Its goal: **2–8 TurnNet peers on different networks join by one invite, play over a direct path where one exists and through a relay where it does not, and survive path changes, host death and restarts, with no TurnNet-run server.**

Precedence: the V2 Decisions file > the V2 Implementation Spec > this plan. Items marked **[P-n]** are design choices this plan proposes; **[Q-n]** are questions the owner must answer before the code that needs them (PROC-001). Both are listed in §2.

Milestones continue the numbering: **M16–M19**.

---

## 1. Scope

### In scope

1. An `INTERNET` profile in `turnnet-iroh`: relays enabled, relay configuration injected by the app (NET-003, NET-005) [P-1].
2. Internet invites: wait for usable dialing data before creating one (IROH-011), and carry the host's relay URL and direct addresses in the invite's route (step 27) [P-2].
3. Direct connectivity across NATs, using Iroh's own hole punching (step 28).
4. Relay fallback when no direct path works, and its tests (step 29).
5. Path changes: direct ↔ relay, a device whose network or public address changes (step 30).
6. Host death, migration and fencing over remote paths, with the full mesh (NET-006, step 31).
7. Route rebinding and process recovery over the Internet (step 32).
8. Path diagnostics for Internet paths (direct or relayed), and mesh cost at 8 players (Spec §61: 28 connections, idle traffic, relay vs direct bytes).
9. A Docker Internet harness: home networks behind NAT routers and a relay on a shared "Internet" network (TEST-010 style) [P-5, Q-2].

### Out of scope here

- Phones: C ABI, Kotlin, Android (next plan, ROAD-004), iOS.
- Nearby and Wi-Fi Aware (Phase 6).
- Running or operating production relays. TurnNet only takes a relay configuration (NET-004, NET-008).
- WebRTC, ICE, STUN, TURN, any custom transport, any matchmaking or account service (Spec §66).
- New core features. The session core is profile-independent (MODE-004); no core change is expected. Anything the tests find goes to the owner first, as HM-019 did.

---

## 2. Decisions and proposals

### Already decided (do not reopen)

| ID | What it fixes for Phase 4 |
|---|---|
| MODE-003, NET-001, NET-002 | Iroh QUIC; direct first; encrypted relay fallback. No WebRTC/ICE/STUN/TURN. |
| NET-003, NET-005 | Relay configuration is injectable; development may use Iroh's defaults; production may use custom relay maps. |
| NET-004, NET-008 | Relays carry encrypted traffic only, hold no game state; several regions are deployment advice, not protocol. |
| NET-006, NET-007 | Full mesh (28 connections at 8 players); one QUIC connection per pair, streams multiplexed. |
| INV-001 to INV-005 | `TurnNetInvite` is the admission object; one-way join; join capability with optional expiry and max uses; invites are bearer secrets. |
| IROH-011 | Internet invite creation waits for usable remote dialing data; Local LAN never waits. |
| LAN-008 | Dials use routes, not an address lookup service (decided for LAN; P-3 proposes the same for Internet). |

### Proposals [P-n] (approve with the plan)

| ID | Proposal |
|---|---|
| **P-1** | **Runtime profile.** `Profile::Internet(InternetConfig)` next to `Profile::LocalLan`. `InternetConfig { relays: RelayConfig, invite_ready_timeout_ms: u64 }` (default 10 000). `RelayConfig::Custom(Vec<url>)` maps to Iroh `RelayMode::Custom`; `RelayConfig::IrohPublic` maps to `RelayMode::Default` (n0's public relays) and is documented as for development (see Q-1). The session's `PlayProfile` comes from the runtime's profile, as today. |
| **P-2** | **Invite readiness.** In `INTERNET`, the runtime holds a `CreateInvite` until the local route has a relay URL (the endpoint reached its home relay), or until `invite_ready_timeout_ms`. On timeout it refuses with a new runtime event `InviteNotReady { has_direct_addrs }` and no invite (see Q-4). The invite format does not change: its `host_route` already carries direct addresses and a relay URL (`IrohAddress`, M9 golden vectors). |
| **P-3** | **Routes, no address lookup service** (with the relay-list fallback of NET-010). As LAN-008: no pkarr/DNS publishing or lookup. Invites and `PEER_ROUTE_UPDATE` carry the relay URL and direct addresses. A device whose IP changes keeps its home relay, so peers still reach it through the relay URL they hold, and Iroh then finds the new direct path. This also covers, on the Internet, the "every address changes at once" case that closes a LAN game (LAN-009). See Q-3. |
| **P-4** | **Path kinds.** `PathKind::LocalDirect` becomes `PathKind::Direct` (any direct IP path, LAN or Internet); `Relayed` and `NoPath` stay. Path-change diagnostics report each direct ↔ relay switch. Small public API rename. |
| **P-5** | **Docker Internet topology.** One "internet" network with the relay container; each peer in its own "home" network behind a NAT router container (`iptables` MASQUERADE). Two NAT kinds: endpoint-independent mapping (hole punching works → direct) and a blocked-UDP variant (no direct path → relay). Faults reuse the harness: netem latency and loss, cuts, kill/restart, moving a peer to another home. No public Internet needed. |
| **P-6** | **Profile mismatch is refused locally.** A `LOCAL_LAN` runtime refuses an `INTERNET` invite (and the reverse) before dialing, with a clear error, instead of a join that can never work. No wire change. |
| **P-7** | **Same session protocol.** No message, field or hash changes for Phase 4 (MODE-004). The wire and hash freeze stays open (Q-5). |

### Answered by the owner (2026-12-21)

| ID | Answer | Recorded as |
|---|---|---|
| Q-1 | **The app must choose its relays.** No silent default. `RelayConfig::IrohPublic` (n0's public relays) is an explicit option documented as development-only; production games list their own relays. | NET-009 |
| Q-2 | **All four approved:** Iroh's `test-utils` dev feature (in-process relay), a relay Docker image from `iroh-relay` 1.7, NAT router containers, and an opt-in smoke test through n0's public relays (`TN_PUBLIC_RELAY=1`, never in CI). | TEST-012 |
| Q-3 | **Routes plus the game's other relays** (option a+ of "Dynamic IPs and routes" below). No address lookup service and nothing published outside. A device that cannot reach a player at the relay URL it holds tries that player's `EndpointId` at each other relay in the game's list. Verified against Iroh in M16; if Iroh cannot do it, the owner is told and it falls back to routes only. | NET-010 |
| Q-4 | **Refuse** (option a): wait up to 10 s for the relay, then `InviteNotReady` and no invite. Approved as part of P-2. | PLAN-P4-001 |
| Timeout | After M16: **the default invite wait is 30 s**, not 10 s, since Iroh needs about 28 s to reach a relay that was down at start. | NET-011 |
| Plan | **Approved as written:** proposals P-1 to P-7 and milestones M16 to M19. Q-5 (wire and hash freeze) stays open until before the first release to other people. | PLAN-P4-001 |
| IPv6 | While preparing M19: **add a Docker IPv6 scenario to M19.** Dual-stack homes behind a stateful IPv6 firewall with no IPv6 NAT; IPv6 pairs must go direct and play. | TEST-013 |
| n0 smoke | While preparing M19: **build the public-relay smoke test and run it once here** in M19; record the result. | TEST-014 |
| Path stall | Found in M18: a silent direct path stalls play up to 15 s, and at the host it changed the host. **Slower host suspicion on the Internet:** 18 s / 20 s; Iroh's own timeout unchanged. | NET-013 |
| Redial gap | Found in M18: a member that can reach none of the others' relays was never redialed. **The older member of a pair redials too, after five heartbeat intervals.** | REC-013 (amends REC-009) |

### Dynamic IPs and routes (background for Q-3)

Most players are on mobile data (Jio, Airtel: carrier-grade NAT, the public IPv4 address shared and changing; Jio also gives IPv6) or home Wi-Fi (a router with a dynamic public IP that changes on reconnect or every day or so). What that means for TurnNet:

- **A route is an identity plus hints.** It holds the Iroh `EndpointId` (a key that never changes while the app runs), the device's **home relay URL**, and its direct addresses. Connections are tied to the `EndpointId`, never to an IP.
- **The relay URL is what keeps a player reachable.** Every device keeps an outgoing connection to its home relay, which works behind any NAT, including carrier-grade NAT. Others reach it by sending to its `EndpointId` through that relay, wherever the device is now. When its IP changes, it reconnects to the same relay, so the relay URL in everyone's route stays valid.
- **Direct addresses are only hints and may go stale.** Iroh learns each side's current addresses live, over the relay, and punches a direct path from those. A stale address in a route costs nothing.
- **An IP change mid-game** (Wi-Fi to mobile data, a tower handover, a router reconnect): the QUIC connection keeps going over the relay at once, then Iroh tries a new direct path. Expect a stall of well under the 8 s before TurnNet suspects a host. M18 measures it. The route update (P-3, REC-012) shares the new addresses, but reachability does not depend on it.
- **Mobile data will often be relayed.** Carrier-grade NAT often defeats hole punching on IPv4. Two players with IPv6 (common on Jio) may still connect directly. Home Wi-Fi usually punches through. Relayed play is fine for card games and Ludo: a few small messages a minute.
- **When the home relay changes.** Iroh picks the lowest-latency relay in the game's list. It switches only when that relay becomes unreachable, or when another is clearly faster (below two-thirds of the current latency; Iroh 1.7 `net_report`). With one relay in the list, it never changes. The new relay URL then reaches the others in a route update over the live connections.
- **The case routes alone cannot recover.** A player whose home relay changed while every link was down (for example, the relay itself went away during a long outage) cannot be found until it dials the others itself. It can, because it holds their routes, and the members redial too (REC-009, REC-012). A session is lost only if every player's relay changed while all links were down: the Internet form of LAN-009.

What each Q-3 option adds for that last case:

- **(a) Routes only:** nothing more; that case is accepted as a known limit, as on LAN.
- **(a+) Routes plus every relay in the game's list:** every player of a game uses the same relay list (NET-009). A device that cannot reach a player at the relay URL it holds tries that player's `EndpointId` at each other relay in the list. No outside service is used. Iroh's support for this is to be verified in M16; if it does not work, this falls back to (a).
- **(b) Iroh DNS/pkarr lookup:** each device publishes its relay URL and addresses (signed) to n0's DNS service, and others look it up by `EndpointId`. This covers the case fully, but uses one more outside service, and a player's addresses become visible there.

### Questions for the owner [Q-n] (answer before the milestone that needs them)

| ID | Question | Options | Recommendation | Needed by |
|---|---|---|---|---|
| **Q-1** | Default relays when the app sets none | (a) No default: the app must pass a `RelayConfig`; `IrohPublic` is an explicit choice documented as development-only. (b) Default to n0's public relays when none is given. (c) Only `Custom` relays; no n0 option at all. | (a): honours NET-003 (no hard-coded vendor) while keeping development easy. | M16 |
| **Q-2** | Test infrastructure | Adds: Iroh's `test-utils` feature as a dev-dependency (an in-process relay for tests); a relay Docker image built from `iroh-relay` 1.7 (`server` feature); NAT router containers; and an opt-in smoke test against n0's public relays, which sends traffic to an outside service. | Approve all four; the n0 smoke test runs only when asked (`TN_PUBLIC_RELAY=1`), never in CI. | M16 (test-utils), M17 (Docker) |
| **Q-3** | Address lookup service (see "Dynamic IPs and routes" above) | (a) Routes only (P-3). (a+) Routes plus trying the game's other relays. (b) Also Iroh's DNS/pkarr lookup (n0). | (a+): covers a changed home relay with no outside service; if Iroh cannot do it, (a). | M16 |
| **Q-4** | An invite when the endpoint is not online yet | (a) Wait up to 10 s, then refuse (`InviteNotReady`). (b) Wait, then create a direct-only invite anyway. | (a): a direct-only invite usually fails across NATs and the user would not know why. | M16 |
| **Q-5** | Wire and hash freeze | Players on the Internet install at different times, so mixed builds are likelier than on one Wi-Fi. (a) Freeze at the end of Phase 4, with a clear protocol-version refusal. (b) At the end of the Android plan. (c) Now. | (b) unless an outside release happens first; Phase 4 needs no wire change (P-7). | before the first release to other people |

---

## 3. Repository layout after M19

```text
iroh/src/
  runtime.rs          Profile::Internet, InternetConfig, RelayConfig (P-1), invite readiness (P-2)
  handle.rs           PathKind::Direct (P-4), InviteNotReady
iroh/tests/
  internet.rs         in-process: in-process relay, direct and relay-only joins, readiness, mismatch
docker/
  relay.Dockerfile    iroh-relay 1.7 (dev mode, plain HTTP on the test network)
  nat.Dockerfile      NAT router (iptables), two NAT kinds (P-5)
  internet.sh         Internet scenarios: play, migration, restart, path changes, soak
docs/
  Phase4_Implementation_Plan.md   this plan, with "as built" sections
```

`turnnet-core` and `turnnet-sim` are not expected to change.

---

## 4. Test plan

Every milestone runs the four project checks (fmt, clippy `-D warnings`, `cargo test --workspace`, and with `unredacted-debug`), `iroh/offline-test.sh` (Local LAN must still never touch the Internet), and the existing Docker LAN suites (`play`, `faults`, `discover`, `offline`).

| Area | In-process (`iroh/tests/internet.rs`) | Docker (`docker/internet.sh`) |
|---|---|---|
| Join by invite | 2–8 players through an in-process relay; invite carries the relay URL | 2, 4, 8 peers in separate NATed homes |
| Direct path | loopback direct path reported as `Direct` | hole punching through endpoint-independent NAT: every pair ends `Direct` |
| Relay fallback | route with only the relay URL: play works, path is `Relayed` | blocked-UDP NAT: every pair `Relayed`, play works |
| Readiness | no relay reachable → `InviteNotReady` within the timeout; relay up → invite at once | relay container started late |
| Path changes | relay restart while direct; direct lost → relay | UDP blocked mid-game (direct → relay), unblocked (→ direct); a peer moves to another home (new public address) |
| Every address at once | — | every peer moves home at once: the game continues through the relays (P-3) |
| Home relay changed while cut off | a member's relay is stopped while it is cut off, so it re-homes on another relay: the others find it through the relay list (NET-010) | the same with two relay containers |
| Host death / migration | host aborted mid-game over relay-only paths | host container killed at 2, 4, 8; split by cutting the relay and UDP for less and more than the election timeout; fencing |
| Restart | restore from blob, rebinding over the relay | kill + restart from blob behind NAT |
| Mesh cost | — | at 8: 28 connections per peer pair counted; idle bytes per minute; relay vs direct bytes |
| Refusals | profile mismatch (P-6); bad relay URL; expired and used-up invites | — |
| Soak | — | seeded fault soak on the Internet topology, as M15 |
| Real Internet | — | opt-in: two processes on the dev machine through n0's public relays, relay-only route (Q-2) |

Not testable here: real home routers and carrier-grade NAT, mobile networks, phones. Every summary says so.

---

## 5. Milestones

| M | Content | Exit check |
|---|---|---|
| M16 ✅ | `Profile::Internet`, `RelayConfig`, relay-enabled endpoint (P-1); invite readiness (P-2); routes with relay URLs; relay-list fallback, first proved possible in Iroh (NET-010); `PathKind::Direct` (P-4); profile mismatch (P-6); in-process tests with Iroh's test relay | in-process join and play at every count 2–8 through a relay, direct and relay-only; readiness and refusal paths; LAN suites unchanged |
| M17 ✅ | Docker Internet harness: relay image, NAT routers, homes (P-5); direct-through-NAT and relay-only play | smoke test of the harness itself; join and play at 2, 4, 8 with every path `Direct`, then every path `Relayed` |
| M18 ✅ | Path changes, remote migration and recovery (steps 30–32): direct ↔ relay, moving homes, every address at once, host death, splits and fencing, restart from blob; Internet fault soak | the scenarios of §4 at 2, 4, 8; soak over many seeds with no unexplained failure |
| M19 ✅ | Internet acceptance: Spec §65 "Internet" checklist, 8-player mesh measurements (§61), IPv6 homes (TEST-013), opt-in public-relay smoke run once (TEST-014), docs sync and "Phase 4 summary" (work list below) | every §65 Internet item that needs no phone ✅ or explained; **Phase 4 done**; then write the Android plan (ROAD-004) |

Each milestone ends with an "as built: deviations" section here.

### M19 work list (prepared 2026-12-21)

Spec §65 "Internet", item by item, and where its evidence comes from:

| §65 Internet item | Evidence | M19 work |
|---|---|---|
| host shares one TurnNet invite | M16 in-process, M17 Docker | none |
| client joins without answer QR/manual signaling | the same: one-way invite (INV-002) | none |
| direct path works where available | M17 `direct` through NAT | IPv6 pairs direct (TEST-013) |
| relay fallback works when direct path cannot | M17 `relayed`, M18 `pathswitch` | the public-relay smoke (TEST-014) |
| relay configuration is injectable | M16 `RelayConfig`, M17 `relay_root_certs` | none |
| no WebRTC/ICE/STUN/TURN in TurnNet | nothing checks it yet | a test that reads `Cargo.lock` and fails on any WebRTC, ICE, STUN or TURN crate |
| 8-player peer mesh validated | M17 and M18 play at 8 | the §61 measurements below |
| host migration requires no invite rescan | M18 `hostkill`, `isolate`, in-process host death over relays | none |
| Iroh path changes do not alter game authority | M18 `pathswitch`, `newip`, `move` (no host change) | depends on the M18 path-stall finding |

**§61 measurements at 8 players**, all from the harness, with no TurnNet change: every peer holds 7 links, 28 connections in all, read from its snapshot; idle bytes per minute per peer, with nobody moving for a minute; relay bytes and direct bytes per peer, from counters on each home router (relay traffic is TCP to the relay, direct traffic is UDP to other homes); CPU, memory and open sockets per peer process; migration convergence time (host killed until every member has the new host) and reconnect time (restart until `RECONNECTED`); 1 MiB states at 8 and 16 MiB at 2 over relay-only links. Battery needs phones: not measured here. If full mesh looks too costly, that is an architecture decision for the owner (Spec §61).

**IPv6 (TEST-013):** homes with both IPv4 (NAT, as now) and IPv6 (a router that forwards IPv6 and drops unasked inbound packets, no NAT). Scenarios: every pair on IPv6 goes direct and plays; IPv6 at only some homes, where the IPv4-only homes use NAT or the relay.

**Public-relay smoke (TEST-014):** `TN_PUBLIC_RELAY=1`, an ignored test in `iroh/tests/`: two runtimes with `RelayConfig::IrohPublic`, one on IPv4 loopback and one on IPv6 loopback, so the only path is a relay. They join by invite and play. Run once and recorded; never in CI.

**Docs:** Spec §65 Internet items marked with their evidence, §69 release checklist items that Phase 4 covers, AI Context, README, Integration Guide (Internet section: relays, QUIC address discovery, what a stalled path looks like), and a "Phase 4 summary" with what was not tested here (real routers, carrier NAT, mobile networks, phones, battery).

---

## 6. Risks

- **Docker NAT is not a real router.** Linux MASQUERADE behaves like an easy, endpoint-independent NAT. Hard NATs, carrier-grade NAT and mobile networks need real networks; the opt-in public-relay test and, later, phones cover part of it.
- **Hole punching depends on the relay.** Iroh learns each peer's public address through its relay. A relay that is down at join time means no invite (P-2) and, for new pairs, no direct path until it is back.
- **n0's public relays** have no service guarantee and may rate-limit; they are for development only (Q-1).
- **Relay version coupling.** The relay image must match the Iroh version (1.7); upgrading Iroh upgrades both.
- **Mesh cost at 8 over relays.** 28 relayed connections share each peer's relay link; M19 measures it. If it is too costly, changing the topology is an architecture decision for the owner (Spec §61).

---

## M16 as built (2026-12-21)

Built on branch `m16-internet-profile`. No wire change, no core behaviour change.

**What exists**

- `Profile::Internet(InternetConfig)` with `RelayConfig::{IrohPublic, Custom(urls)}` and `invite_ready_timeout_ms` (default 30 000 since NET-011; first built as 10 000) (P-1, NET-009). There is no default relay list. `Custom` takes 1 to 8 `https://` or `http://` URLs; duplicates are kept once. Anything else is refused at start (`StartError::BadRelayConfig`). `TurnNetRuntime::relays()` lists them.
- The endpoint uses the app's relay map and still has no address lookup service (NET-010). Every dial gives Iroh the route's direct addresses, the route's relay, then every other relay in the app's list, so a device that moved to another relay of the game is still found (NET-010). Local LAN dials are unchanged: direct addresses only.
- **Invite readiness (P-2):** in `INTERNET`, `CreateInvite` waits until this device's route names its home relay, then the core makes the invite with that route. After `invite_ready_timeout_ms`, each waiting invite ends with `RuntimeDiagnostic::InviteNotReady { has_direct_addrs }` and no invite. Local LAN never waits.
- Routes with only a relay URL (no direct address) are now passed to the core as route changes. Before, a route with no direct address was skipped.
- `PathKind::LocalDirect` is now `PathKind::Direct` (P-4).
- **Profile mismatch (P-6):** `create_session`, `join_invite`, `idle_session` and `restore` refuse options, an invite or a recovery blob of the other profile with `SessionError::ProfileMismatch`. Nothing is dialed and the runtime stays free.
- No mDNS in `INTERNET`: the driver ignores the core's advertisement, and a discovery request gets `RuntimeDiagnostic::MdnsUnavailable { advertising: false }`.

**Deviations and findings**

- **Test relays are `iroh-relay` 1.7 (`server` feature) as a dev-dependency, over plain HTTP,** not Iroh's `test-utils` feature named in TEST-012. It is the same crate the Docker relay image will use. Plain HTTP needs no certificate handling in TurnNet (Iroh's insecure TLS option exists only with `test-utils`). Game traffic over a relay is end-to-end encrypted either way.
- **`InviteNotReady` is a runtime diagnostic,** in the same channel as rejected commands (`Diagnostic::CommandRejected`), not a new event type.
- **Small API additions:** `SessionCore::play_profile()` (to refuse a blob of the other profile), `Profile::play_profile()`, `TurnNetRuntime::relays()`. `Profile` is no longer `Copy`, and `TurnNetRuntime::profile()` returns `&Profile`.
- **Finding: Iroh reaches a relay that was down at start about 28 s after it comes up** (its reconnect backoff). `Endpoint::network_change()` does not shorten it. With a 10 s timeout, invites made in that window ended with `InviteNotReady`. **The owner raised the default to 30 s (NET-011, 2026-12-21).** Iroh's relay retry gap doubles from 10 ms up to 16 s, plus random jitter of up to the same again (Iroh 1.7 relay actor, `backon`), so after a long outage the tries are 16–32 s apart. 30 s covers the measured case and most others, not every one. The rest still end with `InviteNotReady`, and the app retries.
- **NET-010 is possible in Iroh 1.7.** It was checked before any code. Iroh sends to every relay and address it is given until one answers. A dial naming only a stale relay timed out (8 s); the same dial with the game's other relay added connected in 61 ms.
- Relay-only links in one process: a device bound to IPv4 loopback and one bound to IPv6 loopback have no direct path between them, only the relay. That needs no test switch in the runtime.

**Tested**

- `iroh/tests/internet.rs` (15 tests):
  - join by invite and play at every count 2–8 through a relay; every invite names the relay, and every link ends `Direct` on loopback;
  - the host on IPv4 and the members on IPv6, at 2, 4, 8: every host–member link is `Relayed` and every member–member link `Direct`, and play works over both;
  - an invite made while the relay is down is made once the relay is up, naming it, and the next invite comes at once;
  - with no relay, two waiting invites each end with `InviteNotReady { has_direct_addrs: true }` after the timeout, no invite is made, and the session goes on;
  - the other profile's options, invites and blobs are refused in both directions, and the runtime stays usable;
  - bad relay lists are refused (empty, not a URL, `ftp://`, nine relays, too long);
  - no LAN discovery in the Internet profile.
- `iroh/src/runtime/tests.rs`:
  - NET-010: a device homed on relay 2 is reached through a route naming relay 1 when relay 2 is in the dialer's list, and not when only relay 1 is;
  - an Internet runtime starts without waiting;
  - the default invite wait is 30 s (NET-011).
- `iroh/src/route/tests.rs`: the dial address keeps the direct addresses first, then the route's relay, then the game's relays once each; Local LAN dials no relay; a relay URL that does not parse is skipped.
- Checks:
  - `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`: pass;
  - `cargo test --workspace`: 362 passed;
  - with `unredacted-debug`: 359 passed;
  - `iroh/offline-test.sh` (only loopback, no network): 99 passed, the Internet tests included, since the relays are in-process;
  - Docker LAN suites, unchanged behaviour: `play.sh`, `faults.sh`, `discover.sh` (54 checks) and `offline.sh control accept` at 2–8 (61 checks, nothing sent off the LAN, every path direct) all passed.

**Not tested in M16:** NATs and hole punching across them, real networks, the public relays (n0), relay URLs given as host names (DNS), a home relay changing in a running session, host death and restarts over relays. Those are M17–M19.

---

## M17 as built (2026-12-21)

Built on branch `m17-internet-docker`. No wire change, no core change.

**What exists**

- **The Docker Internet topology** (P-5), in `docker/lib.sh`:
  - an `--internal` "Internet" network with the relay and every NAT router's public side;
  - one `--internal` home network per peer, behind its own NAT router;
  - nothing reaches the real Internet.
- **Router kinds.** `easy` is Linux MASQUERADE plus a home router's firewall that drops unasked inbound packets; Iroh punches through it. `strict` is the same with every outgoing UDP packet dropped, so only the relay works.
- **The relay** is the official `iroh-relay` 1.7 binary, built from the local crate cache (`cargo install --offline`, TEST-012). It serves HTTPS on 443 and QUIC address discovery on 7842, on a certificate for its IP signed by a throwaway test CA made at start.
- **`InternetConfig::relay_root_certs`** (NET-012, asked during M17): extra CA certificates (DER) trusted for relay TLS. A root that does not parse stops the start (`StartError::BadRelayConfig`). It is checked with Iroh's own TLS types, so there is no new dependency.
- **`turnnet-peer` Internet mode:**
  - `--relay URL` (repeatable), `--relay-cert PATH` and `--invite-wait MS`;
  - `INVITE_NOT_READY direct=<b>` when no invite could be made;
  - `PATHS` gained `relayed_max`, `direct_last` and `relayed_last` (the last moment every other member was linked);
  - `offline.sh` accepts the longer `PATHS` line.
- **`docker/internet.sh`:** scenarios `control`, `smoke`, `direct`, `relayed` and `mixed` (docker/README.md, "What the Internet test proves").

**Deviations and findings**

- **Hole punching needs the relay's QUIC address discovery.** It is how a device behind NAT learns its public address. Through a plain-HTTP relay (M16's test relays) every Docker link stayed relayed. With QUIC address discovery the host's route carried its public address (the router's, port kept) and links went direct. QUIC to the relay needs TLS, hence NET-012. Games must run their relays with QUIC address discovery on (Integration Guide).
- **A NAT that answers unasked packets defeats hole punching.** Without the firewall rule, each router answered the other side's first punch packets itself. Linux then kept a connection entry for that sender and gave the device's own packets to it another source port, so neither punch matched. Real home routers drop unasked packets; the `easy` router now does too. This is about the test NAT, not TurnNet.
- **The relay is the official binary**, not a relay built from TurnNet code. The `turnnet-relay` binary tried first was removed. Cargo cannot enable features of a non-workspace crate for `cargo build -p`, but `cargo install --offline` from the lockfile's cached crates works, with no network.
- **Measuring paths at the end:** the first 8-peer run counted one link short, because links close one by one when the session ends. `direct_last`/`relayed_last` now come from the last snapshot in which every other member was linked.
- **The first negative control was wrong, not TurnNet.** The host removed the killed member after 10 s (its normal rule), finished alone and ended cleanly. With `--remove-after 60` it waits and times out as intended.

**Tested**

- `docker/internet.sh`, full run, 23 checks, all passed:
  - the controls: no relay gives `INVITE_NOT_READY direct=true` and no invite; a game that cannot finish is a `FAIL`;
  - the topology smoke test at 4 homes;
  - `direct` at 2, 4, 8: every game ended cleanly with one head, and every link ended direct;
  - `relayed` at 2, 4, 8: the same games, every link relayed and none ever direct;
  - `mixed` at 4: the easy pair direct, every link to a strict home relayed.
- In-process (`iroh/src/runtime/tests.rs`): a root certificate that does not parse is refused at start; a real CA certificate (`testdata/test-ca.der`, a throwaway CA whose key was not kept) is accepted.
- Checks:
  - `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`: pass;
  - `cargo test --workspace`: 364 passed;
  - with `unredacted-debug`: 361 passed;
  - `iroh/offline-test.sh`: 101 passed;
  - Docker LAN (the peer's `PATHS` line and the image changed): `offline.sh control accept` at 2–8 (61 checks: nothing sent off the LAN, every path direct) and `play.sh` (16 checks) all passed.

**Not tested in M17:** real home routers and carrier-grade NAT (only Linux MASQUERADE), mobile networks, IPv6, the public relays, relays given by host name (DNS), path changes and host death over the Internet (M18).

---

## M18 as built (2026-12-21)

Built on branch `m18-internet-recovery`. No wire change. Two behaviour changes, both decided by the owner after the tests found the problems: slower host suspicion on the Internet (NET-013) and a late redial by the older member of a pair (REC-013).

**What exists**

- **In-process Internet fault tests** (`iroh/tests/internet_faults.rs`). Devices alternate between IPv4 and IPv6 loopback, so pairs in different families reach each other only through the relay.
- **Docker fault scenarios** (`docker/internet.sh faults`, faults in `docker/lib.sh`):
  - UDP blocked at a home, the host's home included;
  - a router's new public address;
  - moving a peer to another home, and every peer at once;
  - a second relay, and losing one relay for one home or for everyone;
  - the relay stopped;
  - host kill, member restart from its blob;
  - cuts below and past the election timeout.

  Every fault acts at a router or a relay, never inside TurnNet.
- **An Internet fault soak** (`docker/internet.sh soak`): seeded rounds of 2–8 players, random home kinds, up to three faults each.
- **`turnnet-peer`** prints `PATH_CHANGED`, `LINKS direct=<d> relayed=<r>` on each change, and `GAP max_ms=<n>`, the longest time the counter stood still.
- **`SessionConfig::for_profile` and `RuntimeConfig::for_profile`** (NET-013): the Internet defaults are 18 s to suspect a peer and 20 s to elect.
- **The core redials late from the older side** (REC-013): five heartbeat intervals after a link was lost.
- **The simulator** gained `block_dials(from, to)`: dials one way fail, as for a device that can reach none of the relays the other uses.

**Findings and decisions**

- **A silent direct path stalls play for up to about 16 s** (NET-013).
  - Iroh 1.7 keeps using a direct path that went silent for up to 15 s before moving the connection to the relay. This happens with UDP blocked, a NAT that lost its mapping, or a router with a new public address.
  - A device whose own network changes (moving home) is not affected: its pauses were under 1 s.
  - With the LAN's 6 s / 8 s, a silent path at the host made every member elect a new host (4 of 4 and 8 of 8).
  - The owner chose slower host suspicion on the Internet (18 s / 20 s) over shortening Iroh's timeout to 3 s and over accepting the host change. Measured with 3 s: pauses of at most 4.7 s and no host change, but more keep-alive traffic and a 40 s return to direct.
  - Cost of the choice: the pauses stay, and a real host death over the Internet starts an election after about 20 s.
- **A member that could reach none of the others' relays was never found** (REC-013). In `rehome`, one home lost relay 1 and its peer re-homed on relay 2; everyone else stayed on relay 1.
  - Under REC-009 only the newer member of a pair redials. The lost peer was the newest, so nobody dialed it, and it could not reach the host's relay. At 2 players the host removed it after 60 s.
  - NET-010 (dialing the game's other relays) only helps a device that dials. The owner chose that the older member also redials, after five heartbeat intervals.
- **NET-010 works for the case it was designed for** (`relaygone`): relay 1 goes away for everyone while a member is cut off, everyone re-homes on relay 2, and the member is found there. Play pauses for about 30–43 s. At 4 and 8 players the host changes, because the relay is gone longer than the election timeout.
- **Harness findings, not TurnNet:**
  - the first `rehome` and `newip` checks measured stale log lines, now fixed;
  - editing `internet.sh` while it ran cut off a run's summary (bash reads a script as it goes).

**Tested**

- **In process, `iroh/tests/internet_faults.rs`** (10 tests):
  - host death over relayed links at 3, 4 and 8: one new host, the dead one removed, no move lost;
  - a 2-player host restart from its blob, the pair linked only through the relay;
  - a member restored from its blob at 2, 4 and 8, reaching the host only through the relay and catching up;
  - the relay down for 2 s with the Internet timers at 2, 4 and 8: a move made during the outage reached everyone 1.6–3.9 s after the relay was back, with no host change.
- **Simulator, `sim/tests/late_redial.rs`** (REC-013):
  - the newest member unable to dial is found at every count 2–8, and a middle member at 3, 4 and 8, each over 4 seeds, with no host change and no conflict;
  - an ordinary cut still heals before the late redial is due;
  - a host unable to dial is found by its members at once;
  - the older side keeps redialing after a 30 s cut.

  The three tests of the new case fail without the change.
- **Unit tests:** the Internet timers outlast Iroh's 15 s and change nothing else; `RuntimeConfig::for_profile` carries them.
- **Docker, `internet.sh faults` at 2, 4 and 8, with both fixes: 39 checks, all passed.** Longest pause in each scenario, at any player:

  | Scenario | Longest pause | Host change |
  |---|---|---|
  | `pathswitch` (a member's UDP blocked, then unblocked) | 13.5–15.1 s; direct again 26–27 s after UDP returned | none |
  | `hostudp` (the host's UDP blocked) | 15.1–16.7 s | none (every member changed host before NET-013) |
  | `newip` | 13.5–15.4 s | none |
  | `move` | under 0.7 s | none |
  | `moveall` | under 1 s at 2 and 4; 15.4 s at 8 | none (all 8 changed host before NET-013) |
  | `rehome` | 39.6–41.1 s | none (failed at every count before REC-013) |
  | `relaygone` | 30–43 s | at 4 and 8, as expected |
  | `relaydown` (5 s) | 8.0–9.4 s | none |
  | `cut` (3 s) | under 4.2 s | — |
  | `hostblip` (4 s) | 6.6 s | none |
  | `hostkill`, `restart`, `isolate` (35 s) | — | as designed: the others elect after a kill or isolation |

- **Internet soak:** 24 rounds from seed 4000, all passed, with debug logs kept.
  - Player counts: 2 (3 rounds), 3 (1), 4 (4), 5 (2), 6 (7), 7 (4), 8 (3).
  - Faults: 14 loss, 9 relay outages, 9 new public addresses, 9 restores from a blob, 8 home cuts, 8 host isolations, 7 UDP blocks, 7 moves, 1 host kill.
  - The only round with a host change was the host kill. The seed-1006 stall from M15 did not appear.
- **Checks:**
  - `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`: pass;
  - `cargo test --workspace`: 381 passed;
  - with `unredacted-debug`: 378 passed;
  - `iroh/offline-test.sh`: 112 passed;
  - Docker LAN suites, rerun because REC-013 is in the core: `play.sh` 16, `faults.sh` 19, `offline.sh control accept` 61, `discover.sh` 54 checks, all passed.

**Not tested in M18:** real home routers and carrier-grade NAT (only Linux MASQUERADE), mobile networks, phones, a home relay that changes because another relay became faster (only relays that became unreachable).

---

## M19 as built (2026-12-21)

Built on branch `m19-internet-acceptance` (its first tests merged with M18 in #12). Tests and harness only: no TurnNet code, wire or API change.

**What exists**

- `iroh/tests/dependencies.rs`: fails if `Cargo.lock` holds any WebRTC, ICE, STUN or TURN crate. A second test checks the match catches those families without catching `turnnet-*` or `icu_*`.
- `iroh/tests/public_relay.rs`: the opt-in smoke test through n0's public relays (TEST-012, TEST-014). It runs only with `TN_PUBLIC_RELAY=1` and `--ignored`, and never in CI.
- **IPv6 homes in the Docker harness (TEST-013):** `TN_INET6=1` and the home kinds `easy6`/`strict6` in `lib.sh`, with the scenarios in `docker/ipv6.sh`.
- **`docker/measure.sh`:** the Spec §61 numbers at 8 players, all read from outside the process: router counters, `/proc`, logs.

**Findings**

- **Iroh ignores unique local IPv6 addresses** (`fc00::/7`) when a device has any other address (`netwatch` 0.20). The first IPv6 homes used `fd00::` and never went direct. Real ISP IPv6 is global unicast, so the harness now uses the documentation range `2001:db8::/32`. This is about the test network, not TurnNet. A real LAN that has only ULA IPv6 still works over IPv4.
- **Idle data use of the full mesh at 8 players** (below) is about 10–15 MB per player per hour. About a quarter of it is Iroh's own upkeep with the relay (relay keep-alive and QUIC address discovery) even when every link is direct. It is reported here, not judged: whether it is too costly is the owner's call (Spec §61). NET-014 later cut it to about 6–7 MB (below).
- **Two harness bugs** were found on the first runs and fixed: a `/proc` scan that ended `measure.sh` under `pipefail`, and a check that expected `iptables` to print `udp` where this one prints `17`.

**Tested**

- **Public relays, run once (TEST-014):**
  - the invite was ready 3.0 s after start, through `aps1-1.relay.n0.iroh.link` (n0's Mumbai relay);
  - the member joined after 3.5 s;
  - six moves were played over the relay, with a round trip of 82 ms and the same head on both.
- **Dependencies:** 456 crates in the lock, none of the WebRTC family.
- **`docker/ipv6.sh`, 13 checks, all passed:**
  - control: IPv6 is routed between homes; an unasked ping does not get into a home and its router drops it; an IPv4-only home has no IPv6; IPv4 UDP stays blocked in `strict6` homes;
  - every home `strict6` at 2, 4 and 8: the game ends with one head, and every link ends direct, which can only be over IPv6;
  - homes 1–2 `strict6` and the rest IPv4-only `strict`, at 4 and 8: the IPv6 pair is direct, and every link to an IPv4-only home is relayed.
- **`docker/measure.sh`, all checks passed.** At 8 players every peer holds 7 links (28 connections). Idle for 60 s, per peer:

  | Homes | Relay TCP | Direct UDP | Relay UDP (address discovery) | Total per peer | All 8 peers |
  |---|---|---|---|---|---|
  | all `easy` (every link direct) | 29–36 KB/min | 111–115 KB/min | 13–19 KB/min | 157–166 KB/min | 1.30 MB/min |
  | all `strict` (every link relayed) | 225–235 KB/min | 0 | 19–21 KB/min | 245–254 KB/min | 2.01 MB/min |

  - **Each peer process:** 0.18–0.25 % CPU (of one core), 19–20 MiB resident, 17 threads, 4 sockets.
  - **Migration convergence:** host killed at 8 players (alternating homes), every survivor followed the new host after 22.4 s. That is the Internet election timeout (20 s, NET-013) plus the election. With NET-014's 23 s it is 28.5 s.
  - **Reconnect:** a member restored from its blob was `RECONNECTED` 85 ms after its process started.
  - **Large states, relay only:** 1 MiB states at 8 players, 16 moves in 10 s; 16 MiB states at 2, 4 moves in 7 s. One head each, no host change.
- **Checks:** as M18 (fmt, clippy, 381 tests, 378 with `unredacted-debug`, 112 offline). This milestone adds two test files and harness scripts only.

**Not measured here:** battery (needs phones), mobile networks and real routers, more than one relay region.

---

## NET-014 as built (2026-12-21)

Built on branch `net-014-internet-heartbeat`, after M19, to cut the idle data use M19 measured. No wire change. One small public API addition: `SessionConfig::redial_interval_ms`. Owner decisions: the 5 s Internet heartbeat, then, after the first Docker run, the raised timers and the separate redial interval (NET-014).

**What changed**

- **Internet heartbeat 5 s** (`INTERNET_HEARTBEAT_INTERVAL_MS`; LAN stays 2 s). Iroh 1.7 already sends a QUIC ping on any path idle for 5 s, so slower TurnNet heartbeats would save nothing more.
- **Internet timers 21 s to suspect a peer and 23 s to elect** (were 18 s / 20 s under NET-013). They cover Iroh's 15 s on a silent direct path, plus up to one 5 s heartbeat since the last message, plus a 3 s margin.
- **`SessionConfig::redial_interval_ms`**, default 2 s on both profiles. Lost-link redials (one to four intervals, REC-009) and the older member's late redial (after five intervals, 10 s, REC-013) use it instead of the heartbeat interval. The election's view-collection window, join retries and re-announces still follow the heartbeat interval.

**Deviation from the first plan, and why.** The plan was the 5 s heartbeat alone. Its first Docker run passed every check, but it found two thin margins, which went to the owner:
- a silent path at the host (`hostudp`) paused play for up to 19.7 s, against the 20 s election timer (was 15.1–16.7 s), and `pathswitch` for up to 19.3 s;
- `rehome` took 54–60 s (60.27 s at 4 players) against the harness's 60 s remove-after (was 39.6–41.1 s), because redials were spaced in 5 s heartbeat steps; `relaygone` took 47–53 s (was 30–43 s).

The owner chose to raise the timers and give redials their own interval (NET-014), over raising the timers only, a 4 s heartbeat, or going back to 2 s.

**Tested**

- **Simulator, `sim/tests/internet_timers.rs`** (each test over 4 seeds):
  - idle Internet peers send each other 11–13 heartbeats a minute, at every count 2–8; LAN peers still 29–31;
  - 5 s heartbeats survive 5 % loss, 2 % duplicates, 5 % reordering and 0–80 ms latency, with 10 moves, at 2, 4 and 8: no member is suspected, no host change, no conflict;
  - a silently dead host is replaced between 18 s and 38 s after it died, at every count 3–8;
  - a 15.5 s silent split that starts just before a heartbeat is due suspects nobody and changes no host, at 2, 4 and 8. This test fails with the old 18 s / 20 s.
  - the late redial still comes after about 10 s (five 2 s redial intervals) at 2, 4 and 8. This test fails if redials follow the 5 s heartbeat.
- **In process, `iroh/tests/internet_faults.rs`:** host death over relayed links on the real Internet timers at 3, 4 and 8. Every survivor follows one new host 18–40 s after the death (about 24 s measured).
- **Unit tests:** the Internet timers outlast Iroh's 15 s plus one heartbeat with a 3 s margin; the heartbeat is not slower than Iroh's own 5 s ping; every other field equals the defaults; `RuntimeConfig::for_profile` carries the values.
- **Docker, rerun with the final values (all passed):** `internet.sh` 23 checks, `faults` 39, soak 24 rounds from seed 4000, `ipv6.sh` 15, `measure.sh` 8. Longest pause in each fault scenario, at any player count:

  | Scenario | Longest pause | Host change |
  |---|---|---|
  | `pathswitch` | 13.5–19.2 s | none |
  | `hostudp` | 15.0–19.7 s | none |
  | `newip` | 13.5–15.4 s | none |
  | `move` | under 0.8 s | none |
  | `moveall` | under 1 s at 2 and 4; 15.4 s at 8 | none |
  | `rehome` | 39.0–41.7 s | none |
  | `relaygone` | 33–55 s | at 4 and 8, as expected |
  | `relaydown` (5 s) | 6.7–9.4 s | none |
  | `cut` (3 s) | under 4.1 s | — |
  | `hostblip` (4 s) | 6.7 s | none |
  | `hostkill`, `restart`, `isolate` (35 s) | — | as designed |

  The worst pause, 19.7 s, now leaves 3.3 s before the 23 s election. Soak: the same 24 rounds and faults as M18; the only host change was the round with the host kill.
- **Idle data at 8 players, 60 s, per peer (`measure.sh`):**

  | Homes | Relay TCP | Direct UDP | Relay UDP (address discovery) | Total per peer | All 8 peers | Before (M19) |
  |---|---|---|---|---|---|---|
  | all `easy` (every link direct) | 31–34 KB/min | 50 KB/min | 11–19 KB/min | 92–101 KB/min | 768 KB/min | 157–166 KB/min per peer |
  | all `strict` (every link relayed) | 95–98 KB/min | 0 | 19 KB/min | 114–117 KB/min | 921 KB/min | 245–254 KB/min per peer |

  That is about 6–7 MB per player per hour, down from 10–15 MB. CPU 0.15–0.18 %, 19–20 MiB, 17 threads, 4 sockets, as before.
  - **Migration convergence:** host killed at 8 players, every survivor followed the new host after 28.5 s (was 22.4 s). This is the cost of the slower timers.
  - **Reconnect:** 90 ms. **Large states, relay only:** 1 MiB at 8 players, 16 moves in 10 s; 16 MiB at 2, 4 moves in 6 s.
- **Checks:** `cargo fmt --all --check` and clippy pass; `cargo test --workspace` 392 passed; with `unredacted-debug` 389 passed; `iroh/offline-test.sh` 117 passed.

**Not tested for NET-014:** the Docker LAN suites (the LAN profile's values did not change: its redial interval is 2 s, the same as its heartbeat); phones, battery, mobile networks and real routers.

---

## Phase 4 summary (2026-12-21)

Spec §65 "Internet", item by item:

| §65 Internet item | Status | Evidence |
|---|---|---|
| host shares one TurnNet invite | ✅ | M16 in-process at 2–8; M17 Docker at 2, 4, 8 |
| client joins without answer QR/manual signaling | ✅ | the same: the invite is one-way (INV-002) |
| direct path works where available | ✅ | M17 `direct` through NAT at 2, 4, 8; M19 IPv6 at 2, 4, 8; M18 back to direct after UDP returns |
| relay fallback works when direct path cannot | ✅ | M17 `relayed` at 2, 4, 8; M18 `pathswitch`, `hostudp`, `newip`; M19 n0 public relays |
| relay configuration is injectable | ✅ | M16 `RelayConfig` (no default, NET-009); M17 `relay_root_certs` (NET-012) |
| no WebRTC/ICE/STUN/TURN in TurnNet | ✅ | M19 `dependencies.rs` |
| 8-player peer mesh validated | ✅ in Docker; phones not yet | every Docker suite at 8; M19 measurements (28 connections, traffic, CPU, memory). On devices: Android plan |
| host migration requires no invite rescan | ✅ | M18 `hostkill`, `isolate`, soak; in-process host death over relays |
| Iroh path changes do not alter game authority | ✅ | M18 `pathswitch`, `hostudp`, `newip`, `move`, `moveall`: no host change, after NET-013 |

Spec §69 items Phase 4 covers: "Internet invite is one-way and has TurnNet admission capability" ✅ (M16, INV-001 to INV-005); "No WebRTC/ICE/STUN/TURN dependency remains" ✅ (M19); "Internet direct + relay paths are tested" ✅ (M17–M19); "Iroh route changes do not mutate membership/authority" ✅ (M18). "8-peer Iroh full mesh is device-tested" stays open for phones.

**Owner decisions in Phase 4:** ROAD-004, NET-009 to NET-013, TEST-012 to TEST-014, PLAN-P4-001, REC-013 (amends REC-009) and NET-014 (amends NET-013, REC-009, REC-013).

**Not tested in Phase 4, and why:**
- real home routers, carrier-grade NAT and mobile networks: Docker has only Linux NAT; phones come in the Android plan;
- battery: needs phones;
- iOS: no Mac;
- a home relay that changes because another relay became faster: only relays that became unreachable were tested.

**Still open:**
- Q-5, the wire and hash freeze, before the first release to other people (planned in `Wire_Freeze_Plan.md`, 2026-12-23, waiting for the owner's answers);
- the M15 seed-1006 stall: seen once, not seen in any later soak;
- whether the mesh's idle data use is acceptable: NET-014 cut it to about 6–7 MB per player per hour at 8 players (from 10–15 MB).

**Closing Phase 4 is the owner's call.** The plan's next step after it is the Android plan (ROAD-004).

