//! Split-brain fencing (plan §7.8, §9 tests 20–23). Most splits are silent
//! (M6 D6): links stay up, frames between the sides vanish, then flow again.
//! The `cut_link_*` tests (M7) cut links instead, and the sides redial.

mod common;

use common::*;
use turnnet_core::ids::Hash32;
use turnnet_core::session::{
    Command, CommandError, ConflictKind, Diagnostic, SessionEndReason, SessionState,
};
use turnnet_sim::{NodeId, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

fn fenced(w: &SimWorld, nodes: &[NodeId]) -> bool {
    nodes
        .iter()
        .all(|n| state(w, *n) == SessionState::AuthorityConflict)
}

fn head_hash(w: &SimWorld, n: NodeId) -> Hash32 {
    w.node(n).core.info().unwrap().commit_hash
}

/// Tests 22–23: the host keeps playing with part of the session while the
/// rest elects a new host and plays too. When the split heals, every member
/// fences; nobody merges or drops the other side's commits.
#[test]
fn partition_branches_fence_and_never_merge() {
    for players in [4, 6, 8] {
        for seed in seeds(9_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let half = players as usize / 2;
            let (a, b) = nodes.split_at(half);
            w.silent_split(&[a, b]);
            // Side A: the old host and its followers keep going (C ACKs).
            assert!(play(&mut w, a[0], &[2]).is_ok());
            wait_converged(&mut w, a);
            // Side B: elects its own host and plays.
            let new = wait_new_host(&mut w, b, a[0]);
            assert_eq!(new, b[0]);
            assert!(play(&mut w, b[1], &[3]).is_ok());
            wait_converged(&mut w, b);
            let before: Vec<Hash32> = nodes.iter().map(|n| head_hash(&w, *n)).collect();

            w.heal();
            assert!(
                w.run_until_pred(30_000, |w| fenced(w, &nodes)),
                "seed {seed}: states {:?}",
                nodes.iter().map(|n| state(&w, *n)).collect::<Vec<_>>()
            );
            w.run_for(10_000);
            w.forget_split();
            for (i, &n) in nodes.iter().enumerate() {
                assert_eq!(head_hash(&w, n), before[i], "no merge, no rollback");
                assert_eq!(conflicts(&w, n).len(), 1, "one report");
                assert!(
                    !w.node(n)
                        .diagnostics
                        .iter()
                        .any(|d| matches!(d, Diagnostic::OrphanTailDiscarded { .. }))
                );
            }
            for &n in a {
                assert_eq!(counter(&w, n), 2);
            }
            for &n in b {
                assert_eq!(counter(&w, n), 3);
            }
            // Fenced: no actions, no advertising; only End leaves.
            let me = nodes[1];
            w.command(
                me,
                Command::SubmitAction {
                    payload: vec![1],
                    action_id: None,
                },
            );
            assert_eq!(
                w.node(me).diagnostics.last(),
                Some(&Diagnostic::CommandRejected(CommandError::WrongState(
                    SessionState::AuthorityConflict
                )))
            );
            w.command(me, Command::Leave);
            assert_eq!(state(&w, me), SessionState::AuthorityConflict);
            for &n in &nodes {
                w.command(n, Command::End);
                assert_eq!(ended(&w, n), Some(SessionEndReason::Ended));
            }
        }
    }
}

/// Test 20: a higher-term claim whose base this member holds a different
/// commit for. The old host's side committed at index k+1; side B's host
/// committed a different k+1, then died, and its successor's term-3 base is
/// that commit. The old host fences with `IncompatibleHigherTerm`.
#[test]
fn incompatible_higher_term_claim_fences() {
    for players in [5, 8] {
        for seed in seeds(9_100, players) {
            let (mut w, nodes) = session_of(seed, players);
            let (a, b) = nodes.split_at(2);
            w.silent_split(&[a, b]);
            assert!(play(&mut w, a[0], &[2]).is_ok());
            wait_converged(&mut w, a);
            let h2 = wait_new_host(&mut w, b, a[0]);
            assert!(play(&mut w, h2, &[3]).is_ok());
            wait_converged(&mut w, b);
            w.run_for(100);
            w.kill(h2);
            let rest = without(b, &[h2]);
            let h3 = wait_new_host(&mut w, &rest, h2);
            assert_eq!(term(&w, h3), 3);

            w.heal();
            assert!(w.run_until_pred(30_000, |w| state(w, a[0])
                == SessionState::AuthorityConflict));
            let report = conflicts(&w, a[0])[0];
            assert_eq!(
                report.kind,
                ConflictKind::IncompatibleHigherTerm,
                "seed {seed}"
            );
            assert_eq!(report.remote_host, Some(pid(&w, h3)));
            assert_eq!(report.local_host, pid(&w, a[0]));
            let mut alive = a.to_vec();
            alive.extend(&rest);
            assert!(w.run_until_pred(30_000, |w| fenced(w, &alive)));
            w.forget_split();
            assert_eq!(counter(&w, a[0]), 2);
            assert_eq!(counter(&w, h3), 3);
        }
    }
}

/// Test 21: the host dies while the survivors are split in two; each side
/// elects its own host for term 2. When the split heals, both claim term 2
/// and every member fences with `SameTermDifferentHost`.
#[test]
fn same_term_dual_host_fences() {
    for players in [5, 7, 8] {
        for seed in seeds(9_200, players) {
            let (mut w, nodes) = session_of(seed, players);
            let survivors = without(&nodes, &[nodes[0]]);
            let (x, y) = survivors.split_at(survivors.len() / 2);
            w.kill(nodes[0]);
            w.silent_split(&[x, y]);
            let hx = wait_new_host(&mut w, x, nodes[0]);
            let hy = wait_new_host(&mut w, y, nodes[0]);
            assert_eq!((term(&w, hx), term(&w, hy)), (2, 2));
            assert_ne!(hx, hy);

            w.heal();
            assert!(
                w.run_until_pred(30_000, |w| fenced(w, &survivors)),
                "seed {seed}"
            );
            w.forget_split();
            for &h in &[hx, hy] {
                assert_eq!(
                    conflicts(&w, h)[0].kind,
                    ConflictKind::SameTermDifferentHost
                );
            }
            for &n in &survivors {
                assert!(
                    !w.node(n).core.is_host() || state(&w, n) == SessionState::AuthorityConflict
                );
            }
        }
    }
}

/// No false alarm: an ordinary migration with message loss and duplication
/// never fences.
#[test]
fn ordinary_migration_does_not_fence() {
    for players in [3, 4, 8] {
        for seed in seeds(9_300, players) {
            let (mut w, nodes) = session_of(seed, players);
            w.set_default_faults(turnnet_sim::Faults {
                drop_per_mille: 0,
                duplicate_per_mille: 100,
                ..Default::default()
            });
            assert!(play(&mut w, nodes[1], &[1]).is_ok());
            w.run_for(100);
            let survivors = without(&nodes, &[nodes[0]]);
            w.kill(nodes[0]);
            let new = wait_new_host(&mut w, &survivors, nodes[0]);
            assert!(play(&mut w, new, &[1]).is_ok());
            wait_converged(&mut w, &survivors);
            for &n in &survivors {
                assert!(conflicts(&w, n).is_empty());
                assert_eq!(counter(&w, n), 2);
            }
        }
    }
}

// ---- the same splits with cut links (M6 D6, redial in M7) ----

/// Tests 22–23 with `partition`: links drop, both sides play, and on heal the
/// sides redial each other, see the other branch, and every member fences.
#[test]
fn cut_link_branches_fence_and_never_merge() {
    for players in [4, 6, 8] {
        for seed in seeds(9_400, players) {
            let (mut w, nodes) = session_of(seed, players);
            let half = players as usize / 2;
            let (a, b) = nodes.split_at(half);
            w.partition(&[a, b]);
            assert!(play(&mut w, a[0], &[2]).is_ok());
            wait_converged(&mut w, a);
            let new = wait_new_host(&mut w, b, a[0]);
            assert_eq!(new, b[0]);
            assert!(play(&mut w, b[1], &[3]).is_ok());
            wait_converged(&mut w, b);
            let before: Vec<Hash32> = nodes.iter().map(|n| head_hash(&w, *n)).collect();

            w.heal();
            assert!(
                w.run_until_pred(60_000, |w| fenced(w, &nodes)),
                "seed {seed}: states {:?}",
                nodes.iter().map(|n| state(&w, *n)).collect::<Vec<_>>()
            );
            w.run_for(10_000);
            w.forget_split();
            for (i, &n) in nodes.iter().enumerate() {
                assert_eq!(head_hash(&w, n), before[i], "no merge, no rollback");
                assert_eq!(conflicts(&w, n).len(), 1, "one report");
            }
        }
    }
}

/// Test 21 with `partition`: the host dies, the survivors are cut in two and
/// each side elects a term-2 host. On heal both hosts fence.
#[test]
fn cut_link_same_term_dual_host_fences() {
    for players in [5, 7, 8] {
        for seed in seeds(9_500, players) {
            let (mut w, nodes) = session_of(seed, players);
            let survivors = without(&nodes, &[nodes[0]]);
            let (x, y) = survivors.split_at(survivors.len() / 2);
            w.kill(nodes[0]);
            w.partition(&[x, y]);
            let hx = wait_new_host(&mut w, x, nodes[0]);
            let hy = wait_new_host(&mut w, y, nodes[0]);
            assert_eq!((term(&w, hx), term(&w, hy)), (2, 2));
            w.heal();
            assert!(
                w.run_until_pred(60_000, |w| fenced(w, &survivors)),
                "seed {seed}"
            );
            w.forget_split();
            for &h in &[hx, hy] {
                assert_eq!(
                    conflicts(&w, h)[0].kind,
                    ConflictKind::SameTermDifferentHost
                );
            }
        }
    }
}
