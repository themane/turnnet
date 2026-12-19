---
document: turnnet_v2_protocol
version: 2.0-draft
status: normative_draft
date: 2026-10-02
source_of_truth:
  - core/proto/turnnet/v2/turnnet.proto
  - core/src/protocol/
  - core/src/hash/
---

# TurnNet V2 Wire Protocol and Canonical Encodings

This document is normative for the TurnNet V2 wire format and hash encodings. The protobuf schema is `core/proto/turnnet/v2/turnnet.proto`.

**Freeze rule:** the encodings in §4 must be frozen before the first cross-platform interop release. After the freeze, any change needs an explicit protocol minor/major decision recorded in the V2 Decisions file. The golden vectors in `core/src/hash/tests.rs` fail if any encoding changes.

## 1. Versioning

| Item | Value |
|---|---|
| Protocol major | `2` (Iroh ALPN `turnnet/2` in Phase 2) |
| Protocol minor | `0` |
| Package | `turnnet.v2` |

- A receiver rejects any envelope whose `protocol_major` differs from its own. It sends `Error{ERROR_CODE_PROTOCOL_MISMATCH}` and closes the link.
- Higher minor versions are accepted.
- Unknown fields are ignored under protobuf rules. An envelope whose `body` is unset, or is a `oneof` member this version doesn't know, is rejected as an unknown message type.

## 2. Framing

```text
frame = length:u32be || envelope_bytes[length]
```

- `length == 0` is invalid.
- `length` is checked against `max_frame_bytes` **before** the body is allocated.
- The default `max_frame_bytes` is 1 MiB + 64 KiB. The library hard cap is 16 MiB + 64 KiB. An application can lower these limits but cannot raise them.
- Messages that do not carry state are also limited by `max_control_message_bytes`: 64 KiB by default and as the hard cap.
  - In Phase 1, state travels inline, so only `JoinAccept`, `ReconnectAccept`, `StateCommit` and `StateSyncResponse` may exceed it.
  - Phase 2 moves large state to dedicated QUIC streams (`StateTransferBegin`).
- Any framing error poisons the stream decoder, and the link must be closed. Stream framing cannot be resynchronized.
- Iroh QUIC handles transport segmentation, so TurnNet does no packet fragmentation over QUIC (FRAME-003). Native nearby adapters may fragment below this layer (FRAME-004).

## 3. Envelope

| Field | Rule |
|---|---|
| `protocol_major`, `protocol_minor` | See §1 |
| `session_id` | 16 bytes, or empty before a session is known |
| `term` | Sender's current term |
| `message_id` | 16 bytes, always present, fresh per message (retries get a new one) |
| `sender_peer_id` | 16 bytes, or empty before admission |
| `commit_index`, `state_version`, `membership_epoch` | Optional context |
| `action_id` | Optional; if present, exactly 16 bytes; stable across retries |
| `body` | `oneof`; exactly one message |

### 3.1 Validation order (Implementation Spec §39.2)

| Step | Check | Layer |
|---|---|---|
| 1 | Frame length vs limits | `FrameDecoder` |
| 2 | Protobuf decode | `decode_envelope` |
| 3 | Body present and known | `decode_envelope` |
| 4 | Protocol major | `decode_envelope` |
| — | Identifier field lengths; control-message size | `decode_envelope` |
| 5 | Session id | session core |
| 6 | Sender transport binding and authentication | session core |
| 7 | Term semantics | session core |
| 8 | Membership/commit context | session core |
| 9 | Message-specific payload limits and enum validity | session core |
| 10 | `message_id` dedupe | session core |

### 3.2 Link handshake (M3)

Every link starts with an exchange of `HELLO`. Nothing else is accepted before it.

1. The dialer sends `HELLO`. The listener checks `hello.transport_identity` against the identity the transport observed for the link, then answers with its own `HELLO`.
2. The dialer checks the listener's `HELLO` the same way, and only then sends its purpose message. This keeps secrets from going to a peer that is not who the route said.
3. Purpose message, by why the link was opened:

| Purpose | Dialer sends | Listener answers |
|---|---|---|
| Probe | `SESSION_PROBE` | `SESSION_ADVERTISEMENT`; the dialer then closes |
| Join | `JOIN_REQUEST` (includes `app_id`) | `JOIN_ACCEPT` or `JOIN_REJECT`; the link is then bound to the host |
| Mesh | `RECONNECT_HELLO{mesh=true}` with the reconnect secret | `RECONNECT_ACCEPT` or `RECONNECT_REJECT`; the link is then bound to the dialer's `peer_id` |

A link is *bound* once it is authenticated to a `peer_id`. After that `sender_peer_id` must match the binding on every message. Unbound links are dropped after `join_timeout`.

A mesh `RECONNECT_HELLO` from a `peer_id` that is not (yet) in the receiver's roster is held, not rejected: the commit that admits that peer may still be in flight. It is retried whenever the roster changes and dropped when the link times out.

`JOIN_REJECT_REASON_APP_MISMATCH` is returned when `JoinRequest.app_id` differs from the session's `app_id`. `JOIN_REJECT_REASON_POLICY_MISMATCH` (M5) is returned when `JoinRequest.capabilities.policy_id` is missing or differs from the host's replication policy; the host checks it right after `app_id`.

`JOIN_ACCEPT` also carries `max_players`, `requires_capability` and `joinable`. These are not in the commit chain, and a joiner that arrived by invite never saw an advertisement. A joiner rejects an accept whose `max_players` is outside 2–8 or below the roster's active count.

In a `RequireCapability` session, `JoinRequest.join_capability` must hold the 32-byte capability from an invite (§3.6). The host checks it after joinable and capacity and before peer-id uniqueness: missing → `CAPABILITY_REQUIRED`; wrong length, unknown, revoked or used up → `CAPABILITY_INVALID`; past its expiry → `CAPABILITY_EXPIRED`. An `Open` session ignores a presented capability.

### 3.3 Actions (M4)

| Step | Sender | Message | Notes |
|---|---|---|---|
| 1 | member | `ACTION_SUBMIT` | `action_id` in the envelope; `expected_term`, `expected_commit_index`, `expected_state_version` in the body |
| 2a | host | `STATE_COMMIT` to every linked member | `meta.committed_action_id` resolves the submitter's action |
| 2b | host | `ACTION_REJECT` to the submitter | `action_id` in the envelope; `game_reason_code` for `GAME_RULES` |
| 2c | host | `STATE_SYNC_RESPONSE` to the submitter | `action_id` already committed: commits from the sender's `envelope.commit_index + 1`, none if it is up to date |

The host validates in the order of Implementation Spec §25.2: bound sender (link layer), active member (`NOT_A_MEMBER`), payload ≤ `max_action_payload` (`PAYLOAD_TOO_LARGE`), `action_id` not yet committed (2c, the game is not called), then context. Context is stale when `expected_term` or `expected_state_version` differs from the head; `expected_commit_index` is informational, because membership commits do not invalidate a move. Stale context gets `STALE_CONTEXT` under `StaleActionPolicy::Reject` (default) and is ignored under `Advisory`. A non-host answers `NOT_AUTHORITY`.

A submitter resends an unresolved action every `action_response_timeout` with the same `action_id` and a new `message_id`.

### 3.4 Acknowledgement and sync (M4)

- After adopting a commit, a follower sends `STATE_ACK{head, state_version, membership_epoch, representation_hash}` to the host. The host records it per peer if the head is on its chain.
- A follower sends `STATE_SYNC_REQUEST{from_commit_index = head + 1, local_head}` when a `STATE_COMMIT` skips past `head + 1`, or when a host `HEARTBEAT` shows a higher head. Only one request is outstanding; it is forgotten after `action_response_timeout`.
- The host answers with `STATE_SYNC_RESPONSE{commits from from_commit_index, roster, head_state}`, the representation built for that follower. It sends nothing if `from_commit_index` is beyond its head, or if `local_head` is not on its chain.
- The follower verifies the response before adopting any of it: the commits extend its chain (hash links, counters, chain rules), every new commit has the current host as author, the roster hashes to the head's `roster_hash`, and the representation and logical state hashes match the head (see §3.7 for peers that cannot rebuild the state).

### 3.7 Per-peer representations (M5)

Every `STATE_COMMIT`, `JOIN_ACCEPT`, `STATE_SYNC_RESPONSE` and (M7) `RECONNECT_ACCEPT` carries the representation the policy built **for that recipient**. Under a hidden-information policy these differ per peer, and so does `representation_hash` (and the `representation_hash` in `STATE_ACK`).

Host, before committing: it builds the representation of every active member and checks that each has the policy's `RepresentationKind`, that each member in `migration_eligible_peers` can rebuild exactly the authoritative state from its own representation, and that each fits `max_state_payload` (public + private + recovery bytes). If any check fails, nothing is committed (`Diagnostic::HostCommitFailed`); a join that needed the commit is refused with `NOT_JOINABLE`, an action with `GAME_RULES` code 0.

Follower, on receipt, in order: `policy_id` matches its own, the eligibility digest is valid, `kind` matches its policy, `representation_hash` matches the contents. Then it asks its policy to rebuild the state: if it can, the result must hash to `logical_state_hash`. If it cannot (`Insufficient`), it takes `logical_state_hash` as committed metadata (STATE-004), unless the commit lists it as migration-eligible, which is an error.

### 3.5 Leaving (M4)

- A member sends `PEER_LEFT{peer_id = own id, reason = VOLUNTARY}` to the host. The host accepts it only from that member's own bound link.
- The host commits `MEMBER_LEAVE` (or `MEMBER_REMOVE` for a removal it decides on), sends the `STATE_COMMIT` with the roster to every linked member including the departing one, then closes the departing member's link.

### 3.6 Invites (M4)

An invite is a `TurnNetInvite` protobuf message, encoded on its own (it is not a link message). It is at most 4 KiB.

| Field | Rule |
|---|---|
| `invite_version` | `1`; others are rejected |
| `protocol_major`, `protocol_minor_hint` | The host's; a joiner with another major refuses the invite locally |
| `session_id`, `app_id` | The session's; a joiner with another `app_id` refuses locally |
| `host_route` | How to dial the host |
| `invite_id` | 16 bytes; names the invite for revocation, not secret |
| `join_capability` | 32 random bytes; bearer material |
| `host_display_metadata` | The host's display metadata |
| `play_profile` | `1` Local LAN, `2` Internet; informational |

The host stores only `join_capability_verifier` (§4.2), an optional expiry measured on the host's clock, an optional use limit, a use count and a revoked flag. Invites are host-local (C-16) and do not survive a host change.

Enum fields decode as `i32`. `0` (`*_UNSPECIFIED`) and unknown values are rejected wherever a value is required.

## 4. Canonical hash encodings

Every hash is BLAKE3 in `derive_key` mode, which gives domain separation by context string. All digests are 32 bytes.

### 4.1 Primitive encoding

| Type | Encoding |
|---|---|
| `u8`, `u32`, `u64` | Fixed-width big-endian |
| Identifier (`SessionId`, `PeerId`, `ActionId`) | 16 raw bytes |
| `Hash32` | 32 raw bytes |
| Variable bytes | `len:u64be ‖ bytes` |
| `Option<T>` | `0x00`, or `0x01 ‖ T` |
| List | `count:u32be ‖ items` in canonical order |

Enum codes are the protobuf numbers. For `CommitKind`: `InitialState=1, GameAction=2, MemberJoin=3, MemberLeave=4, MemberRemove=5, PolicyMetadataChange=6`. For `MemberStatus`: `Active=1, Left=2, Removed=3`. For `RepresentationKind`: `Full=1, PublicPrivate=2`.

### 4.2 Hashes

| Hash | Context | Input |
|---|---|---|
| `logical_state_hash` | `turnnet v2 logical_state` | `var(state)` |
| `representation_hash` | `turnnet v2 representation` | `kind:u8 ‖ var(public) ‖ opt(var(private)) ‖ opt(var(recovery))` |
| `roster_hash` | `turnnet v2 roster` | `count:u32`, then for each member in ascending `join_order`: `peer_id ‖ join_order:u32 ‖ status:u8 ‖ admission_commit_index:u64 ‖ reconnect_verifier:32 ‖ var(display_metadata)` |
| `migration_eligibility_digest` | `turnnet v2 eligibility` | `policy_id:u32 ‖ count:u32 ‖ peer_ids` (sorted ascending, de-duplicated) |
| `reconnect_verifier` | `turnnet v2 reconnect` | `session_id ‖ peer_id ‖ secret:32` |
| `join_capability_verifier` | `turnnet v2 join_capability` | `session_id ‖ capability:32` (host-local; never sent) |
| `commit_hash` | `turnnet v2 commit` | see §4.3 |

The roster includes tombstones (`Left`/`Removed` members), so `join_order` values are never reused.

### 4.3 `commit_hash`

```text
session_id:16
term:u64
commit_index:u64
previous_commit_hash:32        (all zero for commit_index 1)
commit_kind:u8
state_version:u64
membership_epoch:u64
host_peer_id:16
roster_hash:32
logical_state_hash:32
next_join_order:u32
migration_eligibility_digest:32
opt(policy_metadata_digest:32)
opt(committed_action_id:16)    (GameAction commits)
opt(affected_peer_id:16)       (Member* commits)
```

### 4.4 What the hashes are not

These hashes provide integrity, convergence and branch detection. They do not provide secrecy, authentication or protection against a malicious host (STATE-008).

- `representation_hash` may differ between peers for the same commit.
- `reconnect_verifier` and `join_capability_verifier` are the only secret-derived values. They are compared in constant time.
