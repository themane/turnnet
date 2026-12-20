//! M9 endpoint tests. Real sockets on 127.0.0.1, relays disabled.

use std::time::{Duration, Instant};

use iroh::SecretKey;
use iroh::endpoint::{ConnectionError, presets};
use turnnet_core::routes::{TransportIdentity, TransportKind};

use super::*;

const LOOPBACK: &str = "127.0.0.1:0";

async fn start() -> TurnNetRuntime {
    TurnNetRuntime::start(RuntimeConfig {
        profile: Profile::LocalLan,
        bind: Some(LOOPBACK.parse().unwrap()),
        ..Default::default()
    })
    .await
    .expect("runtime starts")
}

/// A runtime whose accept loop queues connections (a session slot is held).
async fn start_holding() -> TurnNetRuntime {
    let rt = start().await;
    rt.hold_slot_for_test();
    rt
}

/// A plain Iroh endpoint (not TurnNet) with relays off, for hostile-client tests.
async fn foreign_endpoint() -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr(LOOPBACK)
        .unwrap()
        .bind()
        .await
        .unwrap()
}

async fn within<T>(secs: u64, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(secs), f)
        .await
        .expect("did not finish in time")
}

#[tokio::test(flavor = "multi_thread")]
async fn starts_fast_with_no_relay_and_a_dialable_route() {
    let t0 = Instant::now();
    let rt = start().await;
    // No Internet readiness wait in Local LAN (IROH-011).
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!(rt.profile(), Profile::LocalLan);

    let route = rt.local_route();
    assert_eq!(route.transport_kind, TransportKind::Iroh);
    assert_eq!(
        route.transport_identity.0,
        rt.endpoint_id().as_bytes().to_vec()
    );
    let r = IrohRoute::from_descriptor(&route).expect("own route decodes");
    assert_eq!(r.relay_url, None, "relays are disabled (LAN-002)");
    let bound = rt.bound_sockets();
    assert!(
        r.direct_addrs.iter().any(|a| bound.contains(a)),
        "route {:?} has the bound socket {:?}",
        r.direct_addrs,
        bound
    );
    assert!(rt.endpoint().addr().relay_urls().next().is_none());
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turnnet_peers_connect_and_are_authenticated() {
    let a = start().await;
    let b = start_holding().await;
    let b_route = b.local_route();
    let (out, inc) = within(10, async {
        tokio::join!(a.dial(&b_route), b.next_incoming())
    })
    .await;
    let out = out.expect("dial succeeds");
    let inc = inc.expect("b accepts");
    // Each side sees the other's Iroh identity: what the core binds HELLO to (D-6).
    assert_eq!(out.remote_id(), b.endpoint_id());
    assert_eq!(inc.remote_id(), a.endpoint_id());
    assert_eq!(out.alpn(), ALPN);
    assert_eq!(inc.alpn(), ALPN);

    // Bytes flow both ways on a bidirectional stream.
    let (mut s, mut r) = out.open_bi().await.unwrap();
    s.write_all(b"ping").await.unwrap();
    s.finish().unwrap();
    let (mut bs, mut br) = within(5, inc.accept_bi()).await.unwrap();
    assert_eq!(br.read_to_end(64).await.unwrap(), b"ping");
    bs.write_all(b"pong").await.unwrap();
    bs.finish().unwrap();
    assert_eq!(r.read_to_end(64).await.unwrap(), b"pong");

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn other_alpns_are_refused() {
    let b = start_holding().await;
    let addr = IrohRoute::from_descriptor(&b.local_route())
        .unwrap()
        .to_endpoint_addr();
    let foreign = foreign_endpoint().await;
    for alpn in [&b"turnnet/1"[..], b"turnnet/3", b"turnnet", b"h3", b""] {
        let res = within(10, foreign.connect(addr.clone(), alpn)).await;
        assert!(res.is_err(), "ALPN {alpn:?} must be refused");
    }
    // Nothing reached the session side.
    let got = tokio::time::timeout(Duration::from_millis(300), b.next_incoming()).await;
    assert!(got.is_err(), "no connection is handed to the driver");
    // The right ALPN from the same foreign endpoint still works.
    let ok = within(10, foreign.connect(addr, ALPN)).await;
    assert!(ok.is_ok());
    assert!(within(5, b.next_incoming()).await.is_some());
    foreign.close().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dial_checks_the_route_first() {
    let a = start().await;
    assert!(matches!(
        a.dial(&a.local_route()).await,
        Err(DialError::SelfDial)
    ));
    let mut not_iroh = a.local_route();
    not_iroh.transport_kind = TransportKind::Simulated;
    assert!(matches!(
        a.dial(&not_iroh).await,
        Err(DialError::Route(RouteError::NotIroh))
    ));
    let mut bad_id = a.local_route();
    bad_id.transport_identity = TransportIdentity(vec![0; 5]);
    assert!(matches!(
        a.dial(&bad_id).await,
        Err(DialError::Route(RouteError::BadEndpointId))
    ));
    let mut garbage = a.local_route();
    garbage.address_data = vec![0xff; 4];
    assert!(matches!(
        a.dial(&garbage).await,
        Err(DialError::Route(RouteError::Malformed))
    ));
    a.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_route_with_the_wrong_identity_does_not_connect() {
    // b's address, but someone else's endpoint id: Iroh's TLS must refuse it,
    // so a route can never silently reach a different device (Spec §50.1).
    let a = start().await;
    let b = start().await;
    let mut r = IrohRoute::from_descriptor(&b.local_route()).unwrap();
    r.endpoint_id = SecretKey::from_bytes(&[9; 32]).public();
    let res = within(30, a.dial(&r.to_descriptor())).await;
    assert!(
        matches!(res, Err(DialError::Connect(_) | DialError::TimedOut)),
        "{res:?}"
    );
    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dialing_a_stopped_runtime_fails() {
    let a = start().await;
    let b = start().await;
    let route = b.local_route();
    b.shutdown().await;
    let t0 = Instant::now();
    let res = within(30, a.dial(&route)).await;
    assert!(
        matches!(res, Err(DialError::TimedOut | DialError::Connect(_))),
        "{res:?}"
    );
    // Bounded by DIAL_TIMEOUT, not the 30 s QUIC idle timeout.
    let took = t0.elapsed();
    assert!(took < DIAL_TIMEOUT + Duration::from_secs(1), "{took:?}");
    a.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_accept_queue_refuses_with_a_close_code() {
    let b = start_holding().await;
    let addr = IrohRoute::from_descriptor(&b.local_route())
        .unwrap()
        .to_endpoint_addr();
    let foreign = foreign_endpoint().await;
    // Nobody drains b's queue: the first INCOMING_QUEUE connections wait, the
    // next one is closed with REFUSED instead of piling up.
    let mut conns = Vec::new();
    for _ in 0..INCOMING_QUEUE {
        conns.push(
            within(10, foreign.connect(addr.clone(), ALPN))
                .await
                .unwrap(),
        );
    }
    let extra = within(10, foreign.connect(addr.clone(), ALPN))
        .await
        .unwrap();
    match within(10, extra.closed()).await {
        ConnectionError::ApplicationClosed(c) => {
            assert_eq!(c.error_code, VarInt::from_u32(close_code::REFUSED));
        }
        other => panic!("expected REFUSED, got {other:?}"),
    }
    // The waiting ones are still handed over, in order of arrival.
    for _ in 0..INCOMING_QUEUE {
        let c = within(5, b.next_incoming()).await.unwrap();
        assert_eq!(c.remote_id(), foreign.id());
    }
    drop(conns);
    foreign.close().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn binds_every_interface_by_default() {
    let rt = TurnNetRuntime::start(RuntimeConfig::default())
        .await
        .unwrap();
    let r = IrohRoute::from_descriptor(&rt.local_route()).unwrap();
    // Every advertised address must be dialable by another device.
    assert!(r.direct_addrs.iter().all(crate::route::is_dialable));
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_session_connections_are_refused() {
    let b = start().await;
    assert!(!b.has_session());
    let addr = IrohRoute::from_descriptor(&b.local_route())
        .unwrap()
        .to_endpoint_addr();
    let foreign = foreign_endpoint().await;
    let c = within(10, foreign.connect(addr, ALPN)).await.unwrap();
    match within(10, c.closed()).await {
        ConnectionError::ApplicationClosed(c) => {
            assert_eq!(c.error_code, VarInt::from_u32(close_code::REFUSED));
        }
        other => panic!("expected REFUSED, got {other:?}"),
    }
    foreign.close().await;
    b.shutdown().await;
}
