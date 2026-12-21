//! M14 discovery tests.
//!
//! Unit tests of [`LanDiscovery`] (no network), then in-process sessions:
//! real runtimes and real QUIC on 127.0.0.1, with the local network's mDNS
//! replaced by [`FakeLan`] (mDNS on loopback is not reliable, plan §9; real
//! mDNS is tested in Docker, `docker/discover.sh`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey, TransportAddr};
use turnnet_core::config::{ClientOptions, CreateSessionOptions, SessionConfig};
use turnnet_core::membership::MemberStatus;
use turnnet_core::session::{
    Command, ConnectPurpose, DiscoveredSession, DiscoveryEvent, DiscoveryFilter, Input,
    PeerConnectivity, SessionAdvertisement, SessionEvent, SessionState,
};
use turnnet_core::visibility::TrustedFullReplication;
use turnnet_sim::{Counter, RecordingGame, Rules};

use super::fake::FakeLan;
use super::*;
use crate::handle::{RuntimeDiagnostic, SessionHandle, Snapshot};
use crate::runtime::{RuntimeConfig, TurnNetRuntime};

const APP: &[u8] = b"turnnet.discovery.test";
const WAIT: Duration = Duration::from_secs(30);

fn key(n: u8) -> EndpointId {
    SecretKey::from_bytes(&[n; 32]).public()
}

fn addr_of(id: EndpointId, addrs: &[&str]) -> EndpointAddr {
    EndpointAddr::from_parts(
        id,
        addrs
            .iter()
            .map(|a| TransportAddr::Ip(a.parse::<SocketAddr>().unwrap())),
    )
}

fn route_of(id: EndpointId, addrs: &[&str]) -> RouteDescriptor {
    IrohRoute::from_endpoint_addr(&addr_of(id, addrs)).to_descriptor()
}

fn found(inputs: &[Input]) -> Vec<RouteDescriptor> {
    inputs
        .iter()
        .filter_map(|i| match i {
            Input::Discovery(DiscoveryEvent::EndpointFound(r)) => Some(r.clone()),
            _ => None,
        })
        .collect()
}

fn lost(inputs: &[Input]) -> Vec<RouteDescriptor> {
    inputs
        .iter()
        .filter_map(|i| match i {
            Input::Discovery(DiscoveryEvent::EndpointLost(r)) => Some(r.clone()),
            _ => None,
        })
        .collect()
}

fn scanning(lan: &Arc<FakeLan>, me: EndpointId) -> LanDiscovery {
    let mut d = LanDiscovery::new(Lan::Fake(lan.clone()), me);
    let mut diags = Vec::new();
    d.discover(true, &mut diags);
    assert!(diags.is_empty());
    d
}

fn ad(route: RouteDescriptor) -> SessionAdvertisement {
    SessionAdvertisement {
        session_id: turnnet_core::ids::SessionId::from_bytes([7; 16]),
        app_id: APP.to_vec(),
        player_count: 1,
        max_players: 4,
        joinable: true,
        requires_capability: false,
        host_display_metadata: Vec::new(),
        route,
    }
}

// ---- unit tests: LanDiscovery, no network ----

#[tokio::test]
async fn found_endpoints_become_canonical_routes_and_expire_as_lost() {
    let lan = FakeLan::new();
    let me = key(1);
    let mut d = scanning(&lan, me);
    let now = Instant::now();
    let a = key(2);

    // Mapped IPv4, unsorted, with an address nobody else can dial.
    let raw = addr_of(
        a,
        &["192.168.1.9:4000", "[::ffff:10.0.0.5]:4000", "0.0.0.0:1"],
    );
    let inputs = d.on_event(LanEvent::Found { id: a, addr: raw }, now);
    let want = route_of(a, &["10.0.0.5:4000", "192.168.1.9:4000"]);
    assert_eq!(found(&inputs), vec![want.clone()]);

    // The same report again: nothing (the refresh re-probes).
    let again = addr_of(a, &["192.168.1.9:4000", "10.0.0.5:4000"]);
    assert!(
        d.on_event(LanEvent::Found { id: a, addr: again }, now)
            .is_empty()
    );

    // New addresses: reported with the new route.
    let moved = addr_of(a, &["192.168.1.20:4000"]);
    let inputs = d.on_event(LanEvent::Found { id: a, addr: moved }, now);
    let moved_route = route_of(a, &["192.168.1.20:4000"]);
    assert_eq!(found(&inputs), vec![moved_route.clone()]);

    // Expiry reports the last route; a second expiry nothing.
    let inputs = d.on_event(LanEvent::Expired { id: a }, now);
    assert_eq!(lost(&inputs), vec![moved_route]);
    assert!(d.on_event(LanEvent::Expired { id: a }, now).is_empty());
}

#[tokio::test]
async fn self_mismatched_and_undialable_reports_are_ignored() {
    let lan = FakeLan::new();
    let me = key(1);
    let mut d = scanning(&lan, me);
    let now = Instant::now();
    // Our own endpoint.
    let own = addr_of(me, &["192.168.1.2:4000"]);
    assert!(
        d.on_event(LanEvent::Found { id: me, addr: own }, now)
            .is_empty()
    );
    // A record whose address belongs to another id.
    let other = addr_of(key(3), &["192.168.1.3:4000"]);
    assert!(
        d.on_event(
            LanEvent::Found {
                id: key(2),
                addr: other
            },
            now
        )
        .is_empty()
    );
    // Only addresses nobody else can dial: unspecified, port 0, multicast,
    // IPv6 link-local.
    let bad = addr_of(
        key(4),
        &[
            "0.0.0.0:4000",
            "192.168.1.4:0",
            "224.0.0.251:5353",
            "[fe80::1]:4000",
        ],
    );
    assert!(
        d.on_event(
            LanEvent::Found {
                id: key(4),
                addr: bad
            },
            now
        )
        .is_empty()
    );
    // Not scanning: everything is ignored.
    let mut diags = Vec::new();
    d.discover(false, &mut diags);
    let ok = addr_of(key(5), &["192.168.1.5:4000"]);
    assert!(
        d.on_event(
            LanEvent::Found {
                id: key(5),
                addr: ok
            },
            now
        )
        .is_empty()
    );
    assert!(d.next_refresh().is_none());
    assert!(d.on_refresh(now, &mut diags).is_empty());
}

#[tokio::test]
async fn at_most_max_tracked_endpoints_are_followed() {
    let lan = FakeLan::new();
    let mut d = scanning(&lan, key(0));
    let now = Instant::now();
    let total = MAX_TRACKED_ENDPOINTS + 8;
    let mut reported = 0;
    for i in 0..total {
        let id = key(10 + i as u8);
        let addr = addr_of(id, &[&format!("10.1.0.{}:4000", i + 1)]);
        reported += found(&d.on_event(LanEvent::Found { id, addr }, now)).len();
    }
    assert_eq!(reported, MAX_TRACKED_ENDPOINTS);
    let mut diags = Vec::new();
    assert_eq!(d.on_refresh(now, &mut diags).len(), MAX_TRACKED_ENDPOINTS);
    // One expires: a new endpoint fits again.
    d.on_event(LanEvent::Expired { id: key(10) }, now);
    let id = key(10 + total as u8);
    let addr = addr_of(id, &["10.2.0.1:4000"]);
    assert_eq!(
        found(&d.on_event(LanEvent::Found { id, addr }, now)).len(),
        1
    );
}

#[tokio::test]
async fn the_refresh_reports_every_known_endpoint_again() {
    let lan = FakeLan::new();
    let mut d = scanning(&lan, key(1));
    let now = Instant::now();
    assert!(d.next_refresh().unwrap() > now);
    for n in [2u8, 3, 4] {
        let addr = addr_of(key(n), &[&format!("10.0.0.{n}:4000")]);
        d.on_event(LanEvent::Found { id: key(n), addr }, now);
    }
    let mut diags = Vec::new();
    let later = now + REFRESH;
    let inputs = d.on_refresh(later, &mut diags);
    assert_eq!(found(&inputs).len(), 3);
    assert_eq!(d.next_refresh(), Some(later + REFRESH));
    assert!(diags.is_empty());
}

#[tokio::test]
async fn isolation_is_suspected_only_when_every_probe_times_out() {
    let lan = FakeLan::new();
    let now = Instant::now();
    let report = |d: &mut LanDiscovery| {
        let addr = addr_of(key(2), &["10.0.0.2:4000"]);
        d.on_event(LanEvent::Found { id: key(2), addr }, now);
    };

    // Every probe timed out, past the window: reported once.
    let mut d = scanning(&lan, key(1));
    report(&mut d);
    d.probe_result(Some(DialError::TimedOut));
    d.probe_result(Some(DialError::TimedOut));
    let mut diags = Vec::new();
    d.on_refresh(
        now + ISOLATION_WINDOW - Duration::from_millis(1),
        &mut diags,
    );
    assert!(diags.is_empty(), "too early");
    d.on_refresh(now + ISOLATION_WINDOW, &mut diags);
    assert_eq!(
        diags,
        vec![RuntimeDiagnostic::LanIsolationSuspected {
            endpoints_seen: 1,
            probes_timed_out: 2
        }]
    );
    d.on_refresh(now + ISOLATION_WINDOW * 2, &mut diags);
    assert_eq!(diags.len(), 1, "only once");

    // A refusal means the packets got through: not isolation.
    for reached in [
        None,
        Some(DialError::Refused { code: 1 }),
        Some(DialError::Handshake),
    ] {
        let mut d = scanning(&lan, key(1));
        report(&mut d);
        d.probe_result(Some(DialError::TimedOut));
        d.probe_result(reached);
        let mut diags = Vec::new();
        d.on_refresh(now + ISOLATION_WINDOW * 2, &mut diags);
        assert!(diags.is_empty(), "{reached:?}");
    }

    // Nothing seen at all (an empty LAN): not isolation either.
    let mut d = scanning(&lan, key(1));
    let mut diags = Vec::new();
    d.on_refresh(now + ISOLATION_WINDOW * 2, &mut diags);
    assert!(diags.is_empty());
}

#[tokio::test]
async fn hosts_publish_while_advertising_and_stop_after() {
    let lan = FakeLan::new();
    let me = key(1);
    let mut d = LanDiscovery::new(Lan::Fake(lan.clone()), me);
    let mut diags = Vec::new();
    // A route with no dialable address is not published.
    d.advertise(Some(&ad(route_of(me, &[]))), &mut diags);
    assert!(!lan.is_published(me));
    // A route change while not advertising publishes nothing.
    d.local_route_changed(&route_of(me, &["10.0.0.1:4000"]), &mut diags);
    assert!(!lan.is_published(me));

    let mut watcher = scanning(&lan, key(2));
    d.advertise(Some(&ad(route_of(me, &["10.0.0.1:4000"]))), &mut diags);
    assert!(lan.is_published(me));
    let ev = watcher.next_event().await;
    let inputs = watcher.on_event(ev, Instant::now());
    assert_eq!(found(&inputs), vec![route_of(me, &["10.0.0.1:4000"])]);

    // The same advertisement again (a player-count change): no new record.
    d.advertise(Some(&ad(route_of(me, &["10.0.0.1:4000"]))), &mut diags);
    // The host's address changes: the record follows.
    d.local_route_changed(&route_of(me, &["10.0.0.9:4000"]), &mut diags);
    let ev = watcher.next_event().await;
    let inputs = watcher.on_event(ev, Instant::now());
    assert_eq!(found(&inputs), vec![route_of(me, &["10.0.0.9:4000"])]);

    // Stop advertising: the record goes and the watcher loses it.
    d.advertise(None, &mut diags);
    assert!(!lan.is_published(me));
    let ev = watcher.next_event().await;
    let inputs = watcher.on_event(ev, Instant::now());
    assert_eq!(lost(&inputs), vec![route_of(me, &["10.0.0.9:4000"])]);
    // Dropping a publisher also unpublishes.
    d.advertise(Some(&ad(route_of(me, &["10.0.0.1:4000"]))), &mut diags);
    assert!(lan.is_published(me));
    drop(d);
    assert!(!lan.is_published(me));
    assert!(diags.is_empty());
}

// ---- in-process sessions over real QUIC, fake mDNS ----

fn config() -> RuntimeConfig {
    RuntimeConfig {
        bind: Some("127.0.0.1:0".parse().unwrap()),
        session: SessionConfig {
            heartbeat_interval_ms: 300,
            redial_interval_ms: 300,
            peer_suspect_after_ms: 1_000,
            host_election_after_ms: 1_500,
            election_round_timeout_ms: 1_000,
            probe_timeout_ms: 2_000,
            ..SessionConfig::default()
        },
        ..Default::default()
    }
}

async fn runtime(lan: &Arc<FakeLan>) -> TurnNetRuntime {
    TurnNetRuntime::start_with_lan(config(), Lan::Fake(lan.clone()))
        .await
        .expect("runtime starts")
}

fn game() -> Box<RecordingGame> {
    Box::new(RecordingGame::with_rules(Rules::Counter))
}

fn policy() -> Box<TrustedFullReplication> {
    Box::new(TrustedFullReplication)
}

fn create_opts(app: &[u8], max_players: u32, name: &[u8]) -> CreateSessionOptions {
    CreateSessionOptions {
        max_players,
        initial_game_state: b"init".to_vec(),
        app_id: app.to_vec(),
        display_metadata: name.to_vec(),
        ..CreateSessionOptions::default()
    }
}

fn client_opts() -> ClientOptions {
    ClientOptions {
        app_id: APP.to_vec(),
        ..ClientOptions::default()
    }
}

struct Peer {
    rt: TurnNetRuntime,
    h: SessionHandle,
}

async fn expect_event<T>(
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

async fn wait_until(h: &mut SessionHandle, what: &str, f: impl FnMut(&Snapshot) -> bool) {
    let ok = tokio::time::timeout(WAIT, h.wait_for(f))
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    assert!(ok, "session stopped while waiting for {what}");
}

fn mesh_complete(s: &Snapshot, n: u32) -> bool {
    s.info.as_ref().is_some_and(|i| i.active_players == n)
        && s.peers
            .iter()
            .filter(|p| p.status == MemberStatus::Active)
            .filter(|p| Some(p.peer_id) != s.my_peer_id)
            .all(|p| p.connectivity == Some(PeerConnectivity::Connected))
}

fn counter(s: &Snapshot) -> u64 {
    s.head_state
        .as_ref()
        .map_or(0, |r| Counter::decode(&r.public_state).value)
}

async fn host(lan: &Arc<FakeLan>, app: &[u8], max: u32, name: &[u8]) -> Peer {
    let rt = runtime(lan).await;
    let h = rt
        .create_session(create_opts(app, max, name), game(), policy())
        .await
        .expect("session created");
    assert_eq!(h.state(), SessionState::Hosting);
    let id = rt.endpoint_id();
    // The host publishes as soon as it hosts.
    tokio::time::timeout(WAIT, async {
        while !lan.is_published(id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("host published");
    Peer { rt, h }
}

/// An idle session discovering with `filter`.
async fn discoverer(lan: &Arc<FakeLan>, filter: DiscoveryFilter) -> Peer {
    let rt = runtime(lan).await;
    let h = rt
        .idle_session(client_opts(), game(), policy())
        .await
        .expect("idle session");
    h.command(Command::StartDiscovery(filter)).unwrap();
    Peer { rt, h }
}

async fn next_discovered(h: &mut SessionHandle) -> DiscoveredSession {
    expect_event(h, "SessionDiscovered", |e| match e {
        SessionEvent::SessionDiscovered(d) => Some(d.clone()),
        _ => None,
    })
    .await
}

async fn join_discovered(p: &mut Peer, d: DiscoveredSession) {
    p.h.command(Command::JoinDiscovered(d)).unwrap();
    expect_event(&mut p.h, "SessionJoined", |e| match e {
        SessionEvent::SessionJoined { .. } => Some(()),
        SessionEvent::JoinRejected { reason } => panic!("join rejected: {reason:?}"),
        _ => None,
    })
    .await;
}

fn diagnostics(h: &mut SessionHandle) -> Vec<RuntimeDiagnostic> {
    std::iter::from_fn(|| h.try_next_diagnostic()).collect()
}

async fn shutdown(peers: Vec<Peer>) {
    for p in peers {
        drop(p.h);
        p.rt.shutdown().await;
    }
}

/// Every player finds the session without an invite, joins, and moves once.
async fn discover_join_and_play(n: u32) {
    let lan = FakeLan::new();
    let mut peers = vec![host(&lan, APP, n, b"host").await];
    let session = peers[0].h.info().unwrap().session_id;
    for _ in 1..n {
        let mut p = discoverer(&lan, DiscoveryFilter::default()).await;
        let d = next_discovered(&mut p.h).await;
        assert_eq!(d.session_id, session);
        assert_eq!(d.app_id, APP);
        assert_eq!(d.host_display_metadata, b"host");
        assert!(d.joinable && !d.requires_capability);
        join_discovered(&mut p, d).await;
        peers.push(p);
    }
    for p in &mut peers {
        wait_until(&mut p.h, "full mesh", |s| mesh_complete(s, n)).await;
    }
    for (k, p) in peers.iter_mut().enumerate() {
        wait_until(&mut p.h, "previous moves", |s| counter(s) == k as u64).await;
        p.h.command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
    }
    for p in &mut peers {
        wait_until(&mut p.h, "all moves", |s| counter(s) == u64::from(n)).await;
    }
    let head = peers[0].h.info().unwrap();
    for p in &peers {
        let i = p.h.info().unwrap();
        assert_eq!(
            (i.commit_index, i.commit_hash),
            (head.commit_index, head.commit_hash)
        );
    }
    // Only the host publishes; the joined members never did.
    for p in &peers[1..] {
        assert!(!lan.is_published(p.rt.endpoint_id()));
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discover_join_and_play_at_2() {
    discover_join_and_play(2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discover_join_and_play_at_4() {
    discover_join_and_play(4).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discover_join_and_play_at_8() {
    discover_join_and_play(8).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_hosts_on_one_lan_are_both_found_and_the_app_filter_holds() {
    let lan = FakeLan::new();
    let a = host(&lan, APP, 4, b"alice").await;
    let b = host(&lan, APP, 4, b"bob").await;
    let other = host(&lan, b"another.game", 4, b"carol").await;

    let mut all = discoverer(&lan, DiscoveryFilter::default()).await;
    let mut mine = discoverer(
        &lan,
        DiscoveryFilter {
            app_id: Some(APP.to_vec()),
        },
    )
    .await;
    let mut names = Vec::new();
    for _ in 0..3 {
        names.push(next_discovered(&mut all.h).await.host_display_metadata);
    }
    names.sort();
    assert_eq!(
        names,
        vec![b"alice".to_vec(), b"bob".to_vec(), b"carol".to_vec()]
    );
    let mut mine_found = Vec::new();
    for _ in 0..2 {
        mine_found.push(next_discovered(&mut mine.h).await);
    }
    assert!(mine_found.iter().all(|d| d.app_id == APP));
    // No third one for the filtered client, even after refreshes.
    tokio::time::sleep(REFRESH * 2).await;
    while let Some(e) = mine.h.try_next_event() {
        if let SessionEvent::SessionDiscovered(d) = e {
            assert_eq!(d.app_id, APP, "filtered client saw another app");
        }
    }
    // It joins Bob's session, not Alice's.
    let bob = mine_found
        .into_iter()
        .find(|d| d.host_display_metadata == b"bob")
        .unwrap();
    join_discovered(&mut mine, bob).await;
    assert_eq!(
        mine.h.info().unwrap().session_id,
        b.h.info().unwrap().session_id
    );
    shutdown(vec![a, b, other, all, mine]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn endpoints_that_are_not_turnnet_hosts_are_ignored() {
    let lan = FakeLan::new();
    // A plain Iroh endpoint that speaks another protocol.
    let foreign = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .alpns(vec![b"other/1".to_vec()])
        .bind()
        .await
        .unwrap();
    lan.publish(foreign.id(), foreign.addr());
    // A TurnNet runtime with no session (refuses with code 1).
    let idle = runtime(&lan).await;
    lan.publish(idle.endpoint_id(), idle.endpoint().addr());
    // A TurnNet client that is not hosting (it answers no probe).
    let other_client = discoverer(&lan, DiscoveryFilter::default()).await;
    lan.publish(
        other_client.rt.endpoint_id(),
        other_client.rt.endpoint().addr(),
    );
    // A record whose id is not the endpoint at that address.
    let liar = key(99);
    let real_host = host(&lan, APP, 4, b"host").await;
    let mut real_addr = real_host.rt.endpoint().addr();
    real_addr.id = liar;
    lan.publish(liar, real_addr);

    let mut c = discoverer(&lan, DiscoveryFilter::default()).await;
    let d = next_discovered(&mut c.h).await;
    assert_eq!(d.host_display_metadata, b"host");
    // Several refreshes later, still exactly one session.
    tokio::time::sleep(REFRESH * 2 + Duration::from_secs(1)).await;
    while let Some(e) = c.h.try_next_event() {
        assert!(
            !matches!(e, SessionEvent::SessionDiscovered(ref x) if x.session_id != d.session_id),
            "a non-host was reported: {e:?}"
        );
    }
    let diags = diagnostics(&mut c.h);
    let probe_failures: Vec<_> = diags
        .iter()
        .filter_map(|x| match x {
            RuntimeDiagnostic::DialFailed {
                purpose: ConnectPurpose::Probe,
                error,
            } => Some(*error),
            _ => None,
        })
        .collect();
    assert!(
        probe_failures.contains(&DialError::Handshake),
        "foreign ALPN and the lying record fail the handshake: {probe_failures:?}"
    );
    // The idle runtime lets the dial finish, then closes it with code 1
    // (protocol.md §5.3): a lost link, not a failed dial.
    assert!(
        diags.iter().any(|x| matches!(
            x,
            RuntimeDiagnostic::LinkLost {
                cause: crate::handle::LinkLoss::ClosedByPeer { code: 1 },
                ..
            }
        )),
        "the idle runtime refuses: {diags:?}"
    );
    assert!(
        !diags
            .iter()
            .any(|x| matches!(x, RuntimeDiagnostic::LanIsolationSuspected { .. })),
        "reachable devices are not isolation"
    );
    // The client still joins the real one.
    join_discovered(&mut c, d).await;
    foreign.close().await;
    idle.shutdown().await;
    shutdown(vec![real_host, other_client, c]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn probes_that_never_get_an_answer_are_reported_as_lan_isolation() {
    let lan = FakeLan::new();
    // Published, but nothing answers there (a Wi-Fi that drops traffic
    // between clients looks like this from the client).
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = silent.local_addr().unwrap().to_string();
    lan.publish(key(42), addr_of(key(42), &[&addr]));
    let mut c = discoverer(&lan, DiscoveryFilter::default()).await;
    let isolated = tokio::time::timeout(WAIT, async {
        loop {
            match c.h.next_diagnostic().await {
                Some(RuntimeDiagnostic::LanIsolationSuspected {
                    endpoints_seen,
                    probes_timed_out,
                }) => return (endpoints_seen, probes_timed_out),
                Some(RuntimeDiagnostic::DialFailed { purpose, error }) => {
                    assert_eq!(purpose, ConnectPurpose::Probe);
                    assert_eq!(error, DialError::TimedOut);
                }
                Some(_) => {}
                None => panic!("session stopped"),
            }
        }
    })
    .await
    .expect("isolation reported");
    assert_eq!(isolated.0, 1);
    assert!(isolated.1 >= 1);
    // The session is unharmed: still discovering, and the report is not an event.
    assert_eq!(c.h.state(), SessionState::Discovering);
    drop(silent);
    shutdown(vec![c]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lan_that_blocks_mdns_finds_nothing_and_reports_no_isolation() {
    let lan = FakeLan::new();
    lan.set_blocked(true);
    let h = host(&lan, APP, 4, b"host").await;
    let mut c = discoverer(&lan, DiscoveryFilter::default()).await;
    tokio::time::sleep(REFRESH * 2).await;
    assert!(c.h.try_next_event().is_none(), "nothing gets through");
    assert!(
        diagnostics(&mut c.h)
            .iter()
            .all(|d| !matches!(d, RuntimeDiagnostic::LanIsolationSuspected { .. }))
    );
    shutdown(vec![h, c]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_record_follows_the_session_end_and_the_host_migration() {
    for n in [3u32, 4, 8] {
        let lan = FakeLan::new();
        let mut peers = vec![host(&lan, APP, 8, b"host").await];
        for _ in 1..n {
            let mut p = discoverer(&lan, DiscoveryFilter::default()).await;
            let d = next_discovered(&mut p.h).await;
            join_discovered(&mut p, d).await;
            peers.push(p);
        }
        for p in &mut peers {
            wait_until(&mut p.h, "full mesh", |s| mesh_complete(s, n)).await;
        }
        let mut watcher = discoverer(&lan, DiscoveryFilter::default()).await;
        let first = next_discovered(&mut watcher.h).await;

        // The host dies without a goodbye; its record goes with it.
        let old = peers.remove(0);
        let old_id = old.rt.endpoint_id();
        let old_peer = old.h.info().unwrap().my_peer_id;
        old.h.abort().await;
        old.rt.shutdown().await;
        assert!(!lan.is_published(old_id));
        expect_event(&mut watcher.h, "SessionLost", |e| match e {
            SessionEvent::SessionLost { session_id } if *session_id == first.session_id => Some(()),
            _ => None,
        })
        .await;

        // The members elect a new host, which publishes; the watcher finds it.
        let d = next_discovered(&mut watcher.h).await;
        assert_eq!(d.session_id, first.session_id, "n {n}: same session");
        let new_host = peers
            .iter()
            .find(|p| {
                let s = p.h.snapshot();
                s.host.is_some() && s.host == s.my_peer_id
            })
            .expect("a new host");
        assert!(lan.is_published(new_host.rt.endpoint_id()));
        assert_eq!(
            d.route.transport_identity.0,
            new_host.rt.endpoint_id().as_bytes().to_vec()
        );
        let published = peers
            .iter()
            .filter(|p| lan.is_published(p.rt.endpoint_id()))
            .count();
        assert_eq!(published, 1, "n {n}: only the new host publishes");
        // The app removes the dead host, freeing its seat (at 8 the
        // session was full), then the watcher joins the new host.
        new_host.h.command(Command::RemovePeer(old_peer)).unwrap();
        let mut w = watcher;
        let d = loop {
            // Re-read the advertisement until the seat shows as free.
            let d = next_discovered(&mut w.h).await;
            if d.joinable {
                break d;
            }
        };
        let mut watcher = w;
        join_discovered(&mut watcher, d).await;

        // The new host ends the session: its record goes too.
        let new_id = new_host.rt.endpoint_id();
        new_host.h.command(Command::End).unwrap();
        tokio::time::timeout(WAIT, async {
            while lan.is_published(new_id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("unpublished after the end");
        peers.push(watcher);
        shutdown(peers).await;
    }
}
