//! M24 (Phase 5–6 plan P-6, P-7): the same-room profile over the platform
//! link seam, with the fake platform transport (`platform::fake`) standing
//! in for Nearby. One driver, the same core: play at every count 2–8, faults
//! (delay, jitter, chunking, duplicated frames), discovery through the
//! adapter, host death and migration with hidden state, cut links and
//! reconnects, a partition, a member restart from its blob, large states on
//! streams, and the refusals.

mod common;

use std::time::Duration;

use common::{counter, expect_event, mesh_complete, wait_until};
use turnnet_core::config::{ClientOptions, CreateSessionOptions, PlayProfile, SessionConfig};
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::routes::TransportKind;
use turnnet_core::session::{Command, DiscoveryFilter, JoinRejectReason, SessionEvent};
use turnnet_core::visibility::{StateReplicationPolicy, TrustedFullReplication};
use turnnet_iroh::platform::fake::{FakeRoom, Faults};
use turnnet_iroh::{
    PlatformLinks, Profile, RuntimeConfig, SessionError, SessionHandle, TurnNetRuntime,
};
use turnnet_sim::{HiddenCards, PublicPrivatePolicy, RecordingGame, Rules};

const APP: &[u8] = b"turnnet.sameroom.test";

struct Peer {
    dev: usize,
    rt: TurnNetRuntime,
    h: SessionHandle,
}

fn session_config(fast: bool) -> SessionConfig {
    let base = SessionConfig::for_profile(PlayProfile::SameRoom);
    if !fast {
        return base;
    }
    SessionConfig {
        heartbeat_interval_ms: 300,
        redial_interval_ms: 300,
        peer_suspect_after_ms: 1_000,
        host_election_after_ms: 1_500,
        election_round_timeout_ms: 1_000,
        join_timeout_ms: 2_000,
        max_join_retries: 1,
        probe_timeout_ms: 1_000,
        action_response_timeout_ms: 2_000,
        ..base
    }
}

async fn runtime(room: &FakeRoom, session: SessionConfig) -> (usize, TurnNetRuntime) {
    let (dev, device) = room.device();
    let cfg = RuntimeConfig {
        profile: Profile::SameRoom(PlatformLinks::new(device, TransportKind::Nearby)),
        bind: None,
        session,
    };
    (
        dev,
        TurnNetRuntime::start(cfg).await.expect("runtime starts"),
    )
}

fn create_opts(n: u32, state: Vec<u8>) -> CreateSessionOptions {
    CreateSessionOptions {
        play_profile: PlayProfile::SameRoom,
        max_players: n,
        initial_game_state: state,
        app_id: APP.to_vec(),
        ..CreateSessionOptions::default()
    }
}

fn client_opts() -> ClientOptions {
    ClientOptions {
        play_profile: PlayProfile::SameRoom,
        app_id: APP.to_vec(),
        display_metadata: Vec::new(),
    }
}

#[derive(Clone, Copy)]
enum Game {
    Counter,
    Padded(u32),
    Hidden(PublicPrivatePolicy),
}

impl Game {
    fn adapter(self) -> Box<RecordingGame> {
        Box::new(RecordingGame::with_rules(match self {
            Self::Counter => Rules::Counter,
            Self::Padded(n) => Rules::PaddedCounter(n),
            Self::Hidden(_) => Rules::HiddenCards,
        }))
    }

    fn policy(self) -> Box<dyn StateReplicationPolicy + Send> {
        match self {
            Self::Hidden(p) => Box::new(p),
            _ => Box::new(TrustedFullReplication),
        }
    }
}

async fn host(
    room: &FakeRoom,
    session: SessionConfig,
    n: u32,
    game: Game,
) -> (Peer, TurnNetInvite) {
    let (dev, rt) = runtime(room, session).await;
    let mut h = rt
        .create_session(
            create_opts(n, b"init".to_vec()),
            game.adapter(),
            game.policy(),
        )
        .await
        .expect("session created");
    h.command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    let invite = expect_event(&mut h, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i.clone()),
        _ => None,
    })
    .await;
    (Peer { dev, rt, h }, invite)
}

async fn join(room: &FakeRoom, session: SessionConfig, invite: &TurnNetInvite, game: Game) -> Peer {
    let (dev, rt) = runtime(room, session).await;
    let mut h = rt
        .join_invite(client_opts(), invite.clone(), game.adapter(), game.policy())
        .await
        .expect("join started");
    expect_event(&mut h, "SessionJoined", |e| match e {
        SessionEvent::SessionJoined { .. } => Some(()),
        SessionEvent::JoinRejected { reason } => panic!("join rejected: {reason:?}"),
        _ => None,
    })
    .await;
    Peer { dev, rt, h }
}

async fn session(room: &FakeRoom, cfg: SessionConfig, n: u32, game: Game) -> Vec<Peer> {
    let (h, invite) = host(room, cfg.clone(), n, game).await;
    let mut peers = vec![h];
    for _ in 1..n {
        peers.push(join(room, cfg.clone(), &invite, game).await);
    }
    for p in &mut peers {
        wait_until(&mut p.h, "full mesh", |s| mesh_complete(s, n)).await;
    }
    peers
}

/// Each player in turn adds 1; waits until everyone holds each new value.
async fn turns(peers: &mut [Peer], from: u64, moves: u64) -> u64 {
    let mut total = from;
    for i in 0..moves {
        let k = (i as usize) % peers.len();
        peers[k]
            .h
            .command(Command::SubmitAction {
                payload: vec![1],
                action_id: None,
            })
            .unwrap();
        total += 1;
        for p in peers.iter_mut() {
            wait_until(&mut p.h, "move committed", |s| counter(s) == total).await;
        }
    }
    total
}

async fn shutdown(peers: Vec<Peer>) {
    for p in peers {
        drop(p.h);
        p.rt.shutdown().await;
    }
}

fn same_head(peers: &[Peer]) {
    let heads: Vec<_> = peers
        .iter()
        .map(|p| p.h.info().map(|i| i.commit_hash))
        .collect();
    assert!(
        heads.windows(2).all(|w| w[0] == w[1]),
        "heads differ: {heads:?}"
    );
}

/// Plays one game; returns how many repeated frames the core saw and dropped.
async fn play(n: u32, faults: Faults, seed: u64) -> usize {
    let room = FakeRoom::new(seed);
    room.set_faults(faults);
    let cfg = session_config(false);
    let mut peers = session(&room, cfg, n, Game::Counter).await;
    // The full mesh: one link per pair.
    assert_eq!(room.open_links(), (n * (n - 1) / 2) as usize);
    // Every route is a Nearby route with a 16-byte identity.
    for p in &peers {
        let id = p.rt.platform_identity().expect("a platform identity");
        assert_eq!(id.len(), 16);
    }
    let total = turns(&mut peers, 0, u64::from(n) * 2).await;
    assert_eq!(total, u64::from(n) * 2);
    same_head(&peers);
    let dups = peers
        .iter_mut()
        .map(|p| {
            std::iter::from_fn(|| p.h.try_next_diagnostic())
                .filter(|d| {
                    matches!(
                        d,
                        turnnet_iroh::RuntimeDiagnostic::Core(
                            turnnet_core::session::Diagnostic::DuplicateMessage { .. }
                        )
                    )
                })
                .count()
        })
        .sum();
    for p in &peers {
        let s = p.h.snapshot();
        assert_eq!(s.paths.len(), n as usize - 1, "a direct path per member");
        assert!(
            s.paths
                .iter()
                .all(|p| p.path == turnnet_iroh::PathKind::Direct)
        );
    }
    shutdown(peers).await;
    dups
}

#[tokio::test(flavor = "multi_thread")]
async fn plays_at_every_count() {
    for n in 2..=8 {
        play(n, Faults::default(), u64::from(n)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn plays_through_delay_chunking_and_duplicates() {
    let faults = Faults {
        delay_ms: 5,
        jitter_ms: 25,
        chunking: true,
        duplicate: 0.25,
    };
    let mut dups = 0;
    for (n, seed) in [(2, 11), (4, 12), (8, 13), (4, 14), (8, 15)] {
        dups += play(n, faults, seed).await;
    }
    // Over all games: the smallest sends so few frames that by chance none of
    // them may be repeated.
    assert!(dups > 0, "duplicated frames were seen and dropped");
}

#[tokio::test(flavor = "multi_thread")]
async fn invites_name_a_nearby_route() {
    let room = FakeRoom::new(1);
    let (h, invite) = host(&room, session_config(false), 2, Game::Counter).await;
    assert_eq!(invite.play_profile, PlayProfile::SameRoom);
    assert_eq!(invite.host_route.transport_kind, TransportKind::Nearby);
    assert_eq!(
        invite.host_route.transport_identity.0,
        h.rt.platform_identity().unwrap().to_vec()
    );
    let back = TurnNetInvite::decode(&invite.encode()).unwrap();
    assert_eq!(back, invite, "a same-room invite survives encoding");
    // A same-room invite is refused by a LAN runtime, and the other way round.
    let lan = TurnNetRuntime::start(common::config()).await.unwrap();
    assert!(matches!(
        lan.join_invite(
            ClientOptions {
                play_profile: PlayProfile::SameRoom,
                ..common::client_opts()
            },
            invite.clone(),
            Game::Counter.adapter(),
            Game::Counter.policy()
        )
        .await,
        Err(SessionError::ProfileMismatch)
    ));
    let (_, other) = runtime(&room, session_config(false)).await;
    assert!(matches!(
        other
            .create_session(
                common::create_opts(2),
                Game::Counter.adapter(),
                Game::Counter.policy()
            )
            .await,
        Err(SessionError::ProfileMismatch)
    ));
    lan.shutdown().await;
    other.shutdown().await;
    shutdown(vec![h]).await;
}

/// Joining without an invite: the host advertises through the adapter, an
/// idle device discovers it, the core probes it and joins (plan P-8).
#[tokio::test(flavor = "multi_thread")]
async fn joins_by_discovery() {
    for n in [2u32, 4] {
        let room = FakeRoom::new(u64::from(n) + 100);
        let cfg = session_config(false);
        let (h, _) = host(&room, cfg.clone(), n, Game::Counter).await;
        let mut peers = vec![h];
        for _ in 1..n {
            let (dev, rt) = runtime(&room, cfg.clone()).await;
            let mut s = rt
                .idle_session(
                    client_opts(),
                    Game::Counter.adapter(),
                    Game::Counter.policy(),
                )
                .await
                .unwrap();
            s.command(Command::StartDiscovery(DiscoveryFilter {
                app_id: Some(APP.to_vec()),
            }))
            .unwrap();
            let found = expect_event(&mut s, "SessionDiscovered", |e| match e {
                SessionEvent::SessionDiscovered(d) if d.joinable => Some(d.clone()),
                _ => None,
            })
            .await;
            assert_eq!(found.max_players, n);
            s.command(Command::JoinDiscovered(found)).unwrap();
            expect_event(&mut s, "SessionJoined", |e| match e {
                SessionEvent::SessionJoined { .. } => Some(()),
                SessionEvent::JoinRejected { reason } => panic!("rejected {reason:?}"),
                _ => None,
            })
            .await;
            peers.push(Peer { dev, rt, h: s });
        }
        for p in &mut peers {
            wait_until(&mut p.h, "full mesh", |s| mesh_complete(s, n)).await;
        }
        turns(&mut peers, 0, u64::from(n)).await;
        shutdown(peers).await;
    }
}

/// Host death over platform links: the survivors elect a backup, which
/// rebuilds the hidden state from its recovery material; play goes on.
async fn hidden_host_death(n: u32) {
    let room = FakeRoom::new(u64::from(n) + 200);
    let policy = PublicPrivatePolicy::skipping(1, 2);
    let game = Game::Hidden(policy);
    let mut peers = session(&room, session_config(true), n, game).await;
    // Everyone draws a card; members see only their own hand.
    for k in 0..peers.len() {
        let card = format!("card-{k}").into_bytes();
        peers[k]
            .h
            .command(Command::SubmitAction {
                payload: card,
                action_id: None,
            })
            .unwrap();
        let want = k as u64 + 1;
        for p in &mut peers {
            wait_until(&mut p.h, "draw committed", |s| {
                s.head_state.as_ref().is_some_and(|r| {
                    u64::from_be_bytes(r.public_state[..8].try_into().unwrap()) == want
                })
            })
            .await;
        }
    }
    for p in &peers {
        let rep = p.h.snapshot().head_state.unwrap();
        let mine = p.h.info().unwrap().my_peer_id;
        let full = rep.recovery_material.as_deref().map(HiddenCards::decode);
        if let Some(full) = full {
            assert_eq!(full.hands.len(), n as usize, "a backup holds every hand");
        }
        assert!(rep.private_state.is_some(), "own hand for {mine:?}");
    }
    let old = peers.remove(0);
    let old_id = old.h.info().unwrap().my_peer_id;
    room.kill(old.dev);
    old.h.abort().await;
    old.rt.shutdown().await;
    for p in &mut peers {
        expect_event(&mut p.h, "HostChanged", |e| match e {
            SessionEvent::HostChanged { host, .. } if *host != old_id => Some(*host),
            _ => None,
        })
        .await;
    }
    let new_host = peers[0].h.snapshot().host.unwrap();
    let idx = peers
        .iter()
        .position(|p| p.h.info().unwrap().my_peer_id == new_host)
        .unwrap();
    // Backups are join orders 1 and 2 (skipping the host).
    assert!(idx < 2, "the new host is a backup");
    peers[idx].h.command(Command::RemovePeer(old_id)).unwrap();
    for p in &mut peers {
        wait_until(&mut p.h, "dead host removed", |s| {
            s.info.as_ref().is_some_and(|i| i.active_players == n - 1)
        })
        .await;
    }
    // The new host still has every hand: the next draw lands on top of them.
    let k = peers.len() - 1;
    peers[k]
        .h
        .command(Command::SubmitAction {
            payload: b"after".to_vec(),
            action_id: None,
        })
        .unwrap();
    let want = u64::from(n) + 1;
    for p in &mut peers {
        wait_until(&mut p.h, "draw after migration", |s| {
            s.head_state.as_ref().is_some_and(|r| {
                u64::from_be_bytes(r.public_state[..8].try_into().unwrap()) == want
            })
        })
        .await;
    }
    same_head(&peers);
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hidden_state_host_death_3() {
    hidden_host_death(3).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn hidden_state_host_death_4() {
    hidden_host_death(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn hidden_state_host_death_8() {
    hidden_host_death(8).await;
}

/// A member's links drop (out of range for a moment): it links up again,
/// nobody is removed, play goes on.
#[tokio::test(flavor = "multi_thread")]
async fn cut_links_reconnect() {
    for n in [2u32, 4, 8] {
        let room = FakeRoom::new(u64::from(n) + 300);
        let mut peers = session(&room, session_config(true), n, Game::Counter).await;
        let mut total = turns(&mut peers, 0, u64::from(n)).await;
        let victim = peers.len() - 1;
        room.cut_links(peers[victim].dev);
        for p in &mut peers {
            wait_until(&mut p.h, "mesh back", |s| mesh_complete(s, n)).await;
        }
        total = turns(&mut peers, total, u64::from(n)).await;
        for p in &peers {
            assert_eq!(p.h.info().unwrap().active_players, n);
        }
        assert_eq!(total, 2 * u64::from(n));
        same_head(&peers);
        shutdown(peers).await;
    }
}

/// A member is cut off from everyone for a while (below the reconnect
/// grace): the others play on; once healed it catches up.
#[tokio::test(flavor = "multi_thread")]
async fn partition_then_heal() {
    let n = 4u32;
    let room = FakeRoom::new(400);
    let mut peers = session(&room, session_config(true), n, Game::Counter).await;
    let total = turns(&mut peers, 0, 4).await;
    let lone = peers.pop().unwrap();
    let others: Vec<usize> = peers.iter().map(|p| p.dev).collect();
    room.partition(&[lone.dev], &others);
    let total = turns(&mut peers, total, 3).await;
    room.heal();
    peers.push(lone);
    for p in &mut peers {
        wait_until(&mut p.h, "caught up", |s| {
            counter(s) == total && mesh_complete(s, n)
        })
        .await;
    }
    turns(&mut peers, total, 4).await;
    same_head(&peers);
    shutdown(peers).await;
}

/// A member's process dies and comes back from its recovery blob with a new
/// platform identity: the others take the new route (REC-004) and it plays on.
#[tokio::test(flavor = "multi_thread")]
async fn member_restarts_from_its_blob() {
    for n in [2u32, 4, 8] {
        let room = FakeRoom::new(u64::from(n) + 500);
        let cfg = session_config(true);
        let mut peers = session(&room, cfg.clone(), n, Game::Counter).await;
        let total = turns(&mut peers, 0, u64::from(n)).await;
        let old = peers.pop().unwrap();
        let me = old.h.info().unwrap().my_peer_id;
        let old_identity = old.rt.platform_identity();
        let blob = old.h.export_recovery_blob().await.unwrap().unwrap();
        room.kill(old.dev);
        old.h.abort().await;
        old.rt.shutdown().await;
        let total = turns(&mut peers, total, u64::from(n - 1)).await;
        let (dev, rt) = runtime(&room, cfg.clone()).await;
        assert_ne!(
            rt.platform_identity(),
            old_identity,
            "a new identity after a restart"
        );
        let mut h = rt
            .restore(&blob, Game::Counter.adapter(), Game::Counter.policy())
            .await
            .unwrap();
        assert_eq!(h.info().unwrap().my_peer_id, me);
        expect_event(&mut h, "ConnectionRestored", |e| {
            matches!(e, SessionEvent::ConnectionRestored).then_some(())
        })
        .await;
        peers.push(Peer { dev, rt, h });
        for p in &mut peers {
            wait_until(&mut p.h, "caught up and meshed", |s| {
                counter(s) == total && mesh_complete(s, n)
            })
            .await;
        }
        turns(&mut peers, total, u64::from(n)).await;
        same_head(&peers);
        shutdown(peers).await;
    }
}

/// 1 MiB states go on their own platform stream (plan P-4).
#[tokio::test(flavor = "multi_thread")]
async fn large_states_on_streams() {
    let room = FakeRoom::new(600);
    room.set_faults(Faults {
        chunking: true,
        ..Faults::default()
    });
    let mib = 1024 * 1024;
    let mut peers = session(&room, session_config(false), 3, Game::Padded(mib)).await;
    turns(&mut peers, 0, 3).await;
    for p in &peers {
        assert_eq!(
            p.h.snapshot().head_state.unwrap().public_state.len(),
            mib as usize
        );
    }
    same_head(&peers);
    shutdown(peers).await;
}

/// The host is gone before anyone joins: the join fails cleanly; a dead
/// device refuses links.
#[tokio::test(flavor = "multi_thread")]
async fn join_to_a_gone_host_is_refused() {
    let room = FakeRoom::new(700);
    let cfg = session_config(true);
    let (h, invite) = host(&room, cfg.clone(), 2, Game::Counter).await;
    room.kill(h.dev);
    h.h.abort().await;
    h.rt.shutdown().await;
    let (_, rt) = runtime(&room, cfg).await;
    let mut s = rt
        .join_invite(
            client_opts(),
            invite,
            Game::Counter.adapter(),
            Game::Counter.policy(),
        )
        .await
        .unwrap();
    let reason = expect_event(&mut s, "JoinRejected", |e| match e {
        SessionEvent::JoinRejected { reason } => Some(*reason),
        SessionEvent::SessionJoined { .. } => panic!("joined a dead host"),
        _ => None,
    })
    .await;
    assert!(
        matches!(
            reason,
            JoinRejectReason::Unreachable | JoinRejectReason::Timeout
        ),
        "{reason:?}"
    );
    let dialed = std::iter::from_fn(|| s.try_next_diagnostic())
        .any(|d| matches!(d, turnnet_iroh::RuntimeDiagnostic::DialFailed { .. }));
    assert!(dialed, "the failed dial is reported");
    drop(s);
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!still_held(&rt).await, "the runtime is free again");
    rt.shutdown().await;
}

async fn still_held(rt: &TurnNetRuntime) -> bool {
    for _ in 0..100 {
        if !rt.has_session() {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}
