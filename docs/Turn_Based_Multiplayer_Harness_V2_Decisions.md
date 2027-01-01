---
document: turn_based_multiplayer_harness_v2_decisions
version: 2.0
status: implementation_baseline
date: 2026-09-05
working_name: TurnNet
working_name_is_placeholder: true
supersedes:
  - Turn_Based_Multiplayer_Harness_V1_Decisions.md
supported_players:
  min: 2
  max: 8
primary_platforms:
  - android
  - ios
  - desktop  # PLAT-001 (2026-12-22)
web_support: join_only_internet_only  # PLAT-002 (2026-12-31), planned in Web_Implementation_Plan.md
documentation_format: markdown
---

# Turn-Based Multiplayer Networking Harness V2 - Canonical Decisions

This file is the canonical architectural decision record for V2. Decisions marked **Required** are normative unless a later Markdown decision record explicitly supersedes them.

V2 keeps the V1 session model—authoritative host, deterministic host migration, full logical state commits, stable action identity, committed membership metadata, simulated fault testing—and replaces the V1 IP transport stack with an Iroh-first design.

## 0. Documentation policy

| ID | Decision | Status |
|---|---|---|
| DOC-001 | All project documentation is authored and maintained as Markdown (`.md`). | **Required** |
| DOC-002 | Do not create DOCX/PDF/rich-document project documentation unless explicitly requested for a specific artifact. | **Required** |
| DOC-003 | Architecture or implementation decision changes update the affected Markdown documentation in the same change. | **Required** |
| DOC-004 | `Implementation_Spec`, `AI_Context`, and `Decisions` must remain mutually consistent. The Decisions file wins on architectural conflicts; the Implementation Spec wins on implementation detail unless it contradicts Decisions. | **Required** |

## 1. Product scope

| ID | Decision | Status |
|---|---|---|
| SCOPE-001 | Build an engine-agnostic networking/session harness for casual, low-bandwidth, turn-based multiplayer games. | **Required** |
| SCOPE-002 | Support 2-8 players inclusive. Never assume exactly four players. | **Required** |
| SCOPE-003 | Android and iOS are V2 target platforms. Browser/web support is out of scope. **Extended by PLAT-001 (2026-12-22): desktop apps are supported too. Amended by PLAT-002 (2026-12-31): browser players may join `INTERNET` games, but never host.** | **Required** |
| SCOPE-004 | Every participating app contains both host and client capability. Any eligible peer may become host. | **Required** |
| SCOPE-005 | No game-state backend, account service, matchmaking service, or authoritative cloud server is required. | **Required** |
| SCOPE-006 | Host migration remains a V2 requirement. | **Required** |
| SCOPE-007 | Anti-cheat hardening and cryptographically fair randomness remain non-goals. Protocol integrity and accidental corruption protection remain required. | **Required** |

## 2. Three V2 play/hosting profiles

| ID | Profile | Decision | Status |
|---|---|---|---|
| MODE-001 | `SAME_ROOM` | Use Google Nearby Connections as the primary same-room transport and Wi-Fi Aware/NAN as fallback where supported. No shared Wi-Fi or Internet is required. | **Required** |
| MODE-002 | `LOCAL_LAN` | For devices on the same Wi-Fi/LAN, use Iroh QUIC with local address discovery and relay disabled. The mode must work with no outside Internet connection. | **Required** |
| MODE-003 | `INTERNET` | Use Iroh QUIC for Internet play, preferring direct connectivity/hole punching and allowing configurable relay fallback. | **Required** |
| MODE-004 | All | The same TurnNet session protocol, state machine, identity model, game-state rules, and host-migration semantics run above all three profiles. | **Required** |
| MODE-005 | All | V2 does not require automatic racing between native same-room transports and Iroh. Explicit profile selection is acceptable. Iroh may internally change IP paths without changing TurnNet profile. | **Required** |

## 3. Core architecture

| ID | Decision | Status |
|---|---|---|
| ARCH-001 | Portable session/protocol core is Rust. | **Required** |
| ARCH-002 | Android public wrapper and native same-room adapters use Kotlin where platform APIs require it. | **Required** |
| ARCH-003 | iOS public wrapper and native same-room adapters use Swift where platform APIs require it. | **Required** |
| ARCH-004 | Iroh is embedded inside the TurnNet Rust networking layer; consuming games do not depend directly on Iroh or `iroh-ffi`. | **Required** |
| ARCH-005 | One peer is the authoritative host for committed session/game state at any healthy point in time. | **Required** |
| ARCH-006 | Game actions and game state are opaque byte payloads to TurnNet. | **Required** |
| ARCH-007 | Discovery and peer-link connectivity remain separate abstractions even though some Iroh address-lookup facilities participate in both. | **Required** |
| ARCH-008 | All real transports and simulated transports feed a common deterministic session state machine; transport callbacks never mutate game state directly. | **Required** |
| ARCH-009 | TurnNet owns multiplayer/session semantics. Iroh owns IP connectivity mechanics. Do not move host authority, game-state replication, membership, or action idempotency into Iroh-specific code. | **Required** |

## 4. Iroh baseline and dependency policy

| ID | Decision | Status |
|---|---|---|
| IROH-001 | V2 architecture targets the stable Iroh 1.x API family (1.1.x at baseline; **1.7.x from Phase 2, see IROH-012**); the implementation lockfile pins exact versions used by a release. | **Required** |
| IROH-002 | Use one Iroh `Endpoint` per TurnNet networking runtime/process where practical and multiplex TurnNet peer connections through it. | **Required** |
| IROH-003 | Use a TurnNet-owned ALPN for protocol selection. V2 major ALPN is conceptually `turnnet/2`. | **Required** |
| IROH-004 | Use Iroh `EndpointId`/`EndpointAddr` as transport identity/addressing, not as canonical TurnNet `peer_id`. | **Required** |
| IROH-005 | Use QUIC reliable streams for TurnNet control and state traffic. QUIC datagrams are not required for V2 gameplay semantics. | **Required** |
| IROH-006 | Use Iroh direct connection establishment, path migration, and relay fallback in Internet mode rather than implementing WebRTC/ICE/STUN/TURN. | **Required** |
| IROH-007 | Use Iroh mDNS address lookup for local-LAN endpoint discovery/address resolution with no relay/outside Internet requirement. | **Required** |
| IROH-008 | Do not depend on Iroh `unstable-custom-transports` in V2. Google Nearby and Wi-Fi Aware remain native `PeerLink` adapters until the Iroh custom-transport API is stable enough for an explicit future decision. | **Required** |
| IROH-009 | Iroh path changes (direct ↔ relay, Wi-Fi ↔ cellular where the connection survives) are transport events, not TurnNet host changes or game-state changes. | **Required** |
| IROH-010 | Android wrappers notify Iroh of relevant OS network changes and initialize required Android/JNI networking context before constructing the endpoint. | **Required** |
| IROH-011 | Internet invite creation waits for/validates usable remote dialing information from the Iroh endpoint; Local LAN must not wait for Internet/relay readiness. | **Required** |

## 5. Same-room transport decisions

| ID | Decision | Status |
|---|---|---|
| ROOM-001 | Google Nearby Connections is the first same-room transport. | **Required** |
| ROOM-002 | Nearby uses `P2P_CLUSTER` by default for small 2-8 player sessions. `P2P_STAR` is fallback experimentation only if measured device/performance issues justify it. | **Required** |
| ROOM-003 | Wi-Fi Aware/NAN is attempted when Nearby is unavailable, unsupported, permission-blocked, or fails. | **Required** |
| ROOM-004 | Wi-Fi Aware must be treated as direct nearby P2P, not as same-router LAN networking. | **Required** |
| ROOM-005 | Feature-detect OS/hardware/security capabilities at runtime and fail gracefully. | **Required** |
| ROOM-006 | Android-to-Android same-room reliability has higher V2 release priority than cross-platform interoperability, while Android↔iOS should be supported where current platform SDK/device capabilities permit it. | **Required** |

## 6. Local-LAN Iroh decisions

| ID | Decision | Status |
|---|---|---|
| LAN-001 | Same-Wi-Fi/LAN gameplay uses Iroh QUIC, replacing the V1 custom TCP data transport. | **Required** |
| LAN-002 | `LOCAL_LAN` disables relay use and must not require outside Internet access. | **Required** |
| LAN-003 | Iroh mDNS address lookup is the default endpoint discovery/address-resolution mechanism on the local network. | **Required** |
| LAN-004 | TurnNet performs a small application-level session probe/advertisement over its ALPN so local endpoint discovery is not confused with session membership. | **Required** |
| LAN-005 | LAN isolation/captive/router policy failures are surfaced as connectivity diagnostics, not protocol failures. | **Required** |
| LAN-006 | Manual invite/deep-link/QR join may additionally be supported on LAN, but automatic local discovery is the normal UX. | **Required** |

## 7. Internet Iroh decisions

| ID | Decision | Status |
|---|---|---|
| NET-001 | Internet gameplay uses Iroh QUIC. V1 WebRTC DataChannel, ICE, STUN, TURN, and manual offer/answer signaling are removed. | **Required** |
| NET-002 | Prefer direct connectivity. Permit encrypted relay forwarding when direct connectivity cannot be maintained. | **Required** |
| NET-003 | Relay configuration is injectable. TurnNet must not hard-code one relay vendor. | **Required** |
| NET-004 | Relay infrastructure is connectivity infrastructure only. It is not authoritative, does not store game state, and is not a matchmaking/account backend. | **Required** |
| NET-005 | Production deployments should be able to use dedicated/custom relay maps. Development may use Iroh defaults. | **Required** |
| NET-006 | For 2-8 Internet peers, maintain an Iroh control connection between every peer pair when feasible. Maximum full mesh is 28 pairwise connections at 8 players. | **Required** |
| NET-007 | Reuse one QUIC connection per peer pair and multiplex TurnNet streams rather than creating a separate transport connection for every message category. | **Required** |
| NET-008 | For production relay high availability, multiple geographically separated configured relays are recommended operationally; this is not a TurnNet wire-protocol requirement. | **Required** |

## 8. Invites and discovery

| ID | Decision | Status |
|---|---|---|
| INV-001 | `TurnNetInvite` is the public invite abstraction. Raw Iroh tickets are never the complete TurnNet authorization mechanism. | **Required** |
| INV-002 | Internet `TurnNetInvite` wraps Iroh endpoint dialing information plus TurnNet session metadata and an unpredictable join capability. | **Required** |
| INV-003 | QR, deep link, shared text, file, and imported image are presentation methods for the same invite object. | **Required** |
| INV-004 | Initial Internet join is one-way from a user perspective: host shares an invite; client dials host. There is no answer QR or manual offer/answer exchange. | **Required** |
| INV-005 | Because Iroh tickets/addresses can be reusable and contain network addressing information, TurnNet join capabilities may expire or be revoked by the host; applications must treat invites as sensitive bearer material. | **Required** |
| INV-006 | Same-room and LAN discovery advertisements must not contain reconnect secrets, private game state, or other long-lived credentials. | **Required** |

## 9. Identity, routing, and membership

| ID | Decision | Status |
|---|---|---|
| ID-001 | `session_id`: random 128-bit identifier, stable for the session across migration. | **Required** |
| ID-002 | `peer_id`: random 128-bit TurnNet session identity, stable across reconnect and independent of transport identity. | **Required** |
| ID-003 | `join_order`: assigned exactly once by the authoritative host that admits the peer, using a session-monotonic `next_join_order`; values are never reused. | **Required** |
| ID-004 | `term`: monotonically increasing host-generation number. | **Required** |
| ID-005 | `state_version`: monotonically increasing game-state version; advances once per accepted game-state commit. | **Required** |
| ID-006 | `membership_epoch`: monotonically increasing committed roster generation; advances only for committed membership changes. | **Required** |
| ID-007 | `commit_index`: monotonically increasing authoritative session-commit sequence covering game-state and membership commits, giving V2 a single total order for committed session history. | **Required** |
| ID-008 | `message_id`: unique protocol-message identifier for message-level idempotency. | **Required** |
| ID-009 | `action_id`: unique logical game-action identifier stable across retries, reconnect, and host migration. | **Required** |
| ID-010 | Connectivity/presence state is separate from committed membership. Temporary disconnect does not by itself advance `membership_epoch`. | **Required** |
| ID-011 | Current Iroh `EndpointId`/addressing or native transport route is mutable routing metadata bound to a `peer_id` by authenticated session protocol. Route changes do not by themselves change membership. | **Required** |
| ID-012 | Device name, IP address, Bluetooth address, phone number, account name, and Iroh `EndpointId` are not canonical TurnNet peer identity. | **Required** |
| ID-013 | `next_join_order` is committed/recoverable session metadata so later hosts can admit peers without reusing join-order values. | **Required** |

## 10. Authoritative state and commit chain

| ID | Decision | Status |
|---|---|---|
| STATE-001 | The host is the only peer allowed to commit authoritative game/session state in a healthy term. | **Required** |
| STATE-002 | Every accepted game action produces a full logical authoritative game-state commit in V2; delta-only/event-sourcing replication is not the baseline. | **Required** |
| STATE-003 | Every authoritative commit references the previous commit hash and advances `commit_index`, creating a verifiable branch chain for convergence and conflict detection. | **Required** |
| STATE-004 | `logical_state_hash` identifies the canonical logical game state for a commit. Trusted-full-replication peers can independently verify it. Hidden-information peers may only receive it as committed metadata. | **Required** |
| STATE-005 | `representation_hash` hashes the concrete public/private/recovery representation delivered to a particular peer and is distinct from `logical_state_hash`. | **Required** |
| STATE-006 | `commit_hash` binds previous commit hash, commit index, term, state version, membership epoch, roster digest, logical-state hash, host identity, `next_join_order`, migration-eligibility digest/policy metadata, and committed action/membership metadata. | **Required** |
| STATE-007 | All surviving peers retain enough latest commit metadata, state/recovery material, and action-deduplication information to determine migration eligibility under the configured policy. | **Required** |
| STATE-008 | State hashes are for integrity/convergence/branch detection; they do not provide secrecy, authentication, or malicious-host protection by themselves. | **Required** |

## 11. Action idempotency

| ID | Decision | Status |
|---|---|---|
| ACT-001 | Retrying one logical action must reuse the same `action_id`; `message_id` may change. | **Required** |
| ACT-002 | A committed `action_id` must never commit twice, including after reconnect or host migration. | **Required** |
| ACT-003 | Migration-capable recovery material retains the committed action-ID set/history required to preserve idempotency. Default V2 may retain all committed action IDs for the active session because the target is small turn-based games. | **Required** |
| ACT-004 | Any future action-ID compaction scheme must prove that replay of a pre-compaction action cannot create a second logical commit. | **Required** |

## 12. Hidden-information and migration eligibility

| ID | Decision | Status |
|---|---|---|
| PRIV-001 | The core supports a pluggable state-visibility/recovery policy. | **Required** |
| PRIV-002 | Trusted full replication remains the default/simple policy. | **Required** |
| PRIV-003 | Public + per-peer private state and authenticated-encrypted recovery envelopes must be representable. | **Required** |
| PRIV-004 | `migration_eligible` is distinct from `host_capable`: a peer may be technically able to host but unable to reconstruct the authoritative hidden state. | **Required** |
| PRIV-005 | Host election considers only peers that are both `host_capable` and `migration_eligible` for the latest commit. | **Required** |
| PRIV-006 | The committed state metadata exposes enough eligibility information for all peers to make the same deterministic election decision without revealing unauthorized private state. | **Required** |
| PRIV-007 | Commitment/threshold/secret-sharing schemes remain optional advanced strategies; V2 architecture must not preclude them. | **Required** |

## 13. Host migration and fencing

| ID | Decision | Status |
|---|---|---|
| HM-001 | Host migration is mandatory for all 2-8 player session sizes. | **Required** |
| HM-002 | Election eligibility requires committed membership, latest verifiable commit, current membership epoch, `host_capable = true`, and `migration_eligible = true`. | **Required** |
| HM-003 | Among equally eligible reachable peers, lowest `join_order` wins deterministically. | **Required** |
| HM-004 | Successful migration advances `term`. | **Required** |
| HM-005 | A new host claim references the exact base `commit_index` and `commit_hash` from which the new term resumes. | **Required** |
| HM-006 | Default casual policy may activate a new host when at least two session members including the candidate are mutually reachable/acknowledging; majority quorum is not required. | **Required** |
| HM-007 | Because the casual policy cannot prevent every network-partition split brain, V2 requires conflict detection/fencing. If incompatible authority branches are observed, stop accepting gameplay commits and surface `AuthorityConflict`/`SessionInterrupted`; do not silently merge divergent game state. | **Required** |
| HM-008 | A higher term is not sufficient to overwrite a locally known incompatible committed branch. The proposed base commit must be reconcilable with the local commit chain. See HM-012 for the unacknowledged orphan-tail exception. | **Required** |
| HM-009 | A returning former host with an old term rejoins as a non-host after synchronizing to current authority. | **Required** |
| HM-010 | Graceful host leave uses explicit authority transfer when another eligible peer exists. | **Required** |

## 14. Transport-specific migration

| ID | Decision | Status |
|---|---|---|
| MIG-001 | In Iroh modes, surviving peer-to-peer QUIC control connections are reused for election and rerouting; no QR rescan or WebRTC renegotiation is required. | **Required** |
| MIG-002 | In `INTERNET`, peers distribute current Iroh route information to the roster so surviving peers can dial one another if an existing QUIC connection is absent. | **Required** |
| MIG-003 | In `LOCAL_LAN`, mDNS continues to provide local endpoint addressing; the elected host updates TurnNet session-advertisement role metadata if the session remains joinable. | **Required** |
| MIG-004 | In `SAME_ROOM`, the elected host advertises the existing `session_id` under the new term and peers reconnect as required by Nearby/Wi-Fi Aware. | **Required** |

## 15. Protocol

| ID | Decision | Status |
|---|---|---|
| PROTO-001 | Use a versioned binary TurnNet control protocol; Protocol Buffers remains the V2 recommendation. | **Required** |
| PROTO-002 | TurnNet major version is also represented by Iroh ALPN for Iroh transports. | **Required** |
| PROTO-003 | Unknown optional fields are ignored where compatible; incompatible major versions reject cleanly. | **Required** |
| PROTO-004 | Every inbound message is size-checked before allocation/decoding and validated for session, sender binding, term, membership, and state/commit context as applicable. | **Required** |
| PROTO-005 | Iroh transport authentication of `EndpointId` does not replace TurnNet join/reconnect authorization. | **Required** |
| PROTO-006 | V1 `SIGNALING_RELAY` is removed. Iroh owns Internet dialing/path establishment. | **Required** |

## 16. Recovery

| ID | Decision | Status |
|---|---|---|
| REC-001 | Public SDK exposes `export_recovery_blob()` and `restore_session(...)` or equivalent. | **Required** |
| REC-002 | Recovery blob is opaque, versioned, and may contain session/peer IDs, join order, current known term/commit metadata, reconnect capability, last-known peer routes, dedupe material, and visibility-policy recovery material. | **Required** |
| REC-003 | The application chooses persistence and must use secure platform storage when the blob contains secrets. **Exception for browsers: REC-014.** | **Required** |
| REC-004 | Canonical TurnNet identity is recoverable even if a process restart creates a new Iroh `EndpointId`; authenticated reconnect may rebind transport routing to the existing `peer_id`. | **Required** |
| REC-005 | Persisting an Iroh endpoint private key is optional, not required by TurnNet V2. | **Required** |

## 17. Reliability and lifecycle

| ID | Decision | Status |
|---|---|---|
| REL-001 | All timers are configurable; V1 defaults remain the initial V2 baseline unless measurements justify changes. | **Required** |
| REL-002 | Temporary connection loss pauses/reroutes/resynchronizes rather than immediately ending a turn-based session. | **Required** |
| REL-003 | Mobile backgrounding/OS suspension can interrupt connectivity; surface `SessionInterrupted` and never promise indefinite background networking. | **Required** |
| REL-004 | Iroh path migration that preserves a QUIC connection is not treated as session reconnect. It may emit diagnostics such as direct/relay/path changes. | **Required** |

## 18. Framing and payload policy

| ID | Decision | Status |
|---|---|---|
| FRAME-001 | Game action/state serialization and logical payload size remain application-defined. | **Required** |
| FRAME-002 | TurnNet enforces safe hard limits for control messages and exposes configurable limits/backpressure for game payloads. | **Required** |
| FRAME-003 | Iroh QUIC handles transport segmentation; TurnNet still length-frames protocol envelopes on streams and validates declared sizes before allocation. | **Required** |
| FRAME-004 | Native Nearby/Wi-Fi Aware adapters obey their platform hard limits and may use TurnNet fragmentation/reassembly below the game adapter where required. | **Required** |

## 19. Simulated transport and tests

| ID | Decision | Status |
|---|---|---|
| TEST-001 | Deterministic `SimulatedPeerLink`/discovery infrastructure remains a V2 prerequisite before production transport work. | **Required** |
| TEST-002 | Simulation covers latency, jitter, loss, duplication, reordering, disconnect, reconnect, host death, delayed old-term traffic, process recovery, and network partitions. | **Required** |
| TEST-003 | V2 adds explicit split-brain/conflicting-branch tests and hidden-state migration-eligibility tests. | **Required** |
| TEST-004 | Iroh test matrix covers no-Internet LAN, direct Internet path, relay-only fallback, direct↔relay path changes, network changes, endpoint route refresh, process restart/rebind, and 8-player full mesh. | **Required** |
| TEST-005 | Same-room test matrix covers Nearby and Wi-Fi Aware join/reconnect/migration and graceful unsupported-device behavior. | **Required** |

## 20. Explicit V2 non-goals

- Browser hosting, and browser play in the `LOCAL_LAN` and same-room profiles (joining `INTERNET` games from a browser is in scope since PLAT-002).
- Dedicated matchmaking backend.
- Account/login service.
- Cloud-authoritative game state.
- WebRTC, ICE, STUN, or TURN implementation inside TurnNet.
- Event sourcing/delta-only replication as the default state model.
- Rollback netcode.
- Real-time action/FPS latency semantics.
- Library-level turn timers, simultaneous-move rounds, or other time-based game features.
- Quiz/trivia, party, real-time or high-graphics games as design targets.
- Serious malicious-host cheat prevention.
- Cryptographically fair randomness protocol.
- Automatic cross-family racing between Nearby/Wi-Fi Aware and Iroh.
- Dependence on Iroh unstable custom transports.
- Guaranteed uninterrupted networking while mobile apps are suspended/force-killed.
- Voice/video chat.

## 21. V1 decisions explicitly superseded

| V1 decision | V2 replacement |
|---|---|
| LAN mDNS/Bonjour + custom TCP | Iroh QUIC + Iroh mDNS address lookup in `LOCAL_LAN`. |
| WebRTC DataChannel Internet transport | Iroh QUIC in `INTERNET`. |
| ICE/STUN/TURN policy | Iroh direct connectivity/hole punching + configurable relay fallback. |
| Manual non-trickle offer/answer | One-way `TurnNetInvite` bootstrap wrapping Iroh dialing information and a TurnNet join capability. |
| WebRTC `SIGNALING_RELAY` peer-mesh construction | Direct Iroh peer dialing using distributed route information; `SIGNALING_RELAY` removed. |
| State/hash language that implied one hash for all peer representations | Separate `logical_state_hash`, per-peer `representation_hash`, and chained `commit_hash`. |
| Election based on latest state + membership + host capability | Adds `migration_eligible`, `commit_index`, `commit_hash`, and branch compatibility. |
| `join_order` assigned by initial host | Assigned once by whichever authoritative host admits the peer, from committed monotonic `next_join_order`. |

## 22. AI implementation guardrails

A coding agent working on V2 must obey these rules unless a newer decision record changes them:

1. Do not add game-specific rules to the networking core.
2. Do not require a particular game engine.
3. Do not reintroduce WebRTC, STUN, TURN, or custom LAN TCP as parallel V2 transports without an explicit architecture change.
4. Do not expose raw Iroh APIs as the public TurnNet SDK contract.
5. Do not use Iroh `EndpointId` as TurnNet `peer_id`.
6. Do not depend on Iroh unstable custom transports for Same Room mode.
7. Do not treat Iroh path migration as TurnNet host migration.
8. Do not let temporary disconnect mutate committed roster membership.
9. Do not reuse `join_order` values.
10. Do not retry a logical game action with a fresh `action_id`.
11. Do not accept stale-term authority.
12. Do not accept a higher-term authority claim if its base commit conflicts with the known commit chain.
13. Do not elect a peer unless `host_capable && migration_eligible` and it has/reconciles to the latest committed head.
14. Do not silently merge divergent split-brain game state.
15. Do not assume identical peer payload hashes in hidden-information games.
16. Do not put reconnect secrets or private state into discovery advertisements.
17. Do not make relay infrastructure authoritative or store game state there.
18. Keep relay configuration vendor-neutral and injectable.
19. Keep `LOCAL_LAN` functional with relay and outside Internet disabled.
20. Keep Same Room functional without a shared Wi-Fi network where the selected native technology supports it.
21. Preserve the deterministic simulated fault suite as the primary correctness gate for session semantics.
22. Update all affected Markdown V2 documents when architecture changes.

## 23. External Iroh baseline references

These references document the external networking substrate assumed by this V2 decision set. They are implementation references, not substitutes for TurnNet's own protocol specification.

- Iroh crate / connection model: https://docs.rs/iroh/1.1.0/iroh/
- Iroh `Endpoint`: https://docs.rs/iroh/1.1.0/iroh/endpoint/struct.Endpoint.html
- Iroh `EndpointAddr`: https://docs.rs/iroh/1.1.0/iroh/struct.EndpointAddr.html
- Iroh tickets: https://docs.iroh.computer/concepts/tickets
- `iroh-tickets`: https://docs.rs/iroh-tickets/1.0.0/iroh_tickets/
- Iroh mDNS address lookup: https://docs.rs/iroh-mdns-address-lookup/0.4.0/iroh_mdns_address_lookup/
- Iroh relay deployment guidance: https://docs.iroh.computer/iroh-services/relays/managed

## 24. Phase 1 implementation clarifications (2026-10-02)

These decisions resolve points the V2 baseline left open. They were agreed before Phase 1 implementation; rationale and detail are in `Phase1_Implementation_Plan.md` §2 (plan IDs in brackets). Wire and hash encodings are normative in `protocol.md`.

| ID | Decision | Status |
|---|---|---|
| PROTO-007 | All TurnNet hashes (`logical_state_hash`, `representation_hash`, `roster_hash`, `migration_eligibility_digest`, `reconnect_verifier`, `commit_hash`) use BLAKE3 `derive_key` with per-purpose context strings and the canonical encodings in `protocol.md`. [C-2] | **Required** |
| PROTO-008 | The envelope's message type is the protobuf `oneof body`; an unset or unknown body is an unknown message type. [C-19] | **Required** |
| ARCH-010 | The Rust session core is a sans-IO deterministic state machine with injected clock and randomness; async runtimes live only in runtime/transport crates. [C-3] | **Required** |
| JOIN-001 | Admission is gated by an app-controlled `joinable` flag and `roster_size < max_players`; the core has no lobby/game-started phase. [C-5] | **Required** |
| REL-005 | When a member stays unreachable past `reconnect_grace_period`, the core emits an event only; removal requires an explicit app-initiated `MEMBER_REMOVE` commit. [C-6] | **Required** |
| HM-011 | If no other member is reachable for migration, the peer enters `INTERRUPTED`, keeps accepting reconnects, and ends the session (`NO_SURVIVORS`) if nobody returns within `reconnect_grace_period`. [C-7] | **Required** |
| HM-012 | A returning former host may discard commits that it authored and that no other peer acknowledged, rolling back to the new term's base, and must emit a diagnostic. Commits acknowledged or held by any other peer are never discarded; divergence there is fenced per HM-007/HM-008. [C-13] | **Required** |
| ACT-005 | Mismatched `expected_state_version` in `ACTION_SUBMIT` is handled by a configurable policy whose default is reject (`STALE_CONTEXT`). [C-8] | **Required** |
| ACT-006 | The committed `action_id` set is derived from the retained commit chain (each `GAME_ACTION` commit binds its `committed_action_id`). [C-14] | **Required** |
| STATE-009 | Every peer retains all commit metadata for the session and the full state representation for the head commit only. [C-10] | **Required** |
| PRIV-008 | Commit metadata carries the sorted migration-eligible peer list; `migration_eligibility_digest` is its hash. [C-15] | **Required** |
| REC-006 | The admitting host issues each peer a random 256-bit reconnect secret; the committed roster stores only its `reconnect_verifier`, so any later host can authenticate reconnects. [C-11] | **Required** |
| INV-007 | Join capabilities are host-local and are not replicated; invites issued by a previous host are invalid after migration. [C-16] | **Required** |

## 25. Scope and process clarifications (2026-12-19)

Agreed with the project owner. `CLAUDE.md` at the repository root carries the working rules for coding agents.

| ID | Decision | Status |
|---|---|---|
| SCOPE-008 | Reference games are card games, Ludo, tic-tac-toe, chess-like games, and turn-based games very similar to them. Quiz/trivia, party, real-time and high-graphics games are not targets. Where generality costs simplicity or network speed, choose simplicity and speed. | **Required** |
| SCOPE-009 | TurnNet has no turn timers, simultaneous-move rounds, or other time-based game features. Games that want them implement them in game code. | **Required** |
| SCOPE-010 | Confirmed owner decisions, not candidates for removal: the three play profiles (MODE-001 to MODE-003); host migration including split-brain fencing and hidden-state recovery (SCOPE-006, HM-*, PRIV-*); state payload limits of 1 MiB default and 16 MiB hard cap. | **Required** |
| PROC-001 | Before implementing, ask the project owner, with options and a recommendation, about any choice that adds, removes or narrows a feature, genre, transport or platform; changes the public API, wire protocol or an architecture decision; trades simplicity against generality; adds a dependency or infrastructure; or deviates from the milestone plan. Record the answer in these docs in the same change. | **Required** |
| PROC-002 | The owner reviews through tests and docs, not code. Every behavior change ships with tests (simulator at 2, 4 and 8 players over several seeds, failure paths included), and each change summary states what was and was not tested. | **Required** |
| TEST-006 | When Phase 1 is complete, raise Docker-based multi-process simulation (one container per peer at 2, 4 and 8 peers, network faults via `tc netem`, container kill/restart) with the owner before Phase 2 transport work. It needs owner approval per PROC-001. | **Required** |

## 26. Host migration clarifications (2026-12-19, M6)

Agreed with the project owner before M6 was implemented; detail in `Phase1_Implementation_Plan.md` ("M6 decisions", D9–D10) and `protocol.md` §3.8.

| ID | Decision | Status |
|---|---|---|
| HM-013 | An election candidate must already hold the migration base (the highest compatible head among the reachable members' views). Among reachable, active, `host_capable`, migration-eligible members at the base, the lowest `join_order` wins. Candidates never fetch state before proposing; behind members catch up from the new host after activation. Reason: under hidden-information policies no other member can hand a behind candidate the state without leaking private data. [D9] | **Required** |
| ACT-007 | Refines ACT-005. Under the reject policy an action is stale when `expected_state_version` differs from the head's, or when the commit that produced the head's state version has a term above `expected_term`. Membership commits and a host change with an unchanged game state do not make an action stale. [D10] | **Required** |
| HM-014 | A host after the session's first term re-sends `HOST_ANNOUNCE` with its term's base to a member that sends an older term, recovers from `Degraded`, or has not confirmed (`HOST_ACK` or `STATE_ACK`) that it follows this host; at most once per heartbeat interval per member. This is how a returning former host and the sides of a healed split meet the current authority and follow or fence (HM-007, HM-008, HM-012). | **Required** |
| HM-015 | A peer's authority term can be above its head commit's term: a new host's term starts at its announcement, with no fabricated commit (Spec §21.1). Envelopes carry the current authority term. | **Required** |

## 27. Reconnect, recovery and lifecycle clarifications (2026-12-20, M7)

Agreed with the project owner before M7 was implemented; detail in `Phase1_Implementation_Plan.md` ("M7 decisions", D11–D15) and `protocol.md` §3.9.

| ID | Decision | Status |
|---|---|---|
| REL-007 | `Lifecycle::Background` makes the device not `host_capable`. A backgrounded host keeps its role; if it goes silent the members elect a successor and it follows on return. `SessionInterrupted` is raised when a backgrounded device has no links left. [D12] | **Required** |
| REL-006 | A device that cannot get back to a working host ends after `reconnect_grace_period`: `SessionEnded{NoSurvivors}` if it is `Interrupted` (an election found no other member, C-7), `SessionEnded{ReconnectFailed}` if it is still `Reconnecting` or its host refused its reconnect secret. The app may restore from a saved blob later. [D13] | **Required** |
| JOIN-002 | A `JOIN_REQUEST` retry for a candidate the host admitted but never heard from, from the same transport identity, gets the same `JOIN_ACCEPT` again (same secret and join order) instead of `PEER_ID_CONFLICT`. The host keeps that secret in memory only until the member is first heard from. [D14] | **Required** |
| REC-007 | The app gets the recovery blob on demand (`export_recovery_blob`); there is no blob-changed event. [D15] | **Required** |

Derived during M7 without a question, then accepted by the owner on 2026-12-20 (see the Plan's "M7 as built"):

| ID | Decision | Status |
|---|---|---|
| REC-008 | A former host restored from its blob while other members are active does not resume authority: its blob may be older than what it last committed. It reconnects with `RECONNECT_HELLO{mesh=false}` to every member. A member whose own host sends that elects at once, with the restarted host as a voter (it may win again, in a new term). A former host that was alone resumes hosting in its term. | **Required** |
| REC-009 | Lost member links are redialed by the newer member of the pair (higher `join_order`), at once and then every one to four heartbeat intervals, for as long as the other is an active member. A restored device dials everyone until it is linked to its host. If both links of a simultaneous dial authenticate to the same transport identity, both sides keep the one dialed by the lower `peer_id`. | **Amended** by REC-013, NET-014 (counts in redial intervals) |
| REC-010 | `RECONNECT_HELLO{mesh=false}` asks to be taken back by the host. The host accepts and rebinds the route (`route_generation` + 1, `PEER_ROUTE_UPDATE` to all); a member following a linked host answers `NOT_AUTHORITY` with that host's route (C-18); any other member accepts it as a member link so the two can elect (C-7). `RECONNECT_ACCEPT` carries no commits; catch-up uses `HOST_ANNOUNCE` and `STATE_SYNC_RESPONSE`. | **Required** |
| REC-011 | `PEER_ROUTE_UPDATE` is accepted from the current host or from the peer itself, and replaces a stored route only with a higher generation. A route proven by an authenticated link also replaces it. | **Required** |
| ACT-008 | A client that gets `ACTION_REJECT{NOT_AUTHORITY}` keeps the action pending; it goes to the real host after `HostChanged`. The app never sees `ActionRejected{NotAuthority}`. | **Required** |

## 28. Soak findings and test clarifications (2026-12-20, M8)

Agreed with the project owner before or during M8; detail in `Phase1_Implementation_Plan.md` ("M8 decisions", D16–D23) and `protocol.md` §3.8. **Renumbering:** the M7 lifecycle decision was listed as REL-005 in §27, an ID already used in §24 (grace expiry, C-6); it is now **REL-007**. Nothing else changed.

| ID | Decision | Status |
|---|---|---|
| TEST-007 | The Phase 1 soak is a set of `--ignored` simulator tests run in release mode before a milestone is reported done (1 000 randomized fault schedules, 1 000 restart chains, 1 001 reordering runs); no CI job. [D17] | **Required** |
| TEST-008 | The simulator generates random fault schedules per seed (moves, kills, restarts from the blob, partitions, silent splits, lifecycle flips, loss/duplication/reordering). Every failing seed becomes a regression case in the normal run. [D18] | **Required** |
| TEST-009 | The simulator can reorder frames (`Faults::reorder_per_mille`). Reordering is outside the `PeerLink` contract; tests with it check safety, not liveness. [D20] | **Required** |
| HM-016 | Each device remembers the highest term seen on any authenticated member link (the term floor). An election candidate proposes a term above both its own term and that floor, so two elections that never heard of each other cannot both win the same term. No wire change. [D21, owner-approved] | **Required** |
| HM-017 | A fenced device repeats its `AUTHORITY_CONFLICT` notice to every linked member once per heartbeat interval, in place of the heartbeat, so a notice lost in a split is sent again. [D22] | **Required** |
| HM-018 | A host that receives `STATE_SYNC_REQUEST` from a member whose head is not on the host's chain fences the session (`SameIndexDifferentHash`) instead of ignoring the request. [D23] | **Required** |
| PROTO-009 | Each receiver keeps a bounded window of recent `message_id`s per sender (default 4 096) and drops repeats. Correctness never depends on it: exactly-once actions come from the commit chain (ACT-006). Recorded late in M8 from the Plan's derived choices. [C-17] | **Required** |

Plan clarifications C-1 (Phase 1 scope), C-4 (toolchain), C-9 (repository layout) and C-12 (edition and licence) are project setup, not product or protocol decisions, and stay in the Plan only. Every other C-item is recorded here (§24, §28) or in protocol.md (C-18: REC-010).

## 29. Roadmap after Phase 1 (2026-12-20)

Agreed with the project owner after Phase 1 (M1–M8) was merged. These decisions change only the **order** of the work in Implementation Spec §64 and AI Context §36. No profile, platform or feature is removed or narrowed: SCOPE-003 and SCOPE-010 still hold, and Internet play, iOS and same-room play are all still built in V2.

| ID | Decision | Status |
|---|---|---|
| ROAD-001 | **Phones first, over the same Wi-Fi.** The first game targets phones on a shared Wi-Fi network (`LOCAL_LAN`). The order after Phase 1 is: Phase 2 (Iroh core transport) → Phase 3 (Local LAN) → Phase 5 limited to Android and `LOCAL_LAN` (C ABI, Android Iroh/JNI and network lifecycle, Android LAN device tests) → Phase 4 (Internet) → the rest of Phase 5 (iOS, Internet device matrix) → Phase 6 (same room) → Phase 7 (hardening). Chosen over same-room-first (Nearby before Iroh: Android-centric, testable only on devices, Iroh still needed later) and over the original order (Internet before any phone build). **Amended by ROAD-004 (2026-12-21): Internet comes before Android.** | **Amended** |
| ROAD-002 | **Android is the first phone platform.** The first SDK build is the Kotlin wrapper over the C ABI. iOS follows in the rest of Phase 5; it needs a Mac with Xcode, which the dev machine (Linux) is not. Consistent with ROOM-006. | **Required** |
| TEST-010 | **Docker harness before Phase 2** (refines TEST-006, owner-approved). The owner installs Docker on the dev machine (it needs administrator rights). Before Phase 2 code, the harness is built: one container per peer at 2, 4 and 8 peers on a Docker network, `tc netem` latency, loss and partitions, and container kill/restart, with a smoke test proving the harness itself works. Multi-process TurnNet tests run in it from the first Phase 2 step that links peers over Iroh. No test-only transport is built (Spec §64 still forbids a custom LAN TCP transport). | **Required** |
| TEST-011 | **Real devices.** The owner has two or more Android phones for real-device tests from Phase 5 (Android LAN). Until a Mac and iPhones are available, iOS is untested and every summary says so. **Refined by TEST-015 (2026-12-22): a Mac and an iPhone are available.** | **Required** |

**TEST-010 as built (2026-12-20):** `docker/` holds the harness (`lib.sh`), a placeholder peer image and a smoke test (`smoke.sh`), documented in `docker/README.md`. The smoke test passes at every count from 2 to 8. Deviation: partitions and cut links use blackhole routes inside each container, not `tc netem` (netem shapes one interface and cannot cut one peer pair); netem is used for latency and loss. Partial loss and jitter are not checked exactly, being random.

Still open (to be asked before the work that needs them, per PROC-001): ~~whether TurnNet ships a ready-made driver loop with the transport~~ (answered: API-001, §30); whether the simulator should run an app's own `GameAdapter` (revisits Plan D19); when the wire and hash encodings are frozen and how installs with different protocol versions are handled.

## 30. Phase 2 and 3 planning (2026-12-20)

Agreed with the project owner before the Phase 2 code; detail in `Phase2_3_Implementation_Plan.md` §2.

| ID | Decision | Status |
|---|---|---|
| IROH-012 | Phase 2 uses **Iroh 1.7.x** (the current stable release), not 1.1.x; amends IROH-001. The workspace `rust-version` rises from 1.85 to 1.91, which Iroh 1.7 needs. `iroh-mdns-address-lookup` 0.6.x is the mDNS crate (works with Iroh 1.x). Chosen over staying on 1.1.x, which would need an upgrade before shipping. [Q1] | **Required** |
| API-001 | **TurnNet ships the driver loop** as a public async runtime crate (`turnnet-iroh`): it owns the Iroh endpoint, runs `SessionCore`, its timers and the game adapter, and gives the app a session handle with commands and an event stream. Games and the Android wrapper never write the loop. Chosen over shipping only an Iroh `PeerLink`. Resolves the §29 open item. [Q2] | **Required** |
| STREAM-001 | **State transfer streams are built in Phase 2** (Spec §12.2, step 21): a large state goes on its own QUIC stream announced by `STATE_TRANSFER_BEGIN`; small states stay inline on the control stream. Chosen over deferring them to Phase 7. The exact design is proposal P-4 of the Phase 2–3 plan, which needs owner approval before M12. [Q3] | **Required** |
| ROAD-003 | **One plan covers Phases 2 and 3** (Iroh transport and Local LAN), ending with desktop processes that discover each other and play on a LAN with no Internet, tested in-process and in Docker. Android (Phase 5 for `LOCAL_LAN`, ROAD-001) gets the next plan. [Q4] | **Required** |
| PLAN-P2-001 | The owner approved the Phase 2–3 plan's proposals **P-1 to P-6** as written (runtime API with one session per runtime; `IrohAddress` route encoding in `turnnet.proto`; `Input::LocalRouteChanged`; state streams in the core with `Output::SendStream`/`Input::StreamFrame` and `state_transfer_timeout`; only advertising hosts publish on mDNS with a `turnnet/2` tag; Docker scenarios run before a milestone is reported done, outside `cargo test`). | **Required** |

Derived during M11 without a question, then accepted by the owner on 2026-12-20 (see the Phase 2–3 Plan's "M11 as built"):

| ID | Decision | Status |
|---|---|---|
| REC-012 | After its own route changes (P-3), a device dials every member it has no link to, whatever the join order, until a new link to that member is authenticated, and sends its own `PEER_ROUTE_UPDATE` once on that first new link. The host passes a member's own route update on to the other members, and rebinds a member's route on `RECONNECT_HELLO` when the address differs, not only when the transport identity does. A device's own route generation counts up from the `assigned_route_generation` of its host's last `RECONNECT_ACCEPT`. Refines REC-009 to REC-011; no wire change. Found by the simulator: without these, a member that missed the update (it had no link at the time, or the update was lost with a breaking link) kept the old address and, being the newer of the pair, could never reach the mover again. | **Required** |


Agreed with the owner before M14 (2026-12-20; Phase 2–3 Plan §2, "M14 questions"):

| ID | Decision | Status |
|---|---|---|
| LAN-007 | **TurnNet's own mDNS service name.** Advertising hosts publish under the DNS-SD service `turnnet-v2` (record `<endpoint-id>._turnnet-v2._udp.local`), not under Iroh's default `irohv1` with a `turnnet/2` user-data tag. Endpoints of other Iroh apps never reach TurnNet, so no probes are spent on them, and the user-data slot stays free. Refines P-5 / PLAN-P2-001; mDNS still carries no session data (INV-006). [M14-A] | **Required** |
| API-002 | **No new runtime methods for discovery.** A game discovers with `TurnNetRuntime::idle_session()` and the existing `Command::StartDiscovery` / `Command::JoinDiscovered`, reading `SessionEvent::SessionDiscovered` / `SessionLost`. The `discover()` / `join_discovered()` methods of the P-1 sketch are not added. [M14-B] | **Required** |
| LAN-008 | **mDNS finds sessions; routes dial them.** The mDNS lookup is used only to find endpoints. It is not registered as the Iroh endpoint's address resolver: every dial uses the addresses in the route the core gives, and route changes stay with REC-012. Narrows how LAN-003's "address resolution" is met: the address comes from mDNS once, into the route. [M14-C] | **Required** |
| DEP-M14 | `futures-core` is a direct dependency of `turnnet-iroh`, only to read the mDNS event stream. It was already in `Cargo.lock` through Iroh. [M14-D] | **Required** |

Derived during M15 without a question, then accepted by the owner on 2026-12-21 (see the Phase 2–3 Plan's "M15 as built"):

| ID | Decision | Status |
|---|---|---|
| HM-019 | **A live host calls off an election at any stage short of activation.** When a device in an election adopts new commits from the host it suspects, the host is alive and still committing. So every view, proposal and acknowledgement of that election is below the device's own head, and the device drops the election and follows the host again. Before, only a heartbeat before any proposal or acknowledgement did this (`host_heard`). As a backstop, a candidate never activates on a base below its own head; it proposes again at its head. A restarted host is a voter, so its elections are not affected (REC-008). Restores host_migration.md §3 (acknowledge only at or above your head) and §6 (splits shorter than the election timeout do not fence). Found by the M15 Docker soak (seed 2018: a 6-player session fenced with `DivergentBranches` after the host returned from an 8 s cut-off); scripted in `sim/tests/stale_election.rs`. No wire or API change. | **Required** |

Asked of the owner at the end of M15 (2026-12-21):

| ID | Decision | Status |
|---|---|---|
| LAN-009 | **Every device's address changing at once closes the game.** For example a router restart that hands out new leases. No device knows another's new route, and dials use routes only (LAN-008), so nobody can reach anybody. TurnNet does not try to recover this: members do not publish on mDNS (P-5 and LAN-008 unchanged). Members end with `NoSurvivors`. The host stays up, reports `PeerReconnectGraceExpired` once per member (C-6) and keeps the state; the app treats the game as dropped. A recovery blob cannot bring it back, since it holds the same dead routes. One device moving at a time is still recovered (REC-012). Tested in `sim/tests/everyone_moves.rs`. | **Required** |
| RES-001 | **A dropped game can be continued in a new session: host resume, no wire change** (design chosen by the owner 2026-12-21, over seats verified with the old reconnect secret). The current host exports a resume blob (`SessionCore::export_resume_blob`, `SessionHandle::export_resume_blob`): a local-only protobuf `ResumeBlobV1` with the full authoritative state at the head, its logical hash, the old session id and host, the session settings, the policy id and every active seat (old peer id, join order, display metadata). Members and ended sessions export nothing. `ResumedGame::decode` checks the version, the policy, the state hash and the seats; `create_options` gives `CreateSessionOptions` for a new session with the same state. Resuming is never automatic: the host's app starts the new session, and players join it by hand (invite, QR or discovery), which is the manual acknowledgement. New session id, new peer ids. Matching joiners to old seats and moving seat data to the new peer ids are game logic (the host's player confirms; the host commits ordinary actions). The blob holds hidden information but no reconnect secret: store it securely and never log it. Tested in `sim/tests/resume.rs` and `iroh/tests/session.rs` (`resume_2/4/8`). | **Required** |

## 31. Phase order after Phase 3 (2026-12-21)

Asked of the owner after Phase 3 (M15) was merged.

| ID | Decision | Status |
|---|---|---|
| ROAD-004 | **Internet before Android** (amends ROAD-001). After Phase 3 the order is: Phase 4 (Internet: Iroh direct paths, hole punching and relay fallback, `INTERNET` invites) → Phase 5 for Android, `LOCAL_LAN` and `INTERNET` (C ABI, Kotlin wrapper, Android Iroh/JNI and network lifecycle, real-device tests on both profiles) → the rest of Phase 5 (iOS) → Phase 6 (same room) → Phase 7 (hardening). ROAD-002 (Android is the first phone platform), TEST-010 and TEST-011 are unchanged; no profile, platform or feature is removed (SCOPE-010). Plan: `Phase4_Implementation_Plan.md`. **Amended by ROAD-005 (2026-12-22): Phase 6 for Android comes before iOS.** | **Amended** |

Answered by the owner for the Phase 4 plan (2026-12-21; `Phase4_Implementation_Plan.md` §2):

| ID | Decision | Status |
|---|---|---|
| NET-009 | **The app must choose its relays.** An `INTERNET` runtime takes a required relay configuration; TurnNet has no silent default (NET-003). Iroh's public relays (n0) are one explicit option, documented as for development only; production games list their own relays (NET-005, NET-008). | **Required** |
| TEST-012 | **Phase 4 test infrastructure** (refines TEST-010): Iroh's `test-utils` feature as a dev-dependency for an in-process relay; a relay Docker image built from `iroh-relay` 1.7 (`server` feature); NAT router containers in the Docker harness; and an opt-in smoke test through n0's public relays that runs only when asked (`TN_PUBLIC_RELAY=1`) and never in CI. | **Required** |
| NET-010 | **Routes plus the game's other relays; no address lookup service** (Phase 4 Q-3, extends LAN-008 to `INTERNET`). Invites and `PEER_ROUTE_UPDATE` carry each device's home relay URL and direct addresses; nothing is published to an outside service (no DNS/pkarr). A device that cannot reach a member at the relay URL it holds tries that member's `EndpointId` at each other relay in the game's relay list (all players of a game share it, NET-009). This covers a member whose home relay changed while every link was down. To be verified against Iroh in M16; if Iroh cannot do it, the owner is told and the fallback is routes only. | **Required** |
| PLAN-P4-001 | The owner approved the Phase 4 plan as written: proposals **P-1 to P-7** (`Profile::Internet` with a required `RelayConfig`; an Internet invite waits up to 10 s for the home relay, then refuses with `InviteNotReady`; routes with the relay-list fallback; `PathKind::LocalDirect` renamed `Direct`; NATed Docker homes with a relay container; LAN/Internet invite mismatch refused before dialing; no wire change) and milestones **M16 to M19**. The wire and hash freeze (Q-5) stays open until before the first release to other people. | **Required** |
| NET-011 | **An Internet invite waits up to 30 s by default** for the device's home relay (`InternetConfig::invite_ready_timeout_ms`, P-2), then refuses with `InviteNotReady`. Raised from the plan's 10 s after M16 found that Iroh reaches a relay that was down at start about 28 s after it is back (its retry gap grows to 16–32 s). It covers most such cases, not all; the rest refuse and the app retries. The app may set its own value. | **Required** |
| NET-012 | **Relays on a private CA:** `InternetConfig::relay_root_certs` (DER CA certificates, default empty) are trusted for relay TLS on top of the public roots. Certificates are still fully checked; a root that does not parse stops the runtime from starting. Public relay certificates need none. Asked during M17 (2026-12-21): the Docker relay needs TLS for QUIC address discovery, which hole punching needs; chosen over a test-only switch that turns certificate checks off. | **Required** |
| TEST-013 | **IPv6 in the Docker Internet harness, in M19** (asked 2026-12-21 while preparing M19). Homes get IPv6 as well as IPv4, behind a router with a stateful IPv6 firewall and no IPv6 NAT, as on most mobile and home IPv6 (Jio gives most phones IPv6). It checks that IPv6 pairs go direct and play. A harness addition only; no TurnNet change is expected, and any is put to the owner first. | **Required** |
| TEST-014 | **The public-relay smoke test runs once in M19** (asked 2026-12-21; the test itself is TEST-012). Two processes on the dev machine play through n0's public relays on a relay-only route, and the result goes into "M19 as built". This sends encrypted test traffic and the machine's public IP to n0. Never in CI; later runs only when the owner asks. | **Required** |
| NET-013 | **Slower host suspicion on the Internet** (asked in M18, 2026-12-21). Iroh 1.7 keeps using a direct path that went silent (UDP blocked, a NAT that lost its mapping, a router with a new public address) for up to 15 s before it moves the connection to the relay. With the LAN's 6 s / 8 s, a silent path at the host made every member elect a new host (Docker, 4 and 8 players). The Internet profile's session defaults are now `peer_suspect_after` **18 s** and `host_election_after` **20 s** (`SessionConfig::for_profile`, `RuntimeConfig::for_profile`); everything else, and Local LAN, is unchanged. Iroh's timeout is not changed. Chosen over shortening Iroh's direct-path timeout to 3 s (measured: pauses of at most 4.7 s, but more keep-alive traffic and a slower return to direct) and over accepting the host change. Cost: such pauses stay (13–16 s measured), and a real host death over the Internet starts an election after about 20 s. Apps may set their own timers. | **Amended** by NET-014 (21 s / 23 s) |
| REC-013 | **The older member of a pair redials a lost link too, late** (asked in M18, 2026-12-21; amends REC-009). The newer member still redials at once. The older one also dials once the link has been down for five heartbeat intervals (10 s by default), then every one to four intervals, while the other is an active member. The simultaneous-dial rule of REC-009 is unchanged. Found in Docker: a member that could reach none of the relays the others used (it re-homed on the game's other relay) was never dialed by anyone older, and the host removed it; the newer-only rule left NET-010 unused for it. Profile-independent, no wire change. | **Amended** by NET-014 (counts in redial intervals) |
| NET-014 | **Heartbeats every 5 s on the Internet, with redials on their own interval** (asked 2026-12-21 after M19; amends NET-013, REC-009 and REC-013). The Internet profile's `heartbeat_interval` is **5 s** (LAN stays 2 s). Iroh 1.7 already pings every idle path every 5 s, so a slower TurnNet heartbeat would save nothing more. Measured idle data at 8 players dropped from about 160 to 98 KB per player per minute with direct links, and from about 250 to 115 KB relayed (about 6–7 MB per hour). The first Docker run with the 5 s heartbeat found thin margins. A silent path paused play for up to 19.7 s against the 20 s election timer. Redials tied to the heartbeat made re-homing take up to 60 s, against a 60 s remove-after. The owner then chose to raise the Internet timers to `peer_suspect_after` **21 s** and `host_election_after` **23 s** (from 18 s / 20 s), and to add a public `SessionConfig::redial_interval_ms`, **2 s** on both profiles. Lost-link redials (REC-009) and the older member's late redial (REC-013, after five redial intervals, 10 s) now count in redial intervals, not heartbeat intervals. The election's view collection, join retries and re-announces still count in heartbeat intervals. Chosen over raising only the timers (re-homing would stay at 54–60 s), a 4 s heartbeat (a smaller saving, 1.3 s margin) and going back to 2 s. Cost: a real host death over the Internet takes about 28 s to hand over (28.5 s measured at 8 players, was 22.4 s). No wire change. Apps may set their own timers. | **Required** |

## 32. Android plan for Phases 5 and 6 (2026-12-22)

Asked of the owner after Phase 4 (M19) and NET-014. Plan: `Phase5_6_Android_Implementation_Plan.md`.

| ID | Decision | Status |
|---|---|---|
| ROAD-005 | **One Android plan for Phases 5 and 6** (amends ROAD-004). After Phase 4 the order is: Phase 5 for Android (C ABI and bindings, Kotlin SDK, Android Iroh/JNI and network lifecycle, real-device tests on `LOCAL_LAN` and `INTERNET`) → Phase 6 for Android (platform link seam, Google Nearby `P2P_CLUSTER`, Wi-Fi Aware fallback, Android same-room device tests) → iOS (the rest of Phase 5, and Phase 6 on iOS and Android↔iOS) → Phase 7 (hardening). The two phases are planned together but built in that order, since the same-room adapters live in the Android SDK and need the Phase 5 layer. Chosen over planning Phase 5 alone first. iOS still needs a Mac (ROAD-002); no profile, platform or feature is removed (SCOPE-010). **Amended by ROAD-006 (2026-12-31): browser players come before iOS.** | **Amended** |
| PLAT-001 | **Desktop apps stay supported** (owner requirement, 2026-12-22; extends SCOPE-003). TurnNet supports desktop apps and Android now, and iOS in a later phase. Mobile work must not break desktop use: `turnnet-core` and `turnnet-iroh` change only by additions, their existing tests run unchanged, and every milestone passes the desktop checks (the four cargo checks, the in-process Iroh tests, the Docker LAN and Internet suites) before it counts as done. Desktop means **Linux, Windows and macOS**, for **Rust apps** (as today) and **Kotlin/JVM apps** (through the plain-JVM Kotlin module); no public C header for now (Plan Q-1, answered 2026-12-22). | **Required** |

Answered by the owner for the Phase 5–6 Android plan (2026-12-22; `Phase5_6_Android_Implementation_Plan.md` §2):

| ID | Decision | Status |
|---|---|---|
| PLAN-P56-001 | The owner approved the Phase 5–6 Android plan as written: proposals **P-1 to P-10** and milestones **M20 to M28**, with the recommended answers to Q-2, Q-4, Q-5, Q-7 and Q-8: Kotlin calls Rust through **UniFFI**, and only the new `turnnet-ffi` crate may allow unsafe code (no hand-written `unsafe` blocks); one new CI job for Kotlin/JVM tests and Android cross-builds, plus Windows and macOS `cargo test` jobs; Android `minSdk` 26, the latest `targetSdk`, `arm64-v8a` and `x86_64` libraries; the Rust driver runs same-room sessions over links the Kotlin adapters supply; Nearby connections are accepted automatically, membership being decided by TurnNet's join rules and reconnect secrets. The new dependencies of Q-3 (`uniffi`; Gradle, Kotlin, kotlinx-coroutines, JNA, AndroidX, `play-services-nearby`, JUnit and AndroidX test) are approved. | **Required** |
| TOOL-001 | **The owner installs tools.** Before a milestone that needs a new tool or SDK, the owner gets the list with the commands to run, and nothing is installed on the owner's machines without it. Build dependencies that Cargo or Gradle fetch for the project are covered by the approved dependency lists. | **Required** |
| TEST-015 | **Test devices** (refines TEST-011): Android phones and tablets, an iPhone, a Mac and a Windows machine, besides the Linux dev machine. Windows and macOS desktop builds are tested there and in CI; iOS work (after the Android plan, ROAD-005) is tested on the Mac and iPhone. Tablets count as same-room devices. Android devices (2026-12-22): Samsung Galaxy S26 Ultra, Samsung Galaxy S21, a OnePlus phone and a Samsung Galaxy Tab S8 Ultra, so same room is tested on devices at 2–4 players only; their Android versions and Wi-Fi Aware support are reported by the device scripts. | **Required** |

Decided by the owner after the Phase 5–6 Android build (2026-12-22; plan M26 and M28 notes):

| ID | Decision | Status |
|---|---|---|
| HM-020 | **A member's `host_capable` is known from its join.** When the host admits a member (`JOIN_REQUEST`) or accepts its reconnect (`HELLO`), it takes `host_capable` from the `Capabilities` the member sent, instead of assuming "not capable" until that member's first heartbeat. Later heartbeats still update it, so a member that goes to the background is still excluded. This fixes a host that leaves within a heartbeat interval of a join, which found no eligible successor and ended the game for everyone (`NO_ELIGIBLE_HOST`). The fix is a core behaviour change with no wire change. **Implemented (2026-12-22)**: the `Capabilities` of a link's `HELLO` (and of a `JOIN_REQUEST`) set the member's `host_capable` when the link is bound, on every peer, not only the host; tested in the simulator at 2, 4 and 8 (`sim/tests/migration.rs`). | **Required** |
| HM-021 | **Accepted limitation: a member that misses `SESSION_END` ends as `NoSurvivors`.** `SESSION_END` goes only to members linked to the host at that moment, and is accepted only from the host. A member that is re-linking right then (an address change, say) never hears of the end and ends with `NoSurvivors` once the others are gone. Its game state is the final one. Not fixed: relaying the end would let any member end the game, and having the host linger adds complexity for a cosmetic difference. Apps tell a finished game by its game state. Seen once in about 27 soak rounds with faults. The Docker offline soak can still flag it, rarely. | **Accepted** |

Decided by the owner for game apps outside this repository (2026-12-22):

| ID | Decision | Status |
|---|---|---|
| PKG-001 | **Game apps get the SDK from Maven local.** `turnnet-kotlin` and `turnnet-android` are published with Gradle's built-in `maven-publish` (`./gradlew publishToMavenLocal` in `platform/`) as `dev.turnnet:turnnet-kotlin` and `dev.turnnet:turnnet-android`. A game adds `mavenLocal()` and one dependency. No composite build and no outside registry (GitHub Packages) for now. A publish always uses the release native library. The `turnnet-kotlin` jar carries only the native library of the machine that published it, so desktop apps on Windows or macOS publish there. | **Required** |
| PKG-002 | **Version `0.1.0-SNAPSHOT` until the wire and hash freeze** (Phase 4 Q-5), then `0.1.0`. Set once in `platform/gradle.properties` (`turnnetVersion`). | **Required** |
| PKG-003 | **`turnnet-android` ships R8 rules** (`consumer-rules.pro`) that keep JNA and the UniFFI bindings, so games can shrink their release builds. The packaging is proven by `platform/consumer-check/` (its own Gradle build, on the published coordinates only): a desktop JVM app plays a short game, and an Android app builds as a release with R8 and has the right native libraries. With a device attached, the release APK also plays the game. It runs as one more step of the existing `kotlin-android` CI job (no new job, no emulator in CI). | **Required** |

Decided by the owner for browser players (2026-12-31; `Web_Implementation_Plan.md`):

| ID | Decision | Status |
|---|---|---|
| PLAT-002 | **Browser players can join Internet games** (amends SCOPE-003). `INTERNET` profile only; always through a relay; a browser player joins but never creates a session and never becomes host, so every game needs an app player who can host. Same-room and LAN play stay app-only. WebRTC stays excluded. | **Required** (the owner's go after the M33 trial, 2026-12-31) |
| PLAT-003 | **Browser players: Chrome and Firefox first** (web plan Q-5; narrows its options). Desktop and Android. Both are tested on every change by the browser job on GitHub. Safari, Edge and other browsers are not a target for now and are not tested; the owner adds them if they are needed. Nothing is built to keep them out. | **Required** |
| PLAN-WEB-001 | The owner approved the web plan as written: proposals **P-1 to P-8**, milestones **M33 to M39**, and its new dependencies (Q-2: `n0-future`, `wasm-bindgen`, `wasm-bindgen-futures`, `js-sys`, `getrandom` with its browser feature; for development only `typescript`, `@playwright/test`, `vite`). After M33 also **Q-3**: one new CI job builds the browser version and runs its Chrome tests. Q-1, Q-4 and the later Q-7 and Q-8 were answered on 2026-12-31 (SDK-WEB-001, REC-014, PRIV-009, PRIV-010). Q-5 is open and is answered before M37, which needs it. | **Required** |
| RELAY-WEB-001 | **Iroh's free public relays for development and hand testing**; automated tests use a local relay. The owner's own relay is bought before the public launch (M39). It must also be reachable on **UDP port 7842**: Iroh measures relays there, and picks a farther relay that answers over a nearer one that does not (found in M34). | **Required** |
| ROAD-006 | **Browser players before iOS** (amends ROAD-005; web plan Q-6). The web plan's M34 to M38 come next, then iOS. As in the approved web plan, the wire freeze (M32) must be done before the web launch (M39); this entry does not otherwise place M29 to M32. | **Required** |
| SDK-WEB-001 | **The web SDK is TypeScript only** (web plan Q-1): usable from any web framework, and from Unity or Godot web exports through their JavaScript bridges. No Kotlin wrapper for web apps. | **Required** |
| PRIV-009 | **A player who can never host is never a backup** (web plan Q-7; refines PRIV-005 and PRIV-008). The host leaves such members (browser players) out of the migration-eligible list, whatever the game's policy says, and sends them no recovery material. A phone in the background is not such a member. No wire change. Reason: a hidden-card policy could pick a browser player, who then received every player's cards and failed to join. Implemented in M35. | **Required** |
| PRIV-010 | **A hidden-card policy is told who can host** (web plan Q-8). `CommitContext` lists the members who can host, in join order (`host_capable_peers` in Rust, `hostCapablePeers` in Kotlin), so a policy can pick "the first two who can host". An addition to the Rust and Kotlin APIs, and an exception to web plan P-8. No wire change. Reason: with PRIV-009 alone, a policy that picks "the first two" loses its only spare host to a browser player without noticing. Implemented in M35. | **Required** |
| REC-014 | **Browser exception to REC-003** (web plan Q-4). A browser has no secure storage, so the web SDK keeps the recovery blob in the tab's session storage: it survives a reload and is gone when the tab closes. Scripts on the game's page can read it; the guide says to avoid untrusted scripts. The seat is forgotten when the player leaves, is removed or the game ends, and kept when only the contact was lost (`ReconnectFailed`, `NoSurvivors`, `NoEligibleHost`), so that the player can try again. A browser lock lets one tab at a time use a seat; it needs a page served over HTTPS, and without it no seat is saved. Implemented in M36. | **Required** |
| PKG-004 | **The web SDK is an npm package file** (web plan M38, as PKG-001 for Kotlin). `bindings/web/build.sh` packs `turnnet-web-<version>.tgz`; a game installs the file. Nothing is published to a public registry without the owner's approval, and the package is marked `private` so that it cannot happen by accident. It has the same version as the Kotlin SDK (PKG-002), held together by a test. The packaging is proven by `bindings/web/consumer-check/`: a project outside the repository, on the packed file only, built with Vite and played in Chrome and Firefox; it is one more step of the existing `web` CI job. | **Required** |
| RELAY-WEB-002 | **No relay access tokens for now** (owner, 2027-01-01; web plan M39 had them as optional). Anyone can read a token in a web page, and Iroh's relay knows only fixed tokens. The own relay uses traffic limits per player instead. Tokens can be added later as an optional setting; installed apps would need an update before a relay could require one. | **Required** |
