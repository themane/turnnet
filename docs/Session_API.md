---
document: turnnet_session_api_reference
version: 0.2
status: draft
date: 2026-10-18
audience:
  - turnnet-core implementers
  - driver / transport authors
  - game developers (see Game_Integration_Guide.md for the tutorial view)
source_of_truth: core/src/session/ (this file follows the code; Phase1_Implementation_Plan.md §10 lists deviations from the plan)
---

# TurnNet Session API (reference)

Reference for the sans-IO `SessionCore`. The tutorial view is the [Game Integration Guide](Game_Integration_Guide.md) §5.

> **Status: draft.** Everything marked *(M3)* exists and is tested. Items marked *planned* do not exist yet. Pre-1.0: signatures may still change.

| Area | Milestone |
|---|---|
| `create`, `new_idle`, `Input`/`Output`, discovery, join, member mesh, heartbeats, `SetJoinable` | **M3, built** |
| `SubmitAction`, commits for actions, ACK-driven sync, `Leave`/`RemovePeer`, invites | M4 |
| Non-trivial `StateReplicationPolicy`, eligibility rules | M5 |
| Election, `HostChanged`, conflict fencing, `End` | M6 |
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

### 3.1 Commands *(M3 subset)*

```rust
pub enum Command {
    StartDiscovery(DiscoveryFilter), StopDiscovery,
    JoinDiscovered(DiscoveredSession),
    SetJoinable(bool),
    // planned (M4+): JoinInvite, SubmitAction, CreateInvite, RevokeInvite, RemovePeer, Leave, End
}
```

| Command | Who | Notes |
|---|---|---|
| `StartDiscovery(filter)` | `Idle` | Emits `Output::Discover(Some(filter))`. Each endpoint the driver reports is probed; results arrive as `SessionDiscovered`. `filter.app_id` hides other apps. |
| `StopDiscovery` | `Discovering` | Back to `Idle`. |
| `JoinDiscovered(d)` | `Idle`/`Discovering` | If `d.app_id` differs from yours: immediate `JoinRejected{AppMismatch}`. Otherwise dials the host. Each attempt gets `join_timeout`; failures retry up to `max_join_retries` times, one `heartbeat_interval` apart. Ends in `SessionJoined` or `JoinRejected`. |
| `SetJoinable(bool)` | host | App-owned admission flag (C-5). Admission also needs a free slot. Re-advertises. |

A command that is not valid right now is ignored with `Diagnostic::CommandRejected(NotHost | WrongState(state))`.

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

## 5. Events *(M3)*

```rust
pub enum SessionEvent {
    SessionDiscovered(DiscoveredSession),    // new or changed advertisement
    SessionLost { session_id },
    SessionJoined { session_id, peer_id, join_order, host },
    JoinRejected { reason: JoinRejectReason },
    PeerJoined { peer_id, join_order },
    PeerConnectionChanged { peer_id, connectivity },     // Connected | Degraded | Unreachable
    StateCommitted { commit_index, state_version, membership_epoch, kind },
}
```

`JoinRejectReason`: `NotJoinable`, `SessionFull`, `CapabilityRequired`, `CapabilityInvalid`, `CapabilityExpired`, `PeerIdConflict`, `NotAuthority`, `SessionEnded`, `AppMismatch`, `ProtocolMismatch`, `Timeout`, `Unreachable`, `InvalidResponse`.

Contract:

- `StateCommitted` is delivered to every member, host included, in strict `commit_index` order, no repeats. A joiner's first one is the commit that admitted it. The state itself goes to `GameAdapter::on_state_committed`.
- A device is told about `PeerJoined` for members admitted after it arrived. Earlier members are in the roster it received (`peers()`).
- `Unreachable` means no link; `Degraded` means a link with no frames for `peer_suspect_after`. Neither changes membership.
- `PeerConnectionChanged` is not raised for a member's initial state. A joiner learns each earlier member is `Connected` when the mesh link to it authenticates.
- `JoinRejected` returns the core to `Idle`.

*Planned:* `ActionRejected`, `HostMigrationStarted`, `HostChanged`, `HostMigrationFailed`, `PeerLeft`, `PeerReconnectGraceExpired`, `SessionInterrupted`, `AuthorityConflict`, `SessionEnded`.

## 6. Diagnostics

`Diagnostic` variants never change state: `CommandRejected`, `MalformedFrame`, `UnexpectedMessage`, `HelloIdentityMismatch`, `ProtocolMismatch`, `WrongSession`, `SenderMismatch`, `StaleTerm`, `DuplicateMessage`, `InvalidCommit`, `CommitGap`, `MeshAuthFailed`, `UnknownLink`, `UnknownConnect`, `ConnectFailed`, `ClockWentBackwards`.

## 7. Game and policy traits

```rust
pub trait GameAdapter {
    fn validate_and_apply(&mut self, actor: PeerId, action: &[u8], state: &[u8]) -> ActionOutcome;
    fn on_state_committed(&mut self, visible: &StateRepresentation, sv: StateVersion, ci: CommitIndex);
    fn on_session_event(&mut self, event: &SessionEvent);
}
```

- `validate_and_apply` is not called until M4. It must be pure (Guide §3.2).
- `on_state_committed` and `on_session_event` run on every device and must not block or call into the core.
- `NullGame` (accepts nothing) is provided for observers and tests.

`StateReplicationPolicy` is in `visibility/`. M3 uses `TrustedFullReplication` (policy id 1). The trait adds `representation_kind()` and a default `build_representation()` to the plan's §4.4 shape.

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
pub fn next_deadline(&self) -> Option<Millis>;
// planned (M7): export_recovery_blob
```

- Queries take `&self` and never change state.
- `next_deadline()` is only valid until the next `handle`. Recompute after every call.
- `now` must be non-decreasing. A decrease is ignored and reported as `Diagnostic::ClockWentBackwards`.
- When the driver has nothing scheduled and `next_deadline()` is `None`, no tick is needed.

## 9. Link protocol in one page

Details: [protocol.md](protocol.md) §3.2.

1. Dial → both sides exchange `HELLO`; each checks the claimed transport identity against what the transport observed.
2. Probe: `SESSION_PROBE` → `SESSION_ADVERTISEMENT`, then the prober closes.
3. Join: `JOIN_REQUEST` → host checks `app_id`, `joinable`, capacity, join policy, peer-id uniqueness (in that order) → commits `MEMBER_JOIN` → `JOIN_ACCEPT` to the joiner (full commit chain, roster, reconnect secret, head state, routes) and `STATE_COMMIT` + `PEER_ROUTE_UPDATE` to existing members, who answer with `STATE_ACK`.
4. Mesh: the joiner dials every earlier member and authenticates with `RECONNECT_HELLO{mesh}` carrying its reconnect secret; the receiver checks it against the committed verifier. A hello from a not-yet-known peer is held until the admitting commit arrives.
5. Liveness: every `heartbeat_interval` each member sends `HEARTBEAT` on every authenticated link; any valid frame refreshes liveness.

Followers verify everything a host sends: hash chain, roster hash, representation hash, logical state hash, eligibility digest, and that the host is the one they joined.

## 10. Known limits in M3

- No state sync: a follower that sees a commit gap ignores it and reports `CommitGap`. Links are reliable and ordered, so this only matters after M4.
- A host loss is observed as `Unreachable` only. Election and migration are M6; reconnect and redial are M7.
- `RequireCapability` sessions refuse everyone until invites arrive (M4).
- A lost `JOIN_ACCEPT` can leave a ghost member (see Phase 1 plan §11).
