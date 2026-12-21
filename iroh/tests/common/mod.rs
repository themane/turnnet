//! Shared helpers for in-process Iroh tests: several runtimes on 127.0.0.1,
//! relays disabled, real QUIC connections.

#![allow(dead_code)]

use std::time::Duration;

use turnnet_core::config::{ClientOptions, CreateSessionOptions, SessionConfig};
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::session::{Command, PeerConnectivity, SessionEvent, SessionState};
use turnnet_core::visibility::TrustedFullReplication;
use turnnet_iroh::{RuntimeConfig, SessionHandle, TurnNetRuntime};
use turnnet_sim::{Counter, RecordingGame, Rules};

pub const APP: &[u8] = b"turnnet.iroh.test";
/// Generous bound for anything that should take well under a second on loopback.
pub const WAIT: Duration = Duration::from_secs(30);

pub fn config() -> RuntimeConfig {
    RuntimeConfig {
        bind: Some("127.0.0.1:0".parse().unwrap()),
        ..Default::default()
    }
}

/// Shorter timers, for failure-path tests that wait for timeouts.
pub fn fast_config() -> RuntimeConfig {
    RuntimeConfig {
        session: SessionConfig {
            heartbeat_interval_ms: 300,
            redial_interval_ms: 300,
            peer_suspect_after_ms: 1_000,
            host_election_after_ms: 1_500,
            election_round_timeout_ms: 1_000,
            join_timeout_ms: 2_000,
            max_join_retries: 1,
            probe_timeout_ms: 1_000,
            action_response_timeout_ms: 2_000,
            ..SessionConfig::default()
        },
        ..config()
    }
}

pub async fn runtime(cfg: RuntimeConfig) -> TurnNetRuntime {
    TurnNetRuntime::start(cfg).await.expect("runtime starts")
}

pub fn game() -> Box<RecordingGame> {
    Box::new(RecordingGame::with_rules(Rules::Counter))
}

/// The counter game with every state padded to `bytes` (large-state tests).
pub fn padded_game(bytes: u32) -> Box<RecordingGame> {
    Box::new(RecordingGame::with_rules(Rules::PaddedCounter(bytes)))
}

pub fn policy() -> Box<TrustedFullReplication> {
    Box::new(TrustedFullReplication)
}

pub fn create_opts(max_players: u32) -> CreateSessionOptions {
    CreateSessionOptions {
        max_players,
        initial_game_state: b"init".to_vec(),
        app_id: APP.to_vec(),
        ..CreateSessionOptions::default()
    }
}

pub fn client_opts() -> ClientOptions {
    ClientOptions {
        app_id: APP.to_vec(),
        ..ClientOptions::default()
    }
}

/// Waits for the first event `f` accepts, skipping others. Panics on timeout
/// or if the session stops first.
pub async fn expect_event<T>(
    h: &mut SessionHandle,
    what: &str,
    mut f: impl FnMut(&SessionEvent) -> Option<T>,
) -> T {
    let fut = async {
        loop {
            match h.next_event().await {
                Some(e) => {
                    if let Some(t) = f(&e) {
                        return t;
                    }
                }
                None => panic!("session stopped while waiting for {what}"),
            }
        }
    };
    tokio::time::timeout(WAIT, fut)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

pub async fn wait_until(
    h: &mut SessionHandle,
    what: &str,
    f: impl FnMut(&turnnet_iroh::Snapshot) -> bool,
) {
    let ok = tokio::time::timeout(WAIT, h.wait_for(f))
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    assert!(ok, "session stopped while waiting for {what}");
}

pub struct Peer {
    pub rt: TurnNetRuntime,
    pub h: SessionHandle,
}

/// Hosts a session and returns it with an invite for it.
pub async fn host(cfg: RuntimeConfig, max_players: u32) -> (Peer, TurnNetInvite) {
    let rt = runtime(cfg).await;
    let mut h = rt
        .create_session(create_opts(max_players), game(), policy())
        .await
        .expect("session created");
    assert_eq!(h.state(), SessionState::Hosting);
    h.command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    let invite = expect_event(&mut h, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i.clone()),
        _ => None,
    })
    .await;
    (Peer { rt, h }, invite)
}

/// Joins by invite and waits for `SessionJoined`.
pub async fn join(cfg: RuntimeConfig, invite: &TurnNetInvite) -> Peer {
    let rt = runtime(cfg).await;
    let mut h = rt
        .join_invite(client_opts(), invite.clone(), game(), policy())
        .await
        .expect("join started");
    expect_event(&mut h, "SessionJoined", |e| match e {
        SessionEvent::SessionJoined { .. } => Some(()),
        SessionEvent::JoinRejected { reason } => panic!("join rejected: {reason:?}"),
        _ => None,
    })
    .await;
    Peer { rt, h }
}

/// A session of `n` players: the host plus `n - 1` joiners, with the full
/// member mesh up on every device.
pub async fn session(cfg: RuntimeConfig, n: u32) -> Vec<Peer> {
    let (host, invite) = host(cfg.clone(), n).await;
    let mut peers = vec![host];
    for _ in 1..n {
        peers.push(join(cfg.clone(), &invite).await);
    }
    for p in &mut peers {
        wait_until(&mut p.h, "full mesh", |s| mesh_complete(s, n)).await;
    }
    peers
}

/// Every one of `n` active members is in the roster and linked. Members who
/// left stay in the roster as tombstones and are not expected to be linked.
pub fn mesh_complete(s: &turnnet_iroh::Snapshot, n: u32) -> bool {
    s.info.as_ref().is_some_and(|i| i.active_players == n)
        && s.peers
            .iter()
            .filter(|p| p.status == turnnet_core::membership::MemberStatus::Active)
            .filter(|p| Some(p.peer_id) != s.my_peer_id)
            .all(|p| p.connectivity == Some(PeerConnectivity::Connected))
}

/// The counter value in a device's head state.
pub fn counter(s: &turnnet_iroh::Snapshot) -> u64 {
    s.head_state
        .as_ref()
        .map_or(0, |r| Counter::decode(&r.public_state).value)
}

pub async fn shutdown(peers: Vec<Peer>) {
    for p in peers {
        drop(p.h);
        p.rt.shutdown().await;
    }
}
