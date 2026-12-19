---
document: turnnet_session_api_reference
version: 0.3
status: draft
date: 2026-12-19
audience:
  - turnnet-core implementers
  - driver / transport authors
  - game developers (see Game_Integration_Guide.md for the tutorial view)
source_of_truth: core/src/session/ (this file follows the code; Phase1_Implementation_Plan.md §10 lists deviations from the plan)
---

# TurnNet Session API (reference)

Reference for the sans-IO `SessionCore`. The tutorial view is the [Game Integration Guide](Game_Integration_Guide.md) §5.

> **Status: draft.** Everything marked *(M3)* to *(M6)* exists and is tested. Items marked *planned* do not exist yet. Pre-1.0: signatures may still change.

| Area | Milestone |
|---|---|
| `create`, `new_idle`, `Input`/`Output`, discovery, join, member mesh, heartbeats, `SetJoinable` | **M3, built** |
| `SubmitAction`, commits for actions, ACKs, state sync, `Leave`/`RemovePeer`, invites | **M4, built** |
| Non-trivial `StateReplicationPolicy`, eligibility rules, policy check at join | **M5, built** |
| Election, host transfer, `HostChanged`, conflict fencing, `End` | **M6, built** |
| `restore`, `export_recovery_blob`, lifecycle inputs, reconnect | M7 |

---

## 1. Model

```
Input  ──►  SessionCore::handle(now, input, &mut game)  ──►  Vec<Output>
```

- No sockets, threads, clocks or global RNG inside the core. The driver supplies `now` and an `Env`.
- Same `Env` seed plus the same input sequence gives byte-identical outputs. `turnnet-sim` relies on this.
- `GameAdapter` is called **only from inside** `handle` / `create`. Never call into the core from an adapter callback.
- One `SessionCore` is single-threaded. The driver serializes all calls.
- Iteration order inside the core is deterministic (ordered maps), so output order is stable.

## 2. Construction *(M3)*

```rust
impl SessionCore {
    pub fn create(opts: CreateSessionOptions, env: Env, now: Millis, game: &mut dyn GameAdapter)
        -> Result<(Self, Vec<Output>), CreateError>;
    pub fn new_idle(opts: ClientOptions, env: Env, now: Millis) -> Result<Self, OptionsError>;
    // planned (M7): pub fn restore(blob: &[u8], env: Env, now: Millis, game: &mut dyn GameAdapter) -> ...
}
```

| Constructor | Use | Result |
|---|---|---|
| `create` | You host. Commits `InitialState` (`commit_index=1`, `state_version=0`, `term=1`, `membership_epoch=1`), shows it to the adapter, returns `Advertise(Some(..))`. | state `Hosting`, `join_order` 0 |
| `new_idle` | You will discover or join. | state `Idle` |

`CreateSessionOptions`: `play_profile`, `max_players` (2–8), `initial_game_state`, `join_policy`, `app_id` (1–128 bytes, the version gate), `display_metadata` (≤ 256 B). `ClientOptions`: `play_profile`, `app_id`, `display_metadata`.

`Env { rng, policy, config, local_route }`:

- `rng`: any `RngCore + Send`. Ids, secrets and nonces come from it. Tests pass a seeded `ChaCha8Rng`.
- `policy`: `TrustedFullReplication` unless the game hides information (M5).
- `config`: `SessionConfig`, see Guide §11. Durations are in milliseconds (`*_ms`).
- `local_route`: how other devices can dial this one. Sent to the host when joining and shared with other members.

## 3. Input

```rust
pub enum Input {
    LinkUp { link, connect: Option<ConnectId>, observed_identity: TransportIdentity, inbound: bool },
    LinkDown { link, reason },
    ConnectFailed { connect: ConnectId },
    Frame { link, bytes: Bytes },
    Discovery(DiscoveryEvent),      // EndpointFound(route) | EndpointLost(route)
    Tick,
    Command(Command),
}
```

| Input | Driver responsibility |
|---|---|
| `LinkUp` | Answer to `Output::Connect` (set `connect` to its id, `inbound: false`) or report an inbound connection (`connect: None`). `link` is driver-allocated and unique for the process. `observed_identity` is what the transport authenticated for the remote end; the core checks it against the route it dialed and against the remote's `HELLO`. |
| `LinkDown` | A link closed or failed. Changes connectivity only, never membership. |
| `ConnectFailed` | The dial for `connect` failed. |
| `Frame` | Bytes read from the link, in **any chunking**. The core reassembles frames. A bad frame closes that link and produces a `Diagnostic`; it never fails the call. |
| `Discovery` | The platform found or lost an advertising endpoint. |
| `Tick` | Call at or after `next_deadline()`. Extra ticks are harmless. |

`handle` never returns `Result`. Bad input becomes a `Diagnostic`, a closed link, or an event.

### 3.1 Commands *(M4)*

```rust
pub enum Command {
    StartDiscovery(DiscoveryFilter), StopDiscovery,
    JoinDiscovered(DiscoveredSession),
    JoinInvite(TurnNetInvite),
    SetJoinable(bool),
    CreateInvite(InviteOptions),          // { ttl_ms: Option<u64>, max_uses: Option<u32> }
    RevokeInvite(InviteId),
    SubmitAction { payload: Vec<u8>, action_id: Option<ActionId> },
    RemovePeer(PeerId),
    Leave,
    End,                                  // M6
}
```

| Command | Who | Notes |
|---|---|---|
| `StartDiscovery(filter)` | `Idle` | Emits `Output::Discover(Some(filter))`. Each endpoint the driver reports is probed; results arrive as `SessionDiscovered`. `filter.app_id` hides other apps. |
| `StopDiscovery` | `Discovering` | Back to `Idle`. |
| `JoinDiscovered(d)` | `Idle`/`Discovering` | If `d.app_id` differs from yours: immediate `JoinRejected{AppMismatch}`. Otherwise dials the host. Each attempt gets `join_timeout`; failures retry up to `max_join_retries` times, one `heartbeat_interval` apart. Ends in `SessionJoined` or `JoinRejected`. |
| `JoinInvite(invite)` | `Idle`/`Discovering` | Like `JoinDiscovered`, dialing `invite.host_route` and presenting `invite.capability`. Another `app_id` gives `JoinRejected{AppMismatch}`, another protocol major `JoinRejected{ProtocolMismatch}`, both without dialing. |
| `SetJoinable(bool)` | host | App-owned admission flag (C-5). Admission also needs a free slot. Re-advertises. |
| `CreateInvite(opts)` | host | Raises `InviteCreated(invite)`. `ttl_ms` counts from now on the host's clock; `max_uses` counts successful joins. Only `RequireCapability` sessions check capabilities. |
| `RevokeInvite(id)` | host | The invite admits nobody else. `UnknownInvite` if there is no such invite. |
| `SubmitAction { payload, action_id }` | member, in `Hosting`/`ConnectedHost`/`ConnectedClient`; a client also in `HostSuspected`/`Migrating`/`Interrupted` | Raises `ActionSubmitted{action_id}` (the core picks the id if `None`), then exactly one `ActionCommitted` or `ActionRejected` with that id. The host's own actions resolve inside the same call. A client resends every `action_response_timeout` with the same id until it has a result. An id already in the chain resolves at once as `ActionCommitted`; one already pending is refused (`ActionPending`). During an election a client's actions stay pending and go to the new host on `HostChanged`, with the same id. |
| `RemovePeer(peer)` | host | Commits `MEMBER_REMOVE`. The member stays as a tombstone, so its `join_order` is never reused. `UnknownPeer` for the host itself or a non-member. |
| `Leave` | member | A client enters `Leaving` and sends `PEER_LEFT`; it ends (`SessionEnded{Left}`) on its `MEMBER_LEAVE` commit, or after `action_response_timeout` if no answer comes. A host alone ends at once. A host with members *(M6)* hands over: it sends `HOST_TRANSFER` to the lowest-join-order connected, `host_capable`, migration-eligible member and enters `Leaving`; that member announces itself at term + 1 and commits the old host's `MEMBER_LEAVE` as its first commit, which ends the old host (`Left`), or the old host gives up after `election_round_timeout`. With no such member the host sends `SESSION_END` (everyone else gets `SessionEnded{NoEligibleHost}`). During an election a client simply ends (`Left`). Refused in `AuthorityConflict`. |
| `End` *(M6)* | host | Sends `SESSION_END`; every member gets `SessionEnded{Ended}`, and so does the host. A non-host is refused (`NotHost`). In `AuthorityConflict` any device may `End` its own copy; it is the only way out of that state. |

A command that is not valid right now is ignored with `Diagnostic::CommandRejected(e)`, `e` one of `NotHost`, `WrongState(state)`, `UnknownPeer`, `UnknownInvite`, `ActionPending`, `Unsupported(why)`.

After `SessionEnded` the core is in `Ended`: it closes inbound links, refuses every command and has no deadline.

## 4. Output

```rust
pub enum Output {
    Send { link, frame: Bytes },
    Connect(ConnectRequest),                     // { id, route, purpose }
    Close { link, reason },
    Advertise(Option<SessionAdvertisement>),
    Discover(Option<DiscoveryFilter>),
    Event(SessionEvent),
    Diagnostic(Diagnostic),
}
```

Execute outputs **in order**. A `Close` must happen after the `Send`s before it: a rejection is sent and then the link is closed, and the remote must get the rejection.

| Output | Driver action |
|---|---|
| `Send` | Write to the link. If the link is gone, drop silently. |
| `Connect` | Dial `route`. Report `LinkUp{connect: Some(id)}` or `ConnectFailed`. The core owns retry policy. |
| `Close` | Flush, then close. |
| `Advertise(Some(ad))` | Start or update advertising. Re-sent whenever the player count or `joinable` changes. `ad.route` is what scanners will dial. `None` stops it. |
| `Discover(Some(f))` / `Discover(None)` | Start or stop scanning. Report each advertiser as `EndpointFound`, and report it again when its advertisement changes. |
| `Event` | Hand to the UI. The adapter already received it through `on_session_event`. |
| `Diagnostic` | Developer logging only. |

## 5. Events *(M4)*

```rust
pub enum SessionEvent {
    SessionDiscovered(DiscoveredSession),    // new or changed advertisement
    SessionLost { session_id },
    SessionJoined { session_id, peer_id, join_order, host },
    JoinRejected { reason: JoinRejectReason },
    PeerJoined { peer_id, join_order },
    PeerConnectionChanged { peer_id, connectivity },     // Connected | Degraded | Unreachable
    PeerLeft { peer_id, reason: LeaveReason },           // Voluntary | Removed
    StateCommitted { commit_index, state_version, membership_epoch, kind },
    ActionSubmitted { action_id },
    ActionCommitted { action_id, commit_index },
    ActionRejected { action_id, reason: ActionRejectReason },
    InviteCreated(TurnNetInvite),
    HostSuspected { host },                              // M6: election started here
    HostChanged { host, term },                          // M6
    HostMigrationFailed { round, reason },               // M6: CandidateUnresponsive | NoReachablePeers | CannotReconstruct
    AuthorityConflict(ConflictReport),                   // M6: fenced
    SessionEnded { reason: SessionEndReason },           // Left | Removed | Ended | NoEligibleHost
}
```

`ActionRejectReason`: `GameRules{code}` (your adapter's code; `0` means the core refused the adapter's result, such as a state above `max_state_payload`), `StaleContext`, `NotAuthority`, `NotAMember`, `PayloadTooLarge`, `SessionPaused`, `SessionEnded` (the device's session ended first).

`JoinRejectReason`: `NotJoinable`, `SessionFull`, `CapabilityRequired`, `CapabilityInvalid`, `CapabilityExpired`, `PeerIdConflict`, `NotAuthority`, `SessionEnded`, `AppMismatch`, `PolicyMismatch` (M5), `ProtocolMismatch`, `Timeout`, `Unreachable`, `InvalidResponse`.

Contract:

- `StateCommitted` is delivered to every member, host included, in strictly increasing `commit_index` order, no repeats. A joiner's first one is the commit that admitted it. After a state sync only the synced head is delivered; the commits it skipped get none. The state itself goes to `GameAdapter::on_state_committed`.
- `ActionSubmitted`, `ActionCommitted` and `ActionRejected` go only to the submitting device. Each submit gets exactly one result, even when the action was retried or its commit arrived through a sync.
- `PeerLeft` and `PeerJoined` are raised for roster changes learned through a sync too. A device is never told `PeerLeft` about itself; it gets `SessionEnded`.
- A device is told about `PeerJoined` for members admitted after it arrived. Earlier members are in the roster it received (`peers()`).
- `Unreachable` means no link; `Degraded` means a link with no frames for `peer_suspect_after`. Neither changes membership.
- `PeerConnectionChanged` is not raised for a member's initial state. A joiner learns each earlier member is `Connected` when the mesh link to it authenticates.
- `JoinRejected` returns the core to `Idle`.
- *(M6)* `HostSuspected` starts an election on this device (state `HostSuspected`, then `Migrating`); `HostChanged` ends it, exactly once per new term, on every member including the new host. Between them no gameplay commit happens. `HostMigrationFailed` reports a failed round; another round follows. `NoReachablePeers` means this device is alone and is `Interrupted` (it waits; ending after the grace period and resuming on reconnect are M7, D7).
- *(M6)* `AuthorityConflict(report)`: split-brain detected. `report` has the `kind` (`SameTermDifferentHost`, `SameIndexDifferentHash`, `IncompatibleHigherTerm`, `DivergentBranches`), this device's head and host, and the other side's head and host when known: metadata only, never state. Pending actions are rejected with `SessionPaused`. The session is fenced: no commits, no host switching, no merge. Only `End` leaves.
- *(M6)* `SessionEnded{NoEligibleHost}`: the host left with no eligible successor, or an election found members but none that can host (Plan §9 test 32). `SessionEnded{Ended}`: the host ended the session, or this device did with `End`.

*Planned (M7):* `PeerReconnectGraceExpired`, `SessionEnded{NoSurvivors}`.

## 6. Diagnostics

`Diagnostic` variants never change state: `CommandRejected`, `MalformedFrame`, `UnexpectedMessage`, `HelloIdentityMismatch`, `ProtocolMismatch`, `WrongSession`, `SenderMismatch`, `StaleTerm`, `DuplicateMessage`, `InvalidCommit`, `HostCommitFailed`, `SyncFailed`, `GameStateTooLarge`, `CommitGap`, `MeshAuthFailed`, `UnknownLink`, `UnknownConnect`, `ConnectFailed`, `ClockWentBackwards`, and *(M6)* `OrphanTailDiscarded{base, discarded}` (a returning former host dropped commits only it held, C-13) and `ElectionIgnored{link, detail}`.

## 7. Game and policy traits

```rust
pub trait GameAdapter {
    fn validate_and_apply(&mut self, actor: PeerId, action: &[u8], state: &[u8]) -> ActionOutcome;
    fn on_state_committed(&mut self, visible: &StateRepresentation, sv: StateVersion, ci: CommitIndex);
    fn on_session_event(&mut self, event: &SessionEvent);
}
```

- `validate_and_apply` runs only on the host, once per action that passes the core's checks, and never for an `action_id` already committed. It must be pure (Guide §3.2). `ActionOutcome::Accepted.event` is not delivered to other devices yet.
- `on_state_committed` and `on_session_event` run on every device and must not block or call into the core.
- `NullGame` (accepts nothing) is provided for observers and tests.

`StateReplicationPolicy` is in `visibility/`. The default is `TrustedFullReplication` (policy id 1). The trait adds `representation_kind()` and a default `build_representation()` to the plan's §4.4 shape.

Hidden information (M5):

- Every device must run the same policy. The joiner's `Capabilities.policy_id` is checked by the host; a mismatch gives `JoinRejected{PolicyMismatch}`.
- `on_state_committed` receives this device's own representation: `public_state` for everyone, `private_state` and `recovery_material` as the policy gave them. Render from public plus private.
- `migration_capability_for` decides the committed `migration_eligible_peers`. The host refuses a commit in which an eligible member cannot rebuild the state from its representation (`HostCommitFailed`). `visibility::build_checked` runs the same check, so a policy can be unit-tested against it.
- `CreateError::Policy` reports an inconsistent policy for the initial state.
- `turnnet-sim` ships `PublicPrivatePolicy` and `Rules::HiddenCards` as a worked example.

## 8. Queries and timing

```rust
pub fn state(&self) -> SessionState;
pub fn info(&self) -> Option<SessionInfo>;          // None until hosting or admitted
pub fn peers(&self) -> Vec<PeerView>;               // roster order; own entry has connectivity None
pub fn current_host(&self) -> Option<PeerId>;
pub fn my_peer_id(&self) -> Option<PeerId>;
pub fn is_host(&self) -> bool;
pub fn commit_chain(&self) -> Option<&CommitChain>;
pub fn roster(&self) -> Option<&Roster>;
pub fn head_state(&self) -> Option<&StateRepresentation>;
pub fn invite_uses(&self, id: InviteId) -> Option<u32>;    // host that issued it
pub fn next_deadline(&self) -> Option<Millis>;
// planned (M7): export_recovery_blob
```

- Queries take `&self` and never change state.
- `PeerView::acked_through` is the highest commit that member acknowledged; only the host knows it.
- `next_deadline()` is only valid until the next `handle`. Recompute after every call.
- `now` must be non-decreasing. A decrease is ignored and reported as `Diagnostic::ClockWentBackwards`.
- When the driver has nothing scheduled and `next_deadline()` is `None`, no tick is needed.

## 9. Link protocol in one page

Details: [protocol.md](protocol.md) §3.2.

1. Dial → both sides exchange `HELLO`; each checks the claimed transport identity against what the transport observed.
2. Probe: `SESSION_PROBE` → `SESSION_ADVERTISEMENT`, then the prober closes.
3. Join: `JOIN_REQUEST` → host checks `app_id`, policy id, `joinable`, capacity, join policy, peer-id uniqueness (in that order) → commits `MEMBER_JOIN` → `JOIN_ACCEPT` to the joiner (full commit chain, roster, reconnect secret, head state, routes) and `STATE_COMMIT` + `PEER_ROUTE_UPDATE` to existing members, who answer with `STATE_ACK`.
4. Mesh: the joiner dials every earlier member and authenticates with `RECONNECT_HELLO{mesh}` carrying its reconnect secret; the receiver checks it against the committed verifier. A hello from a not-yet-known peer is held until the admitting commit arrives.
5. Liveness: every `heartbeat_interval` each member sends `HEARTBEAT` on every authenticated link; any valid frame refreshes liveness.
6. Actions: `ACTION_SUBMIT` (with `action_id`) → host checks membership, size, the committed `action_id` set, then context, then calls the game → `STATE_COMMIT` to everyone, or `ACTION_REJECT` to the submitter.
7. Catch-up: a follower that sees a gap, or a host heartbeat ahead of it, sends `STATE_SYNC_REQUEST`; the host answers with the missing commits, the roster and the follower's head representation.
8. Leaving: `PEER_LEFT` → host commits `MEMBER_LEAVE`; removal is a host-decided `MEMBER_REMOVE`. Both go to everyone, the departing member included.
9. Election *(M6)*: host silent for `host_election_after` → `HOST_SUSPECTED` (with head and flags) to every member → after one `heartbeat_interval`, everyone picks the base (highest head) and the candidate (lowest join order among reachable, `host_capable`, eligible members **holding the base**, D9) → `HOST_PROPOSE` → `HOST_ACK` → `HOST_ANNOUNCE` once every member it heard from has ACKed (or at the round deadline with at least one ACK) → followers catch up by sync.
10. Re-announcement *(M6)*: a host after the first term re-sends `HOST_ANNOUNCE` (at most once per heartbeat interval) to a member that sends an older term, recovers from `Degraded`, or has not yet confirmed it follows (`HOST_ACK` or `STATE_ACK`). The receiver reconciles (Plan §7.8): it follows, drops an unacked tail of its own (C-13), or fences.
11. Ending *(M6)*: `SESSION_END` from the host.

Followers verify everything a host sends: hash chain, roster hash, representation kind and hash, eligibility digest, and that the host is the one they joined. The logical state hash is checked by every device that can rebuild the state; under a hidden-information policy the others take it as metadata ([protocol.md](protocol.md) §3.7).

## 10. Known limits in M6

- A member whose link drops stays `Unreachable`: nothing redials until M7. While links stay up, missed commits are recovered by state sync. Election, transfer and fencing use the links that are up.
- A lone survivor stays `Interrupted` (D7): no grace-period end, no reconnect acceptance until M7.
- A dead host stays an active member until the app removes it (C-6; grace-expiry events are M7).
- Invites are host-local and stop working after a host change (C-16).
- A lost `JOIN_ACCEPT` can leave a ghost member (see Phase 1 plan §11).
- `ActionOutcome::Accepted.event` is not delivered (D1).
- Recovery material is whatever bytes the policy returns; the core does not encrypt it (D4).
