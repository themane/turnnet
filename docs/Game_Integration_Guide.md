---
document: turnnet_game_integration_guide
version: 0.3
status: preview
date: 2027-01-01
audience:
  - game developers integrating TurnNet
---

# TurnNet Game Integration Guide

How to build a 2–8 player turn-based multiplayer game on TurnNet.

> **Status: preview.** Phase 1 of TurnNet (M1 to M8) is complete: identities, protocol, commit chain, the session core with create, discover, join, member mesh, heartbeats, actions and commits, catch-up sync, leave/remove and invites, hidden-information replication policies, host migration, graceful host transfer, split-brain fencing, reconnect and redial, route rebinding, the recovery blob and lifecycle reports, all tested in the deterministic simulator (including a 1 000-seed randomized fault soak). **Phase 2 (M9 to M13) is complete:** `turnnet-iroh` runs sessions over Iroh QUIC on a local network with no Internet and no relay, and drives the core for you (§5.7). **Phase 3 (M14 to M15) is complete:** players on the same Wi-Fi find a game without an invite, and the whole Local LAN profile is tested with no Internet. **Phase 4 (M16 to M19) is built and tested:** Internet play with your game's relays, through NAT routers, relays and IPv6, with path changes, host death and restarts, in Docker and once through n0's public relays (§5.7, "Playing over the Internet"). **Phases 5–6 for Android (M20 to M28) are built and tested on the desktop JVM and the Android emulator, not yet on phones:** the Kotlin SDK for Android and desktop JVM apps (§6), Android network and lifecycle helpers, and same-room play over Google Nearby with Wi-Fi Aware as fallback. **Browser players (M34 to M38)** join Internet games from a web page (§17). iOS comes later. The session API in this guide follows [Session_API.md](Session_API.md). Names and signatures may change before release. Code marked *planned* will not compile yet.
>
> Sections 1–4 and the checklist (§16) describe how the library works and how to design your game. They don't depend on API details and are safe to follow now.

| Capability | Status |
|---|---|
| Identity types, hashes, wire protocol, framing | ✅ M1 |
| Commit chain, roster, `reconcile()` | ✅ M2 |
| Session core: create, discover, join, mesh, heartbeats | ✅ M3 |
| Actions, commits, ACKs, sync, leave/remove, invites | ✅ M4 |
| Hidden-information policies | ✅ M5 |
| Host migration, host transfer, conflict fencing, `End` | ✅ M6 |
| Reconnect, route rebinding, recovery blob, lifecycle, grace periods | ✅ M7 |
| In-process simulator for testing games (`turnnet-sim`) | ✅ M4 (frame loss and duplication), M6 (silent split), M7 (restart from blob) |
| Iroh transport and runtime, `LOCAL_LAN`, join by invite (`turnnet-iroh`) | ✅ Phase 2 (M9–M13) |
| `LOCAL_LAN` discovery (mDNS + session probe), offline LAN acceptance | ✅ Phase 3 (M14–M15) |
| `INTERNET` profile: relay list, invites that wait for the relay, direct and relayed paths (`turnnet-iroh`) | ✅ M16 |
| Kotlin SDK (`turnnet-kotlin`, desktop JVM too) and Android AAR (`turnnet-android`) | ✅ M20–M22 (JVM and emulator; phones pending) |
| `SAME_ROOM` profile over platform links (Nearby, Wi-Fi Aware) | ✅ M24–M27 (JVM with fakes and emulator; phones pending) |
| Resume a dropped game in a new session (`export_resume_blob`, §9.4) | ✅ M15 (RES-001) |
| Iroh `INTERNET` over NATs and IPv6, path changes, host migration, acceptance | ✅ M17–M19, in Docker; not yet on real routers, mobile networks or phones |
| Android (Kotlin) SDK, phone tests on LAN and Internet | Phase 5, Android plan (M20–M23) |
| Same-room (Google Nearby, Wi-Fi Aware) on Android | Phase 6, Android plan (M24–M28) |
| Browser players: join and play Internet games from a web page (`turnnet-web`, §17) | ✅ M34–M38, in Chrome and Firefox; phones pending |
| iOS (Swift) SDK, same room on iOS | after the web plan |

---

## 1. What TurnNet does for you

TurnNet is the networking and session layer for casual turn-based games: card games, Ludo, tic-tac-toe, chess-like and very similar games. It is engine-agnostic. It never sees your rules, rendering or engine; game actions and state are just **bytes** to it.

| Your game owns | TurnNet owns |
|---|---|
| Rules and move legality | Peer/session identity |
| Turn order | Discovery, connectivity, invites |
| Serializing actions and state to bytes | Admission and committed membership |
| Randomness (dice, shuffles) | Choosing the authoritative host |
| What is hidden from whom | Routing actions to the host, exactly-once commits |
| UI, animation, sound | Replicating state to every player |
| | Host migration when the host leaves or drops |
| | Reconnect and process-death recovery |
| | Diagnostics |

No backend server is needed: no accounts, matchmaking or cloud state. One player's device is the **host**, and if it disappears another device takes over automatically.

---

## 2. Core concepts

### 2.1 Host-authoritative commits

```text
 Player B's device                Host (Player A)                    All devices
 ─────────────────                ───────────────                    ───────────
 submit_action(bytes) ──ACTION──▶ your validate_and_apply(...)
                                   ├─ Rejected(code) ──────────────▶ B: ActionRejected
                                   └─ Accepted(new_state) ─COMMIT──▶ your on_state_committed(...)
```

- Every player, the host included, submits moves the same way.
- Only the host runs your rules (`validate_and_apply`).
- An accepted action produces a **commit**: a new, complete game state with version numbers. Every device receives it and renders from it.
- Clients never change game state locally. They render committed state, optionally with a "pending" indicator for moves they have sent.

### 2.2 Versions you will see

| Value | Meaning |
|---|---|
| `state_version` | Number of accepted game actions. Starts at 0 for the initial state. |
| `commit_index` | Position in the total history, counting both game actions and joins/leaves. |
| `membership_epoch` | Number of committed roster changes. |
| `term` | Host generation. It increases each time the host changes. |

Use `state_version` to discard stale UI updates. The other values are mainly for diagnostics.

### 2.3 Players: membership vs. connection

A player who disconnects is **still in the game**. Their phone may be in a tunnel or the app may be backgrounded. TurnNet tracks these two things separately:

- **Membership** (committed): in the roster, left, or removed. It changes only through explicit joins, leaves or removals.
- **Connectivity** (live): connected, degraded, reconnecting, interrupted or unreachable.

Your UI should show a disconnected player as "reconnecting…", not remove them. If they stay gone past the grace period (60 s by default), TurnNet tells you, and **your game decides** whether to remove them, skip their turns or wait.

### 2.4 Actions are exactly-once

Every move has an `action_id`. Retries after timeouts, reconnects or host changes reuse the same id, so a move is never applied twice. TurnNet generates the id and handles the retries. Don't resubmit a move yourself after a timeout; that creates a second, different action.

### 2.5 Host migration

If the host leaves or drops, the remaining devices agree on a new host. The new host is the lowest join-order player who can host and holds the full latest state. Play pauses briefly, `HostChanged` fires, and play continues from the last committed state. Your game needs to do nothing beyond showing a "switching host…" indicator. This works because **any device can be host**: every device runs your rules code, not just the original host.

### 2.6 Play profiles

| Profile | Use when | Network needed |
|---|---|---|
| `SAME_ROOM` | Players are physically together | None (Nearby / Wi-Fi Aware) |
| `LOCAL_LAN` | Players are on the same Wi-Fi | Shared Wi-Fi, no Internet |
| `INTERNET` | Players are remote | Internet; relay fallback |

You choose the profile explicitly when creating or discovering a session. Game code is identical across all three.

---

## 3. Designing your game for TurnNet

These rules matter more than any API detail.

### 3.1 State must be complete and self-contained

The authoritative state bytes are **everything** a new host needs to continue the game. Include:

- whose turn it is, the turn number and the phase;
- every player's score, hand, position, timers and so on, keyed by TurnNet `PeerId` or by your own seat index mapped to `PeerId`;
- **RNG state or seed**, if future randomness depends on it;
- any rules configuration chosen at game start.

If a value lives only in host memory, it is lost when the host changes.

### 3.2 `validate_and_apply` must be a pure function of its inputs

```text
validate_and_apply(actor, action_bytes, current_state_bytes) -> Accepted(new_state_bytes) | Rejected(code)
```

- Base the decision only on `actor`, `action_bytes` and `current_state_bytes`.
- Don't read UI state, local settings or the wall clock.
- Never mutate anything outside the returned state. The function may be called on any device after a migration.
- If you need time, such as a turn timer, have the acting client include a timestamp in the action, or keep timers as UI-only hints.

### 3.3 Randomness

Do randomness **on the host, inside `validate_and_apply`**, and write the results into the new state. Examples: the dice value, or the deck order after a shuffle. Clients never roll dice themselves. Cryptographically fair randomness and protection against a cheating host are explicit non-goals in V2.

### 3.4 Validate everything, trust nothing

`action_bytes` come from another device. Decode defensively. Reject malformed input, out-of-turn moves and illegal moves with a **reason code** of your choosing (`u32`). Never panic or crash on bad input.

### 3.5 Keep payloads small

TurnNet is built for low bandwidth.

| Limit | Default |
|---|---|
| Action payload | 64 KiB; from a member at most 65,024 bytes |
| State payload | 1 MiB (hard cap 16 MiB) |

Prefer compact binary formats such as protobuf, bincode, FlatBuffers or MessagePack over JSON for large states. Every accepted action sends the **full** state to every player, so a 50 KB state in an 8-player game is roughly 400 KB per move.

### 3.6 Serialization stability

Any device may become host and re-serialize your state, so all devices running the same game version must decode each other's bytes. Version your state and action formats (for example, a leading version byte). Refuse to start or join sessions with incompatible game versions: put your game/version id in the session's app metadata.

### 3.7 Hidden information (cards, secret roles)

With the default **trusted full replication**, every device receives the full state. A modified client could read other players' hands. That is fine for casual play among friends.

If you need real secrecy, use a **public/private replication policy** (§7):

- each player receives only the public state plus their own private part;
- only peers that hold enough recovery material can become host, so TurnNet may skip some players during migration (`migration_eligible = false`);
- if no eligible peer survives, the session cannot continue.

Decide early: secrecy and resilient host migration trade off against each other.

### 3.8 Lobby and "game started"

TurnNet has no built-in lobby phase. You control admission with a **`joinable`** flag on the host:

- `joinable = true` while you want players to join (the lobby);
- `set_joinable(false)` when the game starts, if late joining isn't allowed.

Represent "waiting for players" vs. "playing" inside **your** game state, for example with a `StartGame` action that only the host's player may submit.

---

## 4. Choosing session parameters

| Parameter | Guidance |
|---|---|
| `max_players` | 2–8. TurnNet never assumes 4. |
| `initial_game_state` | Your serialized initial state, committed as `state_version = 0`. |
| `play_profile` | `SAME_ROOM`, `LOCAL_LAN` or `INTERNET`. |
| `join_policy` | `Open` (anyone who discovers the session) or `RequireCapability` (only with an invite). Use invites for Internet play. |
| `state_replication_policy` | `TrustedFullReplication` (default) or a custom policy (§7). |
| `stale_action_policy` | `Reject` (default): a move made against an outdated state is rejected so the player re-decides. `Advisory`: your rules decide. |
| Display metadata | Small (≤ 256 B) app-defined bytes per player, such as a nickname or avatar id. **Visible to all players and in advertisements; never put secrets here.** |

---

## 5. Integrating from Rust

The Rust core is **sans-IO**: it never opens sockets, spawns threads or reads clocks. A *driver* feeds it inputs (received bytes, timer ticks, your commands) and executes its outputs (send bytes, connect, raise events).

- **Mobile games:** the Kotlin/Swift SDKs (Phase 5) will include the driver and transports. You will only see async methods and an event stream (§10).
- **Rust games and tests:** the in-process simulator (`turnnet-sim`) is a ready-made driver.

### 5.1 Implement `GameAdapter`

```rust
use turnnet_core::game::{ActionOutcome, GameAdapter};
use turnnet_core::ids::{CommitIndex, PeerId, StateVersion};
use turnnet_core::session::SessionEvent;
use turnnet_core::state::StateRepresentation;

struct TicTacToe {
    /// Latest committed state, decoded, for rendering.
    view: Option<Board>,
}

impl GameAdapter for TicTacToe {
    // Runs ONLY on the current host. Must be pure (see §3.2).
    fn validate_and_apply(&mut self, actor: PeerId, action: &[u8], state: &[u8]) -> ActionOutcome {
        let Ok(mut board) = Board::decode(state) else {
            return ActionOutcome::Rejected { reason_code: 1 };
        };
        let Ok(mv) = Move::decode(action) else {
            return ActionOutcome::Rejected { reason_code: 2 }; // malformed
        };
        if board.player_to_move() != Some(actor) {
            return ActionOutcome::Rejected { reason_code: 3 }; // not your turn
        }
        if !board.is_legal(mv) {
            return ActionOutcome::Rejected { reason_code: 4 };
        }
        board.apply(actor, mv);
        ActionOutcome::Accepted { new_state: board.encode().into(), event: None }
    }

    // Runs on EVERY device, including the host, after each commit.
    fn on_state_committed(&mut self, visible: &StateRepresentation, _sv: StateVersion, _ci: CommitIndex) {
        self.view = Board::decode(&visible.public_state).ok();
        // trigger a re-render here
    }

    fn on_session_event(&mut self, event: &SessionEvent) {
        // PeerJoined / HostChanged / ConnectionLost ... update UI (see §8)
    }
}
```

### 5.2 Host a session

```rust
use turnnet_core::config::{CreateSessionOptions, JoinPolicy, PlayProfile};
use turnnet_core::session::{Command, Env, SessionCore};
use turnnet_core::visibility::TrustedFullReplication;

let env = Env {
    rng: Box::new(rand::rngs::OsRng),                 // any RngCore + Send
    policy: Box::new(TrustedFullReplication),
    config: Default::default(),                        // timers/limits, see §11
    local_route,                                       // how other devices dial this one
};
let opts = CreateSessionOptions {
    play_profile: PlayProfile::LocalLan,
    max_players: 4,
    initial_game_state: Board::new_lobby().encode().into(),
    join_policy: JoinPolicy::Open,
    app_id: b"com.example.tictactoe/v1".to_vec(),
    display_metadata: b"Alice".to_vec(),
    ..Default::default()
};
let (mut session, outputs) = SessionCore::create(opts, env, clock.now(), &mut game)?;
driver.execute(outputs);           // starts advertising, etc.
```

### 5.3 Discover and join

```rust
let mut session = SessionCore::new_idle(client_opts, env, clock.now())?;
let out = session.handle(now, Input::Command(Command::StartDiscovery(filter)), &mut game);
driver.execute(out);
// ... later, SessionEvent::SessionDiscovered(d) arrives; show it in a list ...
let out = session.handle(now, Input::Command(Command::JoinDiscovered(d)), &mut game);
```

For Internet play the host creates an invite and shares it as a QR code, link or text. The joiner calls `Command::JoinInvite(invite)`. There is no answer step: the host shares once and the joiner connects.

```rust
// Host (a session created with join_policy: JoinPolicy::RequireCapability):
session.handle(now, Input::Command(Command::CreateInvite(InviteOptions {
    ttl_ms: Some(10 * 60_000),     // stops working after 10 minutes
    max_uses: Some(3),
})), &mut game);
// ... SessionEvent::InviteCreated(invite) arrives:
let bytes = invite.encode();       // put these in a QR code or link

// Joiner:
let invite = TurnNetInvite::decode(&bytes)?;
session.handle(now, Input::Command(Command::JoinInvite(invite)), &mut game);
```

### 5.4 Submit moves

```rust
let out = session.handle(now, Input::Command(Command::SubmitAction {
    payload: Move::new(1, 1).encode(),
    action_id: None,              // let TurnNet generate it; retries reuse it
}), &mut game);
// out contains SessionEvent::ActionSubmitted { action_id }
```

Each submit gets exactly one result for its `action_id`: `ActionCommitted { action_id, commit_index }` or `ActionRejected { action_id, reason }`. The new state itself arrives, as always, through `on_state_committed`. On the host the result comes back in the same `handle` call. A client retries automatically every `action_response_timeout` until it hears back, and the host never commits the same `action_id` twice.

If two players move on the same state, the host takes whichever arrives first. With the default `StaleActionPolicy::Reject` the other gets `StaleContext`; re-render and let that player decide again.

### 5.5 The driver loop

```rust
loop {
    let input = wait_for_next(
        transport_events,                  // LinkUp / LinkDown / Frame
        ui_commands,                       // Command::*
        session.next_deadline(),           // -> Input::Tick
    );
    let outputs = session.handle(clock.now(), input, &mut game);
    for o in outputs {
        match o {
            Output::Send { link, frame }   => transport.send(link, frame),
            Output::Connect(req)           => transport.connect(req.id, req.route),  // -> LinkUp or ConnectFailed
            Output::Close { link, .. }     => transport.close_after_flush(link),
            Output::Advertise(ad)          => discovery.advertise(ad),
            Output::Discover(filter)       => discovery.scan(filter),
            Output::Event(e)               => ui.post(e),
            Output::Diagnostic(d)          => diagnostics.record(d),
        }
    }
}
```

Bytes read from a link go in as `Input::Frame` in whatever chunks you read them; the core reassembles frames. `Close` must be carried out after the `Send`s that precede it (a rejection is sent, then the link is closed). All calls into one `SessionCore` must be serialized on one task or thread. Never call `handle` from inside `GameAdapter` callbacks.

### 5.6 Leave and end

- `Command::Leave`: leave gracefully. You get `SessionEnded { reason: Left }`; everyone else gets `PeerLeft`. A host with other players first hands authority to the next eligible player (lowest join order that can host): everyone else gets `HostChanged`, then `PeerLeft` for the old host. If no player can take over, everyone else gets `SessionEnded { reason: NoEligibleHost }`.
- `Command::RemovePeer(peer)`: host only; removes a member, for example after the grace period expires. The removed device gets `SessionEnded { reason: Removed }`.
- `Command::End`: host only; ends the session for everyone (`SessionEnded { reason: Ended }`). After an `AuthorityConflict`, any device may `End` its own copy.

### 5.7 Running over the network: `turnnet-iroh` *(Phase 2)*

You don't have to write the driver loop of §5.5 yourself: `turnnet-iroh` runs it, with Iroh QUIC as the transport. One `TurnNetRuntime` owns one network endpoint and runs one session at a time. In `LocalLan` it never contacts the Internet (no relay, no address lookup).

```rust
use turnnet_iroh::{RuntimeConfig, TurnNetRuntime};

// Host.
let rt = TurnNetRuntime::start(RuntimeConfig::default()).await?;   // any interface, random port
let mut host = rt.create_session(create_opts, Box::new(MyGame::new()), Box::new(TrustedFullReplication)).await?;
host.command(Command::CreateInvite(InviteOptions::default()))?;
// ... SessionEvent::InviteCreated(invite) arrives; show invite.encode() as a QR code.

// Each other player, on its own device.
let rt = TurnNetRuntime::start(RuntimeConfig::default()).await?;
let mut me = rt.join_invite(client_opts, invite, Box::new(MyGame::new()), Box::new(TrustedFullReplication)).await?;

// Everyone.
while let Some(event) = me.next_event().await {
    match event {
        SessionEvent::StateCommitted { .. } => redraw(&me.snapshot()),
        SessionEvent::SessionEnded { .. } => break,
        _ => {}
    }
}
```

- **Commands** (`me.command(Command::SubmitAction { .. })`) are the Phase 1 commands; results arrive as events.
- **The snapshot** (`me.snapshot()`) holds the session state, `info()`, `peers()`, the head state and the path to each linked player (`paths`: direct or relayed, with round-trip time). It is updated before an event is handed out, so after `ActionCommitted` the snapshot already shows the move: never move twice on an old snapshot.
- **Diagnostics** (`me.next_diagnostic()`) carry the core's diagnostics plus the runtime's: `DialFailed { purpose, error }`, where the error says which layer failed (timed out, refused, handshake, no address). `LinkLost { peer, cause }` says why a link dropped. `PathChanged` and `LinkOverflow` complete the list. They contain no addresses, full ids, secrets or game state, so they are safe to log.
- **Recovery:** keep `me.export_recovery_blob().await?` up to date (on each new commit is plenty); after a crash, `rt.restore(&blob, game, policy)` brings the same player back with a new network identity.
- **Stopping:** `Command::Leave` leaves cleanly. Dropping the handle, or `abort()`, stops like a crash, and the others see the player as gone.
- **Lifecycle:** report `me.set_lifecycle(Lifecycle::Background)` when your app goes to the background.
- **Large states:** states above 64 KiB travel on their own QUIC stream automatically. You see nothing different, except that heartbeats keep flowing while a big state transfers.
- **Address changes:** when the device's Wi-Fi address changes, the runtime tells the other players by itself.
- **Turns:** TurnNet has no turn order. Decide whose turn it is in your game from the committed state. A move made on an old state is refused as `StaleContext`; try again once you have the new state.

**Finding a game on the same Wi-Fi, without an invite** *(Phase 3, M14)*. A host advertises by itself on the local network (mDNS) from the moment it hosts. A joiner starts an idle session, discovers, and joins what it picked. These are the same commands and events as §5.3:

```rust
let rt = TurnNetRuntime::start(RuntimeConfig::default()).await?;
let mut me = rt.idle_session(client_opts, Box::new(MyGame::new()), Box::new(TrustedFullReplication)).await?;
me.command(Command::StartDiscovery(DiscoveryFilter { app_id: Some(MY_APP.to_vec()) }))?;
while let Some(event) = me.next_event().await {
    match event {
        SessionEvent::SessionDiscovered(s) => show_in_list(s),   // new or updated (players, joinable)
        SessionEvent::SessionLost { session_id } => remove_from_list(session_id),
        _ => {}
    }
    // When the player taps a game:  me.command(Command::JoinDiscovered(chosen))?;
}
```

- The list shows `host_display_metadata`, `player_count`, `max_players` and `joinable` from the host. They are refreshed every few seconds while discovering.
- After a host migration the new host advertises the same session, so a late joiner finds it again.
- Some Wi-Fi networks block traffic between devices. Then `next_diagnostic()` gives `LanIsolationSuspected` (sessions are seen but cannot be reached) or `MdnsUnavailable`; offer join by invite or QR code instead. Neither is a session error.
- A session with `JoinPolicy::RequireCapability` is listed with `requires_capability = true` and still needs its invite.

**Playing over the Internet** *(Phase 4, M16–M19: tested in one process, in Docker with NAT routers, relays and IPv6 homes, and once through n0's public relays; not yet on real home routers or phones)*. Start the runtime with the `Internet` profile and **your game's relay list**: there is no default (Decisions NET-009). Every player of your game must use the same list.

```rust
use turnnet_iroh::{InternetConfig, Profile, RelayConfig, RuntimeConfig, TurnNetRuntime};

let relays = RelayConfig::Custom(vec!["https://relay-eu.mygame.example/".into(),
                                      "https://relay-in.mygame.example/".into()]);
// For development only: RelayConfig::IrohPublic (n0's free public relays, no guarantee).
// for_profile: the Internet session timers (heartbeat 5 s, suspect 21 s, elect 23 s;
// Decisions NET-013, NET-014).
let rt = TurnNetRuntime::start(RuntimeConfig::for_profile(
    Profile::Internet(InternetConfig::new(relays)),
)).await?;
let opts = CreateSessionOptions { play_profile: PlayProfile::Internet, ..create_opts };
let mut host = rt.create_session(opts, game, policy).await?;
host.command(Command::CreateInvite(InviteOptions { ttl_ms: Some(15 * 60_000), max_uses: None }))?;
// SessionEvent::InviteCreated(invite) arrives once this device has reached its relay.
```

- **Invites wait for the relay.** An Internet invite is made only once the device has reached one of your relays, so the invite can be dialed from behind any NAT. If that takes longer than `invite_ready_timeout_ms` (30 s by default), there is no invite, and `next_diagnostic()` gives `InviteNotReady { has_direct_addrs }`. `true` means the device is online but your relays are unreachable (often a firewall), `false` means no network. Show "couldn't create invite, try again". A relay that was down when the app started can take Iroh up to about 30 s to reach after it comes back (its retries are 16–32 s apart after a long outage); the 30 s default covers most such cases. Show a "creating invite…" spinner meanwhile.
- **Paths.** Each player pair uses a direct path when Iroh can punch one (`PathKind::Direct`) and your relay otherwise (`Relayed`). Players on mobile data are often relayed. That is fine for turn-based games. Game traffic through a relay is end-to-end encrypted; the relay never sees moves or state.
- **Changing IPs** (mobile data, home routers): players stay reachable through their relay, and TurnNet also tries your other relays if one moved (NET-010). See the Phase 4 plan, "Dynamic IPs and routes".
- **One profile per session.** An Internet runtime refuses a Local LAN invite, options or recovery blob, and the reverse (`SessionError::ProfileMismatch`), before dialing anything. There is no Wi-Fi discovery in the Internet profile: share invites.
- **Relay URLs** are `https://`. `http://` is accepted for a local test relay only.
- **Run your relays with QUIC address discovery on** (`enable_quic_addr_discovery`, UDP port 7842 open). That is how a device behind NAT learns its public address, and without it no direct path is ever punched: every player stays relayed (found in M17).
- **A relay with a private CA certificate:** pass the CA in `InternetConfig::relay_root_certs` (DER). Relays with a public certificate need nothing (Decisions NET-012).
- **Use the Internet timers** (`RuntimeConfig::for_profile` or `SessionConfig::for_profile`). When a player's network goes silent without the phone noticing (UDP blocked, a router that got a new public IP, a NAT that forgot its mapping), Iroh keeps trying the dead direct path for up to 15 s before it moves to the relay, and play pauses for up to about 20 s (19.7 s measured). The Internet timers (heartbeat 5 s, suspect 21 s, elect 23 s) wait that out, so such a pause does not change the host; with the LAN's 6 s / 8 s it would. A real host death therefore takes about 28 s to hand over (28.5 s measured at 8 players). Show a "waiting for <player>…" hint during pauses (Decisions NET-013, NET-014).
- **A phone that really changes network** (Wi-Fi to mobile data) recovers in under a second: the device sees its own change. Every player moving at once also recovers, through the relays.
- **IPv6** (common on Jio): players with IPv6 get direct paths over it even when their IPv4 is behind a strict NAT. No setting needed.
- **Data use while idle** (measured at 8 players, the worst case of the full mesh, with the Internet timers): about 100 KB per player per minute with direct links, about 115 KB when every link is relayed, roughly 6–7 MB per player per hour; less with fewer players. About half of it is Iroh's own upkeep with the relay. A LAN game, with its 2 s heartbeat, uses more but stays on the local network (Decisions NET-014). CPU and memory are small (about 0.2 % of a desktop core and 20 MiB per process).
- **Relay capacity:** a relayed 8-player game streams each state to 7 players through your relay. 1 MiB states at 8 players and 16 MiB at 2 worked through one test relay.

`turnnet-peer` (crate `peer/`) is a complete small example: a turn-based counter game with invite, discovery, restore, removal of players who stay out of touch, and machine-readable output.

---

## 6. Kotlin and Android (Phases 5–6, M20–M28)

The Kotlin SDK has two parts (Phase 5–6 plan P-1):

- **`turnnet-kotlin`** (plain JVM): the facade `dev.turnnet` (`TurnNetRuntime`, `Session`, `GameAdapter`, `ReplicationPolicy`, `TurnNet`) and the generated types in `dev.turnnet.ffi` (`SessionEvent`, `Snapshot`, `TurnNetException`...). Desktop Kotlin/Java apps on Linux, Windows and macOS use it as it is; its jar carries the native library of the machine that built it.
- **`turnnet-android`** (AAR): the native libraries for `arm64-v8a` and `x86_64` (`minSdk` 26), the Android helpers (`dev.turnnet.android`), and the same-room adapters (`nearby/`, `wifiaware/`).

Build commands: `platform/README.md`. **A game in its own project** publishes the SDK to Maven local (`./gradlew publishToMavenLocal` in `platform/`) and depends on `dev.turnnet:turnnet-android:0.1.0-SNAPSHOT` (Android) or `dev.turnnet:turnnet-kotlin:0.1.0-SNAPSHOT` (desktop JVM). An Android game also drops the desktop libraries from its APK (`packaging.resources.excludes += listOf("linux-*/**", "darwin-*/**", "win32-*/**")`). R8 shrinking works: the AAR brings its own rules. The full setup is in `platform/README.md`, "Use it in a game" (Decisions PKG-001 to PKG-003). **Status: tested on the desktop JVM and the Android emulator; not yet on phones** (see the Phase 5–6 plan's summaries).

**Rules.** `validateAndApply` must be a pure function of its inputs (§3), quick, and must not call TurnNet. It runs on TurnNet's thread. An exception there rejects the action with `GameRules(0)` and raises `Diagnostic.CallbackFailed`; it never crashes the app. Read events with `session.events` (one collector) or `nextEvent(timeoutMs)`. Do not wrap `nextEvent()` in `withTimeout`: a `withTimeout` may drop a value that arrives just as it fires.

```kotlin
class Board : GameAdapter {
    override fun validateAndApply(actor: String, action: ByteArray, state: ByteArray): ActionResult {
        val b = decode(state)
        if (!b.isLegal(actor, action)) return ActionResult.Rejected(1u)
        return ActionResult.Accepted(b.apply(actor, action).encode())
    }
    override fun onStateCommitted(visible: StateRepresentation, stateVersion: ULong, commitIndex: ULong) {
        render(decode(visible.publicState))
    }
}

// Local LAN (same Wi-Fi). Internet: TurnNet.internet(Relays.Custom(listOf("https://relay.example.com")))
val rt = TurnNetRuntime.start(TurnNet.localLan())
val session = rt.createSession(
    CreateOptions(maxPlayers = 4u, initialGameState = Board().encode(), joinPolicy = JoinPolicy.OPEN,
        appId = "my.game.v1".toByteArray(), displayMetadata = "Ana".toByteArray()),
    Board(),
)
session.createInvite()                       // arrives as SessionEvent.InviteCreated(invite, ...)
scope.launch {
    session.events.collect { e ->
        when (e) {
            is SessionEvent.InviteCreated -> share(e.invite)
            is SessionEvent.ActionRejected -> showError(e.reason)
            is SessionEvent.HostChanged -> showHost(e.host)
            is SessionEvent.SessionEnded -> leaveScreen(e.reason)
            else -> {}
        }
    }
}
session.submitAction(move.encode())

// A joiner:
val s = otherRt.joinInvite(ClientOptions("my.game.v1".toByteArray(), "Bo".toByteArray()), invite, Board())
```

**On Android**, add per runtime and per session:

```kotlin
val net = TurnNetAndroid.watchNetwork(context, rt, scope)        // network changes -> Iroh (IROH-010)
val support = TurnNetAndroid.support(context, rt, session, scope) // multicast lock + background/foreground (REL-007)
// ...
support.close(); net.close(); session.close(); rt.shutdown()
```

Ask for `TurnNetPermissions.missing(context, profile)` first: Android 17 (API 37) has a runtime permission, `ACCESS_LOCAL_NETWORK`, for LAN devices. Save `session.exportRecoveryBlob()` after commits. After a process kill, `rt.restore(blob, Board())` brings the player back (§9).

**Same room** (phone to phone, no router, no Internet; Decisions ROOM-001 to ROOM-006):

```kotlin
when (val c = SameRoom.choose(context)) {                       // Nearby first, then Wi-Fi Aware
    is Choice.Use -> {
        val adapter = SameRoom.adapter(context, c.kind, "my.game.v1".toByteArray())!!
        val rt = TurnNetRuntime.startSameRoom(c.kind, adapter)
        // then exactly as above: createSession / joinInvite / idleSession + startDiscovery
    }
    is Choice.None -> showError("No same-room play here: ${SameRoom.why(context, SameRoomKind.NEARBY)}")
}
```

Same room needs the transport's runtime permissions (`TurnNetPermissions.requiredForSameRoom`). Declare them in your app's manifest; the library does not, so LAN-only games do not ask for Bluetooth or location (copy them from the sample app's manifest). Keep `android:usesPermissionFlags="neverForLocation"` on `BLUETOOTH_SCAN` and `NEARBY_WIFI_DEVICES`: without it, Nearby on Android 13 and newer refuses to search, only the system log says why, and the game finds nobody. Declare `ACCESS_COARSE_LOCATION` up to API 32, next to `ACCESS_FINE_LOCATION`: Android 12 ignores a request for the fine location alone. Nearby needs Google Play services. Wi-Fi Aware needs a phone with Wi-Fi Aware and Android 10 or newer. If Nearby fails to start a session, call `SameRoom.choose(context, nearbyFailed = true)` to fall back to Wi-Fi Aware.

**Example:** the sample app (`platform/android/sample`) has a diagnostics screen and plays the counter game in every profile; `dev.turnnet.testing.CounterPeer` is its game loop.

---

## 7. Hidden information with a custom replication policy

Implement `StateReplicationPolicy` to control what each device receives, and pass it as `Env::policy` on **every** device. A device with a different `policy_id` cannot join (`JoinRejected { reason: PolicyMismatch }`).

```rust
use turnnet_core::ids::PeerId;
use turnnet_core::state::{RepresentationKind, StateRepresentation};
use turnnet_core::visibility::{CommitContext, ReconstructError, StateReplicationPolicy};

impl StateReplicationPolicy for MyCardPolicy {
    fn policy_id(&self) -> u32 { 0x4341_5244 }   // stable id for your policy
    fn representation_kind(&self) -> RepresentationKind { RepresentationKind::PublicPrivate }

    fn build_public_state(&self, auth: &[u8], _: &CommitContext) -> Vec<u8> {
        public_part(auth)                         // table, discard pile, hand sizes
    }
    fn build_private_state_for(&self, peer: PeerId, auth: &[u8], _: &CommitContext) -> Option<Vec<u8>> {
        Some(hand_of(auth, peer))                 // only this player's cards
    }
    fn build_recovery_material_for(&self, peer: PeerId, auth: &[u8], ctx: &CommitContext) -> Option<Vec<u8>> {
        // What lets `peer` rebuild the FULL state if it becomes host.
        // None => that peer can never become host.
        self.is_trusted_backup(peer, ctx).then(|| full_state_encrypted_for(peer, auth))
    }
    fn migration_capability_for(&self, peer: PeerId, ctx: &CommitContext) -> bool {
        self.is_trusted_backup(peer, ctx)         // must agree with the method above
    }
    fn reconstruct_authoritative_state(&self, rep: &StateRepresentation, _: &CommitContext)
        -> Result<Vec<u8>, ReconstructError> {
        let material = rep.recovery_material.as_deref().ok_or(ReconstructError::Insufficient)?;
        decrypt_recovery(material)
    }
}
```

`CommitContext` has two lists in join order to pick backups from:

- `host_capable_peers` (`hostCapablePeers` in Kotlin): the members who can host. **Pick from this one**, for example "the first two". A browser player can never host, and TurnNet leaves such players out of the backups whatever your policy says: they get no recovery material and are never eligible (PRIV-009). A policy that picks "the first two" from `active_peers` can therefore end up with the host as its only backup, and the game ends when the host drops.
- `active_peers`: every member.

`host_capable_peers` is complete while the host builds states. In `reconstruct_authoritative_state` it holds only what this device has heard, so decide there by what the representation contains.

A host that dropped out stays a member, and keeps its place in both lists, until your game removes it with `RemovePeer`. Remove players who are gone for good, or they use up a backup's place.

If your own tests build a `CommitContext` by hand in Rust, add the new field (M35).

What TurnNet does with it:

- Each device gets its own representation in `on_state_committed`. Representation hashes differ between devices for the same commit; that is expected.
- Devices that can rebuild the full state check it against the commit's `logical_state_hash`. The others can't, and accept the hash as metadata.
- The commit lists the members for which `migration_capability_for` is true. Before committing, the host checks that each of them really can rebuild the state from what it receives. If not, nothing is committed and the host reports `Diagnostic::HostCommitFailed`. Test your policy with `turnnet_core::visibility::build_checked`, which runs the same check.
- Public, private and recovery bytes together must fit `max_state_payload` for every player.

Rules:

- Your game renders from `public_state` plus `private_state`.
- Each player's private part must contain only what that player may see.
- TurnNet does not encrypt recovery material. If you encrypt it, use authenticated encryption (AEAD). A hash is not encryption.
- Whoever can decrypt recovery material can see everything. Choose backups deliberately.
- Peers with no recovery material are skipped during host election. If none of the survivors is eligible, the session ends with `NoEligibleHost`. Make sure enough eligible peers usually remain.
- `ActionOutcome::Accepted { event, .. }` is not delivered to other devices yet. Derive animations from the state change instead.

`turnnet-sim` has a worked example: `PublicPrivatePolicy` with `Rules::HiddenCards`, tested in `sim/tests/hidden_state.rs`.

---

## 8. Events and how to react

| Event | Typical UI reaction |
|---|---|
| `SessionDiscovered` | Add to the "join a game" list. |
| `PeerJoined` / `PeerLeft` | Update the player list. |
| `PeerConnectionChanged` | Show or hide a "reconnecting…" badge on that player. |
| `PeerReconnectGraceExpired` | Ask the host's player whether to remove, skip or wait (§2.3). If it comes for every member, nobody can reach the host any more (for example all addresses changed at once): treat the game as dropped (LAN-009), or offer to resume it in a new session (§9.4). |
| `StateCommitted` | Re-render from the new state (also delivered via `on_state_committed`). |
| `ActionSubmitted` / `ActionCommitted` | Show and clear a "sending…" indicator for that move. |
| `ActionRejected` | Undo the optimistic UI and show why (your reason code). `StaleContext` means the state changed; let the player re-decide. |
| `InviteCreated` | Host only: show the invite as a QR code, link or text. |
| `HostSuspected` | Show "switching host…". Moves the player makes now are kept and sent to the new host. |
| `HostChanged` | Hide the indicator. |
| `HostMigrationFailed` | Keep waiting; another round runs automatically. `NoReachablePeers` means this device is alone: show "waiting for players". |
| `PeerConnectionChanged` for the host, `Unreachable` (state `Reconnecting`) / `ConnectionRestored` | Show or hide a "reconnecting…" banner for this device. Moves made meanwhile are kept and sent when the host is back. |
| `PeerRouteChanged` | Nothing to show: a player came back from a new network address after a restart. Save a fresh recovery blob. |
| `SessionInterrupted` | Networking is paused (the app is backgrounded and lost its links). Show "paused". |
| `AuthorityConflict` | The group split and both halves kept playing. TurnNet stops play rather than silently losing moves. Offer "end game" or "start a new game". |
| `SessionEnded` | Go to the results or menu screen. `NoSurvivors` / `ReconnectFailed`: this device could not reach anyone for the grace period. You may offer "try again", which restores from the saved blob. If every device changed network address at once (a router restart, for example), "try again" cannot work: treat the game as dropped (LAN-009); the host can offer to resume it (§9.4). |
| `NetworkPathChanged` / `DiagnosticEvent` | Developer diagnostics only; no user action. |

---

## 9. Disconnects, backgrounding, and recovery

### 9.1 Backgrounding

Mobile operating systems may suspend networking. Tell TurnNet when the app moves:

```rust
session.handle(now, Input::Command(Command::SetLifecycle(Lifecycle::Background)), &mut game);
// ... later
session.handle(now, Input::Command(Command::SetLifecycle(Lifecycle::Foreground)), &mut game);
```

In the background the device is no longer a candidate for host, so if the host fails another player takes over. A host that goes to the background keeps hosting while its links work; if the OS cuts them, the others elect a new host and the old one follows it when it returns. If the device has no links left while in the background, TurnNet reports `SessionInterrupted`. Back in the foreground it redials at once.

### 9.2 Lost connections

When a link drops, TurnNet redials it by itself and keeps the player in the session. A player whose link to the host dropped is `Reconnecting`: moves are queued and sent when the host is back (`ConnectionRestored`). If the host itself is gone, the others elect a new one after `host_election_after`. A device that can reach nobody for `reconnect_grace_period` (60 s) ends with `NoSurvivors` or `ReconnectFailed`. On the host, a player missing that long raises `PeerReconnectGraceExpired`; the player stays in the game until you call `RemovePeer`.

### 9.3 Process death and app restart

Save the recovery blob after each `StateCommitted`, `PeerJoined`, `PeerLeft`, `PeerRouteChanged`, `HostChanged` and `SubmitAction`, and when the app goes to the background. TurnNet does not tell you when the blob changed; an older blob still works, the player just catches up.

```rust
if let Some(blob) = session.export_recovery_blob() {   // contains a reconnect SECRET
    secure_storage.put("turnnet.recovery", &blob);    // Android Keystore / iOS Keychain-backed storage
}
```

On relaunch:

```rust
if let Some(blob) = secure_storage.get("turnnet.recovery") {
    let (session, outputs) = SessionCore::restore(&blob, env, now, &mut game)?;   // same player, same seat
    driver.execute(outputs);                                                      // reconnects automatically
}
```

- The restored player keeps their identity, seat and queued moves. They are **not** a new player. Queued moves still count at most once.
- The new process may have a new network address; TurnNet tells the others (`PeerRouteChanged`).
- If the restored player was the host and other players are in the game, it does not simply resume as host: the players elect a host for a new term, and it may win again. If it was alone, it resumes hosting.
- `restore` refuses a damaged blob, one from another replication policy, or one whose secret does not match (`RestoreError`).
- Delete the blob when the session ends.
- **Never** log, upload or share the blob. It works like a password for that seat.

### 9.4 Resuming a dropped game

If every device changed network address at once (a router restart, for example), nobody can reach anybody and "try again" from the recovery blob cannot help (LAN-009). The host still has the whole game, so it can continue it in a new session. Only the host can do this, and only before it ends the old session:

```rust
// Host, after PeerReconnectGraceExpired for every player and the player chose "resume":
let blob = session.export_resume_blob().expect("only the host has one");  // holds every hand: store securely
let resumed = ResumedGame::decode(&blob, &policy)?;
session.handle(now, Input::Command(Command::End), &mut game);
let (new_session, outputs) =
    SessionCore::create(resumed.create_options(my_display_metadata), env, now, &mut game)?;
// Share a new invite or let players discover it. Each player taps "join" (that is the
// acknowledgement). Match each joiner to one of `resumed.seats` (old peer id, join order,
// display metadata), let the host's player confirm, then move the seat's data to the new
// peer id with an ordinary action.
```

With `turnnet-iroh`: `handle.export_resume_blob().await?`, then `Command::End`, then `rt.create_session(resumed.create_options(meta), game, policy)`.

- The new session has a new id and every player has a new peer id. Your state probably names players by peer id: remap it in the game.
- Members cannot export a resume blob (they don't have the other players' hidden cards).
- TurnNet never resumes on its own.

---

**Known limit at the end of a game** (Decisions HM-021):

- A device that was re-linking when the host ended the game can get `SessionEnded(NoSurvivors)` instead of `Ended`. Its state is the final one, so decide "game over" from your game state, not from the end reason.

## 10. Invites (Internet play)

Invites matter in sessions created with `JoinPolicy::RequireCapability`; an `Open` session admits anyone who can reach it.

- An invite is bearer material, like a password. Anyone holding it can join until it expires or is revoked.
- Set an expiry and, optionally, a maximum number of uses. Revoke invites when the game starts.
- An invite can be shown as a QR code, deep link, copyable text or file. Don't assume the joining player can scan a QR code shown on their own phone.
- Invites are tied to the host that created them. After a host change, have the new host create a fresh one.
- For browser players, put the invite in a link behind the `#`, and create the session invite-only (§17.2).
- Internet invites contain network addresses, which can include IP addresses. Treat them as private.

---

## 11. Configuration reference

| Setting | Default | Notes |
|---|---|---|
| `heartbeat_interval` | 2 s (Internet: 5 s) | Also paces join retries and the election's collection window |
| `redial_interval` | 2 s | Lost links are redialed 1–4 of these apart; the older player of a pair also dials after 5 |
| `peer_suspect_after` | 6 s (Internet: 21 s) | Player marked degraded/unreachable |
| `host_election_after` | 8 s (Internet: 23 s) | Without host liveness, migration starts |
| `reconnect_grace_period` | 60 s | Then `PeerReconnectGraceExpired` |
| `action_response_timeout` | 10 s | Automatic retry with the same `action_id` |
| `join_timeout` / `max_join_retries` | 20 s / 3 | |
| `stale_action_policy` | `Reject` | Or `Advisory` |
| Max action payload | 64 KiB | A member's action must also fit one control message with its envelope, so at most 65,024 bytes; a longer one gets `ActionRejected { PayloadTooLarge }` |
| Max state payload | 1 MiB | Hard cap 16 MiB |
| Max control message | 64 KiB | Library-owned; cannot be raised |
| `state_transfer_timeout` | 30 s | *(M12)* A state larger than 64 KiB travels on its own stream; if it has not arrived this long after it was announced, the link is dropped and reconnect/sync recover |

All timers are policy values and are not part of the wire protocol. Tune them for your game's pace. Start from `RuntimeConfig::for_profile(profile)` (or `SessionConfig::for_profile`): on the Internet a player's network can go silent for up to 15 s before Iroh moves the connection to the relay, so the Internet defaults wait longer before suspecting the host (Decisions NET-013, NET-014). Shorter Internet timers make such a pause change the host. A slower heartbeat saves little: Iroh pings idle paths every 5 s on its own.

---

## 12. Testing your game

`turnnet-sim` runs whole multiplayer sessions in one process, deterministically, with no phones. One seed drives every random choice, so a failing seed replays exactly.

**What it runs today.** The simulator tests TurnNet itself, with its own fixture games: a counter anyone may add to (`Rules::Counter`), a strict turn-order game, and a hidden-cards game with `PublicPrivatePolicy`. It cannot run your own `GameAdapter`. Test your game's rules with ordinary unit tests of `validate_and_apply` (§3.2, §3.4). A `Scenario` builder is not part of Phase 1 (Plan D19).

```rust
use turnnet_core::config::{ClientOptions, CreateSessionOptions};
use turnnet_core::session::{Command, DiscoveryFilter, SessionEvent, SessionState};
use turnnet_sim::{Faults, SimWorld};

let mut w = SimWorld::new(seed);
let host = w.add_host(CreateSessionOptions {
    max_players: 4,
    app_id: b"com.example.ludo/v1".to_vec(),
    initial_game_state: b"init".to_vec(),
    ..Default::default()
});
let client = w.add_client(ClientOptions {
    app_id: b"com.example.ludo/v1".to_vec(),
    ..Default::default()
});

// Discover and join.
w.command(client, Command::StartDiscovery(DiscoveryFilter::default()));
w.run_until_pred(5_000, |w| {
    w.node(client).game.events.iter().any(|e| matches!(e, SessionEvent::SessionDiscovered(_)))
});
let found = w.node(client).game.events.iter().find_map(|e| match e {
    SessionEvent::SessionDiscovered(d) => Some(d.clone()),
    _ => None,
}).unwrap();
w.command(client, Command::JoinDiscovered(found));
w.run_until_pred(10_000, |w| w.node(client).core.state() == SessionState::ConnectedClient);

// A move, with 5% frame loss.
w.set_default_faults(Faults { drop_per_mille: 50, ..Default::default() });
w.command(client, Command::SubmitAction { payload: vec![1], action_id: None });
w.run_for(10_000);
```

`SimWorld` offers:

- latency and jitter (`set_latency`), and per-direction frame faults (`Faults`): loss, duplication and **reordering** (`reorder_per_mille`; outside the link contract, for robustness tests);
- `partition` (cuts links), `silent_split` (links stay up, frames vanish), `heal`, `blackhole`, `drop_next(from, to, MessageType)`;
- `kill`, `save_blob` and `restart_from_blob` (comes back with a new transport identity), `Command::SetLifecycle`;
- `set_default_policy` (replication policy) and `set_default_rules` (fixture game);
- a record of every delivered message (`delivered`), with its decoded body and raw frame, to check that private bytes never reach the wrong device;
- an invariant checker that runs after every step and fails the run on any safety violation: counters going backwards, an action committed twice, followers of one host disagreeing, two hosts in one term.

The helpers in `sim/tests/common/mod.rs` (`session_of`, `play`, `wait_new_host`, `one_host`, …) show the usual patterns, and `sim/tests/chaos.rs` runs random fault schedules. Test at 2, 4 and 8 players.

---

## 13. Privacy and security checklist

- No accounts, phone numbers or contacts are needed. Player identity is a random per-session `PeerId`.
- Don't use device names, IP addresses or account names as player identity.
- Don't log raw action/state bytes, invites or recovery blobs in production.
- Display metadata and session advertisements are visible to nearby or other players. Keep them non-sensitive.
- TurnNet does not protect against a cheating host or a modified client (V2 non-goal). Don't use it for wagering or competitive play that needs anti-cheat.

---

## 14. Using what exists today

Phases 2 and 3 ship three crates:

- `turnnet-core`, the sans-IO session core;
- `turnnet-sim`, the deterministic simulator (not published);
- `turnnet-iroh`, the runtime that plays sessions over Iroh QUIC on a local network (§5.7).

Phases 5–6 add the Kotlin SDK and the Android library (§6): Kotlin and Java apps on the desktop and on Android use the same sessions, on Local LAN, the Internet and (Android) in the same room. They are tested on the desktop JVM and the Android emulator; phone tests are pending. Today you can also:

- design your state and action formats with §3, and unit-test `validate_and_apply`;
- test whole sessions, faults included, against `turnnet-sim` (§12);
- run real multi-device sessions between desktop processes on one network with `turnnet-iroh`, joining by discovery or invite. `docker/` in the repository runs 2–8 of them in containers with network faults;
- read [state_commit_model.md](state_commit_model.md), [host_migration.md](host_migration.md) and [recovery.md](recovery.md) for what TurnNet guarantees.

Players on the same Wi-Fi find each other's games without an invite (§5.7). Invites still work, for networks that block discovery.

The low-level building blocks are public too:

```rust
use turnnet_core::ids::{PeerId, SessionId};
use turnnet_core::hash::logical_state_hash;
use turnnet_core::protocol::{FrameDecoder, FrameLimits, decode_envelope};

let peer = PeerId::random(&mut rng);
let h = logical_state_hash(&state_bytes);          // BLAKE3, see docs/protocol.md
let mut decoder = FrameDecoder::new(FrameLimits::default());
for frame in decoder.feed(&bytes_from_stream)? {
    let envelope = decode_envelope(&frame, &FrameLimits::default())?;
}
```

---

## 15. FAQ

**Does the host player have an advantage or a different code path?** No. The host's own moves go through the same `submit_action` path. Only `validate_and_apply` runs on the host, and every device has that code.

**Can two players move at the same time?** Yes. The host processes actions one at a time in arrival order. Your rules decide whether the second one is still legal.

**What if two players disconnect and the game is for exactly N players?** TurnNet keeps them as members while they reconnect. If they don't return, your game decides whether to continue with fewer players, using `RemovePeer`, or to end.

**Can someone join mid-game?** Only while the host keeps `joinable = true` and there's room. Your state decides what a late joiner does: spectate until next round, take an empty seat, and so on.

**Spectators?** Not supported in V2.

**Real-time games?** No. TurnNet targets turn-based, low-bandwidth play. It has no rollback or real-time netcode.

**Turn timers or simultaneous rounds?** Not in TurnNet. Keep them in your game code (see §3.2).

---

## 16. Integration checklist

- [ ] State bytes contain everything needed to continue the game on another device (§3.1).
- [ ] `validate_and_apply` is pure, defensive and never panics (§3.2, §3.4).
- [ ] Randomness happens on the host and is stored in state (§3.3).
- [ ] State and action formats are versioned; the game version is in app metadata (§3.6).
- [ ] Hidden-information needs are decided, and the replication policy is chosen (§3.7, §7).
- [ ] Lobby/start logic lives in your state, and `joinable` is toggled at game start (§3.8).
- [ ] The UI handles every event in §8, especially host migration and authority conflict.
- [ ] The recovery blob is stored in secure storage and deleted when the session ends (§9.2).
- [ ] Invites expire or are revoked and treated as private (§10).
- [ ] Simulator tests cover 2, 4 and 8 players with host death and disconnects (§12).

---

## 17. Browser players

People can join an **Internet** game from a web page, by a link, without installing the app (Decisions PLAT-002). The npm package `turnnet-web` does for a page what the Kotlin SDK does for an app. The code in this section is the example game in `bindings/web/consumer-check/game`; a test compares the two, builds the game and plays it in Chrome and Firefox.

### 17.1 What to know first

- **A browser player never hosts.** Every game needs an app player who can: they create the game and share the link. If the last app player who can host leaves for good, the game ends (`NoEligibleHost`, or `NoSurvivors` after about 83 s for a browser player left alone). Tell players so, and prefer games with two or more app players.
- **Internet only, always through your relay.** There is no same-room or same-Wi-Fi play in a browser. The relay sees who talks and how much, never the moves. Expect 60 to 100 KB a minute per browser player at one move a second.
- **No rules in the page.** Only the host runs `validate_and_apply`. The page sends actions and shows states, so it needs your state and action formats, not your rules.
- **Chrome and Firefox**, on desktop and Android, are the browsers TurnNet is tested in (PLAT-003). Others may work. The phone tests are still open (`Web_Hand_Test_Checklist.md`).
- **The same everywhere:** the relay list, the `appId`, the policy id and the state limit must equal those of your apps. A website changes at once and installed apps do not, so when your formats change, change the `appId` and keep the old page online for the old apps.

### 17.2 In the app: an invite-only game and its link

```kotlin
/** The link for browser players. A browser keeps what follows the `#` to itself. */
fun webLink(page: String, invite: ByteArray): String =
    page + "#" + Base64.getUrlEncoder().withoutPadding().encodeToString(invite)

suspend fun hostForBrowsers(runtime: TurnNetRuntime, players: Int, state: ByteArray, game: GameAdapter): Session {
    val session = runtime.createSession(
        CreateOptions(
            maxPlayers = players.toUInt(),
            initialGameState = state,
            joinPolicy = JoinPolicy.REQUIRE_CAPABILITY, // nobody without the link
            appId = "example.counter.1".toByteArray(),
            displayMetadata = "Ana".toByteArray(),
        ),
        game,
    )
    // Arrives as SessionEvent.InviteCreated, once this device has reached a relay.
    session.createInvite(InviteSettings(ttlMs = 3_600_000u, maxUses = null)) // for one hour
    return session
}
```
<!-- tested: platform/consumer-check/desktop/src/main/kotlin/dev/turnnet/consumer/WebHost.kt -->

`runtime` is an ordinary Internet runtime: `TurnNetRuntime.start(TurnNet.internet(Relays.Custom(relays)))`. In Rust, set `join_policy: JoinPolicy::RequireCapability`, send `Command::CreateInvite`, and write `invite.encode()` as base64url without padding after the `#`.

- **Create the game invite-only (`REQUIRE_CAPABILITY`) whenever you share links.** An `OPEN` game, the default in Rust, also admits a player whose invite has expired or was revoked: there the invite only says where the game is.
- **A link is a password.** It admits whoever holds it. Give it an end time, revoke it once everybody is in, and keep it out of logs. Behind the `#` it never reaches your web server.
- **After a host change, share a new link.** The new host creates a new invite (§10). Players already in the game need no new link; for them play pauses and goes on.

### 17.3 Install the package

`bindings/web/build.sh` writes `bindings/web/turnnet-web-0.1.0-SNAPSHOT.tgz`. It is not on the public npm registry. Copy it into your project and install the file:

```bash
npm install ./turnnet-web-0.1.0-SNAPSHOT.tgz
```

After every new build, copy the file and run the same command again. `npm ci` alone does not notice a changed file under the same version: it silently keeps the old SDK from its cache, and on a machine without that cache it stops with `EINTEGRITY`. `await TurnNet.version()` gives the TurnNet version, the same number as `TurnNet.version()` in the Kotlin SDK of the same build.

The SDK loads one WebAssembly file (2.8 MB, 1.1 MB compressed: let your web server compress `.wasm`). With Vite:

```js
import { defineConfig } from "vite";

export default defineConfig({
  base: "./", // The page may live in a folder of the site.
  // For `vite dev`: keeps the SDK's WebAssembly file next to its code.
  optimizeDeps: { exclude: ["turnnet-web"] },
});
```
<!-- tested: bindings/web/consumer-check/game/vite.config.js -->

Other tools that understand `new URL("file.wasm", import.meta.url)` should work, but only Vite is tested. A page can also import `dist/index.js` directly, without any tool.

**Serve the page over HTTPS.** Without it (`localhost` excepted) the browser gives no lock, no seat is saved, and a reload loses the player's place. If your site sets a content security policy, it needs `'wasm-unsafe-eval'` in `script-src`, and in `connect-src` `'self'` and each relay twice: `https://relay.example wss://relay.example`.

### 17.4 A complete page

The page has a status line, the count, the players and three buttons (`index.html` in the example). Its settings:

```ts
/** Your own relays, the same list as in your apps. */
export const relays = ["https://relay.example"];
/** The same `appId` as in your apps. */
export const appId = new TextEncoder().encode("example.counter.1");
```
<!-- tested: bindings/web/consumer-check/game/src/config.ts -->

```ts
import { TurnNet, TurnNetError, decodeInvite, inviteFromText } from "turnnet-web";
import type { JoinRejectReason, SessionEvent, Snapshot } from "turnnet-web";
import { appId, relays } from "./config";

const el = (id: string) => document.getElementById(id) as HTMLButtonElement;
const say = (text: string) => void (el("status").textContent = text);

/** The game's own state format: here the number of moves, in 8 bytes. */
function movesIn(s: Snapshot): number {
  const bytes = s.gameState?.publicState;
  return bytes ? Number(new DataView(bytes.buffer, bytes.byteOffset).getBigUint64(0)) : 0;
}

/** Everything on screen comes from the snapshot, never from a click. */
function render(s: Snapshot): void {
  if (!s.info || s.state === "Ended") return;
  const players = s.peers.filter((p) => p.status === "Active");
  // Only before the first move: later the game goes on without those who left.
  const missing = movesIn(s) === 0 ? s.info.maxPlayers - players.length : 0;
  // Whose turn it is is the game's rule, not TurnNet's.
  const turn = players[movesIn(s) % players.length];
  el("count").textContent = String(movesIn(s));
  el("players").replaceChildren(...players.map((p) => {
    const li = document.createElement("li");
    li.textContent = `Player ${p.joinOrder + 1}${p.isMe ? " (you)" : ""}${p.connectivity === "Unreachable" ? ", reconnecting" : ""}`;
    return li;
  }));
  el("move").disabled = s.state !== "ConnectedClient" || missing > 0 || !turn?.isMe;
  el("leave").disabled = false;
  if (s.state === "Reconnecting") say("Reconnecting");
  else if (s.state === "HostSuspected" || s.state === "Migrating") say("Waiting for the host");
  else if (missing > 0) say(`Waiting for ${missing} more`);
  else say(turn?.isMe ? "Your turn" : "Another player's turn");
}

/** Why the player is not in the game, in words that help. */
function refusal(reason: JoinRejectReason): string {
  switch (reason) {
    case "CapabilityRequired":
    case "CapabilityInvalid":
    case "CapabilityExpired":
      return "This link no longer works. Ask for a new one.";
    case "SessionFull":
    case "NotJoinable":
      return "This game takes no more players.";
    case "AppMismatch":
    case "PolicyMismatch":
    case "ProtocolMismatch":
      return "This page and the app have different versions. Update the app and reload this page.";
    default:
      return "The game cannot be reached.";
  }
}

function over(text: string, again = false): void {
  say(text);
  el("move").disabled = el("leave").disabled = true;
  el("again").hidden = !again;
}

function onEvent(e: SessionEvent): void {
  switch (e.type) {
    case "JoinRejected":
      return over(refusal(e.reason), e.reason === "Unreachable" || e.reason === "Timeout");
    case "SessionEnded":
      if (e.reason === "Ended") return over("The game is over.");
      if (e.reason === "Left") return over("You left the game.");
      if (e.reason === "Removed") return over("You were removed from the game.");
      // Contact was lost, and the seat is kept: a reload tries again.
      return over("The connection was lost.", true);
  }
}

async function start(): Promise<void> {
  const invite = inviteFromText(location.hash.slice(1));
  const { sessionId } = await decodeInvite(invite);
  // A link to another game than the one this tab was in: give that seat up.
  if (sessionStorage.getItem("game") !== sessionId) TurnNet.forgetSeat(appId);
  sessionStorage.setItem("game", sessionId);

  const turnnet = await TurnNet.start({ relays });
  // After a reload the player goes on in the same seat.
  const session = (await turnnet.restore({ appId })) ?? (await turnnet.joinInvite({ appId, invite }));
  session.onEvent((e) => {
    onEvent(e);
    // A refused move changes no state, so no new snapshot comes.
    if (e.type === "ActionRejected") render(session.snapshot);
  });
  session.onSnapshot(render);
  render(session.snapshot);
  el("move").onclick = () => {
    el("move").disabled = true; // The next snapshot decides again.
    session.submitAction(new Uint8Array([1]));
  };
  el("leave").onclick = () => session.leave();
}

el("again").onclick = () => location.reload();
addEventListener("hashchange", () => location.reload()); // Another link in the same tab.
say("Connecting");
console.info(`TurnNet ${await TurnNet.version()}`);
start().catch((e: unknown) => {
  const code = e instanceof TurnNetError ? e.code : undefined;
  if (code === "InvalidInvite") over("This link is not complete.");
  else if (code === "SeatInUse") over("You are playing this game in another tab.");
  else over(`Something went wrong: ${code ?? e}`, true);
});
```
<!-- tested: bindings/web/consumer-check/game/src/main.ts -->

### 17.5 What the SDK does by itself, and what it leaves to you

- **Results are events.** `submitAction` and `leave` return at once. Each action gets exactly one `ActionCommitted` or `ActionRejected`. Two clicks on the same state do not count twice: the second is refused as `StaleContext`. To send the very same move again, pass your own `actionId` (32 hex characters); it counts once.
- **Reload.** The player's seat is kept in the tab's session storage until the tab closes, and `restore` brings the player back into it. The session starts as `Reconnecting`, with the last state this tab had; `ConnectionRestored` or `SessionEnded` follows. A move that was under way is sent again and counts once, so look at the state before you repeat it.
  - `restore` gives `null` when there is no seat. It throws `SeatInUse` when another tab, such as a duplicate, plays with it, and `RestoreFailed` when it is damaged.
  - The seat is forgotten when the player leaves, is removed or the game ends. After `ReconnectFailed`, `NoSurvivors` or `NoEligibleHost` it is kept: offer "try again".
  - `restore` does not look at the link, so give up the old seat when the link is for another game, as the example does.
  - `session.seatSaved` tells whether a reload is safe. The diagnostic `SeatNotSaved` says why not: `TooLarge` (the storage holds about 5 MB, and the seat grows with every move), `NoStorage` or `NoLock` (no HTTPS).
- **Closing the tab is not leaving.** The others see the player drop out, and your app decides when to remove them (§2.3). Offer a "leave" button.
- **Hidden tabs and lost networks.** The SDK reconnects by itself when the page comes back into view or online. Phones may stop a hidden page completely; the player is back about a second after returning. If the relay itself was unreachable for a minute while the browser was online, coming back can take up to about 50 s. If you run two relays and the one in use fails, the game goes on over the other after 30 to 45 s, at times after 60 s in Firefox: wait at least 90 s before you remove a browser player.
- **Offline.** `turnnet.relayReady` is `false` while no relay is connected. An unreachable relay is reported as `JoinRejected(Unreachable)` only after about 35 s, so show "connecting" meanwhile.
- **Hidden cards (§7).** Pass `policy: { id, kind: "PublicPrivate" }` to `joinInvite` and `restore`, with your apps' policy id. The page gets `publicState` and its own `privateState`, and never anybody's recovery material. In the apps, pick backups from `hostCapablePeers`.
- **States over 1 MiB.** Pass `maxStateBytes` to `TurnNet.start`, equal to the apps' limit, up to 16 MiB. Such states are too large for the saved seat.
- **Load no script you do not trust on the game's page.** Any script there can read the seat: the player's own cards, and the secret that proves who they are (REC-014).
- **Errors** are `TurnNetError` with a stable `code`. What only an app can do gives `NotInBrowser`. The full list of calls, events and codes is in [Session_API.md](Session_API.md) §12 and in the package's types.

### 17.6 Checklist for the web page

- [ ] The app creates the game with `REQUIRE_CAPABILITY`, and links end or are revoked.
- [ ] The page is served over HTTPS and loads only scripts you trust.
- [ ] The relay list, `appId`, policy and state limit equal the apps'.
- [ ] A reload in the middle of the game brings the player back.
- [ ] "Link no longer works", "game full", "other version", "open in another tab" and "connection lost, try again" each have a text.
- [ ] Players know that the game needs an app player.
