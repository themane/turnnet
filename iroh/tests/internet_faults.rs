//! M18: host death, migration, restarts and a relay outage in the `INTERNET`
//! profile, over relayed links, in one process (Phase 4 plan §4).
//!
//! Devices alternate between IPv4 and IPv6 loopback: the host and every
//! odd-numbered member on IPv4, the others on IPv6. A pair in different
//! families has no direct path, only the in-process relay, so every device
//! has relayed links and most have direct ones too. NATs, moving homes and
//! the relay container are tested in Docker (`docker/internet.sh`).
//!
//! Timers are shortened as in `faults.rs`, except for the relay outage and
//! the host deaths on Internet timers (NET-014), which use the default timers
//! of a real game.

mod common;

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use common::*;
use iroh_relay::server::{RelayConfig as RelayServerConfig, Server, ServerConfig};
use turnnet_core::config::{ClientOptions, CreateSessionOptions, PlayProfile, SessionConfig};
use turnnet_core::ids::PeerId;
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::session::{Command, SessionEvent, SessionState};
use turnnet_iroh::{
    InternetConfig, PathKind, Profile, RelayConfig, RuntimeConfig, SessionHandle, Snapshot,
};

const V4: &str = "127.0.0.1:0";
const V6: &str = "[::1]:0";

async fn relay_server(port: u16) -> Server {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayServerConfig::new((Ipv4Addr::LOCALHOST, port)));
    Server::spawn(config).await.expect("relay starts")
}

fn url_of(s: &Server) -> String {
    format!("http://{}/", s.http_addr().expect("http relay"))
}

/// Device `i` of a session: the host (0) and odd members on IPv4.
fn bind_of(i: usize) -> &'static str {
    if i.is_multiple_of(2) { V4 } else { V6 }
}

fn inet_cfg(url: &str, bind: &str, session: SessionConfig) -> RuntimeConfig {
    RuntimeConfig {
        profile: Profile::Internet(InternetConfig {
            invite_ready_timeout_ms: 10_000,
            ..InternetConfig::new(RelayConfig::Custom(vec![url.to_string()]))
        }),
        bind: Some(bind.parse().unwrap()),
        session,
    }
}

fn fast(url: &str, bind: &str) -> RuntimeConfig {
    inet_cfg(url, bind, fast_config().session)
}

fn create(max: u32) -> CreateSessionOptions {
    CreateSessionOptions {
        play_profile: PlayProfile::Internet,
        ..create_opts(max)
    }
}

fn client() -> ClientOptions {
    ClientOptions {
        play_profile: PlayProfile::Internet,
        ..client_opts()
    }
}

/// `n` devices in alternating address families, full mesh up.
async fn mixed_session(url: &str, n: u32, cfg: impl Fn(&str, &str) -> RuntimeConfig) -> Vec<Peer> {
    let rt = runtime(cfg(url, bind_of(0))).await;
    let mut h = rt
        .create_session(create(n), game(), policy())
        .await
        .expect("session created");
    h.command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    let invite: TurnNetInvite = expect_event(&mut h, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i.clone()),
        _ => None,
    })
    .await;
    let mut peers = vec![Peer { rt, h }];
    for i in 1..n as usize {
        let rt = runtime(cfg(url, bind_of(i))).await;
        let mut h = rt
            .join_invite(client(), invite.clone(), game(), policy())
            .await
            .expect("join started");
        expect_event(&mut h, "SessionJoined", |e| match e {
            SessionEvent::SessionJoined { .. } => Some(()),
            SessionEvent::JoinRejected { reason } => panic!("join rejected: {reason:?}"),
            _ => None,
        })
        .await;
        peers.push(Peer { rt, h });
    }
    for p in &mut peers {
        wait_until(&mut p.h, "full mesh", |s| mesh_complete(s, n)).await;
    }
    peers
}

fn id_of(p: &Peer) -> PeerId {
    p.h.info().unwrap().my_peer_id
}

fn path_to(s: &Snapshot, id: PeerId) -> Option<PathKind> {
    s.paths.iter().find(|p| p.peer_id == id).map(|p| p.path)
}

/// Device `a` reaches device `b` (other family) only through the relay.
async fn relayed_between(peers: &[Peer], a: usize, b: usize) {
    assert_ne!(bind_of(a), bind_of(b), "test setup: same family");
    let id = id_of(&peers[b]);
    let ok = tokio::time::timeout(WAIT, async {
        while path_to(&peers[a].h.snapshot(), id) != Some(PathKind::Relayed) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        ok.is_ok(),
        "device {a} to {b}: {:?}",
        peers[a].h.snapshot().paths
    );
}

/// `moves` more moves in turn order among `peers`, starting from `from`.
async fn take_turns_from(peers: &mut [Peer], from: u64, moves: u64) {
    let n = peers.len() as u64;
    for k in from..from + moves {
        let p = &mut peers[(k % n) as usize];
        wait_until(&mut p.h, "previous moves", |s| counter(s) == k).await;
        p.h.command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
        expect_event(&mut p.h, "ActionCommitted", |e| match e {
            SessionEvent::ActionCommitted { .. } => Some(()),
            SessionEvent::ActionRejected { reason, .. } => panic!("rejected: {reason:?}"),
            _ => None,
        })
        .await;
    }
    for p in peers.iter_mut() {
        wait_until(&mut p.h, "every move", |s| counter(s) == from + moves).await;
    }
}

fn host_of(h: &SessionHandle) -> Option<PeerId> {
    h.snapshot().host
}

/// The host dies mid-game; its links were relayed to every IPv6 member. The
/// survivors elect one host over their own mixed links, remove the dead one
/// and play on with nothing lost.
async fn host_death_over_relays(n: u32) {
    host_death_over_relays_with(n, fast, WAIT).await;
}

/// As [`host_death_over_relays`], with `cfg` and `host_wait` for the new
/// host. Returns the time from the host's death until every survivor had
/// the new host.
async fn host_death_over_relays_with(
    n: u32,
    cfg: impl Fn(&str, &str) -> RuntimeConfig,
    host_wait: Duration,
) -> Duration {
    let relay = relay_server(0).await;
    let url = url_of(&relay);
    let mut peers = mixed_session(&url, n, cfg).await;
    relayed_between(&peers, 0, 1).await;
    take_turns_from(&mut peers, 0, u64::from(n)).await;
    let old = peers.remove(0);
    let old_id = id_of(&old);
    old.h.abort().await; // process death: no goodbye
    old.rt.shutdown().await;
    let died = Instant::now();

    for p in &mut peers {
        let changed = async {
            loop {
                match p.h.next_event().await {
                    Some(SessionEvent::HostChanged { host, .. }) if host != old_id => break,
                    Some(SessionEvent::AuthorityConflict(c)) => panic!("authority conflict: {c:?}"),
                    Some(_) => {}
                    None => panic!("session stopped before HostChanged"),
                }
            }
        };
        tokio::time::timeout(host_wait, changed)
            .await
            .expect("timed out waiting for HostChanged");
    }
    let took = died.elapsed();
    let new_host = host_of(&peers[0].h).unwrap();
    for p in &mut peers {
        wait_until(&mut p.h, "same new host", |s| s.host == Some(new_host)).await;
    }
    let idx = peers.iter().position(|p| id_of(p) == new_host).unwrap();
    peers[idx].h.command(Command::RemovePeer(old_id)).unwrap();
    let left = n - 1;
    for p in &mut peers {
        wait_until(&mut p.h, "dead host removed", |s| {
            s.info.as_ref().is_some_and(|i| i.active_players == left)
        })
        .await;
    }
    // Survivors were devices 1..n: device 1 (IPv6) and device 2 (IPv4) are
    // now peers[0] and peers[1], still only linked through the relay.
    let id1 = id_of(&peers[1]);
    assert_eq!(
        path_to(&peers[0].h.snapshot(), id1),
        Some(PathKind::Relayed)
    );
    let before = counter(&peers[0].h.snapshot());
    assert_eq!(before, u64::from(n), "nothing lost");
    take_turns_from(&mut peers, before, 2 * u64::from(left)).await;
    shutdown(peers).await;
    relay.shutdown().await.unwrap();
    took
}

/// NET-014: the same with the Internet profile's default timers (heartbeat
/// 5 s, elect after 23 s), as in a real game. The new host takes over once
/// 23 s have passed without the old one plus the election's one-heartbeat
/// collection window: 18–40 s after the death, never sooner.
async fn host_death_on_internet_timers(n: u32) {
    let took = host_death_over_relays_with(
        n,
        |u, b| inet_cfg(u, b, SessionConfig::for_profile(PlayProfile::Internet)),
        Duration::from_secs(60),
    )
    .await;
    eprintln!(
        "{n} players, Internet timers: new host after {} ms",
        took.as_millis()
    );
    assert!(
        took >= Duration::from_secs(18),
        "elected after only {took:?}"
    );
    assert!(took <= Duration::from_secs(40), "elected after {took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn host_death_on_internet_timers_3() {
    host_death_on_internet_timers(3).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn host_death_on_internet_timers_4() {
    host_death_on_internet_timers(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn host_death_on_internet_timers_8() {
    host_death_on_internet_timers(8).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn host_death_over_relays_3() {
    host_death_over_relays(3).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn host_death_over_relays_4() {
    host_death_over_relays(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn host_death_over_relays_8() {
    host_death_over_relays(8).await;
}

/// Two players on different families: their only link is the relay. The
/// host dies, the member is `Interrupted`, and the host restarts from its
/// blob with a new identity and port: the two find each other again through
/// the relay and play on.
#[tokio::test(flavor = "multi_thread")]
async fn two_players_host_restarts_over_the_relay() {
    let relay = relay_server(0).await;
    let url = url_of(&relay);
    let mut peers = mixed_session(&url, 2, fast).await;
    relayed_between(&peers, 0, 1).await;
    take_turns_from(&mut peers, 0, 2).await;
    let old = peers.remove(0);
    let blob = old.h.export_recovery_blob().await.unwrap().unwrap();
    let old_endpoint = old.rt.endpoint_id();
    old.h.abort().await;
    old.rt.shutdown().await;
    wait_until(&mut peers[0].h, "Interrupted", |s| {
        s.state == SessionState::Interrupted
    })
    .await;

    let rt = runtime(fast(&url, V4)).await;
    assert_ne!(rt.endpoint_id(), old_endpoint, "a new identity");
    let h = rt.restore(&blob, game(), policy()).await.unwrap();
    let mut back = vec![Peer { rt, h }, peers.remove(0)];
    for p in &mut back {
        wait_until(&mut p.h, "linked again with a working host", |s| {
            mesh_complete(s, 2)
                && matches!(
                    s.state,
                    SessionState::ConnectedHost | SessionState::ConnectedClient
                )
        })
        .await;
    }
    relayed_between(&back, 0, 1).await;
    assert_eq!(counter(&back[0].h.snapshot()), 2, "nothing lost");
    take_turns_from(&mut back, 2, 4).await;
    shutdown(back).await;
    relay.shutdown().await.unwrap();
}

/// The last member (IPv6) dies and restarts from its blob with a new
/// identity. The host (IPv4) is reachable only through the relay. The member
/// rebinds, catches up on the moves it missed and plays on.
async fn member_restore_over_the_relay(n: u32) {
    let relay = relay_server(0).await;
    let url = url_of(&relay);
    let mut peers = mixed_session(&url, n, fast).await;
    let last = peers.len() - 1;
    assert_eq!(bind_of(last), V6, "test setup");
    relayed_between(&peers, last, 0).await;
    take_turns_from(&mut peers, 0, u64::from(n)).await;
    let old = peers.remove(last);
    let me = id_of(&old);
    let blob = old.h.export_recovery_blob().await.unwrap().unwrap();
    old.h.abort().await;
    old.rt.shutdown().await;
    let missed = 2 * u64::from(n - 1);
    take_turns_from(&mut peers, u64::from(n), missed).await;

    let rt = runtime(fast(&url, V6)).await;
    let mut h = rt.restore(&blob, game(), policy()).await.unwrap();
    assert_eq!(h.info().unwrap().my_peer_id, me, "same player");
    expect_event(&mut h, "ConnectionRestored", |e| {
        matches!(e, SessionEvent::ConnectionRestored).then_some(())
    })
    .await;
    peers.push(Peer { rt, h });
    let want = u64::from(n) + missed;
    for p in &mut peers {
        wait_until(&mut p.h, "caught up and meshed", |s| {
            counter(s) == want && mesh_complete(s, n)
        })
        .await;
    }
    relayed_between(&peers, last, 0).await;
    take_turns_from(&mut peers, want, u64::from(n)).await;
    for p in &peers {
        assert_eq!(p.h.info().unwrap().active_players, n, "nobody added");
    }
    shutdown(peers).await;
    relay.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn member_restore_over_the_relay_2() {
    member_restore_over_the_relay(2).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn member_restore_over_the_relay_4() {
    member_restore_over_the_relay(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn member_restore_over_the_relay_8() {
    member_restore_over_the_relay(8).await;
}

/// The relay goes away for `outage` while some links depend on it, then
/// comes back on the same address. The Internet profile's default timers
/// (NET-013), as in a real game. The
/// host moves while the relay is down; the move must reach every member
/// once it is back, with no host change and nobody fenced. Returns how long
/// after the relay came back the last member saw that move.
async fn relay_outage(n: u32, outage: Duration) -> Duration {
    let relay = relay_server(0).await;
    let url = url_of(&relay);
    let port = relay.http_addr().unwrap().port();
    let mut peers = mixed_session(&url, n, |u, b| {
        inet_cfg(u, b, SessionConfig::for_profile(PlayProfile::Internet))
    })
    .await;
    relayed_between(&peers, 0, 1).await;
    take_turns_from(&mut peers, 0, u64::from(n)).await;
    let host = host_of(&peers[0].h).unwrap();
    assert_eq!(host, id_of(&peers[0]));
    relay.shutdown().await.unwrap();
    // The host's turn (counter n): its move reaches the IPv6 members only
    // through the relay, which is down.
    let from = u64::from(n);
    peers[0]
        .h
        .command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
    tokio::time::sleep(outage).await;
    let relay = relay_server(port).await;
    let back = Instant::now();
    for p in &mut peers {
        wait_until(&mut p.h, "the move made during the outage", |s| {
            counter(s) == from + 1
        })
        .await;
    }
    let seen = back.elapsed();
    for p in &mut peers {
        wait_until(&mut p.h, "full mesh, same host", |s| {
            mesh_complete(s, n) && s.host == Some(host)
        })
        .await;
    }
    take_turns_from(&mut peers, from + 1, 2 * u64::from(n)).await;
    for p in &peers {
        assert_eq!(host_of(&p.h), Some(host), "no host change");
        assert_ne!(p.h.state(), SessionState::AuthorityConflict);
    }
    shutdown(peers).await;
    relay.shutdown().await.unwrap();
    seen
}

async fn outage_case(n: u32) {
    let t = relay_outage(n, Duration::from_secs(2)).await;
    eprintln!(
        "relay down 2 s, {n} players: the move reached everyone {} ms after it was back",
        t.as_millis()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_relay_outage_is_survived_2() {
    outage_case(2).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_short_relay_outage_is_survived_4() {
    outage_case(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_short_relay_outage_is_survived_8() {
    outage_case(8).await;
}
