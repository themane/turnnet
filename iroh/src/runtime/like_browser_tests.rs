//! M34: desktop devices with a browser's limits, next to a normal desktop
//! host. A browser has no direct address, only a relay (web plan §2), and in
//! a hidden tab its timers run late while its messages arrive on time (P-5).
//! The same is tested in real Chrome tabs in `bindings/web/tests`.

use std::net::Ipv4Addr;
use std::time::Duration;

use iroh_relay::server::{RelayConfig as RelayServerConfig, Server, ServerConfig};
use turnnet_core::config::{ClientOptions, CreateSessionOptions, PlayProfile, SessionConfig};
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::session::{Command, PeerConnectivity, SessionEvent};
use turnnet_core::visibility::TrustedFullReplication;
use turnnet_sim::{Counter, RecordingGame, Rules};

use super::{LikeBrowser, TurnNetRuntime};
use crate::discovery::Lan;
use crate::{
    InternetConfig, IrohRoute, PathKind, Profile, RelayConfig, RuntimeConfig, SessionHandle,
    Snapshot,
};

const APP: &[u8] = b"turnnet.like-browser.test";
const WAIT: Duration = Duration::from_secs(30);
const TAB: LikeBrowser = LikeBrowser {
    relay_only: true,
    timer_step: None,
};

struct Peer {
    rt: TurnNetRuntime,
    h: SessionHandle,
}

async fn relay() -> (Server, String) {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayServerConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await.expect("relay starts");
    let url = format!("http://{}/", server.http_addr().expect("http relay"));
    (server, url)
}

fn session_config(host_capable: bool) -> SessionConfig {
    SessionConfig {
        host_capable,
        heartbeat_interval_ms: 300,
        redial_interval_ms: 300,
        peer_suspect_after_ms: 1_500,
        host_election_after_ms: 2_000,
        ..SessionConfig::for_profile(PlayProfile::Internet)
    }
}

async fn runtime(url: &str, like: Option<LikeBrowser>) -> TurnNetRuntime {
    let config = RuntimeConfig {
        profile: Profile::Internet(InternetConfig::new(RelayConfig::Custom(vec![
            url.to_string(),
        ]))),
        bind: like.is_none().then(|| "127.0.0.1:0".parse().unwrap()),
        session: session_config(like.is_none()),
    };
    TurnNetRuntime::start_with(config, Lan::Mdns, like.unwrap_or_default())
        .await
        .expect("runtime starts")
}

fn game() -> Box<RecordingGame> {
    Box::new(RecordingGame::with_rules(Rules::Counter))
}

async fn event<T>(
    h: &mut SessionHandle,
    what: &str,
    mut f: impl FnMut(SessionEvent) -> Option<T>,
) -> T {
    tokio::time::timeout(WAIT, async {
        loop {
            let e = h.next_event().await.expect("the session goes on");
            if let SessionEvent::JoinRejected { reason } = &e {
                panic!("join rejected: {reason:?}");
            }
            if let Some(t) = f(e) {
                return t;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

async fn until(p: &mut Peer, what: &str, f: impl FnMut(&Snapshot) -> bool) {
    let ok = tokio::time::timeout(WAIT, p.h.wait_for(f)).await;
    assert_eq!(ok, Ok(true), "waiting for {what}");
}

fn counter(s: &Snapshot) -> u64 {
    s.head_state
        .as_ref()
        .map_or(0, |r| Counter::decode(&r.public_state).value)
}

fn all_connected(s: &Snapshot, n: usize) -> bool {
    s.peers.len() == n
        && s.peers
            .iter()
            .filter(|p| Some(p.peer_id) != s.my_peer_id)
            .all(|p| p.connectivity == Some(PeerConnectivity::Connected))
}

async fn join(url: String, like: LikeBrowser, invite: TurnNetInvite) -> Peer {
    let rt = runtime(&url, Some(like)).await;
    let mut h = rt
        .join_invite(
            ClientOptions {
                app_id: APP.to_vec(),
                play_profile: PlayProfile::Internet,
                ..Default::default()
            },
            invite,
            game(),
            Box::new(TrustedFullReplication),
        )
        .await
        .expect("join started");
    event(&mut h, "SessionJoined", |e| {
        matches!(e, SessionEvent::SessionJoined { .. }).then_some(())
    })
    .await;
    Peer { rt, h }
}

/// A normal host and `n - 1` browser-like members, everyone linked.
async fn session(url: &str, n: usize, like: LikeBrowser) -> Vec<Peer> {
    let rt = runtime(url, None).await;
    let mut h = rt
        .create_session(
            CreateSessionOptions {
                max_players: n as u32,
                initial_game_state: b"init".to_vec(),
                app_id: APP.to_vec(),
                play_profile: PlayProfile::Internet,
                ..Default::default()
            },
            game(),
            Box::new(TrustedFullReplication),
        )
        .await
        .expect("session created");
    h.command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    let invite: TurnNetInvite = event(&mut h, "an invite", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i),
        _ => None,
    })
    .await;
    let mut peers = vec![Peer { rt, h }];
    // All at once: each needs about 2 s to find its relay without a socket.
    let mut joins = tokio::task::JoinSet::new();
    for _ in 1..n {
        joins.spawn(join(url.to_string(), like, invite.clone()));
    }
    while let Some(p) = joins.join_next().await {
        peers.push(p.expect("joined"));
    }
    for p in &mut peers {
        until(p, "everyone linked", |s| all_connected(s, n)).await;
    }
    peers
}

/// Every player moves once, in turn, and sees every move.
async fn round(peers: &mut [Peer], from: u64) {
    for (k, p) in peers.iter_mut().enumerate() {
        until(p, "the previous moves", |s| counter(s) == from + k as u64).await;
        p.h.command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
        event(&mut p.h, "the move", |e| match e {
            SessionEvent::ActionCommitted { .. } => Some(()),
            SessionEvent::ActionRejected { reason, .. } => panic!("rejected: {reason:?}"),
            _ => None,
        })
        .await;
    }
    let all = from + peers.len() as u64;
    for p in peers.iter_mut() {
        until(p, "every move", |s| counter(s) == all).await;
    }
}

async fn shutdown(peers: Vec<Peer>) {
    for p in peers {
        drop(p.h);
        p.rt.shutdown().await;
    }
}

/// Members with no direct address at all join, link up with each other and
/// play, on relayed paths only.
async fn relay_only(n: usize) {
    let (_server, url) = relay().await;
    let mut peers = session(&url, n, TAB).await;
    round(&mut peers, 0).await;
    for p in &peers[1..] {
        // The route names the relay once Iroh has finished its first network
        // check; until then the others reach this device through the app's
        // relay list.
        let route = tokio::time::timeout(WAIT, async {
            loop {
                let r = IrohRoute::from_descriptor(&p.rt.local_route());
                if let Ok(r) = r
                    && r.relay_url.is_some()
                {
                    return r;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("a relay in the route");
        assert!(route.direct_addrs.is_empty(), "{:?}", route.direct_addrs);
        assert_eq!(route.relay_url.as_deref(), Some(url.as_str()));
    }
    let hash = peers[0].h.snapshot().info.unwrap().commit_hash;
    for p in &peers {
        let s = p.h.snapshot();
        assert_eq!(s.paths.len(), n - 1);
        assert!(s.paths.iter().all(|p| p.path == PathKind::Relayed));
        assert_eq!(s.info.unwrap().commit_hash, hash, "the same history");
        assert_eq!(s.host, peers[0].h.snapshot().my_peer_id);
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_only_2() {
    relay_only(2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_only_4() {
    relay_only(4).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_only_8() {
    relay_only(8).await;
}

/// Members whose timers fire once a minute at most, as in a hidden tab. The
/// messages that arrive wake them, and each wake-up runs what is overdue, so
/// their heartbeats go on: for 6 s, four times the suspicion time, nobody
/// loses anybody. Then everyone plays.
async fn late_timers(n: usize) {
    let (_server, url) = relay().await;
    let like = LikeBrowser {
        timer_step: Some(Duration::from_secs(60)),
        ..TAB
    };
    let mut peers = session(&url, n, like).await;
    // Two members that joined at once may dial each other; one of the two
    // links is then closed. Let that settle, then watch.
    tokio::time::sleep(Duration::from_secs(1)).await;
    for p in &mut peers {
        while p.h.try_next_event().is_some() {}
    }
    tokio::time::sleep(Duration::from_secs(6)).await;
    for (i, p) in peers.iter_mut().enumerate() {
        while let Some(e) = p.h.try_next_event() {
            assert!(
                !matches!(
                    e,
                    SessionEvent::PeerConnectionChanged {
                        connectivity: PeerConnectivity::Degraded | PeerConnectivity::Unreachable,
                        ..
                    } | SessionEvent::HostSuspected { .. }
                ),
                "peer {i}: {e:?}"
            );
        }
        assert!(all_connected(&p.h.snapshot(), n), "peer {i}");
    }
    round(&mut peers, 0).await;
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn late_timers_2() {
    late_timers(2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn late_timers_4() {
    late_timers(4).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn late_timers_8() {
    late_timers(8).await;
}
