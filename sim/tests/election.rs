//! Election ordering (plan §7.6, §9 tests 15–17) and a failed round.

mod common;

use common::*;
use turnnet_core::config::SessionConfig;
use turnnet_core::session::{MigrationFailure, SessionState};
use turnnet_sim::{NodeId, PublicPrivatePolicy, Rules, SimPolicy, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

/// Test 15: the surviving member with the lowest join order wins, every time.
#[test]
fn lowest_join_order_wins() {
    for players in [3, 4, 5, 6, 7, 8] {
        for seed in seeds(8_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let survivors = without(&nodes, &[nodes[0]]);
            w.kill(nodes[0]);
            assert_eq!(wait_new_host(&mut w, &survivors, nodes[0]), nodes[1]);
            assert!(failures(&w, nodes[1]).is_empty(), "first round succeeded");
        }
    }
}

/// Test 16: a member with `host_capable = false` is skipped.
#[test]
fn election_skips_peers_that_cannot_host() {
    for players in [3, 4, 8] {
        for seed in seeds(8_100, players) {
            let (mut w, nodes) = session_with(seed, players, |i| SessionConfig {
                host_capable: i != 1,
                ..SessionConfig::default()
            });
            let survivors = without(&nodes, &[nodes[0]]);
            w.kill(nodes[0]);
            assert_eq!(wait_new_host(&mut w, &survivors, nodes[0]), nodes[2]);
        }
    }
}

fn hidden_session(seed: u64, players: u32, policy: PublicPrivatePolicy) -> (SimWorld, Vec<NodeId>) {
    let mut w = SimWorld::new(seed);
    w.set_default_rules(Rules::HiddenCards);
    w.set_default_policy(SimPolicy::PublicPrivate(policy));
    let host = w.add_host(host_opts(8));
    let mut all = vec![host];
    for _ in 1..players {
        let c = w.add_client(client_opts());
        join(&mut w, c);
        all.push(c);
    }
    settle(&mut w, &all);
    (w, all)
}

/// Test 17: under a hidden-card policy only members with recovery material
/// are migration-eligible. Here nodes[1] has none, so nodes[2] takes over,
/// rebuilds the full state from its recovery material, and nobody else's
/// hand leaks.
#[test]
fn election_skips_peers_that_are_not_migration_eligible() {
    for players in [3, 4, 8] {
        for seed in seeds(8_200, players) {
            let policy = PublicPrivatePolicy::skipping(2, 2);
            let (mut w, nodes) = hidden_session(seed, players, policy);
            for &n in &nodes {
                assert!(play(&mut w, n, &[b'a' + n.0 as u8]).is_ok());
                wait_converged(&mut w, &nodes);
            }
            w.run_for(100);
            let survivors = without(&nodes, &[nodes[0]]);
            let new_eligible = w
                .node(nodes[2])
                .core
                .commit_chain()
                .unwrap()
                .head()
                .migration_eligible_peers
                .contains(&pid(&w, nodes[2]));
            assert!(new_eligible);
            w.kill(nodes[0]);
            let new = wait_new_host(&mut w, &survivors, nodes[0]);
            assert_eq!(new, nodes[2], "nodes[1] holds no recovery material");
            // The new host's state still has every hand, the dead host's included.
            assert!(play(&mut w, nodes[1], b"z").is_ok());
            wait_converged(&mut w, &survivors);
            let me = w.node(nodes[1]).core.head_state().unwrap();
            assert!(
                me.recovery_material.is_none(),
                "nodes[1] still gets no material"
            );
        }
    }
}

/// Plan §7.6 step 6: the expected candidate dies mid-election. The round
/// fails (`CandidateUnresponsive`), it is skipped, and the next member wins.
#[test]
fn unresponsive_candidate_is_skipped() {
    for players in [4, 5, 8] {
        for seed in seeds(8_300, players) {
            let (mut w, nodes) = session_of(seed, players);
            w.kill(nodes[0]);
            // Wait until the others expect nodes[1], then kill it too.
            assert!(w.run_until_pred(30_000, |w| {
                nodes[2..]
                    .iter()
                    .all(|n| state(w, *n) == SessionState::Migrating)
            }));
            w.kill(nodes[1]);
            let rest = without(&nodes, &[nodes[0], nodes[1]]);
            let new = wait_new_host(&mut w, &rest, nodes[0]);
            assert_eq!(new, nodes[2]);
            assert!(
                rest.iter()
                    .any(|n| failures(&w, *n).contains(&MigrationFailure::CandidateUnresponsive))
            );
            assert!(play(&mut w, *rest.last().unwrap(), &[1]).is_ok());
        }
    }
}
