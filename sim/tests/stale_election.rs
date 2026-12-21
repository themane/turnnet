//! M15 (found by the Docker soak, `docker/offline.sh`, seed 2018): a split
//! that ends right around the election timeout must not fence.
//!
//! The host is cut off just long enough for the members to suspect it and
//! for the first candidate to propose a new term. The host comes back before
//! the candidate activates, and commits more moves. The candidate and the
//! members that acknowledged it adopt those commits. Their proposal and
//! acknowledgement are then stale (the base is below their own head), so the
//! election must be called off. Before the fix, the candidate activated the
//! new term on the old base at the round deadline, and the session fenced
//! (`DivergentBranches`).

mod common;
use common::*;
use turnnet_core::session::SessionState;
use turnnet_sim::{NodeId, SimWorld};

/// The candidate gets one acknowledgement and waits for the others; their
/// acknowledgements are lost, so it would activate at the round deadline.
fn case(players: u32, seed: u64, host_moves: usize) {
    let s = 91_000 + u64::from(players) * 100 + seed;
    let (mut w, nodes) = session_of(s, players);
    let host = nodes[0];
    // The lowest join order among the members: the first candidate (HM-013).
    let cand = nodes[1];
    let late: Vec<NodeId> = nodes[3..].to_vec();
    for k in 0..nodes.len() {
        let r = play(&mut w, nodes[k % nodes.len()], &[1]);
        assert!(r.is_ok(), "{s}: move {k}: {r:?}");
        wait_converged(&mut w, &nodes);
    }
    let base = counters(&w, host).0;
    let rest = without(&nodes, &[host]);
    w.silent_split(&[&[host], &rest]);
    assert!(
        w.run_until_pred(30_000, |w| state(w, cand) == SessionState::Migrating),
        "{s}: the candidate never proposed: {:?}",
        state(&w, cand)
    );
    // Only the first acknowledgement gets through.
    for b in &late {
        w.blackhole(*b, cand);
    }
    w.run_for(300);
    assert!(
        !w.node(cand).core.is_host(),
        "{s}: setup: the candidate activated before the host came back"
    );
    w.heal();
    for b in &late {
        w.unblackhole(*b, cand);
    }
    // The host is back and plays on; everyone adopts its commits.
    for k in 0..host_moves {
        let r = play(&mut w, host, &[1]);
        assert!(r.is_ok(), "{s}: host move {k} after the split: {r:?}");
    }
    // Well past the candidate's round deadline (4 s) and a few heartbeats.
    w.run_for(15_000);
    let what = |w: &SimWorld| {
        nodes
            .iter()
            .map(|n| (state(w, *n), term(w, *n), counters(w, *n).0))
            .collect::<Vec<_>>()
    };
    for n in &nodes {
        assert!(
            conflicts(&w, *n).is_empty(),
            "{s} players={players} moves={host_moves}: node {n:?} fenced: {:?}; {:?}",
            conflicts(&w, *n),
            what(&w)
        );
        assert!(
            host_changes(&w, *n).is_empty(),
            "{s} players={players} moves={host_moves}: node {n:?} saw a host change: {:?}; {:?}",
            host_changes(&w, *n),
            what(&w)
        );
    }
    assert_eq!(
        one_host(&w, &nodes, None),
        Some(host),
        "{s} players={players} moves={host_moves}: no single host: {:?}",
        what(&w)
    );
    assert_eq!(counters(&w, host).0, base + host_moves as u64);
    w.forget_split();
    // The game goes on with everyone.
    for k in 0..nodes.len() {
        let r = play(&mut w, nodes[k % nodes.len()], &[1]);
        assert!(r.is_ok(), "{s}: move {k} after: {r:?}");
        wait_converged(&mut w, &nodes);
    }
}

#[test]
fn host_back_before_activation_calls_the_election_off() {
    for players in 4..=8 {
        for seed in 0..4 {
            case(players, seed, 2);
        }
    }
}

/// The host comes back but commits nothing new: the proposal is still on
/// the head, so the candidate may activate. Then the old host must follow the
/// new term (its chain holds the base and nothing after it: §5 "Compatible").
#[test]
fn host_back_without_commits_still_ends_with_one_host() {
    for players in 4..=8 {
        for seed in 0..4 {
            let s = 92_000 + u64::from(players) * 100 + seed;
            let (mut w, nodes) = session_of(s, players);
            let host = nodes[0];
            let cand = nodes[1];
            let late: Vec<NodeId> = nodes[3..].to_vec();
            let rest = without(&nodes, &[host]);
            w.silent_split(&[&[host], &rest]);
            assert!(
                w.run_until_pred(30_000, |w| state(w, cand) == SessionState::Migrating),
                "{s}: the candidate never proposed"
            );
            for b in &late {
                w.blackhole(*b, cand);
            }
            w.run_for(300);
            w.heal();
            for b in &late {
                w.unblackhole(*b, cand);
            }
            w.run_for(15_000);
            for n in &nodes {
                assert!(conflicts(&w, *n).is_empty(), "{s}: node {n:?} fenced");
            }
            assert!(
                w.run_until_pred(30_000, |w| one_host(w, &nodes, None).is_some()),
                "{s} players={players}: no single host: {:?}",
                nodes
                    .iter()
                    .map(|n| (state(&w, *n), term(&w, *n)))
                    .collect::<Vec<_>>()
            );
            w.forget_split();
            for k in 0..nodes.len() {
                let r = play(&mut w, nodes[k % nodes.len()], &[1]);
                assert!(r.is_ok(), "{s}: move {k} after: {r:?}");
                wait_converged(&mut w, &nodes);
            }
        }
    }
}
