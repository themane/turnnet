---
document: turnnet_v2_phase1_implementation_plan
version: 1.0
status: approved
date: 2026-10-02
working_name: TurnNet
derived_from:
  - Turn_Based_Multiplayer_Harness_V2_Decisions.md
  - Turn_Based_Multiplayer_Harness_V2_Implementation_Spec.md
  - Turn_Based_Multiplayer_Harness_V2_AI_Context.md
scope: phase_1_semantics_first
---

# TurnNet V2 - Phase 1 Implementation Plan

This is the final pre-implementation document for **Phase 1 ("semantics first")** of the TurnNet V2 spec (Implementation Spec §64, steps 1–15). It records the clarifications agreed before coding, the concrete Rust design, the wire and hash encodings, the algorithms, and the test plan.

Precedence: the V2 Decisions file > the V2 Implementation Spec > this plan. Where this plan resolves something the spec leaves open, the item is marked **[C-n]** (clarification) and is listed in §2.

---

## 1. Phase 1 scope

### In scope

1. Rust V2 identity types.
2. `commit_index` plus the BLAKE3 commit hash chain.
3. Separation of membership from connectivity.
4. V2 protobuf envelope and all message definitions.
5. A deterministic, sans-IO session state machine.
6. A simulated peer link, discovery, deterministic clock and RNG.
7. Create/join for 2–8 peers.
8. Action routing and `action_id` dedupe.
9. Full logical state commits and ACKs.
10. Committed membership and monotonic `join_order`.
11. The state visibility/recovery policy abstraction, with trusted full replication.
12. `host_capable` and `migration_eligible`.
13. Host suspicion, election and the migration barrier.
14. Split-brain conflict fencing.
15. Reconnect, route rebinding and the recovery blob.
16. The full core test suite (Spec §55, AI Context §31) at 2, 4 and 8 peers, run over many seeds.

### Out of scope (later phases; design hooks only)

- Iroh, the ALPN, QUIC streams, the route watcher, mDNS (Phases 2–3).
- Internet invite encoding of Iroh `EndpointAddr`, and relay config (Phase 4).
- C ABI, Kotlin/Swift, Nearby, Wi-Fi Aware (Phases 5–6).
- Dedicated state-transfer streams. In Phase 1, state travels inline in control frames. The `STATE_TRANSFER_BEGIN` header is defined in the proto but not used yet.

---

## 2. Agreed clarifications

| ID | Topic | Decision |
|---|---|---|
| C-1 | Phase scope | Phase 1 only (this document). |
| C-2 | Hash | **BLAKE3**, 32-byte digests, domain-separated with `derive_key` contexts (§6). |
| C-3 | Core model | **Sans-IO** deterministic state machine. Clock and RNG are injected. No async runtime in `turnnet-core`. |
| C-4 | Toolchain | The user installs Rust and `protoc`. The build uses `prost-build` with system `protoc`. No git repo or toolchain is set up by the agent. |
| C-5 | Late join | Admission is controlled by an app-owned `joinable` flag plus `roster_size < max_players`. The core has no lobby or "game started" phase. |
| C-6 | Grace expiry | When a member stays unreachable past `reconnect_grace_period`, the core emits `PeerReconnectGraceExpired`. The peer stays a member until the app calls `remove_peer` (a `MEMBER_REMOVE` commit). |
| C-7 | Solo survivor | If no other member is reachable for migration, the peer goes `INTERRUPTED` and keeps accepting reconnects. If nobody returns within `reconnect_grace_period`, it emits `SessionEnded(NoSurvivors)`. |
| C-8 | Stale action context | `StaleActionPolicy` is configurable. The default is `Reject`: a mismatched `expected_state_version` gets `ACTION_REJECT(STALE_CONTEXT)`. The alternative is `Advisory`. |
| C-9 | Layout | Cargo workspace in `turnnet/`. Specs live in `turnnet/docs/`. |
| C-10 | History retention | Every peer keeps **all `CommitMeta` for the session** plus the full state representation for the **head only**. |
| C-11 | Reconnect auth | **Replicated verifier.** The admitting host issues a random 256-bit reconnect secret. The committed roster stores `BLAKE3(secret)`, so any future host can verify it. The secret itself lives only in the peer's memory and recovery blob. |
| C-12 | Crate metadata | Edition 2024, `MIT OR Apache-2.0`. |
| C-13 | Orphan tail | **Unacked tail discard.** A returning former host may roll back commits that **it authored** and that **no other peer ACKed** to the new term's base, emitting a `DiagnosticEvent(OrphanTailDiscarded)`. Any commit that another peer ACKed or holds is never discarded; divergence there is fenced (HM-007/HM-008). |

Derived design choices (no question needed, listed so reviewers can see them):

| ID | Topic | Choice |
|---|---|---|
| C-14 | Action dedupe source | The committed `action_id` set is **derived from the retained commit chain** (each `GAME_ACTION` commit binds `committed_action_id`). This satisfies ACT-002/ACT-003 across migration with no separate replicated structure. |
| C-15 | Eligibility metadata | `CommitMeta` carries the full sorted `migration_eligible_peers` list (at most 8 × 16 bytes). `migration_eligibility_digest` is its hash. Every peer can make the same election decision (PRIV-006). |
| C-16 | Invites across migration | Join capabilities are **host-local** and are not replicated. After migration, invites from the previous host are invalid. LAN and discovered-session joins use `JoinPolicy::Open` or a fresh invite from the new host. |
| C-17 | Message dedupe | Each sender has a bounded LRU of recent `message_id`s (default 4096). This is safe because correctness-critical idempotency is enforced by `action_id`, `commit_index` and `commit_hash`. |
| C-18 | Non-host reconnect target | A non-host that receives `RECONNECT_HELLO` answers `RECONNECT_REJECT{NOT_AUTHORITY}` with the current host's `peer_id`, term and route. The reconnecting peer then dials the host. |
| C-19 | Envelope body | The protobuf `oneof body` replaces the conceptual `message_type` + `payload` pair. An unset or unknown `oneof` is treated as an unknown message type. |

**Doc sync (DOC-003):** these clarifications are recorded in V2 Decisions §24 (PROTO-007/008, ARCH-010, JOIN-001, REL-005, HM-011/012, ACT-005/006, STATE-009, PRIV-008, REC-006, INV-007). C-17 is recorded in §28 (PROTO-009, M8); C-18 is REC-010 (§27). C-1, C-4, C-9 and C-12 are project setup and stay here.

---

## 3. Repository layout

```text
turnnet/
  Cargo.toml                  # workspace; edition 2024; resolver 3
  LICENSE-MIT
  LICENSE-APACHE
  README.md
  docs/
    Turn_Based_Multiplayer_Harness_V2_*.md
    Phase1_Implementation_Plan.md
    protocol.md               # written during Phase 1 (wire + canonical encodings)
    state_commit_model.md
    host_migration.md
    recovery.md
  core/                       # crate: turnnet-core
    Cargo.toml
    build.rs                  # prost-build
    proto/turnnet/v2/turnnet.proto
    src/
      lib.rs
      ids/                    # SessionId, PeerId, ActionId, MessageId, Term, CommitIndex, ...
      hash/                   # BLAKE3 contexts + canonical encoders
      commit/                 # CommitMeta, CommitKind, CommitChain, reconcile()
      membership/             # Roster, PeerMembership, MemberStatus, JoinOrder alloc
      connectivity/           # PeerConnectivity, liveness tracking
      actions/                # pending actions (client), dedupe lookup, validation order
      state/                  # head state, StateRepresentation, ACK tracking
      visibility/             # StateReplicationPolicy trait + TrustedFullReplication
      game/                   # GameAdapter trait
      election/               # suspicion, candidate selection, migration barrier
      conflict/               # fencing + branch diagnostics
      recovery/               # RecoveryBlob encode/decode, restore
      routes/                 # RouteBook, PeerRouteBinding, RouteDescriptor
      invite/                 # TurnNetInvite (transport-neutral), JoinCapability store
      protocol/               # frame codec, envelope validation, prost types
      diagnostics/            # DiagnosticEvent, categories, redaction
      peer_link/              # PeerLink trait (transport contract for later runtimes)
      discovery/              # DiscoveryProvider trait, normalized events
      session/                # SessionCore: Input/Output/Command, state machine
      config/                 # ReliabilityPolicy, FramePolicy, StaleActionPolicy, JoinPolicy
    tests/                    # integration tests driving the simulator
  sim/                        # crate: turnnet-sim (dev/test only, publish = false)
    src/
      clock.rs                # virtual ms clock
      network.rs              # SimNetwork: links, faults, partitions, event queue
      discovery.rs            # SimDiscovery
      node.rs                 # SimNode = SessionCore + test GameAdapter + policy
      harness.rs              # Scenario builder, run_until, assertions
      fixtures/               # CounterGame, HiddenCardGame + PublicPrivatePolicy
```

`turnnet-sim` is a separate crate so the shipping core contains no simulation code. It depends on `turnnet-core` with no special feature flags.

### Dependencies (core)

| Crate | Purpose |
|---|---|
| `prost`, `bytes` | protobuf runtime |
| `prost-build` (build) | codegen; requires system `protoc` (C-4) |
| `blake3` | hashing |
| `rand_core` | `RngCore` trait for injected randomness |
| `thiserror` | error types |

`turnnet-sim` adds `rand_chacha` (seeded `ChaCha8Rng`). Dev-dependencies: `proptest` (codec/fuzz-style tests).

---

## 4. Core types

### 4.1 Identifiers (`ids/`)

```rust
pub struct SessionId([u8; 16]);      // random
pub struct PeerId([u8; 16]);         // random, chosen by joining client
pub struct ActionId([u8; 16]);       // random, stable across retries/migration
pub struct MessageId([u8; 16]);      // random per message
pub struct JoinOrder(u32);           // first host = 0
pub struct Term(u64);                // initial = 1
pub struct StateVersion(u64);        // initial = 0
pub struct MembershipEpoch(u64);     // initial = 1
pub struct CommitIndex(u64);         // initial commit = 1
pub struct Hash32([u8; 32]);
pub struct RouteGeneration(u64);
```

All of them are newtypes with no arithmetic beyond checked `next()`. `Debug`/`Display` output is redacted (first 4 hex chars) unless the `unredacted-debug` feature is on.

### 4.2 Commit metadata (`commit/`)

```rust
pub enum CommitKind { InitialState=1, GameAction=2, MemberJoin=3, MemberLeave=4,
                      MemberRemove=5, PolicyMetadataChange=6 }

pub struct CommitMeta {
    session_id, term, commit_index, previous_commit_hash: Hash32, // ZERO for index 1
    commit_kind, state_version, membership_epoch, host_peer_id,
    roster_hash, logical_state_hash, next_join_order: JoinOrder,
    migration_eligible_peers: Vec<PeerId>,      // sorted (C-15)
    migration_eligibility_digest: Hash32,
    policy_metadata_digest: Option<Hash32>,
    committed_action_id: Option<ActionId>,      // GameAction only
    affected_peer_id: Option<PeerId>,           // Member* only
    commit_hash: Hash32,
}

pub struct CommitChain {               // all metadata for the session (C-10)
    metas: Vec<CommitMeta>,            // metas[i].commit_index == i+1
    action_index: HashMap<ActionId, CommitIndex>,   // C-14
    acked_by_others: BitSet,           // host-authored commits ACKed by >=1 other peer (C-13)
}
```

The roster is carried in each membership commit's payload, and peers keep the current roster alongside the chain. `roster_hash` binds it.

### 4.3 Membership vs connectivity

```rust
pub struct PeerMembership {
    peer_id, join_order, status: MemberStatus /* Active | Left | Removed */,
    admission_commit_index, reconnect_verifier: Hash32 /* C-11 */,
    display_metadata: Bytes /* app-owned, bounded 256 B */,
}
pub enum PeerConnectivity { Connected, Degraded, Reconnecting, Interrupted, Unreachable }
```

`Roster` holds only `Active` members plus tombstones for departed ones, so `join_order` is never reused. Connectivity lives in `connectivity/` and never touches `membership_epoch`.

### 4.4 Game and policy traits

```rust
pub trait GameAdapter {
    fn validate_and_apply(&mut self, actor: PeerId, action: &[u8], state: &[u8])
        -> ActionOutcome;                     // Accepted{new_state, event} | Rejected{reason_code: u32}
    fn on_state_committed(&mut self, visible: &StateRepresentation, sv: StateVersion, ci: CommitIndex);
    fn on_session_event(&mut self, event: &SessionEvent);
}

pub trait StateReplicationPolicy {
    fn policy_id(&self) -> u32;
    fn build_public_state(&self, auth: &[u8], ctx: &CommitContext) -> Bytes;
    fn build_private_state_for(&self, peer: PeerId, auth: &[u8], ctx: &CommitContext) -> Option<Bytes>;
    fn build_recovery_material_for(&self, peer: PeerId, auth: &[u8], ctx: &CommitContext) -> Option<Bytes>;
    fn migration_capability_for(&self, peer: PeerId, ctx: &CommitContext) -> bool;
    fn reconstruct_authoritative_state(&self, rep: &StateRepresentation, ctx: &CommitContext)
        -> Result<Bytes, ReconstructError>;
}
```

The library ships `TrustedFullReplication`: public = full state, everyone is eligible, and reconstruct returns the public bytes. `turnnet-sim/fixtures` ships `PublicPrivatePolicy`, which uses hidden hands and grants recovery material to a configurable subset, to cover tests 28–30. AEAD-encrypted recovery is representable because `recovery` is opaque bytes, but Phase 1 does not implement it.

### 4.5 Sans-IO session core (`session/`)

```rust
pub struct SessionCore { /* all state; no I/O */ }

pub enum Input {
    LinkUp   { link: LinkId, observed_identity: TransportIdentity, inbound: bool },
    LinkDown { link: LinkId, reason: LinkDownReason },
    Frame    { link: LinkId, bytes: Bytes },
    Discovery(DiscoveryEvent),
    Lifecycle(LifecycleEvent),       // Foreground | Background | NetworkUnavailable ...
    Tick,                            // driver calls at/after next_deadline()
    Command(Command),
}

pub enum Command {
    StartDiscovery(DiscoveryFilter), StopDiscovery,
    JoinDiscovered(DiscoveredSession), JoinInvite(TurnNetInvite),
    SubmitAction { payload: Bytes, action_id: Option<ActionId> },
    SetJoinable(bool), CreateInvite(InviteOptions), RevokeInvite(InviteId),
    RemovePeer(PeerId), Leave, End(EndReason),
}

pub enum Output {
    Send    { link: LinkId, frame: Bytes },
    Connect { route: RouteDescriptor, purpose: ConnectPurpose },   // driver returns LinkUp
    Close   { link: LinkId, reason: CloseReason },
    Advertise(Option<SessionAdvertisement>),
    Event(SessionEvent),
    Diagnostic(DiagnosticEvent),
}

impl SessionCore {
    pub fn create(opts: CreateSessionOptions, env: Env) -> (Self, Vec<Output>);
    pub fn new_idle(env: Env) -> Self;                       // for discover/join
    pub fn restore(blob: &[u8], env: Env) -> Result<(Self, Vec<Output>), RecoveryError>;
    pub fn handle(&mut self, now: Millis, input: Input,
                  game: &mut dyn GameAdapter) -> Vec<Output>;
    pub fn next_deadline(&self) -> Option<Millis>;
    // queries
    pub fn state(&self) -> SessionState;
    pub fn info(&self) -> SessionInfo;
    pub fn peers(&self) -> Vec<PeerView>;
    pub fn current_host(&self) -> Option<PeerId>;
    pub fn export_recovery_blob(&self) -> Bytes;
}

pub struct Env { pub rng: Box<dyn RngCore + Send>, pub policy: Box<dyn StateReplicationPolicy + Send>,
                 pub config: SessionConfig }
```

Transport callbacks only produce `Input`s. The game adapter is invoked solely from inside `handle` (ARCH-008).

`SessionState` matches Spec §45 exactly. Path state (`PathType`) is a separate per-link field.

### 4.6 Config defaults (`config/`)

| Field | Default |
|---|---|
| `heartbeat_interval` | 2 000 ms |
| `peer_suspect_after` | 6 000 ms |
| `host_election_after` | 8 000 ms |
| `election_round_timeout` | 4 000 ms (new; bounds a stalled proposal) |
| `reconnect_grace_period` | 60 000 ms |
| `action_response_timeout` | 10 000 ms |
| `join_timeout` | 20 000 ms |
| `max_join_retries` | 3 |
| `stale_action_policy` | `Reject` (C-8) |
| `join_policy` | `Open` \| `RequireCapability` |
| `max_frame_bytes` | 1 MiB + 64 KiB default; hard cap 16 MiB + 64 KiB (state travels inline in Phase 1) |
| `max_control_message_bytes` | 64 KiB (library hard limit, not app-raisable); applies to messages that do not carry state |
| `max_state_payload` | 1 MiB default, hard max 16 MiB |
| `max_action_payload` | 64 KiB default |
| `max_pending_outbound_bytes` | 4 MiB per link |
| `message_dedupe_window` | 4096 per sender |
| `min_activation_members` | 2 (HM-006); fixed in Phase 1 |

---

## 5. Wire protocol (`core/proto/turnnet/v2/turnnet.proto`)

### 5.1 Framing

`u32` big-endian length followed by the encoded `Envelope`. Validation checks the length against `max_frame_bytes` **before** allocating. After decoding, messages that do not carry state are also checked against `max_control_message_bytes`. A zero or oversized length closes the link with `ERROR{FRAME_TOO_LARGE|MALFORMED}`.

### 5.2 Envelope

```proto
syntax = "proto3";
package turnnet.v2;

message Envelope {
  uint32 protocol_major = 1;           // = 2
  uint32 protocol_minor = 2;           // = 0
  bytes  session_id = 3;               // 16 bytes or empty (pre-session probe)
  uint64 term = 4;
  bytes  message_id = 5;               // 16 bytes
  bytes  sender_peer_id = 6;           // 16 bytes or empty (pre-admission)
  optional uint64 commit_index = 7;
  optional uint64 state_version = 8;
  optional uint64 membership_epoch = 9;
  optional bytes  action_id = 10;
  oneof body {                          // C-19
    Hello hello = 20;                    SessionProbe session_probe = 21;
    SessionAdvertisement session_advertisement = 22;
    JoinRequest join_request = 23;       JoinAccept join_accept = 24;
    JoinReject join_reject = 25;         ReconnectHello reconnect_hello = 26;
    ReconnectAccept reconnect_accept = 27; ReconnectReject reconnect_reject = 28;
    PeerRoster peer_roster = 29;         PeerRouteUpdate peer_route_update = 30;
    Heartbeat heartbeat = 31;            ActionSubmit action_submit = 32;
    ActionReject action_reject = 33;     StateCommit state_commit = 34;
    StateAck state_ack = 35;             StateSyncRequest state_sync_request = 36;
    StateSyncResponse state_sync_response = 37; HostSuspected host_suspected = 38;
    HostPropose host_propose = 39;       HostAck host_ack = 40;
    HostAnnounce host_announce = 41;     HostTransfer host_transfer = 42;
    AuthorityConflict authority_conflict = 43; PeerLeft peer_left = 44;
    SessionEnd session_end = 45;         Error error = 46;
    StateTransferBegin state_transfer_begin = 47;   // reserved for Phase 2
  }
}
```

There is no `SIGNALING_RELAY`. Notable message bodies:

- `CommitMetaPb`: mirrors §4.2 field by field.
- `StateRepresentation { kind; public; optional private; optional recovery; representation_hash }`
- `StateCommit { CommitMetaPb meta; optional RosterPb roster /* Member* commits */; StateRepresentation rep; }`, built per recipient.
- `StateSyncResponse { repeated CommitMetaPb metas /* from requested index */; RosterPb roster; StateRepresentation head_rep; }`
- `Heartbeat { head_index; head_hash; host_capable; migration_eligible; }`
- `HostSuspected` / `HostPropose` / `HostAck` / `HostAnnounce`: `new_term, candidate_peer_id, base_commit_index, base_commit_hash, base_state_version, membership_epoch`.
- `JoinAccept { assigned_join_order; reconnect_secret /* 32 B, sent only to the joiner */; roster; commit metas (full chain, C-10); head_rep; current_host; routes; }`
- `ReconnectHello { peer_id; reconnect_secret; head_index; head_hash; route; }`

Phase 1 sends the secret over the (simulated) transport. Later Iroh/Nearby links are authenticated and encrypted at the transport.

### 5.3 Validation order (Spec §39.2)

1. Frame length.
2. Decode.
3. `body` set.
4. Major == 2, otherwise `ERROR{PROTOCOL_MISMATCH}` and close.
5. `session_id`.
6. Sender binding: the link's bound `peer_id` must equal `sender_peer_id`, and the observed transport identity must match the binding.
7. Term rules.
8. Membership/commit context.
9. Body-specific payload limits.
10. `message_id` dedupe.

Every rejection emits a categorized diagnostic. None of them mutates state.

---

## 6. Hash and canonical encoding (`hash/`)

All hashes use `blake3::Hasher::new_derive_key(CTX)`. Integers are fixed-width big-endian. An `Option<T>` is encoded as `0x00`, or `0x01` followed by T. Variable-length bytes are encoded as a `u64` length followed by the bytes, and lists as a `u32` count. `docs/protocol.md` §4 is the normative version of this table.

| Hash | Context string | Input |
|---|---|---|
| `logical_state_hash` | `"turnnet v2 logical_state"` | `len‖state_bytes` |
| `representation_hash` | `"turnnet v2 representation"` | `kind:u8 ‖ len‖public ‖ opt(len‖private) ‖ opt(len‖recovery)` |
| `roster_hash` | `"turnnet v2 roster"` | `count:u32`, then per member sorted by `join_order`: `peer_id ‖ join_order:u32 ‖ status:u8 ‖ admission_ci:u64 ‖ reconnect_verifier ‖ len‖display_metadata` |
| `migration_eligibility_digest` | `"turnnet v2 eligibility"` | `policy_id:u32 ‖ count:u32 ‖ sorted peer_ids` |
| `reconnect_verifier` | `"turnnet v2 reconnect"` | `session_id ‖ peer_id ‖ secret` |
| `commit_hash` | `"turnnet v2 commit"` | `session_id ‖ term ‖ commit_index ‖ previous_commit_hash ‖ kind:u8 ‖ state_version ‖ membership_epoch ‖ host_peer_id ‖ roster_hash ‖ logical_state_hash ‖ next_join_order:u32 ‖ migration_eligibility_digest ‖ opt(policy_metadata_digest) ‖ opt(committed_action_id) ‖ opt(affected_peer_id)` |

Golden-vector tests pin these encodings, and layout tests rebuild each byte layout by hand to check the encoder independently. `CommitMeta` also carries `policy_id` so peers can recompute the eligibility digest.

---

## 7. Algorithms

### 7.1 Create

The host generates `session_id` and its own `peer_id` and gets `join_order = 0`. It then commits `INITIAL_STATE` with `ci=1, term=1, sv=0, epoch=1, next_join_order=1`. State becomes `HOSTING`, and after the first peer joins, `CONNECTED_HOST`. A host alone stays `HOSTING`.

### 7.2 Discovery and join

1. Discovery yields an endpoint route.
2. The core connects and sends `HELLO`, then `SESSION_PROBE`.
3. The host replies with a sanitized `SESSION_ADVERTISEMENT`: id, protocol, app id, player count, max, joinable, host display metadata. No secrets.
4. The core emits `SessionDiscovered`.
5. On `JoinDiscovered`/`JoinInvite`, the client generates a candidate `peer_id` and sends `JOIN_REQUEST`, including the capability if required.
6. The host checks, in order: joinable (C-5), capacity < max_players, policy/capability (expiry, revocation, max uses), and that the candidate id is unused.
7. On success the host generates a reconnect secret, commits `MEMBER_JOIN` (epoch+1, ci+1, `next_join_order`+1, new roster hash, eligibility recomputed), sends `JOIN_ACCEPT` to the joiner and `STATE_COMMIT` to everyone else, and emits `PeerJoined`.
8. On rejection, nothing is committed.
9. The new member receives the roster and route book and dials every other member to complete the mesh (`ConnectPurpose::Mesh`). Each mesh link does `HELLO` plus a lightweight member-auth step: `ReconnectHello` semantics with a `mesh=true` flag, verified against the replicated verifier.

### 7.3 Action submission

Client side:

1. `SubmitAction` stores `PendingAction{action_id, payload, first_sent, attempts}`.
2. The client sends `ACTION_SUBMIT` with the expected term/ci/sv to the current host.
3. On `action_response_timeout`, or when the host changes, it resends with the **same** `action_id` and a new `message_id`.
4. A pending action resolves on a `STATE_COMMIT` whose `committed_action_id` matches, or on `ACTION_REJECT`.

Host side follows Spec §25.2 in order. If the chain's `action_index` already contains the `action_id`, the host does not call the game. It replies with a `STATE_SYNC_RESPONSE` covering the requester's gap, or re-sends that commit's meta, so the requester learns the result. When accepted, the host runs the Spec §25.3 steps in one atomic step inside `handle`. The host's own actions take the same path locally.

### 7.4 ACKs

Followers verify every received commit before adopting it:

- `previous_commit_hash` equals their head hash;
- the indices are contiguous;
- `commit_hash` recomputes;
- the `representation_hash` matches.
- Under full replication, they also check `logical_state_hash` against the state.

After adopting, they send `STATE_ACK`. A gap triggers `STATE_SYNC_REQUEST(from = head+1)`. A hash mismatch raises a `StateDesync` diagnostic and a resync. The host records per-peer ACKs and sets `acked_by_others` (C-13).

### 7.5 Liveness

- Heartbeats go out on every mesh link every `heartbeat_interval`.
- Any valid frame refreshes liveness.
- A peer with no frames for `peer_suspect_after` becomes `Degraded`/`Unreachable`. This is connectivity only.
- When the host is silent for `host_election_after`, the state becomes `HOST_SUSPECTED` and the peer broadcasts `HOST_SUSPECTED` with its head.

A single `LinkDown` does not mutate authority. It marks connectivity, starts reconnect attempts to that peer, and lets the timers decide.

### 7.6 Election and migration barrier

Each suspecting peer collects views (head, `host_capable`) from reachable members for one `heartbeat_interval`. Then:

1. **Base.** Take the highest head among compatible views. All heads must lie on one chain, which is checkable because every peer keeps all metas (C-10). If heads are incompatible, go to `AUTHORITY_CONFLICT` (§7.8).
2. **Candidates.** Reachable active members, self included, with `host_capable` that appear in `base.migration_eligible_peers`, minus the suspected host. Pick the lowest `join_order`.
3. **If I am the candidate.** If behind, fetch the missing metas and head representation from a peer holding the base (`STATE_SYNC_REQUEST`). Reconstruct the authoritative state through the policy. Send `HOST_PROPOSE{term+1, base…}`.
4. **Peers receiving a proposal.** A peer ACKs if the term is greater than its own, the base is compatible with and at least as high as its head, the proposer is eligible, and the peer knows of no lower-`join_order` eligible reachable member. Before activation, a peer may switch its ACK to a lower-`join_order` proposer for the same term.
5. **Activation.** At least one ACK from another member (≥2 including the candidate, HM-006). The candidate sends `HOST_ANNOUNCE`, becomes `CONNECTED_HOST`, sends any behind peers their missing commits, and emits `HostChanged`. Followers adopt the term, become `CONNECTED_CLIENT`, and reroute pending actions.
6. **Stall.** If there is no progress within `election_round_timeout`, mark the unresponsive candidate unreachable for this round, emit `HostMigrationFailed` (round), and recompute. If no other member is reachable, go `INTERRUPTED` and follow C-7.

Gameplay commits are paused for the whole time between `HOST_SUSPECTED` and the announcement.

### 7.7 Graceful leave and transfer

- **Client leave.** The client sends `PEER_LEFT`. The host commits `MEMBER_LEAVE`.
- **Host leave.** The host picks a successor with the §7.6 ordering, excluding itself, and sends `HOST_TRANSFER{term+1, base = head}`. After the successor's ACK, the successor announces and then commits `MEMBER_LEAVE(old host)` as the first commit of the new term. With no eligible successor, the host emits `SessionEnded` and sends `SESSION_END`.

### 7.8 Authority acceptance and conflict fencing

`reconcile(local_chain, claim{term, base_ci, base_hash})` returns one of:

- **Compatible**: `local[base_ci].hash == base_hash` and the local head is at or below `base_ci`.
- **Behind**: local head < `base_ci`. Fetch metas and verify that the `previous_hash` linkage reaches the local head.
- **CompatibleWithOrphanTail**: matches at `base_ci`, but local has commits beyond it **authored by me as host and not `acked_by_others`**. Truncate to base and emit `OrphanTailDiscarded` (C-13).
- **Conflict**: anything else, or a tail that someone ACKed.

Conflict triggers (Spec §30.1) are: two `HOST_ANNOUNCE`s for the same term with different hosts; the same `commit_index` with different hashes; a Conflict result from `reconcile`.

On conflict:

1. Enter `AUTHORITY_CONFLICT`.
2. Reject all actions and host switching.
3. Store both branch heads.
4. Emit `AuthorityConflict` with redacted heads.
5. Send `AUTHORITY_CONFLICT` to peers.
6. Never merge.

Only `End` leaves this state in Phase 1. Stale-term authority messages (term below local) are rejected with a `StaleTerm` diagnostic.

### 7.9 Reconnect and route rebinding

1. A real link loss enters `RECONNECTING` and dials the host route, then other members' routes.
2. On link up, the peer sends `RECONNECT_HELLO` with its secret.
3. A non-host replies `NOT_AUTHORITY` with host info (C-18).
4. The host verifies `reconnect_verifier` and accepts the new transport identity for the existing `peer_id`: `route_generation`+1, `PeerRouteChanged`, and no membership change. It reconciles the heads (§7.8) and sends a sync.
5. The peer re-meshes, and the core emits `ConnectionRestored`.

Knowing a `peer_id` alone never authenticates (Spec §43). `PEER_ROUTE_UPDATE` is accepted only from a link already bound to that `peer_id` and only with an increasing generation.

### 7.10 Recovery blob

A versioned protobuf `RecoveryBlobV1` contains:

- `session_id`, `peer_id`, `join_order`, `reconnect_secret`;
- the full `CommitMeta` chain, the roster, and the head `StateRepresentation`;
- the route book, pending actions, `policy_id`, and the config fingerprint.

The blob is not encrypted by TurnNet. The app stores it securely (REC-003).

`restore()` validates the version and the chain hashes, rebuilds state, enters `RECONNECTING`, and emits `Connect` outputs to the known routes. In the simulator, a restarted node gets a **new** transport identity, which exercises rebinding (REC-004).

---

## 8. Simulator (`turnnet-sim`)

- **Clock:** a virtual `Millis`. The event queue is a `BinaryHeap<(deliver_at, seq)>`. `run_until(t)` and `run_until(predicate, max_t)` drive it.
- **Determinism:** one `ChaCha8Rng` seed drives network faults, each node's RNG (derived per node), and jitter. Same seed means byte-identical traces.
- **Links:** each `SimLink` has a per-direction fault profile: latency, jitter, loss, duplication, reorder probability, and bandwidth cap.
  - Reliable mode honors the `PeerLink` contract: in-order delivery or an explicit `LinkDown`.
  - Adversarial mode adds raw loss, duplication and reordering to test robustness.
- **Controls:**
  - `partition(groups)`, `heal()`, asymmetric `block(a→b)`;
  - `kill(node)`, `restart_from_blob(node)` (new transport identity);
  - `set_lifecycle(node, Background)`;
  - `delay_matching(pred, ms)`, for example to delay old-term messages;
  - `inject_frame(link, bytes)` for malformed or oversized frames;
  - `change_route(node)`.
- **SimDiscovery:** hosts register as discoverable routes. Probing goes over real sim links (§7.2).
- **Fixtures:**
  - `CounterGame`: any member may increment; full replication.
  - `TurnGame`: strict turn order, used to exercise rejections.
  - `HiddenCardGame` with `PublicPrivatePolicy`.
  - A trace recorder that captures every delivered envelope per recipient, for delivery-boundary assertions.
- **Invariant checker**, run after every step:
  - at most one active host per non-conflicted term;
  - per-peer `commit_index`, `state_version` and `epoch` are monotonic;
  - every adopted chain is a prefix of the authoritative chain or the session is fenced;
  - no `action_id` appears twice in any chain;
  - `join_order` values are unique.

---

## 9. Test plan

Every scenario runs at **2, 4 and 8 peers** where applicable and over a seed sweep: 32 seeds by default and 1 000 under `--ignored` soak. File names are indicative.

| # | Spec §55 test | File |
|---|---|---|
| 1–2 | create + join, epoch/ci advance | `join.rs` |
| 3 | join after migration gets fresh join order | `join.rs` |
| 4 | accepted action: sv and ci exactly +1 | `actions.rs` |
| 5 | duplicate `message_id` ignored | `dedupe.rs` |
| 6 | same `action_id`, new `message_id`: no double commit | `dedupe.rs` |
| 7 | same `action_id` after migration: no double commit | `dedupe.rs` |
| 8 | stale-term action/control rejected | `term.rs` |
| 9–10 | disconnect keeps membership; reconnect syncs | `reconnect.rs` |
| 11 | voluntary leave advances epoch + ci | `membership.rs` |
| 12 | host dies right after commit broadcast | `migration.rs` |
| 13 | host dies while a peer is one behind | `migration.rs` |
| 14 | latest compatible base selected | `migration.rs` |
| 15–17 | lowest join order; skip `!host_capable`; skip `!migration_eligible` | `election.rs` |
| 18 | repeated migration preserves state + dedupe | `migration.rs` |
| 19 | old host returns and follows (incl. orphan tail, C-13) | `migration.rs` |
| 20–23 | incompatible higher-term, same-term dual host, partition branches fence, no merge | `conflict.rs` |
| 24 | protocol major mismatch | `protocol.rs` |
| 25 | malformed/oversized frames (+ proptest fuzz of decoder) | `protocol.rs` |
| 26 | recovery blob restores identity/context | `recovery.rs` |
| 27 | route rebind keeps peer/join order | `recovery.rs` |
| 28–30 | hidden state: delivery boundaries, differing representation hashes, eligibility | `hidden_state.rs` |
| 31 | continue with reduced membership | `membership.rs` |
| 32 | clean end when policy cannot continue (incl. C-7 solo survivor) | `lifecycle.rs` |

Extra tests:

- golden vectors for every hash in §6;
- the `max_players` boundary (a ninth join is rejected);
- every player count from 2 to 8 for create/join (release checklist);
- C-6 grace-expiry event;
- C-8 stale-context reject and advisory modes;
- invite expiry, revocation and max-uses;
- graceful host transfer;
- a lifecycle background that flips `host_capable`.

**Definition of done for Phase 1:**

- `cargo test --workspace` passes;
- the invariant checker never fires across the seed sweep;
- `cargo clippy -D warnings` is clean;
- `docs/protocol.md`, `state_commit_model.md`, `host_migration.md` and `recovery.md` are written;
- `docs/Game_Integration_Guide.md` matches the implemented session API, with *planned* markers removed for shipped features;
- the V2 Decisions file is updated with the C-items (DOC-003).

---

## 10. Milestones

| M | Content | Exit check |
|---|---|---|
| M1 ✅ | Workspace, ids, hash encoders + golden vectors, proto + codegen, frame codec | codec/hash unit tests |
| M2 ✅ | CommitChain, roster, `reconcile()` (pure, unit-tested exhaustively) | chain/reconcile tests |
| M3 ✅ | SessionCore skeleton, sim crate, create/discover/join, mesh, heartbeats | tests 1–2, every count from 2 to 8 |
| M4 ✅ | Actions, dedupe, commits, ACK, sync, leave/remove, joinable, invites | tests 4–6, 9–11, 31 |
| M5 ✅ | Visibility policy, eligibility, hidden-state fixture | tests 28–30 |
| M6 ✅ | Election, barrier, transfer, conflict fencing, orphan tail | tests 3, 7, 12–23, 32 |
| M7 ✅ | Reconnect auth, route rebinding, recovery blob, lifecycle, C-7, cut-link splits (D6), idempotent re-accept (D14) | tests 8, 24–27, 9–10 with redial |
| M8 ✅ | Seed sweep, invariant checker, docs, Decisions update | definition of done |

After M8, before any Phase 2 work: raise Docker multi-process simulation with the owner (Decisions TEST-006). **Raised 2026-12-20:** the owner approved building the Docker harness before Phase 2 (TEST-010), and set the roadmap to phones first over the same Wi-Fi, Android first (ROAD-001, ROAD-002; Decisions §29). Phases 2 and 3 continue in `Phase2_3_Implementation_Plan.md` (M9–M15). Every milestone follows PROC-001 (ask before deciding) and PROC-002 (tests are the review).

### M3 as built: deviations from this plan

| Plan | As built | Why |
|---|---|---|
| `create(opts, env) -> (Self, Vec<Output>)` | `create(opts, env, now, game) -> Result<..., CreateError>` | The initial commit must reach the adapter, needs a start time, and options can be invalid. |
| `new_idle(env)` | `new_idle(ClientOptions, env, now) -> Result` | A joiner needs its `app_id` and display metadata. |
| `Env { rng, policy, config }` | adds `local_route` | The core needs to tell peers how to dial it. |
| `LinkUp { link, observed_identity, inbound }` | adds `connect: Option<ConnectId>`; new `ConnectFailed` input | Correlates a dial with its purpose and reports dial failure. |
| `Frame { link, bytes }` is one frame | Any chunking; the core reassembles | Matches how QUIC streams deliver bytes. |
| `Output` has no discovery control | adds `Output::Discover(Option<DiscoveryFilter>)` | The platform must be told to start and stop scanning. |
| `StateReplicationPolicy` as in §4.4 | adds `representation_kind()` and a default `build_representation()` | The representation kind and hash are derived in one place. |
| `CommitMeta` without `policy_id` | adds `policy_id` | Needed to verify `migration_eligibility_digest`. |
| `JoinRequest` without `app_id` | adds `app_id`, `JOIN_REJECT_REASON_APP_MISMATCH` | Host-side version gate. |
| Tests in `core/tests/` | `sim/tests/` | `turnnet-sim` depends on the core; a dev-dependency cycle would give two copies of the core crate. |
| Sim: loss, duplication, reorder, bandwidth | latency + jitter (links stay in order), partition, heal, kill, one-way blackhole, raw hostile endpoint | The rest lands with the milestones that need it (M4 for duplicates and loss). |

Connectivity states in M3 are `Connected`, `Degraded` (silent for `peer_suspect_after`) and `Unreachable` (link down). `Reconnecting` and redialing arrive with M7.

### M4 as built: deviations from this plan

| Plan | As built | Why |
|---|---|---|
| `SubmitAction { payload: Bytes, .. }` | `payload: Vec<u8>` | Matches the other payload fields of the API. |
| Result is a commit with a matching `committed_action_id`, or `ActionRejected` | adds `ActionSubmitted { action_id }` and `ActionCommitted { action_id, commit_index }` events on the submitting device | The app learns the generated `action_id` and gets exactly one result per submit without scanning commits. |
| Stale context checks the expected values | only `expected_term` and `expected_state_version`; `expected_commit_index` is informational | A join or leave between a move and its commit should not invalidate the move. |
| Duplicate `action_id`: sync response or re-sent meta | `STATE_SYNC_RESPONSE` from the sender's `envelope.commit_index + 1`; nothing if it is up to date | One mechanism for every catch-up. |
| Gap triggers sync | gap **or** a host heartbeat showing a higher head; one request outstanding, forgotten after `action_response_timeout` | A member that missed the last commit sees no later commit to reveal the gap. |
| `StateCommitted` for every commit | after a sync, only the synced head is shown to the adapter and raised as `StateCommitted`; skipped commits get none | Followers keep only the head state (C-10). Pending actions in skipped commits still resolve. |
| `JoinAccept` as in §5.2 | adds `max_players`, `requires_capability`, `joinable` | A joiner by invite never saw an advertisement. |
| `TurnNetInvite` (transport-neutral) | protobuf `TurnNetInvite` with `encode`/`decode`; `InviteCreated` event; `InviteOptions { ttl_ms, max_uses }`, expiry on the host's clock; `invite_uses()` query | The app needs bytes to share; `now` is the driver's clock, not wall time. |
| Join capability store | host keeps `BLAKE3("turnnet v2 join_capability", session_id ‖ capability)` per invite | No bearer material at rest on the host. |
| Host `Leave` transfers authority | a host alone ends its session; a host with members is refused (`CommandError::Unsupported`) until M6 | Transfer belongs with election (M6). |
| `Leave` | the client enters `Leaving`, sends `PEER_LEFT`, and ends on its `MEMBER_LEAVE` commit or after `action_response_timeout` | A lost answer must not leave the client stuck. |
| `End(EndReason)` in M4's command set | not yet; M6 | `SESSION_END` and `SessionEnded` reasons other than `Left`/`Removed` come with lifecycle work. |
| `ActionOutcome::Accepted.event` | not delivered yet | It needs a field on `StateCommit` and a decision on sync; revisited in M5 and deferred again (M5 D1). |
| Sim faults: loss, duplication, reorder, bandwidth | per-direction frame loss and duplication (`Faults`), a delivery trace recorder, `Rules::{Counter, Alternating, RejectAll}` | Reordering is outside the `PeerLink` contract; bandwidth is not needed yet. |
| Test 10 "client reconnects and syncs" | covered as a member that missed commits on a live link (blackhole, frame loss); redial after a lost link is M7 | Reconnect authentication and route rebinding are M7. |

### M5 as built: decisions and deviations

Decisions taken before M5:

| ID | Topic | Decision |
|---|---|---|
| D1 | `ActionOutcome::Accepted.event` | **Deferred.** Not delivered. Under a hidden-information policy an event would need per-peer shaping like the state; designing that (and whether events are bound into the commit hash) waits until a game needs it. |
| D2 | `POLICY_METADATA_CHANGE` commits, `policy_metadata_digest` | **Deferred.** The digest stays `None`. |
| D3 | Test 30 before election exists | **Implemented** through the committed `migration_eligible_peers`, the heartbeat `migration_eligible` flag, and reconstruction from recovery material. "Election skips an ineligible peer" stays test 17 in M6. |
| D4 | Encrypted recovery material | **Deferred** (Phase 1 scope). The fixture policy sends recovery material in plaintext to its backups. |

| Plan | As built | Why |
|---|---|---|
| Followers check `logical_state_hash` | only when the policy can rebuild the state; otherwise it is accepted as metadata, unless the commit lists the follower as migration-eligible | STATE-004: hidden-information peers cannot recompute it. An eligible peer that cannot rebuild the state would be elected into a dead end. |
| Representation checked by hash | also by `kind` against the follower's policy | A mismatched shape would otherwise pass until reconstruction. |
| Host builds each recipient's representation while sending | `visibility::build_checked` builds every active member's representation **before** the commit, checks kind, eligible ⇒ rebuilds exactly the state, and `max_state_payload` over public + private + recovery bytes; failure is `HostCommitFailed` and nothing is committed | An inconsistent policy must not produce commits that eligible followers reject. |
| `create` returns `CreateError::Overflow` on failure | adds `CreateError::Policy(PolicyError)` | Same check for the initial state. |
| Host admission checks (§7.2 step 6) | adds the joiner's `Capabilities.policy_id` after `app_id`; new `JOIN_REJECT_REASON_POLICY_MISMATCH = 10`, `JoinRejectReason::PolicyMismatch` | Without it a mismatch only surfaced as the joiner refusing its first state. |
| `HiddenCardGame` fixture | `Rules::HiddenCards` on `RecordingGame`; cards are app bytes so tests can search frames for them | One recording adapter for every rule set; byte markers make the delivery-boundary check exact. |
| `PublicPrivatePolicy` grants recovery to "a configurable subset" | the first `backups` active members by join order; `overclaim` makes a deliberately broken policy | Deterministic from `CommitContext`; eligibility moves when a backup leaves. |
| Trace recorder | `Delivered` also keeps the decoded `body` and the raw `frame`; `RecordingGame::representations` keeps every head representation; `SimWorld::set_default_policy(SimPolicy)` | Delivery-boundary assertions (test 28) and per-node policy choice. |
| Tests 28–30 over the seed sweep | 4 seeds per player count (2, 4, 8; test 30 at 3, 4, 8) | The full sweep is M8. |

### M6 decisions (agreed 2026-12-19, before implementation)

| ID | Topic | Decision |
|---|---|---|
| D5 | Branch | M6 is built on `m6-migration`, branched from `m5-visibility` after the scope/process docs were committed there. |
| D6 | Split tests (19, 22, 23) before redial exists | **Silent split in M6.** The simulator drops frames between groups while links stay up, then restores delivery, so fencing and orphan-tail discard are tested now. M7 adds the same scenarios with cut links and redial. |
| D7 | C-7 solo survivor | **Moved wholly to M7**, with reconnect acceptance. M6 test 32 covers a clean end when the policy cannot continue. Until M7, a lone survivor after host loss goes `Interrupted`, keeps its state and queued actions, follows any host that later announces itself, and does not end on its own. |
| D8 | Public API | **As in the spec:** an `End` command; host `Leave` transfers authority (§7.7) instead of `Unsupported`; events `HostSuspected`, `HostChanged`, `HostMigrationFailed`, `AuthorityConflict`; `SessionEnded` reasons for no successor and app end; diagnostic `OrphanTailDiscarded`; pending actions are re-sent to the new host with the same `action_id`. |

| D9 | Election candidate (changes §7.6 steps 2–3) | **A candidate must already hold the base** (the highest compatible head). Among reachable, active, `host_capable`, migration-eligible members at the base, the lowest `join_order` wins. No candidate fetches state before proposing; behind peers catch up from the new host after activation. Reason: under hidden-state policies no other peer can hand a behind candidate the state without leaking private data, and it saves a round trip. |
| D10 | Stale action context (refines C-8) | Under `StaleActionPolicy::Reject`, an action is fresh when `expected_state_version` equals the head's `state_version` and the commit that produced that state version has a term no higher than `expected_term`. Membership commits and a term change with an unchanged state no longer make an action stale; a different branch still does. |

Consequence of C-13, no question needed: the invariant "per-peer `commit_index` is monotonic" (§8) allows one exception, an orphan-tail discard that the node reported with `OrphanTailDiscarded` and that removed only commits it authored and nobody else ACKed.

### M6 as built: deviations from this plan

| Plan | As built | Why |
|---|---|---|
| §7.6 step 2–3: lowest eligible member wins and fetches state if behind | Candidate must hold the base (D9, HM-013) | Hidden-state safety; one round trip less. |
| C-8 staleness: `expected_term` or `expected_state_version` differs | D10 (ACT-007): state version, and the term of the commit that produced it | A host handover alone must not reject moves. |
| Term = the head commit's term | `SessionCore::term()` is the authority term; it starts at `HOST_ANNOUNCE`, before the new host's first commit (HM-015). `SessionInfo.term` reports it. Envelopes carry it; election and fencing messages skip the envelope term check and check `MigrationBase.new_term` | Spec §21.1: migration fabricates no commit. |
| Plan §7.8: returning host learns of the new term somehow | HM-014: hosts after term 1 re-announce on an older term, on recovery from `Degraded`, and to members that have not confirmed (`HOST_ACK` or `STATE_ACK`) they follow; at most once per heartbeat per member. A follower sends `STATE_ACK` when it accepts an announcement | An edge-triggered re-announcement was lost to its own rate limit after a heal (found by test 21). |
| §7.6 activation: at least one ACK | Activates when every member it heard from this round ACKed, or at the round deadline with at least one ACK (HM-006) | Avoids two candidates of one term both activating during a view race. |
| Orphan tail: "truncate to base" | The tail is dropped only when the new host's sync arrives (the follower needs the base's roster and state, which it no longer holds); meanwhile the node is `Migrating` and ignores `STATE_COMMIT`s | A node keeps only the head state (C-10). |
| Event names `HostMigrationStarted`, `SessionInterrupted` | `HostSuspected { host }`; `Interrupted` is reported as `HostMigrationFailed { reason: NoReachablePeers }` plus the state | `SessionInterrupted` belongs to lifecycle (M7). |
| `End(EndReason)` | `Command::End` with no argument; `SessionEndReason` gains `Ended` and `NoEligibleHost` | The app has no other reason to pass. `NoSurvivors` comes with C-7 (M7). |
| Host `Leave` | Transfer as §7.7; the old host stops committing and drops actions (their senders re-send after `HostChanged`); it ends on its own `MEMBER_LEAVE` or after `election_round_timeout`. A client may `Leave` during an election (ends locally). | |
| Election while the host is alive for some members | A member joins an election only if it also has not heard the host (`Degraded` or worse). A host heartbeat calls off an election that has not reached a proposal or ACK, also from `Interrupted`. Retries of pending actions still go to the old host during an election | Asymmetric loss (one direction blocked) must not strand a member; found by the M4 retry test. |
| Fencing triggers (Spec §30.1) | also: a heartbeat head that differs at the same index (only when the head's term is the current term), and a member ahead of its host in the host's own term; a fenced device passes `AUTHORITY_CONFLICT` on and processes only `HELLO`/`ERROR` | Detects dual hosts once either commits. |
| Test 32 "clean end when the policy cannot continue (incl. C-7)" | `SessionEnded{NoEligibleHost}` when members answered but none can host (`host_capable = false`, or hidden policy with no backup among survivors). C-7 is M7 (D7) | |
| Sim: `partition`, `heal` | adds `silent_split(groups)` (links stay up, frames between groups vanish, no new cross-group dials) and `forget_split()`; `PublicPrivatePolicy::skipping(skip, backups)` | D6; test 17 needs an ineligible lowest-join-order member. |
| Invariants (§8) | Prefix agreement is checked between alive nodes in a settled state that follow the same host in the same term; at most one settled host per term; nodes on different sides of the latest split are exempt until `forget_split`; a node's authority term never decreases and is at least its head's term; counters may go back only with an `OrphanTailDiscarded` diagnostic | Split-brain is allowed to exist until healed and fenced; electing nodes hold unreconciled chains. |
| Existing tests | `dedupe.rs` test 6 is unchanged and passes (its 21 s one-way loss now also starts an election on the client, which goes `Interrupted` and is called off by the host's heartbeat). `membership.rs` no longer expects host `Leave` to be refused. | |

Tested (all in `sim/tests/`, 4 seeds per player count unless noted): `migration.rs` tests 3, 7, 12, 13–14, 18, 19 (follow, and orphan tail), reroute of pending actions, lone survivor `Interrupted` (2 players), host transfer (2, 4, 8), D10 across a transfer, transfer with no successor; `election.rs` tests 15 (3–8 players), 16, 17 (hidden cards), unresponsive candidate; `conflict.rs` tests 20 (5, 8), 21 (5, 7, 8), 22–23 (4, 6, 8) plus refusal of actions and `Leave` while fenced, and no false fencing under 10% duplication; `lifecycle.rs` test 32 (two forms), `End`, migration under 2% loss and 5% duplication. A one-off sweep of 32 seeds × {3, 4, 5, 8} players over host death, return with an orphan tail and split fencing passed with the invariant checker on every step; it is not kept (the sweep is M8).

Not tested in M6: real transports and devices; cut-link splits and redial (M7, D6); C-7 grace expiry (M7); election under asymmetric partitions beyond one blocked direction (risk below); more than 8 players (out of scope).

### M7 decisions (agreed 2026-12-20, before implementation)

| ID | Topic | Decision |
|---|---|---|
| D11 | Branch | M7 is built on `m7-reconnect`, branched from `m6-migration` (M6 is not yet merged to `main`). |
| D12 | Host goes to background (Spec §48) | **Flip `host_capable` only.** A lifecycle `Background` report sets `host_capable = false` and raises `SessionInterrupted` if networking stops. A backgrounded host does not hand over on its own: if it goes silent, the M6 election replaces it, and on return it follows the new host (C-13). No new protocol. |
| D13 | Client redial after `reconnect_grace_period` | **End with `SessionEnded { ReconnectFailed }`** (new `SessionEndReason`). The client stops redialing. The app may still `restore()` from a saved recovery blob to try again. Host side is unchanged (C-6 `PeerReconnectGraceExpired`). |
| D14 | Lost `JOIN_ACCEPT` (ghost member, §11) | **Fixed in M7 by idempotent re-accept.** A `JOIN_REQUEST` retry with the same candidate `peer_id` from the same transport identity, for a member that has not yet bound a link, gets the same `JOIN_ACCEPT` again (same secret and join order), not `PEER_ID_CONFLICT`. Any other repeat is still refused. Tested with a dropped `JOIN_ACCEPT`. |
| D15 | When the app saves the recovery blob | **On-demand query only:** `export_recovery_blob() -> Vec<u8>`. No blob output or event. The Game Integration Guide tells apps to save it after `StateCommitted` and membership/route events. |

Already decided for M7 elsewhere: cut-link versions of the split tests 19, 22, 23 (D6); C-7 solo survivor with reconnect acceptance and `NoSurvivors` (D7); non-host answers `NOT_AUTHORITY` with host info (C-18); replicated reconnect verifier (C-11); blob is not encrypted by TurnNet (REC-003, D4).

Gaps found while preparing M7 (no question needed): test 8 (stale-term action/control rejected) has no test yet; test 25 needs the proptest decoder fuzz (`proptest` is already a dev-dependency of `turnnet-core`); test 24 exists in `security.rs` and will be re-checked. The simulator still lacks `restart_from_blob`, `set_lifecycle` and `change_route` (§8).


### M7 as built: deviations from this plan

Decided during implementation without asking (derived; recorded as Decisions REC-008 to REC-011 and ACT-008). **The owner accepted all five on 2026-12-20.**

| Topic | As built | Why |
|---|---|---|
| Restored former host (§7.10) | With other members active it does **not** resume authority. It sends `RECONNECT_HELLO{mesh=false}` to every member; a member whose own host sends that starts an election at once, with the restarted host as a voter (REC-008). Alone, it resumes hosting. | Its blob may be older than its last commit; resuming the same term could fork the chain and fence everyone. An election for a new term reuses M6 safely. |
| Who redials (§7.9 step 1) | The newer member of each pair redials the older one; a restored device dials everyone until linked to its host; simultaneous dials keep the link dialed by the lower `peer_id`. No retry limit while the peer is an active member; one to four heartbeat intervals apart (REC-009). | Two sides that both redial can each close the other's link. One rule, no extra messages. |
| `RECONNECT_ACCEPT` (§7.9 step 4) | Carries roster, host, routes and route generation, but no commits or state. The host catches the peer up with `HOST_ANNOUNCE` and `STATE_SYNC_RESPONSE` (REC-010). | One catch-up path (the M4 sync) instead of two. The proto fields stay for later. |
| Non-host receiver (C-18) | Answers `NOT_AUTHORITY` only if it follows a linked host. Without one (electing, `Interrupted`) it accepts the link as a member link. | C-7: a survivor must accept reconnects, and the two must be able to elect. |
| `ACTION_REJECT{NOT_AUTHORITY}` | Keeps the action pending (ACT-008). | Found by test: a survivor sent its queued move to the restarted former host, which is no longer host. The move must wait for the real host, not fail. |
| Election rules from M6 | Elections can start from `Reconnecting`. Views also go to the suspected host, and a suspected host that sent its own view is a candidate (only a restarted one does). A member link that comes up during an `Interrupted` election triggers a new decision. | Needed for C-7 and REC-008. A live suspected host never sends a view, so M6 behavior is unchanged. |
| `PEER_ROUTE_UPDATE` (§7.9) | Accepted from the host or the peer itself, increasing generation only (REC-011). The host bumps the generation when a member reconnects from a new transport identity. | The plan said "only from a link bound to that peer"; route updates in M3 already come from the host. |

Other deviations:

| Plan | As built | Why |
|---|---|---|
| §7.10 blob holds a config fingerprint | Not stored. `restore` uses the `Env::config` it is given. | Config is local policy (REL-001), not part of the session. |
| §8 `change_route(node)` | Not built. A new transport identity only comes with `restart_from_blob`. There is no input for a running process whose own route changes. | Iroh's route watcher is Phase 2; restart covers REC-004 rebinding. |
| §8 `set_lifecycle(node, ..)` | Plain `Command::SetLifecycle` through `SimWorld::command`. | No sim support needed. |
| `restore() -> RecoveryResult` (Spec §36) | `SessionCore::restore(blob, env, now, game) -> Result<(SessionCore, Vec<Output>), RestoreError>`, like `create`. `export_recovery_blob() -> Option<Vec<u8>>`. | Same shape as the other constructors. |
| Events | Added `ConnectionRestored`, `PeerRouteChanged`, `PeerReconnectGraceExpired`, `SessionInterrupted`; `SessionEndReason::{NoSurvivors, ReconnectFailed}`; `ConnectPurpose::Reconnect`; `Diagnostic::ReconnectRejected`. No "connection lost" event: `PeerConnectionChanged` for the host plus state `Reconnecting` says it. | Names from the spec (§7.9, §48, C-6, C-7, D13). |
| D13 `ReconnectFailed` | Raised when the grace period ends while `Reconnecting`, or when the host refuses the secret. A device cut off from everyone runs an election first and so normally ends with `NoSurvivors` (C-7). In practice `ReconnectFailed` is seen mostly for a restored former host that reaches nobody. `NOT_A_MEMBER` from the host ends the session with `Removed`. | Inside one device, "everyone else died" and "my network died" look the same. |
| Test 25 decoder fuzz | Already in `core/tests/protocol_props.rs` since M1. M7 adds the session-level part: malformed and oversized frames on a live member link. | |
| Sim | Adds `save_blob`, `restart_from_blob` (new node id, new transport identity), `set_saved_blob`, `drop_next(from, to, MessageType)`, `link_between`, and a busy-loop guard: a node woken 1 000 times at one instant fails the run. | The guard found a real bug: a redial that was due while a dial was in flight woke the node forever. |

Tested (all in `sim/tests/`, 4 seeds per player count unless noted, invariant checker on every step):

- `reconnect.rs`: tests 9–10 with cut links (2, 4, 8); a member cut off past the election timeout comes back after `Interrupted` (3, 4, 8); mesh links redial (3, 4, 8); test 19 with cut links, follow and orphan tail (3, 4, 8); C-6 grace expiry once per outage, and no report when the member returns in time; a member removed while away ends `Removed` on reconnect (2, 4, 8); D14 lost `JOIN_ACCEPT` re-sent, no ghost (2, 4, 8); D12 a backgrounded member is not elected and a backgrounded host keeps hosting (3, 4, 8); `SessionInterrupted` once in the background, then reconnect in the foreground (2, 4, 8).
- `recovery.rs`: tests 26–27, identity kept and route rebound with generation 1, mesh complete again (2, 4, 8); restore from an old blob catches up (2, 4, 8); a pending action survives a restart and commits exactly once, whether or not the host had committed it before the crash (2, 4, 8); a restarted host rejoins, a term-2 host is elected, an in-flight action commits at most once (2, 3, 4, 8); a restarted host after migration is redirected by `NOT_AUTHORITY` and follows (3, 4, 8); C-7 lone survivor ends with `NoSurvivors` and its queued action is rejected; C-7 lone survivor accepts the restarted host, they elect term 2, the queued action commits once; a lone host resumes hosting; a restored device that reaches nobody ends (`ReconnectFailed` for a former host at 2, 4, 8; `NoSurvivors` for a client at 4); bad blobs refused (not protobuf, version 2, wrong secret, broken chain hash, tampered state, stranger peer id, other policy); no blob without a live session.
- `term.rs`: test 8, term-1 `ACTION_SUBMIT`, `STATE_COMMIT` and `HOST_ANNOUNCE` injected on authenticated links after a migration are refused with `StaleTerm`; the same action in term 2 commits (3, 4, 8).
- `conflict.rs`: tests 21 and 22–23 with cut links (`partition`): every member fences, no merge (21 at 5, 7, 8; 22–23 at 4, 6, 8).
- `security.rs`: test 24 (existing, passes); test 25 on a live member link, the link is closed and the member redials (2, 4, 8); reconnect to the host with a wrong secret refused, no route rebinding; unknown peer refused `NOT_A_MEMBER`; a D14 re-accept needs the same transport (`PEER_ID_CONFLICT` otherwise).
- `restart_chain.rs`: one session through a cut-off, a member restart, a quick host restart, and a host restart after migration, plus a lost `JOIN_ACCEPT`; 5 fixed cases in the normal run (including seed 53002, which found the busy loop) and 32 seeds × {2, 3, 4, 5, 8} under `--ignored`. The `--ignored` sweep passed.

Not tested in M7: real transports, devices, Nearby and Wi-Fi Aware; real mobile backgrounding (only the reported lifecycle is simulated); route changes of a running process; reordering (outside the `PeerLink` contract); the 1 000-seed soak (M8).

### M8 decisions (agreed 2026-12-20, before implementation)

| ID | Topic | Decision |
|---|---|---|
| D16 | Branch | M8 is built on `m8-soak-docs`, branched from `main` after M7 was merged (PR #4). |
| D17 | 1 000-seed soak | **Local `--ignored` tests only.** Soak tests are `#[ignore]` and run in release mode before M8 is reported done; the result is recorded in "M8 as built". No new CI job. |
| D18 | Randomized fault schedule | **Added.** For each seed, a generated schedule of moves, host and member kills, restarts from the recovery blob, partitions, cut links and lifecycle flips at 2–8 players. The invariant checker runs on every step, and every live member must converge after the faults heal. Each failing seed found becomes a fixed regression case in the normal test run. |
| D19 | Guide §12 `Scenario` builder | **Not built.** The guide documents the real `SimWorld` API instead. No new public API. |
| D20 | Frame reordering (§8 adversarial mode) | **Built and tested.** A per-direction reorder fault is added to the sim links. Reordering is outside the `PeerLink` contract, so these tests check safety (the invariant checker never fires, no double commit, no divergence), not that play always continues. |
| D21 | Two elections won the same term (found by the soak, seed 81213) | **Term floor** (owner's choice, 2026-12-20). Each device remembers the highest term seen on an authenticated member link; a candidate proposes above it. No wire change. Decisions HM-016. |

Also required by the definition of done (no question needed): `docs/state_commit_model.md`, `docs/host_migration.md` and `docs/recovery.md`; *planned* markers removed from the Game Integration Guide and Session API for shipped features; C-items and M6–M8 decisions checked against the V2 Decisions file (DOC-003).

### M8 as built: deviations from this plan

Found by the soak and fixed without a question (they complete M6 rules; no wire or API change). Recorded as Decisions HM-017 and HM-018.

| ID | Topic | As built | Why |
|---|---|---|---|
| D22 | Lost conflict notice (seed 81751) | A fenced device repeats `AUTHORITY_CONFLICT` to every linked member once per heartbeat interval, instead of the heartbeat. | The notice was sent once. Lost in a silent split, it left members following a fenced host forever, heard as alive by its heartbeats. |
| D23 | Divergent sync request (seed 81805) | A host that gets `STATE_SYNC_REQUEST` from a member whose head is not on its chain fences (`SameIndexDifferentHash`). | The host only logged it (a leftover "fencing arrives with M6" note). A member that returned on another branch and followed a host whose base was ahead of it retried its sync forever. |

Other deviations:

| Plan | As built | Why |
|---|---|---|
| §8 invariant "at most one active host per non-conflicted term" | Still immediate, except for two hosts elected on two sides of an earlier split (the sim now remembers every split since `forget_split`): they must fence within 20 s of meeting. | Seed 81953: two sides of one split each elected a legitimate term-2 host, then a new split put both on one side before they met. |
| §8 invariant "every adopted chain is a prefix of the authoritative chain" | Followers of one host in one term may disagree on a commit for at most 20 s; then the session must be fenced. | A member returning behind its host on another branch follows it at once and learns of the fork at its first sync (D23). It never adopts the other branch's commits meanwhile. Before D23 the disagreement lasted forever; the checker now catches that. |
| `restart_chain.rs` | Cut-off length is `3 s + (seed mod 32) × 0.5 s`. | The 1 000-run sweep reached seeds whose cut-off passed the 60 s grace period, a test artifact. |
| Guide §12 | Documents the real `SimWorld`. The simulator runs only TurnNet's fixture games, not an app's `GameAdapter`. | D19. The guide example is a test (`guide_example.rs`). |
| Decisions numbering | The M7 lifecycle decision is now REL-007 (REL-005 was used twice). | Found while checking DOC-003. |

Tested (all in `sim/tests/`, invariant checker after every step):

- `reorder.rs` (D20): 30% of frames held back up to 400 ms plus 5% duplicated. Concurrent play at every count from 2 to 8: every action resolves exactly once, counters match the number of commits, one host after reordering stops. Host death mid-play (3, 4, 8): survivors elect, nothing commits twice. Member and host restarts from the blob (2, 4, 8). 4 seeds each; 1 001 runs under `--ignored`. In these scenarios play also continued, but D20 promises only safety.
- `chaos.rs` (D18): random schedules of 6–14 events at 2–8 players (players = 2 + seed mod 7), reject or advisory stale-action policy. At the end every fault heals and every killed device restarts from its last blob. Checks: at most one outcome per action and no double commit; every device still in the session follows one host and holds its head, unless fenced after a split long enough to elect (fencing without one fails), and fenced devices reported it; a device ends only with `NoSurvivors` or `ReconnectFailed` and only if it was cut off or restarted; the host group can still play. 48 seeds plus the 4 regression seeds in the normal run. **The 1 000-seed soak passed**: 5 927 moves, 1 019 kills, 1 894 splits; 515 device-outcomes fenced, 134 ended, the rest converged.
- `soak_findings.rs`: D21 (5, 6, 8), D22 (4, 6, 8), D23 (5, 6, 8), 4 seeds each. Each test was run with its fix removed and failed, and passes with it.
- `restart_chain.rs`: the sweep is now 200 seeds × {2, 3, 4, 5, 8} (1 000 runs) under `--ignored`; it passed.
- `guide_example.rs`: the Guide §12 example over 8 seeds.

Docs: `state_commit_model.md`, `host_migration.md` and `recovery.md` written; Guide and Session API status updated, Guide §12 and §14 rewritten; protocol §3.8, Spec §28.4 and §30.2, AI Context §17 and Decisions §28 (TEST-007..009, HM-016..018) updated.

Not tested in M8: real transports, devices, Nearby and Wi-Fi Aware; real mobile backgrounding; route changes of a running process; multi-process runs (TEST-006, Docker: to be raised with the owner before Phase 2).

---

## 11. Risks and items to revisit

- **Election view divergence** under asymmetric partitions can stall rounds. This is mitigated by the round timeout and the ACK-switching rule, and the soak seeds will measure it.
- **Canonical encodings** (§6) must be frozen before the first cross-platform interop release. After that, changing them needs a protocol minor/major decision.
- **Full chain retention (C-10)** grows linearly with the number of turns. This is fine for casual sessions (~250 B per commit). Revisit if a game exceeds ~10⁵ commits, and any compaction must satisfy ACT-004.
- **Invites are host-local (C-16).** If apps need invites to survive migration, Phase 4 can replicate invite verifiers in policy metadata.
- **A peer that holds a commit no reachable member had at election time** (it got the dying host's last commit but was unreachable) fences when it returns (C-13: a commit another peer holds is never discarded). Correct, but harsh for that case. Still true after M7; revisit if it shows up in practice.
- **A failed round excludes its candidate**, so a lost `HOST_PROPOSE` can hand the term to the next member in line. Safe, but the host may not be the lowest join order.
- **Join retries use the same candidate `peer_id`.** Fixed in M7 (D14) for a retry from the same transport. A joiner that never retries (it gave up, or its app died) still leaves a member the host must remove after `PeerReconnectGraceExpired`.
- **Redial traffic.** A member that stays an active member but never returns is redialed every four heartbeat intervals (8 s) by each newer member, for as long as the app does not remove it. Cheap for 2–8 players; the app should remove members after `PeerReconnectGraceExpired`.
- **A restarted former host triggers an election at once** (REC-008), even if its blob is current. One extra term per host restart; play pauses for about one election round.
- **Two lone survivors in different terms do not elect together** (found by M8 while scripting D23). Each follows a different dead host, so each ignores the other's `HOST_SUSPECTED` ("suspects another host"), and both end with `NoSurvivors` after the grace period. Safe, but the session ends. Needs overlapping splits plus two host deaths, so rare; revisit if it shows up in practice.
- **Reconnect secret over the sim transport** is fine in Phase 1. Real transports must be encrypted (Iroh is; Nearby/Wi-Fi Aware must use secure modes, per §50.2).
