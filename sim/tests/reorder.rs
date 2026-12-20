//! Frame reordering (plan §8 adversarial mode, M8 D20). Reordering is outside
//! the `PeerLink` contract (links deliver in order), so the promise is
//! safety: the invariant checker never fires, no action commits twice, and no
//! submitter sees two outcomes for one action. In these scenarios play also
//! continues and every member converges once reordering stops; that is
//! checked too, but it is not part of the contract.
//!
//! Faults: 30% of frames are held back by up to `REORDER_MAX_MS` and may be
//! overtaken; 5% are duplicated.

mod common;
use common::*;
use turnnet_core::config::{SessionConfig, StaleActionPolicy};
use turnnet_core::ids::ActionId;
use turnnet_sim::{Faults, NodeId, SimWorld};

const REORDER: Faults = Faults {
    drop_per_mille: 0,
    duplicate_per_mille: 50,
    reorder_per_mille: 300,
};

/// Seeds per player count: 4 in the normal run, more in the soak.
fn seeds(base: u64, players: u32, n: u64) -> impl Iterator<Item = u64> {
    (0..n).map(move |s| base + u64::from(players) * 1_000 + s)
}

/// Every concurrent move commits (no `STALE_CONTEXT`), so many commits are
/// in flight at once and can overtake each other.
fn advisory(_: usize) -> SessionConfig {
    SessionConfig {
        stale_action_policy: StaleActionPolicy::Advisory,
        ..Default::default()
    }
}

/// Each player submits `rounds` moves without waiting for the outcome.
fn flood(w: &mut SimWorld, nodes: &[NodeId], rounds: u8) -> Vec<(NodeId, ActionId)> {
    let mut ids = Vec::new();
    for _ in 0..rounds {
        for &n in nodes {
            ids.push((n, submit(w, n, &[1])));
        }
        w.run_for(150);
    }
    ids
}

/// Safety: at most one outcome per action on its submitter, at most one
/// commit of it in any chain of `nodes`.
fn at_most_once(w: &SimWorld, nodes: &[NodeId], ids: &[(NodeId, ActionId)], seed: u64) {
    for &(sub, id) in ids {
        assert!(results(w, sub, id).len() <= 1, "seed {seed}: two outcomes");
        for &n in nodes {
            assert!(
                times_committed(w, n, id) <= 1,
                "seed {seed}: committed twice"
            );
        }
    }
}

fn all_resolved(w: &SimWorld, ids: &[(NodeId, ActionId)]) -> bool {
    ids.iter().all(|(n, id)| result(w, *n, *id).is_some())
}

/// Concurrent play with reordered commits, ACKs and heartbeats.
#[test]
fn reordered_play_commits_each_action_once() {
    play_once(4);
}

fn play_once(n: u64) {
    for players in 2..=8u32 {
        for seed in seeds(700_000, players, n) {
            let (mut w, nodes) = session_with(seed, players, advisory);
            w.set_default_faults(REORDER);
            let ids = flood(&mut w, &nodes, 4);
            assert!(
                w.run_until_pred(60_000, |w| all_resolved(w, &ids)),
                "seed {seed}: actions did not resolve under reordering"
            );
            at_most_once(&w, &nodes, &ids, seed);
            assert!(w.frames_reordered() > 0, "seed {seed}: nothing reordered");

            w.clear_faults();
            assert!(
                w.run_until_pred(60_000, |w| one_host(w, &nodes, None).is_some()),
                "seed {seed}: no single host after reordering stopped"
            );
            let ok = ids
                .iter()
                .filter(|(n, id)| matches!(result(&w, *n, *id), Some(Ok(_))))
                .count() as u64;
            for &n in &nodes {
                assert_eq!(counter(&w, n), ok, "seed {seed}: every commit counted once");
                assert!(conflicts(&w, n).is_empty());
            }
        }
    }
}

/// The host dies while moves are in flight and frames are reordered: the
/// survivors elect a new host and no move commits twice across terms.
#[test]
fn reordered_host_death_migrates_safely() {
    host_death(4);
}

fn host_death(n: u64) {
    for players in [3u32, 4, 8] {
        for seed in seeds(710_000, players, n) {
            let (mut w, nodes) = session_with(seed, players, advisory);
            w.set_default_faults(REORDER);
            let ids = flood(&mut w, &nodes[1..], 2);
            w.run_for(seed % 4 * 60);
            let old = nodes[0];
            w.kill(old);
            let surv = without(&nodes, &[old]);
            let ids_after = flood(&mut w, &surv, 1);
            let new = wait_new_host(&mut w, &surv, old);
            assert!(
                w.run_until_pred(60_000, |w| all_resolved(w, &ids_after)),
                "seed {seed}: moves after migration did not resolve"
            );
            let every: Vec<_> = ids.iter().chain(&ids_after).copied().collect();
            // Moves sent to the dead host may resolve either way, but once.
            w.run_for(30_000);
            at_most_once(&w, &surv, &every, seed);

            w.clear_faults();
            assert!(
                w.run_until_pred(60_000, |w| one_host(w, &surv, None) == Some(new)),
                "seed {seed}: survivors did not settle on the new host"
            );
            assert!(term(&w, new) >= 2);
            for &n in &surv {
                assert!(conflicts(&w, n).is_empty(), "seed {seed}: no fencing");
            }
        }
    }
}

/// A member and then the host restart from their blobs under reordering.
#[test]
fn reordered_restarts_rebind_safely() {
    restarts(4);
}

fn restarts(n: u64) {
    for players in [2u32, 4, 8] {
        for seed in seeds(720_000, players, n) {
            let (mut w, nodes) = session_with(seed, players, advisory);
            w.set_default_faults(REORDER);
            let me = *nodes.last().unwrap();
            assert!(w.save_blob(me));
            let ids = flood(&mut w, &nodes, 1);
            let me2 = w.restart_from_blob(me).unwrap();
            let mut all = without(&nodes, &[me]);
            all.push(me2);
            w.run_for(20_000);

            let host = all[0];
            assert!(w.save_blob(host));
            let more = flood(&mut w, &all[1..], 1);
            let back = w.restart_from_blob(host).unwrap();
            all[0] = back;
            w.run_for(20_000);

            w.clear_faults();
            assert!(
                w.run_until_pred(90_000, |w| one_host(w, &all, None).is_some()),
                "seed {seed}: states {:?}",
                all.iter().map(|n| state(&w, *n)).collect::<Vec<_>>()
            );
            settle(&mut w, &all);
            let every: Vec<_> = ids.iter().chain(&more).copied().collect();
            at_most_once(&w, &all, &every, seed);
            for &n in &all {
                assert!(conflicts(&w, n).is_empty(), "seed {seed}: no fencing");
            }
            assert!(
                play(&mut w, all[1], &[1]).is_ok(),
                "seed {seed}: play goes on"
            );
        }
    }
}

/// 1 001 runs: 77 seeds x 7 counts for play, 77 x 3 for host death and for
/// restarts (D17).
#[test]
#[ignore = "soak: 1 001 runs"]
fn reorder_soak() {
    play_once(77);
    host_death(77);
    restarts(77);
}
