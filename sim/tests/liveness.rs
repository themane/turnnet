//! Heartbeats, connectivity, and robustness against bad input.

mod common;

use common::*;
use turnnet_core::session::{Diagnostic, PeerConnectivity, SessionEvent, SessionState};
use turnnet_sim::SimWorld;

fn connectivity(
    w: &SimWorld,
    of: turnnet_sim::NodeId,
    peer: turnnet_sim::NodeId,
) -> PeerConnectivity {
    let pid = w.node(peer).core.my_peer_id().unwrap();
    w.node(of)
        .core
        .peers()
        .into_iter()
        .find(|p| p.peer_id == pid)
        .and_then(|p| p.connectivity)
        .unwrap()
}

#[test]
fn healthy_session_stays_connected_for_minutes() {
    for seed in 0..8 {
        let (mut w, nodes) = session_of(seed, 4);
        w.run_for(5 * 60_000);
        assert!(fully_connected(&w, &nodes));
        let degraded = w.node(nodes[0]).game.events.iter().any(|e| {
            matches!(
                e,
                SessionEvent::PeerConnectionChanged {
                    connectivity: PeerConnectivity::Degraded,
                    ..
                }
            )
        });
        assert!(!degraded, "heartbeats must keep peers fresh");
    }
}

#[test]
fn silence_degrades_and_recovery_restores() {
    let (mut w, nodes) = session_of(1, 3);
    let (host, a) = (nodes[0], nodes[1]);
    w.blackhole(a, host);
    w.run_for(5_000);
    assert_eq!(connectivity(&w, host, a), PeerConnectivity::Connected);
    w.run_for(4_000);
    assert_eq!(connectivity(&w, host, a), PeerConnectivity::Degraded);
    // Degraded is connectivity only: membership is untouched.
    assert_eq!(w.node(host).core.info().unwrap().active_players, 3);
    assert_eq!(w.node(host).core.info().unwrap().membership_epoch.get(), 3);

    w.unblackhole(a, host);
    w.run_for(3_000);
    assert_eq!(connectivity(&w, host, a), PeerConnectivity::Connected);
}

#[test]
fn a_dead_peer_becomes_unreachable_but_stays_a_member() {
    let (mut w, nodes) = session_of(2, 4);
    w.kill(nodes[2]);
    assert!(w.run_until_pred(10_000, |w| {
        connectivity(w, nodes[0], nodes[2]) == PeerConnectivity::Unreachable
            && connectivity(w, nodes[1], nodes[2]) == PeerConnectivity::Unreachable
            && connectivity(w, nodes[3], nodes[2]) == PeerConnectivity::Unreachable
    }));
    for n in [nodes[0], nodes[1], nodes[3]] {
        let info = w.node(n).core.info().unwrap();
        assert_eq!(
            info.active_players, 4,
            "disconnect must not change membership"
        );
        assert_eq!(info.membership_epoch.get(), 4);
    }
    // The others still see each other.
    assert_eq!(
        connectivity(&w, nodes[1], nodes[3]),
        PeerConnectivity::Connected
    );
}

#[test]
fn partition_severs_links_without_touching_membership() {
    let (mut w, nodes) = session_of(3, 4);
    w.partition(&[&[nodes[0], nodes[1]], &[nodes[2], nodes[3]]]);
    w.run_for(1_000);
    assert_eq!(
        connectivity(&w, nodes[0], nodes[2]),
        PeerConnectivity::Unreachable
    );
    assert_eq!(
        connectivity(&w, nodes[0], nodes[1]),
        PeerConnectivity::Connected
    );
    assert_eq!(
        connectivity(&w, nodes[2], nodes[3]),
        PeerConnectivity::Connected
    );
    for n in &nodes {
        assert_eq!(w.node(*n).core.info().unwrap().active_players, 4);
    }
    w.heal();
}

#[test]
fn garbage_bytes_close_the_link_not_the_session() {
    let (mut w, nodes) = session_of(4, 3);
    let host = nodes[0];
    let link = w.links_of(host)[0];
    // A frame header declaring far more than the limit.
    w.inject(host, link, vec![0x7f, 0xff, 0xff, 0xff, 1, 2, 3]);
    w.run_for(500);
    assert!(
        w.node(host)
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::MalformedFrame { .. }))
    );
    assert!(
        !w.links_of(host).contains(&link),
        "offending link was closed"
    );
    assert_eq!(w.node(host).core.info().unwrap().active_players, 3);
    assert_eq!(w.node(host).core.state(), SessionState::ConnectedHost);
}

#[test]
fn a_well_framed_but_undecodable_envelope_is_rejected() {
    let (mut w, nodes) = session_of(4, 3);
    let host = nodes[0];
    let link = w.links_of(host)[0];
    let mut bytes = vec![0, 0, 0, 5];
    bytes.extend_from_slice(&[0xff; 5]);
    w.inject(host, link, bytes);
    w.run_for(500);
    assert!(
        w.node(host)
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::MalformedFrame { .. }))
    );
    assert!(!w.links_of(host).contains(&link));
}
