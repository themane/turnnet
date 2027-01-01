---
document: turnnet_v2_protocol
version: 2.0-draft
status: normative_draft
date: 2026-12-20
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
  - Since M12, a state-carrying message whose frame is larger than `max_control_message_bytes` goes on its own stream, announced by `STATE_TRANSFER_BEGIN` (§5.5).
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
| Reconnect *(M7)* | `RECONNECT_HELLO{mesh=false}` with the reconnect secret, to the peer the dialer takes for its host | as Mesh, or `RECONNECT_REJECT{NOT_AUTHORITY}` with the current host's route (§3.9) |

A link is *bound* once it is authenticated to a `peer_id`. After that `sender_peer_id` must match the binding on every message. Unbound links are dropped after `join_timeout`.

A mesh `RECONNECT_HELLO` from a `peer_id` that is not (yet) in the receiver's roster is held, not rejected: the commit that admits that peer may still be in flight. It is retried whenever the roster changes and dropped when the link times out.

`JOIN_REJECT_REASON_APP_MISMATCH` is returned when `JoinRequest.app_id` differs from the session's `app_id`. `JOIN_REJECT_REASON_POLICY_MISMATCH` (M5) is returned when `JoinRequest.capabilities.policy_id` is missing or differs from the host's replication policy; the host checks it right after `app_id`.

`JOIN_ACCEPT` also carries `max_players`, `requires_capability` and `joinable`. These are not in the commit chain, and a joiner that arrived by invite never saw an advertisement. A joiner rejects an accept whose `max_players` is outside 2–8 or below the roster's active count.

*(M7, D14)* A `JOIN_REQUEST` whose `candidate_peer_id` is already an active member is normally refused with `PEER_ID_CONFLICT`. The exception: the host admitted that candidate, has not heard a single authenticated message from it since, and the request comes from the same transport identity as the admitted route. Then the `JOIN_ACCEPT` was lost, and the host sends it again with the same reconnect secret and join order (and the current chain). The joiner accepts a chain that contains its `MEMBER_JOIN` anywhere, not only at the head. The host keeps such a secret in memory only until the member is first heard from.

In a `RequireCapability` session, `JoinRequest.join_capability` must hold the 32-byte capability from an invite (§3.6). The host checks it after joinable and capacity and before peer-id uniqueness: missing → `CAPABILITY_REQUIRED`; wrong length, unknown, revoked or used up → `CAPABILITY_INVALID`; past its expiry → `CAPABILITY_EXPIRED`. An `Open` session ignores a presented capability.

### 3.3 Actions (M4)

| Step | Sender | Message | Notes |
|---|---|---|---|
| 1 | member | `ACTION_SUBMIT` | `action_id` in the envelope; `expected_term`, `expected_commit_index`, `expected_state_version` in the body |
| 2a | host | `STATE_COMMIT` to every linked member | `meta.committed_action_id` resolves the submitter's action |
| 2b | host | `ACTION_REJECT` to the submitter | `action_id` in the envelope; `game_reason_code` for `GAME_RULES` |
| 2c | host | `STATE_SYNC_RESPONSE` to the submitter | `action_id` already committed: commits from the sender's `envelope.commit_index + 1`, none if it is up to date |

The host validates in the order of Implementation Spec §25.2: bound sender (link layer), active member (`NOT_A_MEMBER`), payload ≤ `max_action_payload` (`PAYLOAD_TOO_LARGE`), `action_id` not yet committed (2c, the game is not called), then context. Context is stale when `expected_state_version` differs from the head's, or when the commit that produced the head's state version has a term above `expected_term` (M6 D10). So neither a membership commit nor a host change with an unchanged state invalidates a move; a different branch does. `expected_commit_index` is informational. Stale context gets `STALE_CONTEXT` under `StaleActionPolicy::Reject` (default) and is ignored under `Advisory`. A non-host answers `NOT_AUTHORITY`.

A member refuses its own action locally with `PAYLOAD_TOO_LARGE` when the payload is longer than `max_control_message_bytes` − 512: with its envelope it might not fit a control message (M35; until then such an action was never sent and never answered).

A submitter resends an unresolved action every `action_response_timeout` with the same `action_id` and a new `message_id`.

### 3.4 Acknowledgement and sync (M4)

- After adopting a commit, a follower sends `STATE_ACK{head, state_version, membership_epoch, representation_hash}` to the host. The host records it per peer if the head is on its chain.
- A follower sends `STATE_SYNC_REQUEST{from_commit_index = head + 1, local_head}` when a `STATE_COMMIT` skips past `head + 1`, or when a host `HEARTBEAT` shows a higher head. Only one request is outstanding; it is forgotten after `action_response_timeout`.
- The host answers with `STATE_SYNC_RESPONSE{commits from from_commit_index, roster, head_state}`, the representation built for that follower. It sends nothing if `from_commit_index` is beyond its head, or if `local_head` is not on its chain.
- The follower verifies the response before adopting any of it: the commits extend its chain (hash links, counters, chain rules), no new commit has a term above the follower's, every new commit of the current term has the current host as author (earlier terms had other hosts), the roster hashes to the head's `roster_hash`, and the representation and logical state hashes match the head (see §3.7 for peers that cannot rebuild the state).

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
| `play_profile` | `1` Local LAN, `2` Internet, `3` same room (Phase 6, additive); informational |

**As text** (M35), for links: the encoded invite in base64url (RFC 4648 §5) without padding. In a web link it goes after the `#`, which browsers do not send to the web server. The web SDK has `inviteToText` and `inviteFromText`; on Android use `Base64.getUrlEncoder().withoutPadding()` and `Base64.getUrlDecoder()`.

The host stores only `join_capability_verifier` (§4.2), an optional expiry measured on the host's clock, an optional use limit, a use count and a revoked flag. Invites are host-local (C-16) and do not survive a host change.

### 3.8 Election, transfer and fencing (M6)

**Terms.** The envelope `term` is the sender's current authority term. It can be above its head commit's term: a new host's term starts with its announcement, before its first commit. Ordinary messages with a lower term are dropped (`StaleTerm`); a host answers the sender with a re-announcement. Ordinary messages with a higher term are dropped. `HOST_SUSPECTED`, `HOST_PROPOSE`, `HOST_ACK`, `HOST_ANNOUNCE`, `HOST_TRANSFER` and `AUTHORITY_CONFLICT` skip the envelope term check; their handlers check `MigrationBase.new_term`. Each still needs a bound link from an active member.

**Election** (Plan §7.6 with D9). Timers: `host_election_after` (8 s), then one `heartbeat_interval` (2 s; 5 s on the Internet, NET-014) of view collection, then `election_round_timeout` (4 s) per round. *(M8)* `HOST_PROPOSE.new_term` is one above the highest term the candidate has seen in any envelope from an authenticated member, its own included (term floor, HM-016).

| Step | Sender | Message | Rule |
|---|---|---|---|
| 1 | each suspecting member | `HOST_SUSPECTED{suspected, head, host_capable, migration_eligible}` to every linked member | A member that hears one and also has not heard the host (`Degraded`/`Unreachable`) joins the election. One that hears a view for the first time sends its own back. |
| 2 | everyone | — | Base = highest head among the views; all must lie on one chain, otherwise fence. Candidate = lowest `join_order` among members whose head **is** the base, `host_capable`, migration-eligible, and not excluded. Only members that sent a view count, so a live suspected host never does; a host that restarted and sent its own view (§3.9) may be elected again. No other member reachable: `Interrupted` (HM-006). Members but no candidate: after the round, `SessionEnded{NoEligibleHost}`. |
| 3 | candidate | `HOST_PROPOSE{base: new_term = term + 1, candidate, base commit}` | It first checks that it can rebuild the state from its own representation. |
| 4 | member | `HOST_ACK{base}` | Only if `new_term` > its term, the base is not below its head (and matches it at the same index), the proposer is eligible, no better candidate is in its views, and it has not ACKed a better one for this term. A member ahead of the base answers with its view instead. |
| 5 | candidate | `HOST_ANNOUNCE{base}` to every linked member | When every member it heard from ACKed, or at the round deadline with at least one ACK. It becomes host; followers adopt the term, send `STATE_ACK`, re-send pending actions, and sync if behind. |
| 6 | — | — | Round deadline without an announcement: the expected candidate is excluded, `HostMigrationFailed{CandidateUnresponsive}`, new round. |

A heartbeat from the suspected host calls off an election that has not reached a proposal or an ACK, unless that host restarted and joined the election as a voter (§3.9). *(M7)* An election can also start from `Reconnecting`, and a member link that comes up during an election gets this device's view; a device that is `Interrupted` decides again with it (C-7).

**Re-announcement.** After the first term, a host re-sends `HOST_ANNOUNCE` with its term's base, at most once per `heartbeat_interval` per member, when the member sends an older term, recovers from `Degraded`, or heartbeats without having confirmed it follows this host (`HOST_ACK` or `STATE_ACK` in this term). A receiver with `new_term` above its own reconciles (Plan §7.8): compatible or behind → follow; an orphan tail it authored and nobody ACKed → sync from the base, drop the tail, `OrphanTailDiscarded` (C-13); anything else → fence. Equal term from its own host → `STATE_ACK`; equal term from another host → fence (`SAME_TERM_DIFFERENT_HOST`).

**Graceful transfer** (Plan §7.7). The leaving host sends `HOST_TRANSFER{base = its head, new_term = term + 1, candidate}` to the lowest-join-order connected, `host_capable` (from the member's `HELLO` or `JOIN_REQUEST` `Capabilities`, then its heartbeats; HM-020), migration-eligible member and stops committing (actions sent to it are dropped and re-sent by their senders after `HostChanged`). The successor syncs up to the base if behind, sends `HOST_ACK`, announces itself, and commits `MEMBER_LEAVE(old host)` as the first commit of the new term. With no successor the host sends `SESSION_END{NO_ELIGIBLE_HOST}`.

**Fencing** (Spec §30). Triggers: an announcement that does not reconcile; two hosts for one term; the same `commit_index` with different hashes in a `STATE_COMMIT`, sync response, election view or heartbeat (heartbeats only when the head's term is the current term); a member's head in the host's own term beyond the host's head. The device enters `AUTHORITY_CONFLICT`, rejects its pending actions (`SESSION_PAUSED`), stops advertising, and sends `AUTHORITY_CONFLICT{kind, local_head, remote_head, local_host, remote_host}` (metadata only) on every bound link; a member that receives one fences too. A fenced device processes only `HELLO` and `ERROR`. *(M8)* A fenced device sends its `AUTHORITY_CONFLICT` again on every bound link once per `heartbeat_interval`, instead of a `HEARTBEAT` (HM-017). A host that receives `STATE_SYNC_REQUEST` whose `local_head` names a commit index the host holds with a different hash fences (`SameIndexDifferentHash`, HM-018).

**Ending.** `SESSION_END{reason}` from the current host ends the session on each member: `HOST_ENDED` → `SessionEnded{Ended}`, `NO_ELIGIBLE_HOST` → `SessionEnded{NoEligibleHost}`.

### 3.9 Reconnect, route rebinding and the recovery blob (M7)

**Redial.** When a member link goes down, the newer member of the pair (higher `join_order`) redials the older one: at once, then after one, two, three and then every four `redial_interval`s (2 s; NET-014, before which these counted in `heartbeat_interval`s), for as long as the other is an active member. The older member dials too once the link has been down for five `redial_interval`s, with the same spacing (REC-013): the newer one may be unable to reach it. A device restored from a blob dials every member until it is linked to its host again, since the others hold its old route. A client whose host link drops is `Reconnecting` until the host link is back; after `host_election_after` without the host, the election starts as in §3.8. If both sides of a pair dial at once and both links authenticate to the same transport identity, both keep the link dialed by the lower `peer_id`. A link from a new transport identity replaces the old one.

**`RECONNECT_HELLO{peer_id, reconnect_secret, head, route, mesh}`** is the first message on a member link. The receiver checks the secret against the committed `reconnect_verifier`. Knowing a `peer_id` alone never authenticates (Spec §43).

| Receiver | `mesh` | Answer |
|---|---|---|
| the host | either | `RECONNECT_ACCEPT{roster, current_host, routes, assigned_route_generation}`, binds the link. If the transport identity differs from the route it had, `route_generation` + 1 and `PEER_ROUTE_UPDATE` to every other linked member. Then `HOST_ANNOUNCE` (after the first term) and, if the sender's head is on the host's chain and behind, a `STATE_SYNC_RESPONSE`. `commits` and `head_state` stay empty: catch-up uses the normal sync. |
| a member following a linked host other than the sender | `false` | `RECONNECT_REJECT{NOT_AUTHORITY, current_host, current_term, host_route}` (C-18). The dialer dials that host. |
| any other member | either | `RECONNECT_ACCEPT{roster, current_host}` and binds the link. If `mesh` is `false` and the sender is this member's own host, the host's process restarted and gave up its authority: the member starts an election at once, with the host as a voter. |
| the host, sender not an active member | either | `RECONNECT_REJECT{NOT_A_MEMBER}` (a member holds such a hello until the admitting commit arrives, as in M3). Wrong secret: `AUTH_FAILED`. |

A dialer that gets `NOT_A_MEMBER` from its own host ends with `SessionEnded{Removed}`; `AUTH_FAILED` from its own host ends with `ReconnectFailed`.

**`PEER_ROUTE_UPDATE{peer_id, route_generation, route}`** is accepted from the current host or from the peer itself, over an authenticated link. A route with a generation replaces the stored one only if the generation is higher (or none was stored). A route proven by an authenticated link from that peer replaces it too. Route updates never change membership and carry no secrets (Spec §37). A member that learns a new route for an unlinked peer redials it if it is the newer of the two.

**Own route changes *(M11, P-3)*.** When a device's own route changes (same transport identity, new addresses; `Input::LocalRouteChanged`), it raises its own `route_generation` and sends `PEER_ROUTE_UPDATE` with its own `peer_id` to every linked member. Its generation counts up from the highest it knows for itself, including the `assigned_route_generation` of its host's last `RECONNECT_ACCEPT`. Then:

- The host passes a member's own update on to every other linked member, so members not linked to the mover learn it too.
- Until a new link to a member is authenticated, the mover dials that member itself whenever it has no link to it, whatever the join order, and sends its `PEER_ROUTE_UPDATE` once on that first new link (REC-012). Simultaneous dials are settled as above.
- A host that accepts a `RECONNECT_HELLO` whose route differs from the one it stored rebinds it (`route_generation` + 1, `PEER_ROUTE_UPDATE` to everyone) even when the transport identity is the same: a device that moved while it had no links could not announce the move itself.
- A host whose own route changes also re-advertises (`Output::Advertise`).
- A device that is not a member yet only remembers the new route; its join request carries it.

No wire change: these use the M7 messages.

**Recovery blob.** `RecoveryBlobV1` is a protobuf message in `turnnet.proto`, stored by the app and never sent on the wire:

| Field | Content |
|---|---|
| `version` | `1` |
| `session_id`, `app_id`, `max_players`, `requires_capability`, `joinable` | Session settings |
| `peer_id`, `reconnect_secret` | Identity and its proof. Secret: store securely (REC-003) |
| `commits`, `roster`, `head_state` | The full commit chain (C-10), the roster and this peer's head representation |
| `host_peer_id`, `term` | The authority this peer followed |
| `routes` | Last-known routes of the other members, with generations |
| `pending_actions` | `action_id`, payload and expected context of each unresolved action |
| `policy_id`, `display_metadata`, `play_profile`, `acked_through` | Policy check, client options, and the C-13 ACK mark |

**Resume blob (RES-001).** `ResumeBlobV1` is also local only, written by the current host for continuing a dropped game in a new session. Fields: `version` (1), `previous_session_id`, `previous_host_peer_id`, `app_id`, `max_players`, `requires_capability`, `play_profile`, `policy_id`, `commit_index` and `state_version` of the head, `game_state` (the host's authoritative state) and its `logical_state_hash`, and `seats` (`ResumeSeat`: `peer_id`, `join_order`, `display_metadata`, every active member in join order). No secret. Nothing in it is sent; the new session is created with `game_state` as its initial state.

Restore validates the version, policy id, chain hashes, roster hash, membership, secret and the head state (as a follower would) before using anything. A former host with other members comes back as a voter, not as host; a former host that was alone resumes hosting.

**Grace periods.** The host raises `PeerReconnectGraceExpired` once per outage for a member unreachable for `reconnect_grace_period` (C-6). A device that is `Interrupted` for that long ends with `NoSurvivors` (C-7); one still `Reconnecting` ends with `ReconnectFailed` (D13).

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

## 5. Iroh transport (Phase 2, M9)

### 5.1 ALPN and endpoint

- Every TurnNet Iroh endpoint offers and accepts exactly one ALPN: `turnnet/2` (Decisions IROH-003). Connections with any other ALPN are refused in the TLS handshake and never reach the session decoder.
- In `LOCAL_LAN` the endpoint has relays disabled and no address lookup services (no DNS, no pkarr), so it never contacts the Internet (LAN-002). It starts without waiting for any online state (IROH-011).
- The Iroh `EndpointId` is the link's transport identity, authenticated by Iroh's TLS. It is never a `peer_id` (IROH-004). A fresh key is made at each runtime start; it is never stored in the recovery blob.

**Browser peers** (M34, PLAT-002) speak the same protocol over the same ALPN; there is no browser variant of any message. What differs is only what they can say: their Iroh routes hold a relay URL and no direct address, every link of theirs is relayed, and their `Capabilities` carry `host_capable = false` from the first `HELLO` or `JOIN_REQUEST` on. So they are never elected, never get a host transfer, and receive no recovery material (PRIV-009).

### 5.2 Iroh routes

For `TRANSPORT_KIND_IROH`, a `RouteDescriptor` holds:

| Field | Content |
|---|---|
| `transport_identity` | The 32-byte Iroh `EndpointId` (an ed25519 public key; must be a valid point). |
| `address_data` | An encoded `IrohAddress` in canonical form. |

`IrohAddress` canonical form:

- `direct_addrs`: at most 16 `SocketAddress`es, sorted by (IPv4 before IPv6, address bytes, port) with no duplicates.
- Each `SocketAddress` has `ip` of 4 or 16 bytes and `port` in 1..=65535. Not allowed: unspecified, multicast, IPv4 broadcast, IPv6 link-local (it would need a scope id), IPv4-mapped IPv6 (written as IPv4 instead).
- `relay_url`: unset in `LOCAL_LAN`; if set, 1 to 1 024 bytes. Phases 2–3 keep it in the route but never dial it.
- A receiver rejects a route that breaks any of these rules. Unknown protobuf fields are ignored (§1).
- A sender builds its route from the endpoint's current addresses, drops the ones that are not allowed, and keeps the lowest 16 in canonical order. One route therefore has exactly one byte string, and the core can compare routes byte for byte.

Golden vectors (in `iroh/src/route/tests.rs`):

| Route | `address_data` (hex) |
|---|---|
| `192.168.1.20:49152` | `0a0a0a04c0a8011410808003` |
| `10.0.0.2:7`, `[2001:db8::1]:7`, relay `https://r.example/` | `0a080a040a00000210070a140a1020010db800000000000000000000000110071212` followed by `68747470733a2f2f722e6578616d706c652f` |
| no addresses | empty |

### 5.3 QUIC close codes

| Code | Meaning |
|---|---|
| 0 | Normal close. |
| 1 | Refused: the runtime could not take the connection (no session is running, its accept queue of 16 is full, it is shutting down, or the connection opened no control stream within 10 s), or the ALPN was wrong. |
| 2 | Violation: the core closed the link because the remote broke the protocol (bad framing, bad message, failed authentication). *(M10)* |
| 3 | Timeout: the core closed the link after one of its timeouts (for example an unbound link past `join_timeout`). *(M10)* |
| 4 | Overflow: the link's outbound queue went over its limit (at least 4 MiB, and at least two maximum frames). *(M10)* |
| 5 | Aborted: the session stopped without a goodbye (the app dropped or aborted it). *(M10)* |

A dial that gets no answer fails after 5 s (`DIAL_TIMEOUT`); the core retries on its own schedule (REC-009). A peer that closes with code 0 is reported to the core as `LinkDown{Closed}`; any other end of a link is `LinkDown{Failed}`.

### 5.4 Control stream *(M10)*

- Each link is one QUIC connection with one long-lived bidirectional stream, opened by the dialer (Spec §12.1). QUIC announces a stream only once data is sent on it; the dialer's `HELLO` (§3.2) is that first data.
- The stream carries TurnNet frames (§2) back to back, in both directions. Chunk boundaries mean nothing; the core reassembles frames.
- A graceful close finishes the stream after the last queued frame, waits up to 2 s for the peer to acknowledge it, then closes the connection with code 0.

### 5.5 State transfer streams *(M12, Decisions STREAM-001, plan P-4)*

**When.** A `STATE_COMMIT`, `STATE_SYNC_RESPONSE`, `JOIN_ACCEPT` or `RECONNECT_ACCEPT` whose whole frame (length prefix included) is longer than `max_control_message_bytes` + 4 bytes. Smaller ones, and every other message, stay on the control stream. For the reference games (card games, Ludo) states are small, so this is rare.

**Sender.** At the message's place in the control stream it sends `STATE_TRANSFER_BEGIN`:

| Field | Value |
|---|---|
| `transfer_id` | 16 random bytes |
| `commit_index` | The commit the state belongs to (the last commit carried; 0 if none) |
| `representation_kind`, `representation_hash` | Of the carried head state (0 and empty if none) |
| `declared_length` | Length of the whole frame, prefix included |

Then it opens a new unidirectional QUIC stream on the same connection and writes the 16-byte `transfer_id` followed by the whole frame, and finishes the stream.

**Receiver.**

1. A `BEGIN` is accepted only after the `HELLO` exchange. `transfer_id` must be 16 bytes; `declared_length` must be above 4 and at most `max_frame_bytes` + 4. Otherwise the link is closed (`ERROR{FRAME_TOO_LARGE}`).
2. Every later control message from the link, a later `BEGIN` included, is held in order until the state arrives. At most 1 024 are held, or the link is closed. Held messages from the bound peer still count as signs of life, so a state that takes long to arrive does not make the sender look dead. A held heartbeat from the host also cancels a pending suspicion.
3. The state stream is read with a size cap of `max_frame_bytes` + 4 bytes: a longer stream closes the connection (QUIC close code 2) while it is read, before it is all buffered.
4. The frame must have exactly `declared_length` bytes, a length prefix that agrees, decode as a state-carrying message, and carry the `BEGIN`'s `commit_index` and `representation_hash`. It is then handled as if it had arrived inline, and the held messages after it are handled in order.
5. Streams are not ordered with the control stream, so a stream may arrive before its `BEGIN`. Up to 4 such stream frames per link wait for their `BEGIN`; a fifth, or a repeated `transfer_id`, closes the link.
6. A `BEGIN` whose state has not arrived, or an early stream whose `BEGIN` has not, after `state_transfer_timeout` (default 30 s) closes the link. The normal reconnect and state sync then recover.

Any failure raises `Diagnostic::TransferFailed{link, detail}`. A graceful close of a link waits up to 2 s for its state streams to be written and acknowledged.

### 5.6 Local LAN discovery *(M14, Decisions LAN-003 to LAN-008, plan P-5)*

**mDNS record.** A runtime whose core asks it to advertise (it hosts a session, `Output::Advertise(Some)`) publishes its endpoint with Iroh's mDNS address lookup (`iroh-mdns-address-lookup` 0.6) under the DNS-SD service **`turnnet-v2`**: the record is `<endpoint-id>._turnnet-v2._udp.local`, with the endpoint's direct addresses (loopback addresses left out). Nothing else: no session id, app id, player names or counts (INV-006). Members that do not host, and clients, publish nothing. The record goes when the host stops advertising, its session ends or its process stops.

**Finding a session.** A discovering client listens on the same service and builds a route (§5.2) from each record it sees: the record's endpoint id and its dialable addresses, by the usual route rules. It then probes that route over `turnnet/2`: `HELLO`, then `SESSION_PROBE` (§3), answered by `SESSION_ADVERTISEMENT` from a host, after which the probe link closes. The session data a client shows comes only from that answer (LAN-004). Iroh's TLS proves the endpoint id, so a record that names another device's address with a made-up id fails the handshake.

**Bounds.** At most one probe per endpoint at a time (a core rule; more reports are ignored while one is in flight). A probe that gets no advertisement within `probe_timeout_ms` (5 s) is closed. The client reports every known endpoint again every 3 s, so a changed advertisement (players, joinable) is seen. It follows at most 32 endpoints. A record that expires reports the session as lost.

**Not used for dialing.** mDNS is not the endpoint's address resolver (LAN-008): joins and every later dial use the addresses in routes, which change only through `PEER_ROUTE_UPDATE` and reconnects.

**Diagnostics, not failures (LAN-005).** `RuntimeDiagnostic::MdnsUnavailable` when mDNS cannot start; `LanIsolationSuspected { endpoints_seen, probes_timed_out }` when endpoints were seen but for 10 s every probe dial timed out with no answer at all (client isolation on the Wi-Fi, or a firewall that passes multicast but not QUIC). A refusal or a failed handshake counts as an answer. In both cases, join by invite (LAN-006).



## 6. Platform links: the same-room profile (Phase 6, M24; plan P-6, P-7)

Additive. A runtime of the `SAME_ROOM` profile (`play_profile` = 3 in invites and blobs) gets its links from a platform adapter (Google Nearby, Wi-Fi Aware) instead of Iroh. Everything inside a link, the frames, the messages and the state streams, is as in §2–§5.

### 6.1 Platform routes

For `TRANSPORT_KIND_NEARBY` (3) and `TRANSPORT_KIND_WIFI_AWARE` (4), a `RouteDescriptor` holds:

| Field | Value |
|---|---|
| `transport_identity` | The runtime's **transport identity**: 16 random bytes picked at start. The adapter carries it in its advertisement and connection requests. A restarted process gets a new one (a route change, REC-004). |
| `address_data` | An encoded `PlatformAddress`: `adapter_data`, the adapter's dialing hints, at most 256 bytes, possibly empty (Nearby dials by the identity it discovers). |

A route of another kind, an identity that is not 16 bytes, address data that does not decode, or hints over 256 bytes are refused (`DialError::BadPlatformRoute`), and nothing is dialed. The identity proves nothing, unlike an Iroh endpoint id: anyone can claim one. Admission rests on the join rules, join capabilities and reconnect secrets (Spec §43), as on every transport.

### 6.2 Link preamble

The adapter moves bytes in order on each link. Before a link reaches the core, each end sends one 21-byte preamble on it: `"TNPL"`, the version byte `1`, then its 16-byte transport identity. A link is handed to the core (`Input::LinkUp` with that identity as `observed_identity`) only after the other end's preamble has arrived. The link is closed instead when:

- the preamble is malformed;
- a dialed link answers with another identity than the route named;
- an inbound link claims this runtime's own identity;
- the link is not open with both preambles through within the connect timeout (20 s by default; Nearby links over Bluetooth take seconds to set up).

Bytes after the preamble are the link's frames. Bytes that arrive before the adapter reports an outbound link open are kept.

### 6.3 State streams

`Output::SendStream` becomes the adapter's stream send (Nearby: a `STREAM` payload) with the 16-byte `transfer_id`. The receiver delivers the whole frame with its `transfer_id`. One longer than `max_frame_bytes` + 4 drops the link. The rules of §5.5 apply unchanged.

### 6.4 Presence

The driver tells the adapter what to advertise and scan for: `advertise_session` (the core's `Advertise`, on the host), `discover` (the core's `Discover`), and `in_session` (this device is a member: it keeps advertising its identity, so other members can link to it, reconnect, and find a new host after migration; plan P-8). As on the LAN (§5.6), a discovered endpoint is probed with `SESSION_PROBE`. The session data a client shows comes only from the host's answer. Advertisements carry the identity and the adapter's own service scoping, nothing about the session (INV-006).

### 6.5 Inside the adapters: Nearby and Wi-Fi Aware *(M25, M27)*

These bytes are between two TurnNet adapters. The core never sees them; they carry the links of §6.2.

**Service scope.** Nearby's service id and Wi-Fi Aware's service name are both `"turnnet-"` followed by the hex of the first 12 bytes of SHA-256(`app_id`). Devices of other games, or of a game version with another `app_id`, never see each other.

**Advertised info** (Nearby endpoint info, Aware service-specific info), 20 bytes:

| Bytes | Field |
|---|---|
| 0–1 | `"TN"` |
| 2 | version `1` |
| 3 | flags: bit 0 set while the device hosts a session |
| 4–19 | the 16-byte transport identity |

A device advertises while it is in a session (the host flag only while it hosts) and scans while the app discovers or while it must link to an identity it has not seen. Only hosts are reported to the core as found endpoints. There is nothing about the session in the info (INV-006).

**Channels.** Nearby holds one connection per pair of devices, and Aware data paths are scarce, so one connection (Nearby) or data path (Aware) carries every TurnNet link between two devices as a *channel*. A channel is named by the link number of the side that opened it, plus a flag saying whether the sender opened it. Every message is:

| Bytes | Field |
|---|---|
| 0–3 | sequence number (u32, big-endian), per connection and direction, from 0 |
| 4 | type: `1` OPEN, `2` DATA, `3` CLOSE, `4` STREAM |
| 5 | flags: bit 0 set when the sender opened the channel |
| 6–13 | channel (u64, big-endian) |
| 14– | body |

- `OPEN` opens a channel; the receiver makes a new inbound link for it.
- `DATA` carries link bytes. A link frame larger than the payload limit is split over several `DATA` messages, in order.
- `CLOSE` ends a channel.
- **Nearby:** each message is one BYTES payload. The receiver hands messages on in sequence order whatever order they arrive in, holding up to 4 096 early ones; a gap that never fills drops the connection. A state frame goes as a STREAM payload, announced by a `STREAM` message whose body is the 16-byte `transfer_id` and the STREAM payload's id (the same on both sides). Whichever of the two arrives first waits for the other, up to 4.
- **Wi-Fi Aware:** messages go over a TCP socket on the data path, each preceded by its length (u32, big-endian; at most 17 MiB). The sequence number is 0, since TCP keeps the order. A `STREAM` message's body is the `transfer_id` followed by the whole state frame.

**Wi-Fi Aware connect request.** To link to a device it has discovered, the dialer sends it a discovery message: `"TNAQ"`, the dialer's 16-byte identity, then a fresh random passphrase (24 hex characters). The receiver sets up the data path as responder and the dialer as initiator, both with that passphrase (WPA2-PSK on the path), then the dialer connects a TCP socket to the port the responder put in its network specifier. When two devices dial each other at once, the dial from the smaller identity wins, and the other side answers it instead of its own.

**Connections accepted automatically** (plan Q-8): any TurnNet device's connection request is accepted. Membership is decided by the session: join rules, capabilities and reconnect secrets.
