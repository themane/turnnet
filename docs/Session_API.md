---
document: turnnet_session_api_reference
version: 0.5
status: draft
date: 2027-01-01
audience:
  - turnnet-core implementers
  - driver / transport authors
  - game developers (see Game_Integration_Guide.md for the tutorial view)
source_of_truth: core/src/session/ (this file follows the code; Phase1_Implementation_Plan.md §10 lists deviations from the plan)
---

# TurnNet Session API (reference)

Reference for the sans-IO `SessionCore`. The tutorial view is the [Game Integration Guide](Game_Integration_Guide.md) §5.

> **Status: draft, Phase 1 complete.** Everything marked *(M3)* to *(M7)* exists and is tested; M8 added no API (only internal fixes found by the soak, see the Phase 1 Plan's "M8 as built"). Items marked *planned* do not exist yet. Pre-1.0: signatures may still change.

| Area | Milestone |
|---|---|
| `create`, `new_idle`, `Input`/`Output`, discovery, join, member mesh, heartbeats, `SetJoinable` | **M3, built** |
| `SubmitAction`, commits for actions, ACKs, state sync, `Leave`/`RemovePeer`, invites | **M4, built** |
| Non-trivial `StateReplicationPolicy`, eligibility rules, policy check at join | **M5, built** |
| Election, host transfer, `HostChanged`, conflict fencing, `End` | **M6, built** |
| Reconnect and redial, route rebinding, `restore`, `export_recovery_blob`, `SetLifecycle`, grace periods | **M7, built** |
| `PlayProfile::SameRoom` (wire code 3), `PlayProfile::code`/`from_code` | **M24, built** |
| Web SDK for browser players (§12) | **M34–M38, built** |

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
    pub fn restore(blob: &[u8], env: Env, now: Millis, game: &mut dyn GameAdapter)
        -> Result<(Self, Vec<Output>), RestoreError>;                       // M7
}
```

| Constructor | Use | Result |
|---|---|---|
| `create` | You host. Commits `InitialState` (`commit_index=1`, `state_version=0`, `term=1`, `membership_epoch=1`), shows it to the adapter, returns `Advertise(Some(..))`. | state `Hosting`, `join_order` 0 |
| `new_idle` | You will discover or join. | state `Idle` |
| `restore` *(M7)* | Your process died and restarted; `blob` is what `export_recovery_blob()` returned before. `env.local_route` is the new process's route. Shows the saved head to the adapter and dials the members. | state `Reconnecting` (a former host that was alone: `Hosting`) |

`restore` checks the whole blob first and restores nothing if any check fails (`RestoreError`): `Malformed` (does not decode), `UnsupportedVersion(v)`, `PolicyMismatch` (the `env.policy` differs from the one the blob was written under), `InvalidChain` (a hash or link in the commit chain is wrong), `Inconsistent(what)` (roster, state, ids or settings do not match the chain), `NotAMember` (the blob's own roster no longer lists this peer as active), `BadSecret` (the reconnect secret does not match the roster's verifier), `CannotResumeHost` (a former host that was alone cannot rebuild its state from its representation).

After `restore` the peer keeps its `peer_id`, `join_order`, chain, state and pending actions (same `action_id`s, so they still commit at most once). A former host with other members does **not** take authority back from the blob, which may be older than what it last committed: the members elect a host for the next term (it may win again). See Plan "M7 as built".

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
    LocalRouteChanged(RouteDescriptor),  // M11 (P-3)
    StreamFrame { link, transfer_id: TransferId, bytes: Bytes },  // M12 (P-4)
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
| `Discovery` | The platform found or lost an advertising endpoint. *(M14)* While a probe to that endpoint (same transport identity) is being dialed or waits for its advertisement, another `EndpointFound` for it is ignored; once the probe is done, the next one probes again. So a driver may report endpoints as often as it likes. |
| `LocalRouteChanged(route)` *(M11)* | This device's own route changed: same transport identity, new addresses. The core tells the members (protocol.md §3.9) and uses it from now on; it raises `Diagnostic::LocalRouteChanged{route_generation}`. A route equal to the current one is ignored. `turnnet-iroh` sends this itself when the endpoint's addresses change. |
| `StreamFrame` *(M12)* | A whole frame that arrived on its own transport stream, tagged with the `transfer_id` the sender gave it (protocol.md §5.5). Deliver it in one piece, after checking it is at most `max_frame_bytes` + 4 bytes. It may come before or after its `STATE_TRANSFER_BEGIN` on the link's control stream. |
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
    SetLifecycle(Lifecycle),              // M7: Foreground | Background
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
| `SubmitAction { payload, action_id }` | member, in `Hosting`/`ConnectedHost`/`ConnectedClient`; a client also in `Reconnecting`/`HostSuspected`/`Migrating`/`Interrupted` | Raises `ActionSubmitted{action_id}` (the core picks the id if `None`), then exactly one `ActionCommitted` or `ActionRejected` with that id. The host's own actions resolve inside the same call. A client resends every `action_response_timeout` with the same id until it has a result. An id already in the chain resolves at once as `ActionCommitted`; one already pending is refused (`ActionPending`). During an election, or while `Reconnecting`, a client's actions stay pending and go to the host on `HostChanged` or `ConnectionRestored`, with the same id. *(M7)* An `ACTION_REJECT{NOT_AUTHORITY}` from a peer that turned out not to be the host keeps the action pending instead of rejecting it. |
| `RemovePeer(peer)` | host | Commits `MEMBER_REMOVE`. The member stays as a tombstone, so its `join_order` is never reused. `UnknownPeer` for the host itself or a non-member. |
| `Leave` | member | A client enters `Leaving` and sends `PEER_LEFT`; it ends (`SessionEnded{Left}`) on its `MEMBER_LEAVE` commit, or after `action_response_timeout` if no answer comes. A host alone ends at once. A host with members *(M6)* hands over: it sends `HOST_TRANSFER` to the lowest-join-order connected, `host_capable`, migration-eligible member and enters `Leaving` (a member's `host_capable` is known from the `Capabilities` its link opened with, then from its heartbeats: HM-020); that member announces itself at term + 1 and commits the old host's `MEMBER_LEAVE` as its first commit, which ends the old host (`Left`), or the old host gives up after `election_round_timeout`. With no such member the host sends `SESSION_END` (everyone else gets `SessionEnded{NoEligibleHost}`). During an election a client simply ends (`Left`). Refused in `AuthorityConflict`. |
| `SetLifecycle(l)` *(M7)* | any | `Background`: this device stops being `host_capable` (D12), so elections pass it over; a host keeps its role. If the device has no links left it raises `SessionInterrupted` once. `Foreground`: `host_capable` comes back and every missing link is dialed now. |
| `End` *(M6)* | host | Sends `SESSION_END`; every member gets `SessionEnded{Ended}`, and so does the host. A non-host is refused (`NotHost`). In `AuthorityConflict` any device may `End` its own copy; it is the only way out of that state. |

A command that is not valid right now is ignored with `Diagnostic::CommandRejected(e)`, `e` one of `NotHost`, `WrongState(state)`, `UnknownPeer`, `UnknownInvite`, `ActionPending`, `Unsupported(why)`.

After `SessionEnded` the core is in `Ended`: it closes inbound links, refuses every command and has no deadline.

## 4. Output

```rust
pub enum Output {
    Send { link, frame: Bytes },
    SendStream { link, transfer_id, frame: Bytes },  // M12 (P-4)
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
| `SendStream` *(M12)* | Send `frame` on a new transport stream of the link, tagged with `transfer_id`, so the other side gets it as `Input::StreamFrame`. Its `STATE_TRANSFER_BEGIN` was just `Send`. Used for state-carrying messages larger than `max_control_message_bytes`; smaller ones stay inline. |
| `Connect` | Dial `route`. Report `LinkUp{connect: Some(id)}` or `ConnectFailed`. The core owns retry policy. `purpose` is `Probe`, `Join`, `Mesh{peer}` or *(M7)* `Reconnect{peer}`. |
| `Close` | Flush, then close. |
| `Advertise(Some(ad))` | Start or update advertising. Re-sent whenever the player count or `joinable` changes. `ad.route` is what scanners will dial. `None` stops it. |
| `Discover(Some(f))` / `Discover(None)` | Start or stop scanning. Report each advertiser as `EndpointFound`, and report it again when its advertisement changes. *(M14)* `turnnet-iroh` executes both with mDNS (protocol.md §5.6): it publishes only while `Advertise(Some)` holds, and while scanning reports every known endpoint again every 3 s. |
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
    PeerReconnectGraceExpired { peer_id },               // M7, host only (C-6)
    PeerRouteChanged { peer_id, route_generation },      // M7: route rebinding
    ConnectionRestored,                                  // M7
    SessionInterrupted,                                  // M7: backgrounded with no links
    SessionEnded { reason: SessionEndReason },           // Left | Removed | Ended | NoEligibleHost | NoSurvivors | ReconnectFailed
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
- *(M6)* `HostSuspected` starts an election on this device (state `HostSuspected`, then `Migrating`); `HostChanged` ends it, exactly once per new term, on every member including the new host. Between them no gameplay commit happens. `HostMigrationFailed` reports a failed round; another round follows. `NoReachablePeers` means this device is alone and is `Interrupted`: it keeps redialing and accepts members that reconnect to it, and they elect together (C-7).
- *(M6)* `AuthorityConflict(report)`: split-brain detected. `report` has the `kind` (`SameTermDifferentHost`, `SameIndexDifferentHash`, `IncompatibleHigherTerm`, `DivergentBranches`), this device's head and host, and the other side's head and host when known: metadata only, never state. Pending actions are rejected with `SessionPaused`. The session is fenced: no commits, no host switching, no merge. Only `End` leaves.
- *(M6)* `SessionEnded{NoEligibleHost}`: the host left with no eligible successor, or an election found members but none that can host (Plan §9 test 32). `SessionEnded{Ended}`: the host ended the session, or this device did with `End`.

- *(M7)* A client that loses its link to the host goes `Reconnecting` (gameplay pauses) and redials. When the host link is back it returns to `ConnectedClient` and raises `ConnectionRestored`, which is also raised once after a `restore`, or after an election that found nobody, when the device is linked to a host again. If the host does not come back within `host_election_after`, the election starts as in M6.
- *(M7)* `PeerReconnectGraceExpired{peer_id}`: host only, once per outage, when a member stayed unreachable for `reconnect_grace_period` (C-6). The member stays in the roster until the app calls `RemovePeer`.
- *(M7)* `PeerRouteChanged{peer_id, route_generation}`: a member came back from a new transport identity (after a restart). Membership is unchanged. Raised on the host, and on members that receive the host's `PEER_ROUTE_UPDATE`.
- *(M7)* `SessionInterrupted`: the app reported `Background` and the device has no links left (REL-003). It reconnects after `Foreground`.
- *(M7)* `SessionEnded{NoSurvivors}`: the device was `Interrupted` (an election found no other member) for `reconnect_grace_period` (C-7). `SessionEnded{ReconnectFailed}`: it was still `Reconnecting` when the grace period ended, or its host refused its reconnect secret (D13). `SessionEnded{Removed}` is also raised when the host answers a reconnect with `NOT_A_MEMBER`: the device was removed while it was away. In practice a device that is cut off from everyone reports `NoSurvivors`, because its election runs first; `ReconnectFailed` mostly appears for a restored former host that reaches nobody. The app may `restore` again from its saved blob later.

## 6. Diagnostics

`Diagnostic` variants never change state: `CommandRejected`, `MalformedFrame`, `UnexpectedMessage`, `HelloIdentityMismatch`, `ProtocolMismatch`, `WrongSession`, `SenderMismatch`, `StaleTerm`, `DuplicateMessage`, `InvalidCommit`, `HostCommitFailed`, `SyncFailed`, `GameStateTooLarge`, `CommitGap`, `MeshAuthFailed`, `UnknownLink`, `UnknownConnect`, `ConnectFailed`, `ClockWentBackwards`, *(M6)* `OrphanTailDiscarded{base, discarded}` (a returning former host dropped commits only it held, C-13) and `ElectionIgnored{link, detail}`, *(M7)* `ReconnectRejected{link, reason}` (a reconnect or mesh hello was refused, by this device or by the remote), *(M11)* `LocalRouteChanged{route_generation}`, and *(M12)* `TransferFailed{link, detail}` (a state stream failed its checks or timed out; the link was closed).


**Redaction *(M13)*.** `Debug` never prints secrets or game state, and prints ids only as short prefixes, unless `turnnet-core` is built with `unredacted-debug`:
- `PeerId`, `SessionId` and the other ids show a short prefix.
- `ReconnectSecret` and `JoinCapability` show nothing.
- `TransportIdentity` shows a short prefix.
- `RouteDescriptor.address_data` (IP addresses for Iroh) shows only its length.
- `StateRepresentation` shows only the lengths of its states.

So events, diagnostics and `turnnet-iroh` snapshots are safe to log.

**`turnnet-iroh` runtime diagnostics.** `RuntimeDiagnostic` wraps the core's (`Core(..)`) and adds: `DialFailed{purpose, error}`, `LinkLost{link, peer, cause}`, `LinkOverflow{link}`, `PathChanged{peer_id, from, to}` *(M13)*, and *(M14)* `MdnsUnavailable{advertising}` (mDNS could not start) and `LanIsolationSuspected{endpoints_seen, probes_timed_out}` (endpoints seen, but every probe dial got no answer for 10 s). The M14 ones are Local LAN connectivity reports (LAN-005): the session carries on, and joining by invite still works.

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
- `CommitContext::host_capable_peers` lists the members who can host, in join order; pick backups from it (PRIV-010).
- `migration_capability_for` decides the committed `migration_eligible_peers`, among the members who can host (PRIV-009). The host refuses a commit in which an eligible member cannot rebuild the state from its representation (`HostCommitFailed`). `visibility::build_checked` runs the same check, so a policy can be unit-tested against it.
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
pub fn known_route(&self, peer: PeerId) -> Option<(&RouteDescriptor, u64)>;  // M11: route + generation; own peer: own route
pub fn invite_uses(&self, id: InviteId) -> Option<u32>;    // host that issued it
pub fn next_deadline(&self) -> Option<Millis>;
pub fn export_recovery_blob(&self) -> Option<Vec<u8>>;     // M7; None without a live session
pub fn export_resume_blob(&self) -> Option<Vec<u8>>;       // RES-001; current host only
```

`export_recovery_blob()` *(M7, D15)* returns the bytes to persist for process-death recovery: a versioned protobuf `RecoveryBlobV1` ([protocol.md](protocol.md) §3.9). It contains the **reconnect secret**; store it in secure platform storage (REC-003). TurnNet does not encrypt it. There is no event for "blob changed": save it after `StateCommitted`, `PeerJoined`/`PeerLeft`, `PeerRouteChanged`, `HostChanged` and after each `SubmitAction`. A blob that is a little old still restores; the peer catches up from the host.

`export_resume_blob()` *(RES-001)* returns, on the current host only, a `ResumeBlobV1` for continuing a dropped game in a new session: the full authoritative state at the head, the old seats and the session settings. `None` on members, idle devices and ended sessions, so export it before `Command::End`. It holds hidden information but no secret. `ResumedGame::decode(&blob, &policy)` checks it (`ResumeError`: malformed, another version or policy, a state that does not match its hash, inconsistent seats or settings); `resumed.create_options(display_metadata)` gives the `CreateSessionOptions` for `SessionCore::create`. `resumed.seats` lists each old seat's peer id, join order and display metadata, for the game to match joiners.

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
12. Reconnect *(M7)*: a lost link is redialed, newer member to older one, every one to four `redial_interval`s (2 s, NET-014), for as long as the peer is an active member. The dialer sends `RECONNECT_HELLO{mesh: false}` to the peer it takes for its host, `mesh: true` to others. A host accepts, rebinds the route if the transport identity changed (`route_generation` + 1, `PEER_ROUTE_UPDATE` to everyone), re-announces its term and sends missing commits. A member that follows a linked host answers `NOT_AUTHORITY` with that host's id and route (C-18); the dialer dials it. A member without a working host accepts the link, so the two can elect (C-7). A hello from a member's own host with `mesh: false` means the host restarted: the member elects at once.

Followers verify everything a host sends: hash chain, roster hash, representation kind and hash, eligibility digest, and that the host is the one they joined. The logical state hash is checked by every device that can rebuild the state; under a hidden-information policy the others take it as metadata ([protocol.md](protocol.md) §3.7).

## 10. Known limits in M7

- Invites are host-local and stop working after a host change (C-16).
- `ActionOutcome::Accepted.event` is not delivered (D1).
- A member that is not linked to the host when the host ends the game never receives `SESSION_END`. Its game state is the final one, but it ends with `SessionEndReason::NoSurvivors` once the others are gone, instead of `Ended`. Accepted as a limitation (Decisions HM-021): tell a finished game by its game state.
- Recovery material and the recovery blob are not encrypted by the core (D4, REC-003).
- A peer that holds a commit no reachable member had at election time fences when it returns (C-13). Correct, but harsh; see Plan §11.
- There is no input for a running process whose own route changes (`Env::local_route` is fixed). In Phase 1 a new transport identity means a restart through `restore`. Iroh's route watcher is Phase 2.
- Only the simulated transport exists. Real-network timing, Nearby and Wi-Fi Aware are not tested.

## 11. Runtime additions for the mobile SDKs (Phase 5–6, `turnnet-iroh`)

All additive (Phase 5–6 plan P-10):

- `SessionHandle::into_parts() -> (SessionControl, SessionEvents, SessionDiagnostics)` (M20): the command side (cloneable) apart from the two streams, so one task waits for events while another sends commands.
- `TurnNetRuntime::network_changed()` (M22): tell Iroh the device's network may have changed (Android's network callback; IROH-010).
- `Profile::SameRoom(PlatformLinks)` (M24): a runtime whose links a platform adapter supplies through `platform::PlatformTransport` / `PlatformSink`, with `TurnNetRuntime::platform_identity()` and `DialError::BadPlatformRoute`. Wire details: [protocol.md](protocol.md) §6. `platform::fake::FakeRoom` is a faulty in-memory transport for tests.

Kotlin reaches all of it through `turnnet-ffi` and the facade in `platform/kotlin` ([Game_Integration_Guide.md](Game_Integration_Guide.md) §6).

## 12. The web SDK (`turnnet-web`, M34–M38)

For browser players (PLAT-002): the member's half of this API, in TypeScript. Tutorial and a complete page: Guide §17. The package's own types (`dist/*.d.ts`) are the full reference and are checked against what Rust sends.

| Call | What |
|---|---|
| `TurnNet.start({ relays, maxStateBytes?, maxActionBytes? })` | Starts TurnNet in the page. `relays`: 1 to 8 URLs, or `"IrohPublic"` for development. |
| `TurnNet.version()` | The TurnNet version of the build. |
| `TurnNet.forgetSeat(appId)` | Drops the seat this tab saved for a game. |
| `turnnet.joinInvite({ appId, invite, policy?, displayMetadata? })` | Joins; `SessionJoined` or `JoinRejected` follows. |
| `turnnet.restore({ appId, policy? })` | Back into the saved seat (REC-014); `null` when there is none. |
| `turnnet.relayReady`, `turnnet.shutdown()` | Whether a relay is connected; stops without leaving. |
| `session.snapshot`, `onSnapshot`, `onEvent`, `onDiagnostic` | The session now, and what changes. The first handler also gets earlier events. Each `on…` returns a function that unsubscribes. |
| `session.submitAction(payload, actionId?)`, `session.leave()` | As the commands of §3.1. |
| `session.seatSaved`, `session.stopped` | Whether a reload is safe; settles when the session is over. |
| `inviteToText`, `inviteFromText`, `decodeInvite` | Invites as link text (protocol.md §3.6), and what they say without their secret. |

**Differences from the apps' API**

- No `createSession`, `createInvite`, `removePeer`, `end`, `setJoinable`, discovery, `GameAdapter` or policy callbacks: a page never hosts. Asking for another profile, a bind address or private relay certificates throws `NotInBrowser`.
- Events have the names and fields of §5, as objects with a `type`. `InviteCreated` and the discovery events do not exist. Numbers are plain numbers, ids lowercase hex.
- The state comes as `snapshot.gameState` (`publicState`, `privateState`), without recovery material.
- Saving the seat, the page's lifecycle and network changes are handled by the SDK.

**Error codes** (`TurnNetError.code`): `BadRelayConfig`, `BadBindAddress`, `BindFailed`, `NotInBrowser`, `Busy`, `ShutDown`, `InvalidOptions`, `CreateFailed`, `RestoreFailed`, `ProfileMismatch`, `InvalidInvite`, `InvalidId`, `SessionClosed`, `SeatInUse`.
