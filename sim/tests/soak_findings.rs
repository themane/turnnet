//! Scripted versions of the bugs the M8 chaos soak found (D21–D23). Each test
//! fails without its fix. Run at several player counts and seeds.

mod common;
use common::*;
use turnnet_core::session::SessionState;
use turnnet_sim::{NodeId, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

fn fenced(w: &SimWorld, n: NodeId) -> bool {
    state(w, n) == SessionState::AuthorityConflict
}

fn wait_host_of(w: &mut SimWorld, nodes: &[NodeId], host: NodeId, seed: u64) {
    assert!(
        w.run_until_pred(60_000, |w| nodes.iter().all(|n| w
            .node(*n)
            .core
            .current_host()
            == Some(pid(w, host))
            && matches!(
                state(w, *n),
                SessionState::ConnectedClient | SessionState::ConnectedHost
            ))),
        "seed {seed}: {:?} never followed {host:?}; states {:?}",
        nodes,
        nodes.iter().map(|n| state(w, *n)).collect::<Vec<_>>()
    );
}

/// D21. Side X elects a term-2 host. Later a member that knew term 2 and
/// members still in term 1 elect together: the candidate (still in term 1)
/// must propose term 3, not a second term 2. Then the whole session heals
/// into one host, with nobody fenced.
#[test]
fn overlapping_splits_never_reuse_a_term() {
    for players in [5u32, 6, 8] {
        for seed in seeds(90_000, players) {
            let (mut w, n) = session_of(seed, players);
            // n[0] host, n[1] lowest join order after it. The rest go with n[0].
            let x = [n[2], n[3]];
            let rest: Vec<NodeId> = without(&n, &x);
            // 1. [n2, n3] elect n2 for term 2.
            w.partition(&[&x, &rest]);
            wait_host_of(&mut w, &x, n[2], seed);
            assert_eq!(term(&w, n[3]), 2);
            // 2. n1 (term 1) and n3 (term 2) and the other term-1 members
            //    elect, cut off from both hosts.
            let y: Vec<NodeId> = without(&n, &[n[0], n[2]]);
            w.partition(&[&y, &[n[0], n[2]]]);
            wait_host_of(&mut w, &y, n[1], seed);
            assert!(term(&w, n[1]) >= 3, "seed {seed}: term 2 was reused");
            // 3. Heal: the old hosts follow the newest term.
            w.heal();
            assert!(
                w.run_until_pred(60_000, |w| one_host(w, &n, None).is_some()),
                "seed {seed}: states {:?}",
                n.iter().map(|m| state(&w, *m)).collect::<Vec<_>>()
            );
            w.forget_split();
            w.run_for(5_000);
            for &m in &n {
                assert!(conflicts(&w, m).is_empty(), "seed {seed}: fenced");
            }
            assert!(play(&mut w, n[4], &[1]).is_ok());
        }
    }
}

/// D23. A member returns from a branch the rest never saw (it holds a
/// term-2 commit at an index where the others hold a term-1 commit) and
/// follows the new host because the host's base is ahead of it. Its first
/// sync request shows the fork: the host must fence (and pass it on), not
/// leave the member waiting forever.
#[test]
fn returning_branch_member_fences_on_sync() {
    // At 4 players only one member of each branch survives; two lone
    // survivors of different terms do not elect together and both end with
    // `NoSurvivors` (plan §11). So the term-1 branch needs two survivors.
    for players in [5u32, 6, 8] {
        for seed in seeds(91_000, players) {
            let (mut w, n) = session_of(seed, players);
            let (b, c) = (n[2], n[3]);
            let side_a: Vec<NodeId> = without(&n, &[b, c]);
            w.partition(&[&side_a, &[b, c]]);
            // Side B: b hosts term 2 and commits a move.
            wait_host_of(&mut w, &[b, c], b, seed);
            assert!(play(&mut w, c, &[5]).is_ok());
            let c_head = w.node(c).core.info().unwrap().commit_hash;
            // Side A: the old host commits two moves in term 1.
            assert!(play(&mut w, n[1], &[1]).is_ok());
            assert!(play(&mut w, n[1], &[1]).is_ok());
            wait_converged(&mut w, &side_a);
            // Both hosts disappear; c meets side A's survivors.
            w.kill(b);
            w.kill(n[0]);
            w.heal();
            let live: Vec<NodeId> = without(&n, &[b, n[0]]);
            assert!(
                w.run_until_pred(120_000, |w| live.iter().all(|m| fenced(w, *m))),
                "seed {seed}: states {:?} {:?} {:?}",
                live.iter()
                    .map(|m| (state(&w, *m), ended(&w, *m)))
                    .collect::<Vec<_>>(),
                w.node(live[0])
                    .diagnostics
                    .iter()
                    .rev()
                    .take(12)
                    .collect::<Vec<_>>(),
                w.node(live[0])
                    .game
                    .events
                    .iter()
                    .rev()
                    .take(12)
                    .collect::<Vec<_>>()
            );
            w.forget_split();
            w.run_for(5_000);
            // No merge: c keeps its own branch.
            assert_eq!(w.node(c).core.info().unwrap().commit_hash, c_head);
            for &m in &live {
                assert_eq!(conflicts(&w, m).len(), 1, "seed {seed}: one report");
            }
        }
    }
}

/// D22. A host fences while every frame to one of its followers is lost.
/// The follower must still fence once frames flow again: the fenced host
/// repeats its notice instead of heartbeating as if nothing happened.
#[test]
fn lost_conflict_notice_is_sent_again() {
    for players in [4u32, 6, 8] {
        for seed in seeds(92_000, players) {
            let (mut w, n) = session_of(seed, players);
            let half = players as usize / 2;
            let (a, b) = n.split_at(half);
            let deaf = *a.last().unwrap();
            w.silent_split(&[a, b]);
            assert!(play(&mut w, a[0], &[2]).is_ok());
            wait_converged(&mut w, a);
            wait_new_host(&mut w, b, a[0]);
            assert!(play(&mut w, b[1], &[3]).is_ok());
            wait_converged(&mut w, b);
            // Heal, but `deaf` hears nobody for a while.
            for &m in &n {
                if m != deaf {
                    w.blackhole(m, deaf);
                }
            }
            w.heal();
            let others: Vec<NodeId> = without(&n, &[deaf]);
            assert!(
                w.run_until_pred(30_000, |w| others.iter().all(|m| fenced(w, *m))),
                "seed {seed}: the rest did not fence"
            );
            assert!(!fenced(&w, deaf), "seed {seed}: deaf heard nothing yet");
            for &m in &n {
                w.unblackhole(m, deaf);
            }
            assert!(
                w.run_until_pred(30_000, |w| fenced(w, deaf)),
                "seed {seed}: the deaf follower never fenced: {:?}",
                state(&w, deaf)
            );
            assert_eq!(conflicts(&w, deaf).len(), 1);
            w.forget_split();
        }
    }
}
