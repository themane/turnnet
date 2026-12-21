//! M16: the `INTERNET` profile in one process (Phase 4 plan, P-1, P-2, P-6;
//! Decisions NET-009, NET-010, IROH-011).
//!
//! Relays are in-process `iroh-relay` servers over plain HTTP on 127.0.0.1.
//! A device bound to IPv4 loopback and one bound to IPv6 loopback have no
//! direct path to each other, only the relay: that is how these tests force
//! relayed links without any test switch in the runtime. NATs, real networks
//! and the public relays are tested in Docker and opt-in (M17-M19).

mod common;

use std::net::Ipv4Addr;
use std::time::Duration;

use common::*;
use iroh_relay::server::{RelayConfig as RelayServerConfig, Server, ServerConfig};
use turnnet_core::config::{ClientOptions, CreateSessionOptions, PlayProfile};
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::membership::MemberStatus;
use turnnet_core::session::{Command, SessionEvent, SessionState};
use turnnet_iroh::{
    InternetConfig, IrohRoute, PathKind, Profile, RelayConfig, RuntimeConfig, RuntimeDiagnostic,
    SessionError, SessionHandle, Snapshot, StartError, TurnNetRuntime,
};

const V4: &str = "127.0.0.1:0";
const V6: &str = "[::1]:0";

/// A relay server; it stops when dropped.
struct Relay {
    _server: Server,
    url: String,
}

async fn relay_on(port: u16) -> Relay {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayServerConfig::new((Ipv4Addr::LOCALHOST, port)));
    let server = Server::spawn(config).await.expect("relay starts");
    let url = format!("http://{}/", server.http_addr().expect("http relay"));
    Relay {
        _server: server,
        url,
    }
}

async fn relay() -> Relay {
    relay_on(0).await
}

/// A loopback port nothing listens on (for a relay that is not there yet).
fn free_port() -> u16 {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn inet_with(urls: Vec<String>, bind: &str, timeout_ms: u64) -> RuntimeConfig {
    RuntimeConfig {
        profile: Profile::Internet(InternetConfig {
            invite_ready_timeout_ms: timeout_ms,
            ..InternetConfig::new(RelayConfig::Custom(urls))
        }),
        bind: Some(bind.parse().unwrap()),
        ..Default::default()
    }
}

fn inet(r: &Relay, bind: &str) -> RuntimeConfig {
    inet_with(vec![r.url.clone()], bind, 10_000)
}

fn inet_create(max: u32) -> CreateSessionOptions {
    CreateSessionOptions {
        play_profile: PlayProfile::Internet,
        ..create_opts(max)
    }
}

fn inet_client() -> ClientOptions {
    ClientOptions {
        play_profile: PlayProfile::Internet,
        ..client_opts()
    }
}

async fn invite_of(h: &mut SessionHandle) -> TurnNetInvite {
    h.command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    expect_event(h, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i.clone()),
        _ => None,
    })
    .await
}

async fn inet_host(cfg: RuntimeConfig, max: u32) -> (Peer, TurnNetInvite) {
    let rt = runtime(cfg).await;
    let mut h = rt
        .create_session(inet_create(max), game(), policy())
        .await
        .expect("session created");
    let invite = invite_of(&mut h).await;
    (Peer { rt, h }, invite)
}

async fn inet_join(cfg: RuntimeConfig, invite: &TurnNetInvite) -> Peer {
    let rt = runtime(cfg).await;
    let mut h = rt
        .join_invite(inet_client(), invite.clone(), game(), policy())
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

/// A host bound to `host_bind` and `n - 1` members bound to `member_bind`,
/// full mesh up.
async fn inet_session(r: &Relay, n: u32, host_bind: &str, member_bind: &str) -> Vec<Peer> {
    let (host, invite) = inet_host(inet(r, host_bind), n).await;
    let route = IrohRoute::from_descriptor(&invite.host_route).unwrap();
    assert_eq!(
        route.relay_url.as_deref(),
        Some(r.url.as_str()),
        "the invite names the relay"
    );
    assert_eq!(invite.play_profile, PlayProfile::Internet);
    let mut peers = vec![host];
    for _ in 1..n {
        peers.push(inet_join(inet(r, member_bind), &invite).await);
    }
    for p in &mut peers {
        wait_until(&mut p.h, "full mesh", |s| mesh_complete(s, n)).await;
    }
    peers
}

/// Every player moves once, in turn; each sees every move.
async fn take_turns(peers: &mut [Peer]) {
    let n = peers.len();
    for (k, p) in peers.iter_mut().enumerate() {
        wait_until(&mut p.h, "previous moves", |s| counter(s) == k as u64).await;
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
        wait_until(&mut p.h, "every move", |s| counter(s) == n as u64).await;
    }
}

/// The path from this device to `other`, when linked.
fn path_to(s: &Snapshot, other: &Peer) -> Option<PathKind> {
    let id = other.h.snapshot().my_peer_id?;
    s.paths.iter().find(|p| p.peer_id == id).map(|p| p.path)
}

async fn play_through_a_relay(n: u32) {
    let r = relay().await;
    let mut peers = inet_session(&r, n, V4, V4).await;
    take_turns(&mut peers).await;
    // Same host: Iroh moves every link to the direct loopback path.
    for i in 0..peers.len() {
        let others: Vec<_> = (0..peers.len()).filter(|j| *j != i).collect();
        let (me, rest) = (&peers[i], &peers);
        let mut h = me.h.snapshot();
        let ok = tokio::time::timeout(WAIT, async {
            loop {
                if others
                    .iter()
                    .all(|j| path_to(&h, &rest[*j]) == Some(PathKind::Direct))
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                h = me.h.snapshot();
            }
        })
        .await;
        assert!(ok.is_ok(), "peer {i}: paths {:?}", h.paths);
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn internet_2() {
    play_through_a_relay(2).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn internet_3() {
    play_through_a_relay(3).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn internet_4() {
    play_through_a_relay(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn internet_5() {
    play_through_a_relay(5).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn internet_6() {
    play_through_a_relay(6).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn internet_7() {
    play_through_a_relay(7).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn internet_8() {
    play_through_a_relay(8).await;
}

/// The host is on IPv4 loopback, the members on IPv6 loopback: every
/// host-member link can only go through the relay, member-member links are
/// direct. Play works over both, at once.
async fn relayed_and_direct(n: u32) {
    let r = relay().await;
    let mut peers = inet_session(&r, n, V4, V6).await;
    take_turns(&mut peers).await;
    let host_view = peers[0].h.snapshot();
    for m in &peers[1..] {
        assert_eq!(
            path_to(&host_view, m),
            Some(PathKind::Relayed),
            "host to member"
        );
        let view = m.h.snapshot();
        assert_eq!(
            path_to(&view, &peers[0]),
            Some(PathKind::Relayed),
            "member to host"
        );
    }
    // Member-member: direct on IPv6 loopback, once Iroh has found it.
    for i in 1..peers.len() {
        for j in 1..peers.len() {
            if i == j {
                continue;
            }
            let ok = tokio::time::timeout(WAIT, async {
                while path_to(&peers[i].h.snapshot(), &peers[j]) != Some(PathKind::Direct) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await;
            assert!(ok.is_ok(), "member {i} to member {j} never went direct");
        }
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn relayed_and_direct_2() {
    relayed_and_direct(2).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn relayed_and_direct_4() {
    relayed_and_direct(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn relayed_and_direct_8() {
    relayed_and_direct(8).await;
}

/// No relay yet: the invite waits (P-2). Once the relay is up and the device
/// has reached it, the invite is made and names it. Iroh retries an
/// unreachable relay with a backoff: in these tests it reached a relay that
/// came up late about 28 s later, so this test allows a minute.
#[tokio::test(flavor = "multi_thread")]
async fn an_invite_waits_for_the_relay() {
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}/");
    let rt = runtime(inet_with(vec![url.clone()], V4, 60_000)).await;
    let mut h = rt
        .create_session(inet_create(4), game(), policy())
        .await
        .unwrap();
    h.command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    while let Some(e) = h.try_next_event() {
        assert!(
            !matches!(e, SessionEvent::InviteCreated(_)),
            "made before the relay was up"
        );
    }
    let _relay = relay_on(port).await;
    let invite = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match h.next_event().await {
                Some(SessionEvent::InviteCreated(i)) => return i,
                Some(_) => {}
                None => panic!("session stopped"),
            }
        }
    })
    .await
    .expect("the invite is made once the relay is reached");
    let route = IrohRoute::from_descriptor(&invite.host_route).unwrap();
    assert_eq!(route.relay_url.as_deref(), Some(url.as_str()));
    // A later invite is made at once.
    let t = std::time::Instant::now();
    invite_of(&mut h).await;
    assert!(t.elapsed() < Duration::from_secs(2));
    shutdown(vec![Peer { rt, h }]).await;
}

/// The relay never comes: each waiting invite ends with `InviteNotReady`
/// after the timeout, no invite is made, and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn an_invite_without_a_relay_is_refused_after_the_timeout() {
    let url = format!("http://127.0.0.1:{}/", free_port());
    let rt = runtime(inet_with(vec![url], V4, 1_500)).await;
    let mut h = rt
        .create_session(inet_create(4), game(), policy())
        .await
        .unwrap();
    let t = std::time::Instant::now();
    for _ in 0..2 {
        h.command(Command::CreateInvite(InviteOptions::default()))
            .unwrap();
    }
    let mut refused = 0;
    while refused < 2 {
        match tokio::time::timeout(WAIT, h.next_diagnostic()).await {
            Ok(Some(RuntimeDiagnostic::InviteNotReady { has_direct_addrs })) => {
                assert!(has_direct_addrs, "the device has a loopback address");
                refused += 1;
            }
            Ok(Some(_)) => {}
            other => panic!("no InviteNotReady: {other:?}"),
        }
    }
    let waited = t.elapsed();
    assert!(waited >= Duration::from_millis(1_400), "{waited:?}");
    assert!(waited < Duration::from_secs(6), "{waited:?}");
    while let Some(e) = h.try_next_event() {
        assert!(!matches!(e, SessionEvent::InviteCreated(_)));
    }
    assert_eq!(h.state(), SessionState::Hosting);
    shutdown(vec![Peer { rt, h }]).await;
}

/// P-6: an invite, options or blob for the other profile is refused before
/// anything is dialed, and the runtime stays free.
#[tokio::test(flavor = "multi_thread")]
async fn the_other_profile_is_refused_before_dialing() {
    let r = relay().await;
    let (mut inet_peer, inet_invite) = inet_host(inet(&r, V4), 4).await;
    let (lan_peer, lan_invite) = host(config(), 4).await;

    let lan = runtime(config()).await;
    assert!(matches!(
        lan.join_invite(client_opts(), inet_invite.clone(), game(), policy())
            .await,
        Err(SessionError::ProfileMismatch)
    ));
    assert!(matches!(
        lan.create_session(inet_create(4), game(), policy()).await,
        Err(SessionError::ProfileMismatch)
    ));
    assert!(matches!(
        lan.idle_session(inet_client(), game(), policy()).await,
        Err(SessionError::ProfileMismatch)
    ));
    assert!(!lan.has_session());

    let net = runtime(inet(&r, V4)).await;
    assert!(matches!(
        net.join_invite(inet_client(), lan_invite.clone(), game(), policy())
            .await,
        Err(SessionError::ProfileMismatch)
    ));
    assert!(matches!(
        net.create_session(create_opts(4), game(), policy()).await,
        Err(SessionError::ProfileMismatch)
    ));
    assert!(matches!(
        net.idle_session(client_opts(), game(), policy()).await,
        Err(SessionError::ProfileMismatch)
    ));
    assert!(!net.has_session());

    // Recovery blobs carry their profile.
    let lan_blob = lan_peer.h.export_recovery_blob().await.unwrap().unwrap();
    let inet_blob = inet_peer.h.export_recovery_blob().await.unwrap().unwrap();
    assert!(matches!(
        net.restore(&lan_blob, game(), policy()).await,
        Err(SessionError::ProfileMismatch)
    ));
    assert!(matches!(
        lan.restore(&inet_blob, game(), policy()).await,
        Err(SessionError::ProfileMismatch)
    ));
    assert!(!net.has_session() && !lan.has_session());

    // Each runtime still works for its own profile.
    let joined = net
        .join_invite(inet_client(), inet_invite, game(), policy())
        .await
        .unwrap();
    let mut joined = Peer { rt: net, h: joined };
    expect_event(&mut joined.h, "SessionJoined", |e| {
        matches!(e, SessionEvent::SessionJoined { .. }).then_some(())
    })
    .await;
    wait_until(&mut inet_peer.h, "member", |s| mesh_complete(s, 2)).await;
    shutdown(vec![joined, inet_peer, lan_peer]).await;
    lan.shutdown().await;
}

/// NET-009: bad relay lists are refused when the runtime starts.
#[tokio::test(flavor = "multi_thread")]
async fn bad_relay_configs_are_refused() {
    let bad = |urls: Vec<&str>| inet_with(urls.into_iter().map(String::from).collect(), V4, 10_000);
    let cases = [
        bad(vec![]),
        bad(vec!["not a url"]),
        bad(vec!["ftp://relay.example/"]),
        bad(vec!["http://r.example/"; 9]),
    ];
    for cfg in cases {
        assert!(
            matches!(
                TurnNetRuntime::start(cfg.clone()).await,
                Err(StartError::BadRelayConfig(_))
            ),
            "{cfg:?}"
        );
    }
    let long = format!("https://{}.example/", "a".repeat(1100));
    assert!(matches!(
        TurnNetRuntime::start(inet_with(vec![long], V4, 10_000)).await,
        Err(StartError::BadRelayConfig(_))
    ));
    // Duplicates are allowed and kept once.
    let r = relay().await;
    let rt = runtime(inet_with(vec![r.url.clone(), r.url.clone()], V4, 10_000)).await;
    assert_eq!(rt.relays().len(), 1);
    rt.shutdown().await;
}

/// No LAN discovery in the Internet profile: a discovery request is answered
/// with `MdnsUnavailable` and finds nothing.
#[tokio::test(flavor = "multi_thread")]
async fn no_lan_discovery_on_the_internet() {
    let r = relay().await;
    let rt = runtime(inet(&r, V4)).await;
    let mut h = rt
        .idle_session(inet_client(), game(), policy())
        .await
        .unwrap();
    h.command(Command::StartDiscovery(Default::default()))
        .unwrap();
    let got = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(RuntimeDiagnostic::MdnsUnavailable { advertising: false }) =
                h.next_diagnostic().await
            {
                return;
            }
        }
    })
    .await;
    assert!(got.is_ok());
    assert!(h.peers().iter().all(|p| p.status != MemberStatus::Active) || h.peers().is_empty());
    shutdown(vec![Peer { rt, h }]).await;
}
