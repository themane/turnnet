//! Every device's address changes at once (owner decision LAN-009, found by
//! the M15 soak): nobody knows anyone's new route, and dials use routes only
//! (LAN-008), so nobody can reach anyone again. The session is closed: every
//! member ends with `NoSurvivors`, the host reports each member's grace
//! expiry once and keeps the state, and nothing fences or forks.
//!
//! Runs at 2–8 players over several seeds, with the invariant checker on.

mod common;

use common::*;
use turnnet_core::config::SessionConfig;
use turnnet_core::session::{SessionEndReason, SessionEvent, SessionState};
use turnnet_sim::{NodeId, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

fn grace_expiries(w: &SimWorld, host: NodeId, peer: NodeId) -> usize {
    let p = pid(w, peer);
    w.node(host)
        .game
        .events
        .iter()
        .filter(
            |e| matches!(e, SessionEvent::PeerReconnectGraceExpired { peer_id } if *peer_id == p),
        )
        .count()
}

fn everyone_moves(w: &mut SimWorld, nodes: &[NodeId]) {
    for n in nodes {
        w.change_route(*n, true);
    }
}

#[test]
fn everyone_moving_at_once_closes_the_session() {
    let cfg = SessionConfig::default();
    // Members wait out the election and then the grace period; allow both
    // plus some redial slack.
    let bound = cfg.host_election_after_ms + cfg.reconnect_grace_period_ms * 2;
    for players in 2..=8u32 {
        for seed in seeds(77_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            let members = without(&nodes, &[host]);
            assert!(play(&mut w, members[0], &[3]).is_ok());
            wait_converged(&mut w, &nodes);
            let before = counter(&w, host);

            everyone_moves(&mut w, &nodes);
            let all_ended =
                w.run_until_pred(bound, |w| members.iter().all(|m| ended(w, *m).is_some()));
            assert!(
                all_ended,
                "seed {seed}, {players} players: a member never ended"
            );
            for m in &members {
                assert_eq!(
                    ended(&w, *m),
                    Some(SessionEndReason::NoSurvivors),
                    "seed {seed}, {players} players: member {m:?}"
                );
            }

            // The host keeps its seat, its state and every member in the
            // roster; it reports each member once, and the app decides (C-6).
            w.run_for(cfg.reconnect_grace_period_ms);
            assert_eq!(state(&w, host), SessionState::ConnectedHost, "seed {seed}");
            assert_eq!(ended(&w, host), None, "seed {seed}");
            assert_eq!(counter(&w, host), before, "seed {seed}: host state changed");
            for m in &members {
                assert_eq!(grace_expiries(&w, host, *m), 1, "seed {seed}: member {m:?}");
                assert!(w.node(host).core.roster().unwrap().is_active(pid(&w, *m)));
            }
            for n in &nodes {
                assert!(
                    conflicts(&w, *n).is_empty(),
                    "seed {seed}: node {n:?} fenced"
                );
                assert!(
                    host_changes(&w, *n).is_empty(),
                    "seed {seed}: node {n:?} saw a new host"
                );
            }
        }
    }
}

/// The member's saved recovery blob does not help here: it holds the old
/// routes, which are dead. A restore dials them and ends again, so "try
/// again from the blob" (Integration Guide §9) cannot bring this session
/// back.
#[test]
fn a_restore_after_everyone_moved_ends_again() {
    let cfg = SessionConfig::default();
    let bound = cfg.host_election_after_ms + cfg.reconnect_grace_period_ms * 2;
    for players in [2, 4, 8] {
        for seed in seeds(78_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            let member = nodes[1];
            assert!(w.save_blob(member));

            everyone_moves(&mut w, &nodes);
            assert!(w.run_until_pred(bound, |w| ended(w, member).is_some()));

            let back = w.restart_from_blob(member).expect("the blob restores");
            assert!(
                w.run_until_pred(bound, |w| ended(w, back).is_some()),
                "seed {seed}, {players} players: the restored member never ended"
            );
            assert!(
                matches!(
                    ended(&w, back),
                    Some(SessionEndReason::NoSurvivors | SessionEndReason::ReconnectFailed)
                ),
                "seed {seed}: {:?}",
                ended(&w, back)
            );
            assert_eq!(state(&w, host), SessionState::ConnectedHost);
            assert!(conflicts(&w, host).is_empty());
        }
    }
}
