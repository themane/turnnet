//! Hostile input on the link layer: unauthenticated peers get nothing.

mod common;

use common::*;
use prost::Message;
use turnnet_core::config::SessionConfig;
use turnnet_core::protocol::{
    FrameDecoder, FrameLimits, PROTOCOL_MAJOR, PROTOCOL_MINOR, encode_envelope,
    pb::{self, envelope::Body},
};
use turnnet_sim::{NodeId, RAW, SimWorld};

fn limits() -> FrameLimits {
    SessionConfig::default().frame_limits()
}

fn envelope(sender: &[u8], body: Body) -> Vec<u8> {
    let env = pb::Envelope {
        protocol_major: PROTOCOL_MAJOR,
        protocol_minor: PROTOCOL_MINOR,
        message_id: rand_id(),
        sender_peer_id: sender.to_vec(),
        body: Some(body),
        ..Default::default()
    };
    encode_envelope(&env, &limits()).unwrap()
}

fn rand_id() -> Vec<u8> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    let mut id = vec![0u8; 16];
    id[..8].copy_from_slice(&N.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    id
}

fn hello() -> Body {
    Body::Hello(pb::Hello {
        transport_kind: pb::TransportKind::Simulated as i32,
        transport_identity: RAW.0.to_be_bytes().to_vec(),
        capabilities: Some(pb::Capabilities::default()),
        nonce: vec![0; 16],
    })
}

fn replies(w: &SimWorld, link: turnnet_core::session::LinkId) -> Vec<pb::Envelope> {
    let mut d = FrameDecoder::new(limits());
    d.feed(w.raw_received(link))
        .unwrap()
        .iter()
        .map(|b| pb::Envelope::decode(b.as_slice()).unwrap())
        .collect()
}

fn mesh_hello(peer: &[u8], secret: &[u8]) -> Body {
    Body::ReconnectHello(pb::ReconnectHello {
        peer_id: peer.to_vec(),
        reconnect_secret: secret.to_vec(),
        head: None,
        route: None,
        mesh: true,
    })
}

fn error_code(env: &pb::Envelope) -> Option<i32> {
    match &env.body {
        Some(Body::Error(e)) => Some(e.code),
        _ => None,
    }
}

fn three() -> (SimWorld, Vec<NodeId>) {
    session_of(1, 3)
}

#[test]
fn nothing_but_hello_is_accepted_first() {
    let (mut w, nodes) = three();
    let link = w.raw_connect(nodes[1]);
    w.raw_send(
        link,
        envelope(&[], Body::Heartbeat(pb::Heartbeat::default())),
    );
    w.run_for(500);
    let got = replies(&w, link);
    assert_eq!(
        error_code(&got[0]),
        Some(pb::ErrorCode::Unauthenticated as i32)
    );
    assert!(w.raw_is_closed(link));
}

#[test]
fn hello_must_match_the_observed_transport_identity() {
    let (mut w, nodes) = three();
    let link = w.raw_connect(nodes[1]);
    let forged = Body::Hello(pb::Hello {
        transport_kind: pb::TransportKind::Simulated as i32,
        transport_identity: 7u32.to_be_bytes().to_vec(),
        capabilities: None,
        nonce: vec![],
    });
    w.raw_send(link, envelope(&[], forged));
    w.run_for(500);
    assert_eq!(
        error_code(&replies(&w, link)[0]),
        Some(pb::ErrorCode::Unauthenticated as i32)
    );
    assert!(w.raw_is_closed(link));
}

#[test]
fn mesh_hello_with_a_wrong_secret_is_refused() {
    let (mut w, nodes) = three();
    let victim = w.node(nodes[2]).core.my_peer_id().unwrap();
    let link = w.raw_connect(nodes[1]);
    w.raw_send(link, envelope(&[], hello()));
    w.raw_send(
        link,
        envelope(victim.as_bytes(), mesh_hello(victim.as_bytes(), &[9; 32])),
    );
    w.run_for(500);
    let got = replies(&w, link);
    assert!(matches!(got[0].body, Some(Body::Hello(_))));
    match &got[1].body {
        Some(Body::ReconnectReject(r)) => {
            assert_eq!(r.reason, pb::ReconnectRejectReason::AuthFailed as i32)
        }
        other => panic!("expected a reject, got {other:?}"),
    }
    assert!(w.raw_is_closed(link));
    // The real peer's connection is untouched.
    assert!(fully_connected(&w, &nodes));
}

#[test]
fn mesh_hello_cannot_impersonate_a_departed_or_unknown_peer() {
    let (mut w, nodes) = three();
    let stranger = [0xEE; 16];
    let link = w.raw_connect(nodes[1]);
    w.raw_send(link, envelope(&[], hello()));
    w.raw_send(link, envelope(&stranger, mesh_hello(&stranger, &[1; 32])));
    // Unknown peers are held (the admitting commit may still be in flight) ...
    w.run_for(2_000);
    assert!(!w.raw_is_closed(link));
    assert!(
        replies(&w, link)
            .iter()
            .all(|e| !matches!(e.body, Some(Body::ReconnectAccept(_))))
    );
    // ... but only for a bounded time.
    w.run_for(25_000);
    assert!(w.raw_is_closed(link));
    assert!(
        replies(&w, link)
            .iter()
            .all(|e| !matches!(e.body, Some(Body::ReconnectAccept(_))))
    );
}

#[test]
fn mesh_hello_sender_must_match_the_claimed_peer() {
    let (mut w, nodes) = three();
    let victim = w.node(nodes[2]).core.my_peer_id().unwrap();
    let link = w.raw_connect(nodes[1]);
    w.raw_send(link, envelope(&[], hello()));
    w.raw_send(
        link,
        envelope(&[1; 16], mesh_hello(victim.as_bytes(), &[9; 32])),
    );
    w.run_for(500);
    assert_eq!(
        error_code(replies(&w, link).last().unwrap()),
        Some(pb::ErrorCode::Unauthenticated as i32)
    );
    assert!(w.raw_is_closed(link));
}

#[test]
fn a_protocol_major_mismatch_is_answered_and_closed() {
    let (mut w, nodes) = three();
    let link = w.raw_connect(nodes[0]);
    let mut env = pb::Envelope {
        protocol_major: PROTOCOL_MAJOR + 1,
        message_id: rand_id(),
        body: Some(hello()),
        ..Default::default()
    };
    env.protocol_minor = 0;
    let body = env.encode_to_vec();
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend(body);
    w.raw_send(link, frame);
    w.run_for(500);
    assert_eq!(
        error_code(&replies(&w, link)[0]),
        Some(pb::ErrorCode::ProtocolMismatch as i32)
    );
    assert!(w.raw_is_closed(link));
}

#[test]
fn unauthenticated_links_cannot_hold_a_host_open_forever() {
    let (mut w, nodes) = three();
    let link = w.raw_connect(nodes[0]);
    w.raw_send(link, envelope(&[], hello()));
    w.run_for(1_000);
    assert!(!w.raw_is_closed(link));
    w.run_for(25_000);
    assert!(w.raw_is_closed(link));
}

#[test]
fn a_join_request_for_another_session_is_refused() {
    let (mut w, nodes) = three();
    let link = w.raw_connect(nodes[0]);
    w.raw_send(link, envelope(&[], hello()));
    let mut env = pb::Envelope {
        protocol_major: PROTOCOL_MAJOR,
        session_id: vec![0x42; 16],
        message_id: rand_id(),
        body: Some(Body::JoinRequest(pb::JoinRequest {
            candidate_peer_id: vec![5; 16],
            route: Some(pb::RouteDescriptor {
                transport_kind: pb::TransportKind::Simulated as i32,
                transport_identity: RAW.0.to_be_bytes().to_vec(),
                address_data: vec![],
            }),
            app_id: APP.to_vec(),
            ..Default::default()
        })),
        ..Default::default()
    };
    env.protocol_minor = PROTOCOL_MINOR;
    w.raw_send(link, encode_envelope(&env, &limits()).unwrap());
    w.run_for(500);
    assert_eq!(
        error_code(replies(&w, link).last().unwrap()),
        Some(pb::ErrorCode::UnknownSession as i32)
    );
    assert_eq!(w.node(nodes[0]).core.info().unwrap().active_players, 3);
}

/// Test 25 on a live session: garbage, an oversized declared length, and
/// random frames arrive on an authenticated member link. The core closes
/// that link without panicking; the member redials (M7) and play goes on.
#[test]
fn malformed_frames_on_a_member_link_close_it_and_the_member_returns() {
    use rand_chacha::ChaCha8Rng;
    use rand_core::{RngCore, SeedableRng};
    for players in [2, 4, 8] {
        for seed in 0..4u64 {
            let (mut w, nodes) = session_of(15_000 + u64::from(players) * 100 + seed, players);
            let host = nodes[0];
            let me = *nodes.last().unwrap();
            let mut rng = ChaCha8Rng::seed_from_u64(seed);
            for round in 0..6 {
                let link = w.link_between(host, me).expect("linked");
                let bytes = match round % 3 {
                    // Declares a frame far above the limit.
                    0 => {
                        let mut b = u32::MAX.to_be_bytes().to_vec();
                        b.extend_from_slice(&[0; 8]);
                        b
                    }
                    // A well-framed body that is not an envelope.
                    1 => {
                        let mut body = vec![0u8; 64];
                        rng.fill_bytes(&mut body);
                        let mut b = (body.len() as u32).to_be_bytes().to_vec();
                        b.extend_from_slice(&body);
                        b
                    }
                    // Pure noise.
                    _ => {
                        let mut b = vec![0u8; 200];
                        rng.fill_bytes(&mut b);
                        b
                    }
                };
                w.inject(host, link, bytes);
                w.run_for(200);
                assert!(
                    w.node(host)
                        .diagnostics
                        .iter()
                        .any(|d| matches!(d, turnnet_core::session::Diagnostic::MalformedFrame { link: l, .. } if *l == link)),
                    "round {round}"
                );
                settle(&mut w, &nodes);
            }
            assert!(play(&mut w, me, &[1]).is_ok());
            wait_converged(&mut w, &nodes);
            assert_eq!(
                w.node(host).core.roster().unwrap().active_count(),
                players as usize
            );
        }
    }
}

fn reconnect_hello(peer: &[u8], secret: &[u8]) -> Body {
    Body::ReconnectHello(pb::ReconnectHello {
        peer_id: peer.to_vec(),
        reconnect_secret: secret.to_vec(),
        head: None,
        route: None,
        mesh: false,
    })
}

fn reject_reason(env: &pb::Envelope) -> Option<i32> {
    match &env.body {
        Some(Body::ReconnectReject(r)) => Some(r.reason),
        _ => None,
    }
}

/// Spec §43: knowing a `peer_id` never authenticates a reconnect to the host.
/// A wrong secret is refused and the real member keeps its link and route.
#[test]
fn reconnect_to_host_with_a_wrong_secret_is_refused() {
    let (mut w, nodes) = three();
    let victim = w.node(nodes[2]).core.my_peer_id().unwrap();
    let link = w.raw_connect(nodes[0]);
    w.raw_send(link, envelope(&[], hello()));
    w.raw_send(
        link,
        envelope(
            victim.as_bytes(),
            reconnect_hello(victim.as_bytes(), &[9; 32]),
        ),
    );
    w.run_for(500);
    let got = replies(&w, link);
    assert_eq!(
        reject_reason(&got[1]),
        Some(pb::ReconnectRejectReason::AuthFailed as i32)
    );
    assert!(w.raw_is_closed(link));
    assert!(fully_connected(&w, &nodes));
    assert!(
        !w.node(nodes[0]).game.events.iter().any(|e| matches!(
            e,
            turnnet_core::session::SessionEvent::PeerRouteChanged { .. }
        )),
        "no route rebinding for an impostor"
    );
}

/// The host refuses an unknown peer's reconnect as `NOT_A_MEMBER` at once
/// (it knows every member; a non-host holds such a hello instead).
#[test]
fn reconnect_from_an_unknown_peer_is_refused_by_the_host() {
    let (mut w, nodes) = three();
    let link = w.raw_connect(nodes[0]);
    w.raw_send(link, envelope(&[], hello()));
    w.raw_send(
        link,
        envelope(&[0xEE; 16], reconnect_hello(&[0xEE; 16], &[1; 32])),
    );
    w.run_for(500);
    assert_eq!(
        reject_reason(&replies(&w, link)[1]),
        Some(pb::ReconnectRejectReason::NotAMember as i32)
    );
    assert!(w.raw_is_closed(link));
}

/// D14 failure path: a pending admission is only re-sent to the transport
/// that asked for it. Another transport using the same candidate id is
/// refused with `PEER_ID_CONFLICT`.
#[test]
fn re_accept_needs_the_same_transport() {
    use turnnet_core::protocol::MessageType;
    let mut w = SimWorld::new(15_900);
    let host = w.add_host(host_opts(4));
    let late = w.add_client(client_opts());
    w.drop_next(host, late, MessageType::JoinAccept);
    let d = discover(&mut w, late);
    w.command(late, turnnet_core::session::Command::JoinDiscovered(d));
    assert!(w.run_until_pred(
        5_000,
        |w| w.node(host).core.roster().unwrap().active_count() == 2
    ));
    let pending = w
        .node(host)
        .core
        .roster()
        .unwrap()
        .members()
        .last()
        .unwrap()
        .peer_id;
    let link = w.raw_connect(host);
    w.raw_send(link, envelope(&[], hello()));
    let req = Body::JoinRequest(pb::JoinRequest {
        candidate_peer_id: pending.as_bytes().to_vec(),
        join_capability: None,
        route: Some(pb::RouteDescriptor {
            transport_kind: pb::TransportKind::Simulated as i32,
            transport_identity: RAW.0.to_be_bytes().to_vec(),
            address_data: vec![],
        }),
        display_metadata: vec![],
        capabilities: Some(pb::Capabilities {
            host_capable: true,
            policy_id: w.node(host).core.commit_chain().unwrap().head().policy_id,
            max_state_payload_bytes: 0,
        }),
        app_id: APP.to_vec(),
    });
    w.raw_send(link, envelope(&[], req));
    w.run_for(500);
    match &replies(&w, link)[1].body {
        Some(Body::JoinReject(r)) => {
            assert_eq!(r.reason, pb::JoinRejectReason::PeerIdConflict as i32)
        }
        other => panic!("expected a join reject, got {other:?}"),
    }
    // The real joiner still gets in on its retry.
    assert!(w.run_until_pred(60_000, |w| joined(w, late)));
}
