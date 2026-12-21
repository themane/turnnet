---
document: turnnet_v2_phase2_3_implementation_plan
version: 1.0
status: approved
date: 2026-12-20
working_name: TurnNet
derived_from:
  - Turn_Based_Multiplayer_Harness_V2_Decisions.md
  - Turn_Based_Multiplayer_Harness_V2_Implementation_Spec.md
  - Turn_Based_Multiplayer_Harness_V2_AI_Context.md
  - Phase1_Implementation_Plan.md
scope: phase_2_iroh_core_transport_and_phase_3_local_lan
---

# TurnNet V2 - Phase 2 and 3 Implementation Plan

This plan covers **Phase 2 (Iroh core transport)** and **Phase 3 (Local LAN)**, Implementation Spec §64 steps 16–26. Its goal is the first half of ROAD-001: **TurnNet peers on the same Wi-Fi/LAN find each other, play, survive host death and reconnect, with no Internet and no relay.** The second half, running that on Android phones (C ABI, Kotlin wrapper, Android Iroh/JNI, real-device tests), gets its own plan after this one (Phase 5 for Android and `LOCAL_LAN`, ROAD-001/ROAD-002).

Precedence: the V2 Decisions file > the V2 Implementation Spec > this plan. Items marked **[P-n]** are design choices this plan proposes; they are listed in §2 with their status.

Milestones continue the Phase 1 numbering: **M9–M15**.

---

## 1. Scope

### In scope

1. Iroh 1.7.x as a pinned dependency (Spec step 16, Decisions IROH-012).
2. A TurnNet-owned runtime crate, `turnnet-iroh`: one Iroh `Endpoint` per runtime with ALPN `turnnet/2`, relay disabled, and the driver loop that runs `SessionCore` (step 17, API-001).
3. The Iroh connection manager: one QUIC connection per peer pair, one long-lived bidirectional control stream per connection (step 18).
4. Route book, watching the local endpoint's addresses, and `PEER_ROUTE_UPDATE` when they change (step 19).
5. The full peer mesh over Iroh at 2–8 peers (step 20).
6. Dedicated QUIC streams for large state (step 21, STREAM-001).
7. Iroh diagnostics and path events (step 22).
8. Local LAN discovery: Iroh mDNS address lookup plus the existing TurnNet session probe (steps 23–24).
9. Offline LAN tests with relay disabled and no Internet, including host migration and reconnect (steps 25–26).
10. Multi-process tests in the Docker harness at 2, 4 and 8 peers from the first milestone that links peers over Iroh (TEST-010).

### Out of scope here

- Internet mode, relays, `TurnNetInvite` with Internet dialing data, hole punching (Phase 4).
- C ABI, Kotlin, Android, iOS, OS network-change callbacks (Phase 5; Android first, next plan).
- Nearby and Wi-Fi Aware (Phase 6).
- Any custom TCP or WebRTC transport (Spec §64 forbids it).
- Running TurnNet on real phones. Every summary in Phases 2–3 says so: tests run on the Linux dev machine, in one process and in Docker containers.

---

## 2. Decisions and proposals

### Agreed with the owner (2026-12-20, before this plan)

| ID | Question | Answer | Recorded as |
|---|---|---|---|
| Q1 | Iroh version | **1.7.x** (current stable), not 1.1.x. Workspace `rust-version` rises from 1.85 to 1.91 (Iroh 1.7 needs it; the dev machine has 1.99). `iroh-mdns-address-lookup` 0.6.x works with Iroh 1.x. | IROH-012 (amends IROH-001) |
| Q2 | Driver loop | **TurnNet ships a runtime crate** with the driver loop, so games and the Android wrapper never write it. | API-001 |
| Q3 | State transfer streams | **Build them in Phase 2**, as Spec §12.2 describes. | STREAM-001 |
| Q4 | Plan scope | **One plan for Phases 2 and 3.** Android gets the next plan. | ROAD-003 |

### Proposed by this plan (approved by the owner 2026-12-20)

These change the public API or the wire protocol, so PROC-001 applies. Each is the simplest design found that meets the agreed answers; alternatives are noted. **The owner approved P-1 to P-6 as written on 2026-12-20** (Decisions §30, PLAN-P2-001).

| ID | Proposal | Why | Milestone |
|---|---|---|---|
| P-1 | **Runtime API** (§4). `TurnNetRuntime::start(config)` owns one Iroh endpoint; `create_session`, `join_invite`, `join_discovered`, `restore` return a `SessionHandle` with `command()`, an event stream, `info()`, `peers()` and `export_recovery_blob()`. One active session per runtime at a time. | Turn-based games run one session at a time; one session keeps routing of incoming connections trivial. A second session needs a second runtime (and endpoint). | M10 |
| P-2 | **Iroh route encoding.** `RouteDescriptor.address_data` for Iroh holds a new protobuf message `IrohAddress { repeated SocketAddr direct_addrs; optional string relay_url }`; `transport_identity` holds the 32-byte Iroh `EndpointId`. Defined in `turnnet.proto`, documented in `protocol.md`. `relay_url` stays empty until Phase 4. | Routes travel on the wire (`JOIN_REQUEST`, `PEER_ROUTE_UPDATE`, invites, the recovery blob), so the encoding must be fixed and versioned, not Iroh's own serde format, which can change between Iroh versions. | M9 |
| P-3 | **Local route changes.** New core input `Input::LocalRouteChanged(RouteDescriptor)`. The core raises `route_generation`, sends `PEER_ROUTE_UPDATE` to linked members and keeps it for its recovery blob (Spec §10.2). No wire change. | Phase 1 only changes routes by restart. A phone whose Wi-Fi address changes (DHCP renewal) must tell the others without rejoining. | M11 |
| P-4 | **State streams in the core** (§6). A state-carrying message whose frame is larger than `max_control_message_bytes` (64 KiB) is sent as `STATE_TRANSFER_BEGIN` on the control stream plus the frame on its own QUIC stream. New core output `Output::SendStream { link, transfer_id, frame }` and input `Input::StreamFrame { link, transfer_id, bytes }`. New config `state_transfer_timeout` (default 30 s). Smaller states stay inline, as today. | Putting this in the sans-IO core (not only in the Iroh adapter) lets the deterministic simulator test ordering, timeouts and bad transfers at 2, 4 and 8 peers with faults, as PROC-002 asks. `STATE_TRANSFER_BEGIN` is already in the proto, so the wire change is to start using it. Alternative: hide streams inside the Iroh adapter only. Rejected: the adapter would have to peek inside envelopes, and none of it could be tested in the simulator. | M12 |
| P-5 | **mDNS publishing.** Only a runtime that is hosting and advertising publishes itself on mDNS, with a TurnNet tag in Iroh's mDNS user data (`turnnet/2`, no session data). Clients probe only tagged endpoints, then use the existing `SESSION_PROBE`/`SESSION_ADVERTISEMENT` exchange. | Keeps probes bounded on a busy Wi-Fi and keeps every secret out of mDNS (INV-006). Alternative: put the advertisement in mDNS itself. Rejected: LAN-004 says session data comes from the TurnNet probe, and mDNS records are public. | M14 |
| P-6 | **Docker tests outside `cargo test`.** A test peer binary, `turnnet-peer` (dev/test only), plays a scripted game and prints one line per event. `docker/` scenario scripts run it in 2, 4 and 8 containers with faults and check that all peers end with the same state hash. They run before a milestone is reported done, like the soak (TEST-007), not in `cargo test` and not in CI. | Docker needs the daemon and takes minutes; `cargo test` stays fast and runs anywhere. | M10 |

### M14 questions (answered by the owner 2026-12-20, all as recommended)

| ID | Question | Answer | Recorded as |
|---|---|---|---|
| M14-A | How is a TurnNet endpoint tagged on mDNS? | Its own DNS-SD service name `turnnet-v2`, instead of P-5's `turnnet/2` user-data tag. | LAN-007 |
| M14-B | Add `discover()` / `join_discovered()` to the runtime? | No. Use `idle_session()` and the existing discovery commands and events. | API-002 |
| M14-C | Register mDNS as Iroh's address resolver for dials? | No. Discovery only; dials use routes. | LAN-008 |
| M14-D | Add `futures-core` as a direct dependency? | Yes, to read the mDNS event stream (already in the lock file). | DEP-M14 |

### Derived choices (internal, no question needed)

| ID | Choice |
|---|---|
| D-1 | New crates: `turnnet-iroh` (runtime, Iroh link, LAN discovery; publishable later) and `turnnet-peer` (test binary, `publish = false`). `turnnet-core` stays sans-IO with no async code (ARCH-010). |
| D-2 | Dependencies added: `iroh` 1.7 (`default-features = false`, `tls-ring`; no `portmapper` or `metrics` until Phase 4/7), `tokio` (needed by Iroh), and `iroh-mdns-address-lookup` 0.6 in M14. Nothing else. Exact versions pinned in `Cargo.lock` (IROH-001). |
| D-3 | ALPN is exactly `turnnet/2`. The endpoint accepts no other ALPN, so unrelated Iroh traffic never reaches the decoder (Spec §8). |
| D-4 | A fresh Iroh secret key per runtime start. A restarted device comes back with a new `EndpointId` and is rebound by the existing reconnect flow (REC-008 to REC-010). The key is never put in the recovery blob. |
| D-5 | Relay mode is `Disabled` for every endpoint in Phases 2–3 (LAN-002). No DNS or pkarr address lookup is configured. |
| D-6 | The core's `TransportIdentity` for Iroh links is the remote `EndpointId` that Iroh authenticated. Iroh's TLS gives that identity; `HELLO` is still checked against it (Spec §50.1). |
| D-7 | Simultaneous dials: the transport reports both links; the core already keeps the one dialed by the lower `peer_id` (REC-009). The connection manager closes the other QUIC connection when the core says `Close`. |
| D-8 | Outbound queues are bounded by `max_pending_outbound_bytes` (4 MiB per link). Over the bound, the link is closed with a diagnostic, never blocked forever. |

### Still open (asked before the work that needs them)

- **Wire and hash freeze.** Two Android phones running the same build do not need it, but the first release that mixes builds does. Ask before the Android plan's first device release.
- **mDNS on real Wi-Fi.** Some routers block multicast between clients (LAN isolation, LAN-005). The fallback in the Decisions is manual invite/QR on LAN (LAN-006). Measured on phones in the Android plan; Phases 2–3 only diagnose it.

---

## 3. Repository layout after M15

```text
turnnet/
  core/      turnnet-core   (sans-IO; gains P-3 and P-4)
  sim/       turnnet-sim    (gains a model of state streams for P-4)
  iroh/      turnnet-iroh   (new)
    src/
      runtime.rs     TurnNetRuntime, RuntimeConfig, one Endpoint (IROH-002)
      driver.rs      the loop: inputs in, outputs out, timers from next_deadline()
      handle.rs      SessionHandle, event stream
      conn.rs        connection manager: one connection per pair, control stream, framing
      stream.rs      state transfer streams (P-4)
      route.rs       IrohAddress codec (P-2), local address watch (P-3)
      discovery.rs   mDNS address lookup + tagging (P-5), feeds Input::Discovery
      diag.rs        path events, LAN diagnostics
    tests/           in-process tests: several runtimes on 127.0.0.1
  peer/      turnnet-peer   (new, test binary for Docker)
  docker/    harness (exists) + scenario scripts (new)
```

---

## 4. Runtime API sketch (P-1)

```rust
pub struct RuntimeConfig {
    pub profile: Profile,               // Profile::LocalLan only in Phases 2-3
    pub bind: Option<SocketAddr>,       // default: any interface, any port
    pub session: SessionConfig,         // the Phase 1 config, unchanged
}

impl TurnNetRuntime {
    pub async fn start(config: RuntimeConfig) -> Result<Self, StartError>;
    pub fn local_route(&self) -> RouteDescriptor;
    pub async fn create_session(&self, opts: CreateSessionOptions,
                                game: Box<dyn GameAdapter + Send>,
                                policy: Box<dyn StateReplicationPolicy + Send>)
        -> Result<SessionHandle, SessionError>;
    pub async fn join_invite(&self, invite: TurnNetInvite, game, policy) -> Result<SessionHandle, _>;
    pub async fn discover(&self, filter: DiscoveryFilter) -> DiscoveryStream;   // M14
    pub async fn join_discovered(&self, s: DiscoveredSession, game, policy) -> Result<SessionHandle, _>;
    pub async fn restore(&self, blob: &[u8], game, policy) -> Result<SessionHandle, _>;
    pub async fn shutdown(self);
}

impl SessionHandle {
    pub async fn command(&self, c: Command) -> Result<(), SessionClosed>;   // the Phase 1 Command
    pub fn events(&mut self) -> impl Stream<Item = SessionEvent>;          // the Phase 1 SessionEvent
    pub fn info(&self) -> SessionInfo;
    pub fn peers(&self) -> Vec<PeerView>;
    pub fn export_recovery_blob(&self) -> Bytes;
    pub fn set_lifecycle(&self, l: Lifecycle);
}
```

The game adapter runs only on the session's own task, inside `SessionCore::handle` (ARCH-008). Before M14, joins use `TurnNetInvite` with the host's LAN route (manual join, LAN-006); M14 adds discovery.

---

## 5. Link layer over Iroh

- **Connect:** `Output::Connect(route)` → decode `IrohAddress` → `endpoint.connect(addr, b"turnnet/2")` → open the control bi-stream → `Input::LinkUp { observed_identity = remote EndpointId }`. Failure → `Input::ConnectFailed`.
- **Accept:** incoming connection with ALPN `turnnet/2` → accept the control bi-stream → `Input::LinkUp { inbound: true }`.
- **Bytes:** control-stream reads go to `Input::Frame` in any chunking (the core already reassembles and checks length before allocating).
- **Close:** `Output::Close` closes the connection with a TurnNet error code; a lost connection gives `Input::LinkDown` with a mapped reason.
- **Timers:** the driver sleeps until `next_deadline()` or the next input, then sends `Input::Tick`.
- **Path events:** in LAN every path is `LOCAL_DIRECT`; path changes from Iroh are reported as diagnostics only, never as host or membership changes (IROH-009).

---

## 6. State transfer streams (P-4)

**Sender (core).** When a `STATE_COMMIT`, `STATE_SYNC_RESPONSE`, `JOIN_ACCEPT` or `RECONNECT_ACCEPT` frame is larger than `max_control_message_bytes`:

1. send `STATE_TRANSFER_BEGIN { transfer_id, commit_index, representation_kind, declared_length, representation_hash }` on the control stream, at the message's place in order;
2. emit `Output::SendStream { link, transfer_id, frame }`; the Iroh adapter opens a new unidirectional QUIC stream and writes `transfer_id` then the frame.

**Receiver (core).**

1. On `BEGIN`: check `declared_length ≤ max_frame_bytes` and at most one open transfer per link; otherwise close the link (`FRAME_TOO_LARGE` / `MALFORMED`).
2. Until the transfer completes, later control frames from that link are held in order. Heartbeats among them still count as the sender being alive (so a 16 MiB transfer on slow Wi-Fi does not trigger host suspicion), but their head is not acted on until the state arrives.
3. On `Input::StreamFrame`: check the length matches `declared_length` and the decoded message matches `commit_index` and `representation_hash`; then handle it exactly as an inline message, then release the held frames.
4. A stream frame with no matching `BEGIN`, a second copy, or a transfer not finished within `state_transfer_timeout` closes the link; normal reconnect and sync recover.

**Adapter (Iroh).** The receiving adapter reads the `transfer_id`, checks the stream's length against the limit before buffering, and delivers the whole frame as one `Input::StreamFrame`. QUIC gives each stream its own flow control, so the control stream keeps moving while the state streams.

**Simulator.** `turnnet-sim` models a stream as a separate channel with its own latency, bandwidth, loss of the stream, and delay, so every rule above is tested at 2, 4 and 8 peers over seeds before any Iroh code uses it.

---

## 7. Test plan

Every milestone: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo test --workspace --features turnnet-core/unredacted-debug`, the Phase 1 soak (TEST-007), and the Docker scenarios that exist by then (P-6). Failure paths are tested, not only the happy path.

| Layer | What | Counts |
|---|---|---|
| Simulator | P-3 route changes, P-4 state streams (order hold, heartbeat liveness, timeout, missing/duplicate/oversized/mismatched transfer, stream loss), with the Phase 1 faults and the invariant checker | 2, 4, 8 (all 2–8 where cheap), several seeds |
| In-process Iroh (`cargo test`) | several runtimes on 127.0.0.1: create/join by invite, actions, mesh, host death (drop a runtime), restore with a new `EndpointId`, wrong ALPN rejected, garbage and oversized frames, dial to a dead address, bounded queues, 1 MiB and 16 MiB states | 2, 4, 8 |
| Docker (`docker/*.sh`) | one process per container: join and play; netem latency and loss; partition and heal; kill the host → migration; kill and restart from the blob → reconnect; large state under a bandwidth limit; `--internal` network (no Internet); mDNS discovery (M14+) | 2, 4, 8 |

Not tested in Phases 2–3: phones, real Wi-Fi routers, multicast-blocking routers, Android/iOS lifecycle, battery and resource use at 8 peers on devices.

---

## 8. Milestones

| M | Content | Exit check |
|---|---|---|
| M9 ✅ | Workspace: `rust-version` 1.91, `iroh` 1.7 pinned, `turnnet-iroh` crate, endpoint with ALPN `turnnet/2` and relay disabled, `IrohAddress` codec (P-2) with golden vectors, `protocol.md` updated | endpoint starts with no Internet; wrong ALPN refused; route codec round-trip and rejects malformed input |
| M10 ✅ | Connection manager, control stream, driver loop, `SessionHandle` (P-1); `turnnet-peer` and the first Docker scenario (P-6) | in-process create/join-by-invite/actions/leave at every count 2–8; failure paths of §7; Docker join-and-play at 2, 4, 8 |
| M11 ✅ | Full mesh over Iroh, route book, `LocalRouteChanged` (P-3), host death and reconnect over Iroh | sim tests for P-3; in-process and Docker host kill → migration, kill + restart → reconnect, partition + heal, at 2, 4, 8 |
| M12 ✅ | State transfer streams (P-4): core and sim first, then Iroh streams | sim suite of §6 at 2, 4, 8 over seeds; in-process 1 MiB and 16 MiB; Docker large state under a bandwidth limit with no false host suspicion |
| M13 ✅ | Diagnostics and path events (step 22): path type, connection-loss reasons, redaction; Phase 2 docs sync and "as built" | diagnostics tests incl. redaction; full Docker suite; **Phase 2 done** |
| M14 ✅ | mDNS address lookup (P-5), session probe over Iroh, `discover()`/`join_discovered()` | Docker discovery and join at 2, 4, 8; two hosts on one LAN both found; non-TurnNet endpoints ignored; probe timeouts reported as LAN diagnostics (LAN-005) |
| M15 ✅ | Offline LAN acceptance (steps 25–26): `--internal` network, relay disabled, discovery + play + migration + reconnect; Docker fault soak; docs sync and "as built" | Spec §65 "Local LAN" items that do not need phones; **Phase 3 done**; then write the Android plan |

Work on one branch per milestone; commit only when asked (CLAUDE.md §5).

### M9 as built: deviations from this plan

Built on branch `m9-iroh-endpoint` (2026-12-20).

- **What exists:** `turnnet-iroh` with `TurnNetRuntime::start`, `local_route`, `endpoint_id`, `bound_sockets`, `shutdown`, and crate-internal `dial` / `next_incoming` for the M10 driver. `IrohRoute` encodes and checks `IrohAddress` routes (P-2). `protocol.md` §5 documents the ALPN, the route encoding with golden vectors, and the QUIC close codes. Workspace `rust-version` is 1.91; `Cargo.lock` pins `iroh` 1.7.0.
- **Iroh setup:** the endpoint uses Iroh's `Minimal` preset (crypto provider only), with relays disabled and address lookup cleared, so nothing in it can reach the Internet.
- **Added, not in the plan (derived, D-9):** a 5 s dial timeout (`DIAL_TIMEOUT`). Without it, dialing a device that has gone away waits for the 30 s QUIC idle timeout. The core already retries dials (REC-009).
- **Added, not in the plan (derived, D-10):** accepted connections wait in a queue of 16 for the session driver. When it is full, a new connection is closed with code 1 (refused) instead of piling up.
- **Route rules decided while building (derived, D-11):** routes drop addresses another device cannot dial as is: unspecified, multicast, broadcast, port 0, and IPv6 link-local (it needs a scope id). IPv4-mapped IPv6 is written as IPv4. The receiver rejects routes that are not canonical, so one route is always one byte string.
- **Offline check:** `iroh/offline-test.sh` runs the crate's tests in a network namespace with only loopback (no Wi-Fi, no Internet, no DNS; `unshare -rn`, no root). All pass there.
- **Checks run (2026-12-20):** `cargo fmt --check`, clippy with `-D warnings`, `cargo test --workspace` (247 passed) and with `unredacted-debug` (246; one redaction test is compiled out), the Phase 1 release soak (`--ignored`, 4 sweeps, all passed) and `iroh/offline-test.sh` (22 passed). Raising `rust-version` to 1.91 turned on one new clippy lint in `sim/tests/chaos.rs` (`is_multiple_of`); fixed, no behaviour change.
- **Not done in M9, as planned:** no session runs over Iroh yet, and Docker is not used yet (no TurnNet peer binary until M10). The runtime API methods for sessions (`create_session` and so on) come in M10.

---

## 9. Risks

- **mDNS in Docker.** Docker bridge networks normally pass multicast between containers, but this is checked first in M14; the fallback is a macvlan network in the harness. mDNS on loopback is not reliable, so discovery is tested only in Docker. *(M14: the bridge passes multicast; no macvlan needed. An `--internal` network needs a multicast route, see "M14 as built".)*
- **Iroh 1.x API drift.** 1.7 differs from the 1.1 references in Spec §70; the spec's concepts (Endpoint, EndpointAddr, ALPN, relay mode, address lookup) are still there. M9 updates the references.
- **Real sockets in `cargo test`.** In-process Iroh tests use loopback and random ports; they are kept short and seeded so failures can be rerun. Timing-sensitive checks belong in the simulator, not here.
- **Held frames during a state transfer** (P-4) delay actions behind a large state. Intended: order matters more than speed for turn-based games.
- **Docker is not a phone.** It proves multi-process behaviour, faults and no-Internet operation, not Wi-Fi radios, multicast-blocking routers or Android background limits. Those are the Android plan's device tests (TEST-011).

### M10 as built: deviations from this plan

Built on branch `m10-driver` (2026-12-20).

- **What exists:** the session driver (`iroh/src/driver.rs`): one task per session runs `SessionCore`, its timers, the game adapter and every link, in order. Links (`iroh/src/conn.rs`) are one QUIC connection with one control stream each, a reader task and a writer task with a bounded queue. `TurnNetRuntime` gained `create_session`, `join_invite`, `idle_session` and `restore`. `SessionHandle` (`iroh/src/handle.rs`) gives commands, events, diagnostics and a snapshot. The test peer `turnnet-peer` (crate `peer/`) and `docker/play.sh` run the first multi-process scenario. `protocol.md` §5.3–5.4 documents the close codes and the control stream.
- **API shape, differs from the P-1 sketch (smaller, same meaning):**
  - `command()` is a plain call, not `async`: commands go on an unbounded queue and their results arrive as events.
  - Events come from `next_event().await` / `try_next_event()`, not a `Stream`, so no `futures` dependency is needed.
  - `info()`, `peers()` and `state()` read a `Snapshot` the driver publishes after every step; it also holds the head state. `export_recovery_blob()` is `async`, because the blob is made on the driver's task.
  - Added: `idle_session` (join or discover later), `wait_for`, `snapshot()`, `abort()` (stop like a process death), `stopped()`, and a separate diagnostics queue (`RuntimeDiagnostic`: the core's diagnostics plus dial failures and queue overflows).
  - Dropping a `SessionHandle` stops the session like a process death; `Command::Leave` is the clean way out.
- **Guarantee added (derived, D-12):** the snapshot is updated before the step's events are handed out, so an app that reads an event finds it in the snapshot already. Found by the Docker peer: without it, the host read the old counter right after its own move committed and moved twice, which the core then refused as stale. A test covers it (`the_snapshot_already_shows_what_an_event_reports`).
- **Fix found by the multi-process test (D-13):** a session that ends now reports "stopped" only after its last frames (such as `SESSION_END`) are flushed, at most 2 s per link. Before, an app that shut its runtime down right after the end cut the goodbye off, and a member waited for a host that had gone.
- **Timeouts (derived, D-14):** an accepted connection must open its control stream within 10 s or is closed (code 1); a graceful close waits up to 2 s for the peer's acknowledgement.
- **Outbound limit (D-8 as built):** at least 4 MiB per link, and at least two maximum frames, so a 16 MiB state still fits until M12 moves big states to their own streams. It is a method on `RuntimeConfig`, not a setting.
- **Randomness:** sessions use the operating system's random source (`rand_core` `OsRng`, a feature of an existing dependency) for ids, reconnect secrets and invite capabilities.
- **Docker image:** the TurnNet peer image is Ubuntu 24.04, not Alpine, so the binary built on the dev machine runs unchanged (same glibc). The Alpine image stays for the smoke test. `TN_INTERNAL=1` puts the test network on `--internal`, with no Internet route.
- **Moved earlier than planned:** the Docker scenario already runs every count with `netem delay 40ms loss 2%` (planned with the fault scenarios of M11), and it runs on a network with no Internet route.
- **Checks run (2026-12-20):** `cargo fmt --check`, clippy with `-D warnings`, `cargo test --workspace` (268 passed) and with `unredacted-debug` (267), the Phase 1 release soak (4 sweeps), `iroh/offline-test.sh` (all 43 `turnnet-iroh` tests with no network), the crate's tests five times in a row (no flakes), and `docker/play.sh` at 2, 4 and 8 peers, clean and with delay and loss, plus its negative control. `iroh/offline-test.sh` now runs the session tests too, not only the unit tests.
- **Not done in M10, as planned:** host death and migration over Iroh, restart from the blob, partitions and route changes (M11); state streams (M12); path diagnostics (M13); discovery (M14). `Output::Advertise` and `Output::Discover` are ignored until M14.

### M11 as built: deviations from this plan

Built on branch `m11-mesh-reconnect` (2026-12-20).

- **What exists:**
  - Core input `Input::LocalRouteChanged` (P-3), with `Diagnostic::LocalRouteChanged` and a `known_route` query.
  - The driver watches the endpoint's own addresses and sends that input when they change.
  - The simulator can move a node to a new address (`change_route`); a dial reaches a node only at its current address.
  - In-process tests of host death, migration and restart from the blob (`iroh/tests/faults.rs`).
  - `docker/faults.sh` with five fault scenarios and a negative control.
  - `turnnet-peer` gained `restore`, `--blob`, `--remove-after`, `--move-delay` and `TN_PEER_DEBUG=1`.
- **Route rules found by the simulator (REC-012, accepted by the owner 2026-12-20).** The plain P-3 design (send `PEER_ROUTE_UPDATE` to linked members) lost the move in three cases, each turned into a test:
  - The address changed while links were down. The host learned the new route from the reconnect, but only passed routes on when the transport identity changed. Fix: the host rebinds when the address differs too.
  - The update was lost on a link that broke with the move. A member that is the newer of the pair kept dialing the old address and never got through. Fix: after its own move, a device dials every member it is not linked to, whatever the join order, until a new link to each is up, and resends its update once on that new link.
  - A device restored from its blob counted its own generation from 0, so others would ignore its next move as older than the host's rebind. Fix: it counts up from the generation its host assigned.
- **Known limit (outside the transport contract).** If a frame is dropped inside a link that stays up, a member linked to the mover the whole time can keep its old route. It needs none while linked, and QUIC never drops frames inside a live connection. The soak checks that only the safe property holds under such loss: right route or still linked, and never a higher generation than the mover's own.
- **Behaviour seen in Docker (no change needed, recorded):**
  - A network cut by blackhole routes leaves the QUIC connection open until its 30 s idle timeout. During a cut, a member shows as `Degraded`, not `Unreachable`, and after the heal the same connection carries on.
  - A host that was cut off alone kept hosting, as C-7 allows. Its one move that nobody else held was dropped when it returned (HM-012, `OrphanTailDiscarded`).
  - With an aggressive app removal policy (5 s), each side of a split removes the other and both finish alone, with different heads. TurnNet allows that, since removal is an app decision (REL-005). The negative control shows the agreement check catches it.
- **Test peer behaviour, app-side and not TurnNet:**
  - A move refused as `StaleContext`, `NotAuthority` or `SessionPaused` is tried again on the player's next turn.
  - The current host removes a member that is not `Connected` for `--remove-after` seconds.
  - A 300 ms thinking time per move makes a game last long enough for a fault to land mid-game. Without it, the game was over before the fault.
- **Checks run (2026-12-20):** `cargo fmt --check`, clippy with `-D warnings`, `cargo test --workspace` (285 passed) and with `unredacted-debug` (284), the release soak (5 sweeps, now with 600 route-change runs), `iroh/offline-test.sh` (52 tests, no network), the in-process fault tests five times in a row, `docker/faults.sh` (all 5 scenarios at 2, 4 and 8 peers, plus its negative control, twice: before and after the removal-policy change) and `docker/play.sh` at 2, 4 and 8.
- **Not done in M11, as planned:** state streams (M12), path diagnostics (M13), discovery (M14). In-process tests cannot partition loopback or change its address; those run only in Docker.

### M12 as built: deviations from this plan

Built on branch `m12-state-streams` (2026-12-20).

- **What exists:**
  - Core: `Output::SendStream`, `Input::StreamFrame`, `TransferId`, `SessionConfig::state_transfer_timeout_ms` (30 s) and `Diagnostic::TransferFailed`, in `core/src/session/transfer.rs`. The wire rules are in `protocol.md` §5.5.
  - Simulator: state streams as a separate channel with `StreamFaults` (extra delay, bandwidth, lost streams, streams ahead of their BEGIN), and the `Rules::PaddedCounter(bytes)` fixture.
  - Iroh: each large state goes on its own unidirectional QUIC stream, read with a size cap.
  - `turnnet-peer --pad BYTES`, and the `big` scenario in `docker/faults.sh`.
- **Design refined while building (all inside P-4, no further wire change):**
  - A `BEGIN` that arrives while another transfer is still in progress waits in line with the other held messages. The plan's "one open transfer per link" would have dropped the link when two large commits were in flight at once, and the simulator found exactly that.
  - Streams can overtake their `BEGIN` (QUIC streams are not ordered with each other), so up to 4 early stream frames per link wait for their `BEGIN`. The plan said one.
  - A `BEGIN` before the `HELLO` exchange is refused like any other message, so an unauthenticated peer cannot make a link hold messages.
  - A held heartbeat from the host also cancels a pending suspicion, not only marking it alive.
  - The simulator's delivery recorder, used by the hidden-state boundary checks, now decodes frames up to the 16 MiB hard cap. Before, it would have silently skipped any state above 1 MiB.
- **Measured (the question from the plan's §6):** with 1 MiB states and every Docker peer limited to 20 Mbit/s, and with 16 MiB states at 50 Mbit/s with 2 peers, nobody suspected the host and all peers finished on the same head. In the simulator, a state stream delayed 10 s (past the election timeout) caused no suspicion and no new term.
- **Checks run (2026-12-20):** `cargo fmt --check`, clippy with `-D warnings`, `cargo test --workspace` (300 passed) and with `unredacted-debug` (299), the release soak (6 sweeps, now with 600 state-stream runs), `iroh/offline-test.sh` (57 tests, no network), the in-process stream tests three times in a row, `docker/play.sh` and all six `docker/faults.sh` scenarios at 2, 4 and 8 peers with both negative controls (35 checks). Covered by tests:
  - Simulator: 9 tests at 2, 4 and 8 players over seeds (large states on streams, small states inline, slow streams, streams ahead of their BEGIN, lost streams timing out and recovering, 16 MiB, broken transfers, transfers that never finish, BEGIN before HELLO), plus a 600-run soak.
  - In-process over Iroh: 1 MiB states at 2, 4 and 8 players with a late joiner, a 16 MiB state, and an oversized stream closing the link.
  - Docker: `big` at 2, 4 and 8.
- **Not done in M12, as planned:** path diagnostics (M13), discovery (M14).

### M13 as built: deviations from this plan

Built on branch `m13-diagnostics` (2026-12-20).

- **Runtime diagnostics, by layer (Spec §53.1):**
  - `RuntimeDiagnostic::DialFailed { purpose, error }`. `DialError` is now a plain enum that says which layer failed: `Route`, `SelfDial`, `NoAddress`, `TimedOut`, `Refused { code }`, `Handshake`, `EndpointClosed`, `WrongAlpn` or `Transport`. It replaces the M9–M12 text error, which carried Iroh's own error text, and that can contain ids or addresses.
  - `LinkLost { link, peer, cause }`, with `LinkLoss` = `ClosedByPeer { code }` (the TurnNet close codes of protocol.md §5.3), `StreamFinished`, `TimedOut`, `Reset`, `LocallyClosed` or `Transport`.
  - `PathChanged { peer_id, from, to }`, and `LinkOverflow` as before.
- **Path state (Spec §45.1):** `Snapshot::paths` lists each linked member with `PathKind` (`LocalDirect`, `Relayed`, `NoPath`) and the round-trip time of the selected path, in roster order. A path change is a diagnostic only, never a session change (IROH-009). In Local LAN every path is `LocalDirect`; `Relayed` appears from Phase 4.
- **Links the core closes are not reported as lost.** A member that leaves cleanly, or a link the core drops on purpose, produces no `LinkLost`. Only links that went down from the other side or the network are reported. Found by a test that expected one for a clean leave.
- **Redaction fixes found while building (core `Debug`, default build):**
  - `StateRepresentation` printed the raw public state, private state and recovery material. It now prints their lengths.
  - `RouteDescriptor` printed full IP addresses and `TransportIdentity` the full Iroh id. Now: address length only, and a short id prefix. Routes appear in invites, advertisements and events.
  - All of them print in full with `unredacted-debug`, as ids already did.
- **Tests:**
  - Core: redaction of routes, short and empty identities, and state.
  - In-process (`iroh/tests/diagnostics.rs`):
    - paths at 2, 4 and 8 players;
    - a dead member reported as lost with close code 5;
    - a clean leave reporting nothing;
    - a runtime with no session refusing with code 1;
    - a dial to a gone device timing out, with its purpose;
    - a whole session's events, diagnostics and snapshots containing no Iroh id, no IP address, no invite capability and no recovery-blob bytes.
  - The wrong-identity dial now reports `Handshake`.
- **Docs sync for Phase 2:** the Game Integration Guide has a new §5.7 (running a game over `turnnet-iroh`) and new status and §14 text. Also updated: Session API (inputs, outputs, diagnostics, redaction), protocol.md §5, the Spec and AI Context Phase 2 notes, and the README.
- **Not done, as planned:** discovery and LAN-isolation diagnostics (M14). Path diagnostics are not checked in Docker: the paths there are direct LAN paths too, and the in-process tests cover them.

### Phase 2 summary

Phase 2 (Spec §64 steps 16–22) is complete: M9 endpoint, M10 driver, M11 mesh and reconnect, M12 state streams, M13 diagnostics.

**Not tested in Phase 2:**
- phones and real Wi-Fi routers;
- Internet and relays;
- discovery without an invite;
- Android and iOS lifecycle;
- resource use at 8 peers on devices.

### M14 as built: deviations from this plan

Built on branch `m14-discovery` (2026-12-20). The owner's answers M14-A to M14-D are in §2 and Decisions §30 (LAN-007, API-002, LAN-008, DEP-M14).

- **What exists:**
  - `iroh/src/discovery.rs`:
    - Hosts publish on mDNS under the service `turnnet-v2` while the core says `Advertise(Some)`, and stop on `None`, at the session end or when the process stops.
    - The record follows the host's address changes.
    - Clients scan the same service and turn each record into `EndpointFound`, with the usual route rules (D-11). An expired record becomes `EndpointLost`.
    - Known endpoints are reported again every 3 s, and at most 32 are followed.
  - The driver executes `Output::Advertise` and `Output::Discover`.
  - Two new runtime diagnostics: `MdnsUnavailable { advertising }` and `LanIsolationSuspected { endpoints_seen, probes_timed_out }`.
  - `protocol.md` §5.6 documents what is published and how probes work.
  - `turnnet-peer` gained the roles `discover`, `scan` and `decoy`, and the flags `--app`, `--name` and `--pick`.
  - New Docker suite: `docker/discover.sh`.
- **Core change (derived, D-15):** at most one probe per endpoint (same transport identity) at a time; repeated `EndpointFound` reports are ignored while one is in flight. Without it, every mDNS refresh opened another QUIC connection. No wire change. The simulator's negative control fails without it.
- **No new runtime methods** (API-002): discovery uses `idle_session()` plus the existing commands, so `discover()` and `join_discovered()` from the P-1 sketch do not exist.
- **Loopback is never published (derived, D-16).** The real mDNS publisher leaves out loopback addresses and publishes nothing if only loopback is left. Otherwise every in-process test that hosts a session (bound to 127.0.0.1) would announce itself on the developer's real network, with addresses useless to anyone else.
- **What counts as LAN isolation (derived, D-17):** only probe dials that time out with no answer at all, while endpoints are seen, for 10 s. A refusal, a failed handshake or a link that comes up shows that packets get through. Nothing seen at all (an empty LAN, or mDNS blocked) is not reported as isolation, since it cannot be told apart from an empty network.
- **Found in Docker: mDNS needs a route for multicast.** On an `--internal` network, a container has no default route, so the kernel cannot join 224.0.0.251 and nothing is found, with no error. The harness now adds `224.0.0.0/4 dev eth0` on internal networks (`tn_mroute`), which stands in for the gateway a real Wi-Fi router hands out. **Known limit:** a device on a network with no default route and no multicast route finds nothing and gets no diagnostic. On phones on Wi-Fi this should not happen; it is checked on devices in the Android plan.
- **Dependencies:** `iroh-mdns-address-lookup` 0.6.1 and `futures-core` 0.3, as approved. The mDNS crate brings in 10 crates new to `Cargo.lock`: `swarm-discovery`, `hickory-proto` (DNS packets), `acto`, `parking_lot`, `parking_lot_core`, `lock_api`, `scopeguard`, `smol_str`, `critical-section` and `redox_syscall`. `turnnet-peer` (test only) also uses `iroh` and the mDNS crate directly, for its decoy.
- **Tests:**
  - Simulator (`sim/tests/discovery.rs`):
    - one probe per endpoint at a time;
    - a refresh shows a changed player count (2, 4, 8);
    - 2, 4 and 8 hosts on one network all found, with the app filter;
    - a lost probe or advertisement recovered by the next refresh (2, 4, 8);
    - after host migration a late joiner finds and joins the new host (3, 4, 8: migration needs two survivors, HM-011);
    - an ended session reported lost (2, 4, 8).
  - Unit (`iroh/src/discovery/tests.rs`, no network): canonical routes, self and mismatched records, undialable addresses, the 32-endpoint cap, the refresh, when isolation is and is not suspected, and publishing for as long as advertising lasts.
  - In-process over real QUIC, with an in-memory mDNS:
    - discover, join and play at 2, 4 and 8;
    - two hosts plus a third of another app, with the filter;
    - endpoints that are not TurnNet hosts (other ALPN, an idle runtime, a client, a record lying about its id) are ignored;
    - probes that never get an answer give `LanIsolationSuspected`;
    - blocked mDNS finds nothing and reports no isolation;
    - the record follows the session end and the host migration (3, 4, 8).
  - Docker (`docker/discover.sh`, real mDNS): `join` at 2, 4 and 8 (clean and with netem), `two`, `decoys` at 2, 4 and 6, `migrate` at 4 and 8 containers, `isolation`, and the negative `control`.
- **Checks run (2026-12-20):**
  - `cargo fmt --check` and clippy with `-D warnings`;
  - `cargo test --workspace` (328 passed) and with `unredacted-debug` (325; redaction tests are compiled out);
  - the release soak (6 sweeps);
  - `iroh/offline-test.sh` (77 tests, no network);
  - the `turnnet-iroh` tests three times in a row;
  - one Docker run of `docker/play.sh`, all of `docker/faults.sh` (with the new multicast route in the harness) and all of `docker/discover.sh`, back to back: 89 checks, all passed, none failed. Each discovery scenario had also passed on its own before that.
- **Not tested:** real Wi-Fi routers and access points that isolate clients (imitated by dropping one UDP port), IPv6-only networks, phones. `MdnsUnavailable` is covered only by code review: no test machine refused the mDNS socket.
- **Not done in M14, as planned:** the offline LAN acceptance run and the fault soak (M15).

### M15 as built: deviations from this plan

Built on branch `m15-lan-acceptance` (2026-12-21). M15 adds tests and the harness they need, one core fix the soak found (HM-019, below), and, after two owner decisions on what the soak showed, the resume blob (LAN-009, RES-001, below). No wire change. The only API additions are `export_resume_blob` (core and runtime handle) and `ResumedGame`.

- **What exists:**
  - `docker/offline.sh`, the offline Local LAN acceptance (Spec §64 steps 25–26). The LAN has a gateway with no uplink, like a Wi-Fi router with its Internet unplugged. Relays are disabled, as in every Local LAN runtime, and DNS points off the LAN. Scenarios:
    - `control`: a negative control showing that off-LAN traffic is counted for the right sender, so the check can fail.
    - `accept` at 2–8 players: one session, no invites. Joiners find the host by mDNS. A member is killed and restored from its blob. The host is killed for good, a survivor takes over and removes it, and a fresh device finds the new host by mDNS and joins. At 2 players the host is restored from its blob instead, since one survivor cannot elect (HM-011).
    - `soak`: seeded random rounds. Each round picks 2–8 players, a join method (mDNS or invite) and up to three faults: delay and loss, a member cut off, the host cut off below or past the election timeout, a member restored from its blob, an address change, or the host killed for good.
  - Every scenario requires that all peers end with the same head, that every path was direct (none relayed), and that **no peer sent a single packet off the LAN**.
  - Harness additions in `docker/lib.sh`: `tn_gateway_up` / `tn_gw_route` / `tn_offlan` (a gateway that forwards nothing and counts off-LAN packets per sender with `tc` ingress filters) and `tn_no_dns`.
  - `turnnet-peer` prints `PATHS direct_max=<n> relayed=<k>` at the end.
  - Simulator: `SimWorld::kill_silently(node)`, a process death that the other ends only notice through their own liveness checks, as with a QUIC connection to a killed process. `sim/tests/restore_catchup.rs`: a member restored from its blob while it cannot reach the host, for 0–16 s (below and past the 8 s election timeout), with a normal or a silent death, at 3–8 players. It must catch up and move, with no host change and no conflict. The sweep (1 440 cases) is `--ignored`.
- **Derived (D-18): off-LAN traffic is counted at a gateway, not in the kernel.** The kernel's `OutNoRoutes` counter cannot be used: Iroh's netwatch does a UDP `connect()` to 10.254.254.254 at start to learn its source address. That is a route lookup that sends nothing, but it counts. The gateway counts only packets that are actually sent.
- **Harness fixes found by the soak (test-side, not TurnNet):**
  - The gateway also treats the second test network (`10.232.0.0/24`) as part of the LAN. A peer can dial another peer's new address there before its own second interface is up, and that one packet reached the gateway (seed 1005).
  - The soak's address change now works like `faults.sh move`. Every peer first gains an address on the second network and announces it, and only then does the mover leave the first one. The first version moved the peer before anyone knew its new address (seeds 1010 and 1011). That is the case where every device's address changes at once, which TurnNet cannot recover from (below).
  - No fault is injected after the host has ended the game: a device restored into an ended session finds nobody and ends `NoSurvivors`, which is right but tests nothing (seed 1023). The address change checks again just before the mover leaves, because its preparation can outlast the game (seed 2041: the mover left as the game ended, missed `End`, and ended `NoSurvivors` with the same final head as everyone).
  - `TN_LOG_DIR` keeps every peer's full log of a failed soak round.
- **Found and fixed in the core: a stale election fenced a healthy session (HM-019, accepted by the owner on 2026-12-21).** Soak seed 2018, 6 players. The host was cut off for 8 s, exactly the election timeout. The first candidate proposed term 2 on commit 14 and got one acknowledgement. Then the host came back and kept committing, and the candidate adopted commits 15 to 28. Its election was never called off, because a heartbeat only cancels one with no proposal or acknowledgement yet. At the round deadline the candidate activated term 2 on the stale commit-14 base, and the whole session fenced (`DivergentBranches`). The fix:
  - A device that adopts new commits from the host it suspects calls the election off at any stage short of activation.
  - As a backstop, a candidate never activates below its own head.

  `sim/tests/stale_election.rs` scripts it at 4–8 players over 4 seeds. It fails without the fix (fenced, or a needless host change with only the backstop) and passes with it. A second test covers a host that returns and commits nothing new: the candidate may then activate, and the old host follows with no fence. The restored peer 5 in that round reached nobody only because every other peer had fenced, and the test peer exits on a conflict.
- **Found: every device changing address at once is not recovered.** If all devices get new addresses at the same moment (for example a router restart that hands out new leases), nobody can reach anybody: dials use only the routes the core holds (LAN-008), and every one of them is stale. Every member ends with `NoSurvivors`; the host stays up, reports `PeerReconnectGraceExpired` once for each member and keeps the state. A member's saved recovery blob does not help, because it holds the same dead routes. One device moving at a time works (REC-012, `faults.sh move`, the soak). **Owner decision (2026-12-21, LAN-009):** this is a closed or dropped game. TurnNet does not try to recover it, so members do not publish on mDNS and LAN-008 stays. Tested in `sim/tests/everyone_moves.rs` at 2–8 players over 4 seeds each: every member ends `NoSurvivors`, the host keeps its state and every seat and reports each member once, nothing fences and no host changes; a restore from the blob ends again. Continuing the game in a new session, acknowledged by hand, was asked for at the same time (RES-001); the owner chose "host resume, no wire change", built below.
- **Built after an owner decision: resuming a dropped game (RES-001, 2026-12-21).** The owner chose host resume with no wire change. The host's app calls `export_resume_blob()` (core and runtime handle), ends the old session, decodes the blob with `ResumedGame::decode` and hosts a new session from `create_options`. Players join the new session by hand, which is the manual acknowledgement. The blob is a local-only protobuf (`ResumeBlobV1`), never sent; no message, API call or hash on the wire changed. Seat matching and moving seat data to the new peer ids stay in the game. Tested:
  - `sim/tests/resume.rs`, 2–8 players, 4 seeds each: a game dropped by every address changing at once is resumed with the same state, every old seat listed in join order, and play goes on; the first moves after resuming run under 10% loss and 10% duplication and each commits once (2, 4, 8); hidden cards: the blob holds every hand, the new host keeps them, and no joiner receives an old hand (2, 4, 8); a host elected after the first host died can resume (3, 4, 8); refusals: members, idle devices and ended sessions export nothing, and a malformed blob, another version, another policy, a changed state, a bad hash, bad player counts, a bad profile, no seats, a host with no seat, oversized metadata, a duplicate seat and seats out of order are each refused;
  - `iroh/tests/session.rs` `resume_2`, `resume_4`, `resume_8`: over real Iroh, the host resumes on the same runtime and the players join the new session on theirs and play on;
  - a core unit test that `ResumedGame`'s debug output hides the state unless `unredacted-debug` is on.

  Not tested: the game-side seat matching (no reference game does it yet), and resuming on phones.
- **Seen once, not reproduced: a stalled game (soak seed 1006, first run).** Three players. The host was cut off for 6 s, then a member had loss for 5 s, then that member was killed and restored from its blob. The restored member (peer 3) reconnected, but the game stopped until the 400 s timeout. The last line of peer 2 was its move at counter 31. After that, either that move was never committed, or peer 3, whose turn came next, never saw the commit. That run had no debug logs, so they cannot tell which. It did not happen again in:
  - a rerun of the same seed;
  - 80 cycles of the same fault sequence (`runs/stress.sh`, kill and restore every few seconds, debug logs on);
  - 108 later soak rounds (seeds 1000–1023 and 2000–2047 on the build before HM-019, seeds 3000–3035 after it), with debug logs on;
  - the simulator test above.

  What the logs that exist show: the host never removed anyone, so it kept seeing both members as connected for minutes. The host printed peer 3's new route after the restore, and peer 2 never did, although the host passes route updates on to the other members. That fits peer 2 no longer receiving what the host sent on their link while its own heartbeats still reached the host. That would be in `turnnet-iroh` or below it rather than in the core, but code review found no path that blocks one direction of a link. HM-019 is not known to cover it: no commits flowed once the game stopped. **Open.** The soak keeps debug logs (`TN_PEER_DEBUG=1 TN_LOG_DIR=...`) so the next occurrence can be traced.
- **Checks run (2026-12-21), on the final code:**
  - `cargo fmt --check` and clippy with `-D warnings`;
  - `cargo test --workspace` (332 passed) and with `unredacted-debug` (329; redaction tests are compiled out);
  - the release soak (all 6 `--ignored` sweeps, including the new `restore_catchup` sweep of 1 440 cases);
  - `iroh/offline-test.sh` (77 tests, no network);
  - Docker, back to back on one build:
    - seeds 1006, 2018 and 2041 again;
    - a 36-round soak from seed 3000: 2–8 players, 20 mDNS and 19 invite joins over the 39 rounds, with 24 loss faults, 19 member cuts, 18 host cut-offs (9 below and 9 at or past the election timeout), 16 restores from a blob, 15 address changes and 4 host kills;
    - `offline.sh control accept` at 2–8 (61 checks);
    - `docker/play.sh` (16 checks), `docker/faults.sh` (19) and `docker/discover.sh` (54).

    All passed, none failed.
  - Before HM-019, the soak from seed 1000 (24 rounds) and from seed 2000 (48 rounds) also passed, except seed 1023 and seed 2041 (harness, fixed above) and seed 2018 (HM-019).
- **Not tested:** phones; real Wi-Fi routers and client isolation by a real access point; IPv6 (the containers have none); off-LAN traffic from a peer that moved to the second test network (it has no gateway, so such packets fail to send and are not counted).

### Phase 3 summary

Phase 3 (Spec §64 steps 23–26) is complete: M14 discovery, M15 offline LAN acceptance. Against Spec §65 "Local LAN", tested on the Linux dev machine, in one process and in Docker:

| §65 item | Status |
|---|---|
| Iroh QUIC works with outside Internet disconnected | ✅ gateway with no uplink, nothing sent off the LAN; `iroh/offline-test.sh` in a namespace with only loopback |
| relay is disabled | ✅ every path direct, none relayed |
| mDNS finds endpoints / session probe finds host | ✅ M14, and every `accept` join |
| Android/iOS can host/join | ❌ not yet: the Android plan (Phase 5, ROAD-001) |
| host migration / reconnect works without Internet | ✅ `accept` and the soak |

**Not tested in Phase 3:** phones, real Wi-Fi routers and client-isolating access points, IPv6-only networks, Android/iOS lifecycle, resource use at 8 peers on devices. **Open:** the one unreproduced stall above.

**Next (amended 2026-12-21, ROAD-004):** Phase 4, Internet, before Android; see `Phase4_Implementation_Plan.md`. Before the first release that mixes builds, ask about the wire and hash freeze (§2, "Still open").
