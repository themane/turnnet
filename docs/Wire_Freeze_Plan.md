---
document: turnnet_v2_wire_freeze_plan
version: 0.1
status: proposed (waiting for the owner's answers)
date: 2026-12-23
working_name: TurnNet
derived_from:
  - Turn_Based_Multiplayer_Harness_V2_Decisions.md
  - Turn_Based_Multiplayer_Harness_V2_Implementation_Spec.md
  - protocol.md
  - Phase4_Implementation_Plan.md (Q-5)
scope: phase_7_step_45_wire_and_hash_freeze
---

# TurnNet V2 - Wire and Hash Freeze Plan

This plan answers **Phase 4 Q-5**, which is still open: when the wire format and the hash encodings are frozen, and how installs with different builds behave. It is part of Phase 7, step 45 (protocol compatibility tests) of Implementation Spec §64. Its parts that touch step 44 (packaging) and step 46 (docs) are noted.

**Why now.** The owner is about to start a first game. Two copies of the same build always play together. Once builds go to other people, players update at different times, and two different TurnNet builds meet in one game. After the freeze, every later build of protocol major 2 must keep playing with every earlier one, or refuse clearly. Before it, any change is allowed.

Precedence: the V2 Decisions file > the V2 Implementation Spec > this plan (CLAUDE.md §3). Items marked **[P-n]** are proposals; **[Q-n]** are questions for the owner (PROC-001). Milestones continue the numbering: **M29–M32**.

---

## 1. What the freeze covers

Everything two TurnNet builds exchange or must compute the same way:

| Item | Where it is defined | Version marker today | Pinned by a test today |
|---|---|---|---|
| Framing (`len:u32be ‖ envelope`) and limits | protocol.md §2 | — | frame tests |
| The envelope and every message | `core/proto/turnnet/v2/turnnet.proto` | `protocol_major` 2, `protocol_minor` 0 in every envelope | **no** |
| Hash encodings (`commit_hash`, `roster_hash`, …) | protocol.md §4 | — | **yes**: golden vectors, `core/src/hash/tests.rs` |
| Iroh route encoding (`IrohAddress`) | protocol.md §5.2 | — | **yes**: golden vectors, `iroh/src/route/tests.rs` |
| ALPN | protocol.md §5.1 | `turnnet/2` | — |
| QUIC close codes, state-transfer streams | protocol.md §5.3, §5.5 | — | behaviour tests only |
| mDNS service name | protocol.md §5.6 | `turnnet-v2` | — |
| Invite | protocol.md §3.6 | `invite_version` 1 | codec tests |
| Recovery blob, resume blob | protocol.md §3.9 | `version` 1 | codec tests |
| Platform link preamble | protocol.md §6.2 | `"TNPL"`, version byte 1 | preamble tests |
| Nearby and Wi-Fi Aware adapter bytes (advertised info, channel messages, service id) | protocol.md §6.5 | `"TN"`, version byte 1 | Kotlin adapter tests |

**Not covered** (versioned separately, as libraries): the Rust and Kotlin APIs, diagnostics, and config defaults. Timers may differ between builds; the core already tolerates peers with other timers.

**The game's own formats** (state and action bytes) are the game's business. TurnNet's gate for them is `app_id`: only devices with the same `app_id` see each other and play. A game that changes its state format changes its `app_id` (for example `my.game/v2`).

## 2. What happens today when builds differ

Found by reading the code (2026-12-23):

- **F-1. Another major version is refused clearly on invites and links.**
  - A joiner refuses an invite whose `protocol_major` is not its own, before dialing (`JoinRejected(ProtocolMismatch)`).
  - On a link, an envelope of another major gets `ERROR{PROTOCOL_MISMATCH}`, then the link closes. A joiner then ends with `JoinRejected(ProtocolMismatch)`.
- **F-2. But over Iroh, another major never reaches that check.** The ALPN is `turnnet/2`, so a major-3 build's dial fails in the TLS handshake. The player sees `Unreachable`, as if the host were offline. LAN discovery uses `turnnet-v2` as its mDNS service, so hosts of another major are simply not listed. That is acceptable for discovery, but not for an invite.
- **F-3. Within major 2, "higher minors are accepted" holds only for new fields.**
  - A newer build that sends a *new message type* makes an older peer treat it as unknown. The older peer counts it as a protocol violation and closes the link.
  - A *new value* in an existing enum is refused in most places (protocol.md §3.1 step 9).
  - So today any addition but a new optional field breaks mixed games.
- **F-4. Commit-affecting changes can never be a minor change.** A new `CommitKind`, or a change to any hash input, makes older peers fail to verify the chain, and they fence (`AuthorityConflict`).
- **F-5. Blobs are version 1 only.** A player who saved a game (recovery or resume blob) and then updates the app must still be able to restore it.
- **F-6. Nothing proves compatibility across builds.** Golden vectors pin the hashes and Iroh routes only. No test pins the message schema, no test pins the encoded bytes of messages, invites or blobs, and no test plays an old build against a new one.

## 3. Proposals [P-n]

| ID | Proposal |
|---|---|
| **P-1** | **Baseline.** The frozen protocol is **2.0**: today's `main` plus the changes this plan makes before the freeze (M29). From then on, `protocol.md` is normative and its status changes from `2.0-draft` to `2.0`. |
| **P-2** | **The rule within major 2.** A minor version may only add things older peers safely ignore: new optional fields, and new message types or enum values that are **sent only to peers whose `protocol_minor` is high enough**. Every envelope already carries the sender's minor, so the core records each peer's minor from its `HELLO`. Anything that changes commits, hashes, admission or election rules needs **major 3** (F-4). Each minor is recorded in the Decisions file with what it adds. |
| **P-3** | **Tolerant receivers, before the freeze (M29).** An unknown message type on an authenticated (bound) link is ignored with a diagnostic, not treated as a violation. Before `HELLO` it is still a violation. Unknown enum values get a written rule per field: ignore the message, or treat the value as "unknown". Refuse only where acting on it would be unsafe. This is a one-time wire-behaviour change, and it must ship *in 2.0*, so that every frozen peer already has it (F-3). |
| **P-4** | **A clear refusal across majors** (for F-2): a dial whose TLS handshake fails on the ALPN is reported as `ProtocolMismatch`, not `Unreachable`. No wire change. Invites already carry the major (F-1). |
| **P-5** | **Same room follows the same rule.** A preamble or advertised info with an unknown version byte means "not one of ours": the device is ignored or the link is closed, never a crash, and the reason is logged. Pinned by tests in M30. |
| **P-6** | **Schema lock (M30).** A checked-in `core/proto/turnnet.v2.lock`: a plain-text list of every message, field (number, type, label) and enum value, generated from the descriptor that `prost-build` already produces. A test fails if an existing entry changes or disappears. An addition fails too, until the lock file is updated in the same change as a minor bump. This needs `prost-types` as a direct dev-dependency of `turnnet-core` (already in the build through `prost-build`; see Q-6). |
| **P-7** | **Golden wire vectors (M30).** Checked-in hex fixtures, each decoded and re-encoded to the same bytes in a test: one envelope per message type, an invite, a recovery blob v1, a resume blob v1, the platform preamble, and the adapter's advertised info and channel messages (the Kotlin side tests its own). These join the existing hash and route vectors. |
| **P-8** | **Old build against new build (M31).** Tag the freeze commit `protocol-2.0`. A new Docker suite, `docker/compat.sh` (the existing harness, no new infrastructure), runs a frozen-build image and a current-build image together at 2, 4 and 8 players: play, host death with migration across builds (old to new and new to old), reconnect, and a current build restoring a blob saved by the frozen build. It runs at checkpoints, as the other Docker suites do, not in CI. |
| **P-9** | **Versions at the freeze (M32).** SDK `0.1.0-SNAPSHOT` → `0.1.0` (PKG-002); Rust crates `0.1.0`. A new read-only call reports the protocol version (`TurnNet.protocolVersion()` in Kotlin, a constant in Rust), so apps and diagnostics screens can show it. This is an additive API (see Q-4). |
| **P-10** | **Docs (M32).** `protocol.md` frozen at 2.0 with the compatibility rule; Decisions entries; a new Integration Guide section, "Updating your game": the `app_id` rule, which TurnNet updates are safe to mix, and what players see when they are not. |

## 4. Questions for the owner [Q-n]

| ID | Question | Options | Recommendation |
|---|---|---|---|
| **Q-1** | **How builds of major 2 evolve** | (a) **Strict:** after the freeze, no wire change at all without major 3; mixed majors refused clearly. Simplest, but any protocol improvement then splits the player base. (b) **Additive minors** (P-2, P-3): new fields freely, new messages and enum values gated by the peer's minor. (c) **Negotiated session minor:** (b) plus the host computes the session's lowest minor and refuses joiners below a floor. | **(b).** It costs P-3 (a small core change, before the freeze) and per-peer minor tracking. (c) adds rules that the reference games don't need. |
| **Q-2** | **When to declare the freeze** | (a) As soon as M29–M31 pass. (b) **After the Nearby spike on your phones** (and any decision it forces). (c) Before the first build goes to anyone else, whatever the spike shows. | **(b).** If phones can't hold a full mesh over Nearby, the fix (host-only links in same room, or `P2P_STAR`) is likely a protocol change. Freezing first could force major 3 almost at once. M29–M31 can be built meanwhile; only M32 (the declaration) waits. |
| **Q-3** | **Review for cleanups before freezing?** | (a) Freeze the protocol as it is (plus P-3 and P-4). (b) First, a short review pass that lists anything awkward to keep forever (field names, unused fields, limits), for you to accept or reject. | **(b), kept short:** one list, your yes or no per item, nothing done without it. After the freeze, every wart is permanent. |
| **Q-4** | **The protocol-version call** (P-9, a public API addition) | (a) Add `protocolVersion()` / a Rust constant. (b) No new API; document the version only. | **(a):** a diagnostics screen can show "protocol 2.0" next to the app version, which is what support needs when two players can't connect. |
| **Q-5** | **Blob compatibility promise** | (a) Every build of major 2 restores every blob version written by an older build of major 2. (b) Only the latest blob version; older saved games are lost on update. | **(a).** Today there is one version, so the cost is a fixture test per new version. |
| **Q-6** | **The new direct dev-dependency `prost-types`** (P-6) | (a) Approve (it is already compiled as part of `prost-build`). (b) Skip the schema lock; rely on the golden vectors of P-7 only. | **(a).** The golden vectors pin bytes for the messages they cover. The lock catches a changed field that no vector happens to use. |
| **Q-7** | **Where the old-vs-new interop test runs** | (a) A Docker suite at checkpoints (P-8). (b) Also a CI job that builds the `protocol-2.0` tag (about 15 more minutes per run). | **(a)** for now; (b) once a second protocol version exists. |

## 5. Milestones

| M | Content | Exit check |
|---|---|---|
| **M29** | P-3 (tolerant receivers), per-peer minor tracking (P-2), P-4 (ALPN failure reported as `ProtocolMismatch`). Updates to protocol.md §1 and §3.1. | Simulator at 2, 4 and 8 over several seeds: a member injects an unknown message type and an unknown enum value mid-game → ignored with a diagnostic, nothing closes, play goes on, and the invariant checker stays clean. Before `HELLO` the same bytes are still a violation. Every peer records every other peer's minor; a unit test of the gating rule. In-process Iroh test: a dial to an endpoint with another ALPN ends as `ProtocolMismatch`. All four cargo checks, Kotlin/JVM tests. |
| **M30** | P-6 schema lock; P-7 golden vectors (Rust, plus the Kotlin adapter's bytes); P-5 tests (unknown preamble and info versions). | Each lock entry and vector proven by a deliberate change in a scratch copy that the test catches; all checks pass. |
| **M31** | P-8: tag `protocol-2.0` (local tag, pushed only on your OK), `docker/compat.sh`, blob fixtures from the tagged build. | Mixed old and new builds at 2, 4 and 8 play, migrate both ways, reconnect, and restore old blobs. A run with a deliberately incompatible build shows a clear refusal on both sides. |
| **M32** | The declaration (after Q-2's condition): P-9 versions and the version call, P-10 docs, Decisions entry, Phase 4 Q-5 closed. | Docs say 2.0 frozen; `consumer-check` and every suite pass; you approve the tag. |

Process as before: one commit per milestone on one branch, one PR, the four cargo checks and the Kotlin tests at every milestone, Docker suites at M31 and M32.

## 6. Risks

- **The Nearby spike forces a protocol change.** This is why Q-2 recommends waiting for it before M32.
- **P-3 widens what an attacker can send without losing the link.** Unknown messages are still only accepted on authenticated links, are size-limited like any other message, and are dropped before any state change. The simulator tests in M29 include a flood of them.
- **iOS later.** iOS joins as another implementation of the same protocol, not a new one. If Android↔iOS same room needs a new transport kind, that is a new enum value, gated by minor under (b). Under Q-1 (a) it would need major 3.
- **Docker is Linux-only** (as for the other suites). Windows and macOS builds share the same Rust code, and CI covers them for the unit and in-process tests.

## 7. Not in this plan

- The rest of Phase 7 (performance at 8 on phones, diagnostics UX, publishing beyond Maven local, release hardening).
- iOS.
- Any game feature.
