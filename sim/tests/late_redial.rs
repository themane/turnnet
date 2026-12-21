//! M18 (REC-009 as amended, Decisions REC-013): a lost member link is
//! redialed by the newer member of the pair at once, and by the older one
//! too once it has been down for five heartbeat intervals (10 s by default).
//!
//! The case it is for: one device can no longer dial the others, while they
//! can still dial it. On the Internet that is a device that moved to another
//! relay of the game and can reach none of the relays the others use. Before
//! the change, nobody older ever dialed it, and the host removed it.
//!
//! Every test runs at 2, 4 and 8 players (2 to 8 for the main case) over
//! several seeds, with the invariant checker on.

mod common;

use common::*;
use turnnet_sim::{NodeId, SimWorld};

/// Five heartbeat intervals at the default 2 s.
const LATE_MS: u64 = 10_000;

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

/// Cuts `m` off for `cut_ms`, then heals the network but leaves `m` unable
/// to dial anyone. Returns the time of the heal.
fn cut_then_block(w: &mut SimWorld, all: &[NodeId], m: NodeId, cut_ms: u64) -> u64 {
    let rest = without(all, &[m]);
    w.partition(&[&[m], &rest]);
    w.run_for(cut_ms);
    for o in &rest {
        w.block_dials(m, *o);
    }
    w.heal();
    w.forget_split();
    w.now().0
}

/// `m` can dial nobody after a short cut: every other member dials it, the
/// older ones only once the late redial is due. It catches up on what it
/// missed, plays again, and no host changes.
fn blocked_member_is_found(players: u32, pick: fn(&[NodeId]) -> NodeId) {
    for seed in seeds(18_000, players) {
        let (mut w, all) = session_of(seed, players);
        let host = all[0];
        let m = pick(&all);
        assert!(play(&mut w, host, &[1]).is_ok());
        wait_converged(&mut w, &all);
        let healed = cut_then_block(&mut w, &all, m, 2_000);
        // Play goes on without it.
        let other = *all.iter().find(|n| **n != m).unwrap();
        assert!(play(&mut w, other, &[1]).is_ok(), "seed {seed}");
        assert!(
            w.run_until_pred(40_000, |w| fully_connected(w, &all)),
            "seed {seed} players {players}: the blocked member was never linked again"
        );
        let back = w.now().0 - healed;
        wait_converged(&mut w, &all);
        assert_eq!(counter(&w, m), 2, "seed {seed}: caught up");
        assert!(play(&mut w, m, &[1]).is_ok(), "seed {seed}: it plays again");
        wait_converged(&mut w, &all);
        for n in &all {
            assert!(host_changes(&w, *n).is_empty(), "seed {seed}: host changed");
            assert!(conflicts(&w, *n).is_empty(), "seed {seed}: conflict");
        }
        // Somebody older than m had to dial it; that waits for the late
        // redial (the cut counts toward it), never much longer.
        assert!(
            back <= LATE_MS + 10_000,
            "seed {seed}: linked again only {back} ms after the heal"
        );
    }
}

fn newest(all: &[NodeId]) -> NodeId {
    *all.last().unwrap()
}

fn middle(all: &[NodeId]) -> NodeId {
    all[all.len() / 2]
}

#[test]
fn the_newest_member_blocked_from_dialing_is_found_2_to_8() {
    for players in 2..=8 {
        blocked_member_is_found(players, newest);
    }
}

#[test]
fn a_middle_member_blocked_from_dialing_is_found() {
    for players in [3, 4, 8] {
        blocked_member_is_found(players, middle);
    }
}

/// The ordinary case is unchanged: after a short cut the newer member
/// redials at once, so every link is back well before the older side's
/// late redial would be due.
#[test]
fn an_ordinary_cut_heals_before_the_late_redial() {
    for players in [2, 4, 8] {
        for seed in seeds(18_500, players) {
            let (mut w, all) = session_of(seed, players);
            let m = newest(&all);
            assert!(play(&mut w, all[0], &[1]).is_ok());
            wait_converged(&mut w, &all);
            let rest = without(&all, &[m]);
            w.partition(&[&[m], &rest]);
            w.run_for(2_000);
            w.heal();
            w.forget_split();
            let healed = w.now().0;
            assert!(
                w.run_until_pred(20_000, |w| fully_connected(w, &all)),
                "seed {seed}: mesh did not come back"
            );
            let back = w.now().0 - healed;
            assert!(
                back < LATE_MS - 2_000,
                "seed {seed} players {players}: took {back} ms"
            );
        }
    }
}

/// A host that can dial nobody is found by its members, who are all newer
/// and redial at once, as before the change.
#[test]
fn a_host_blocked_from_dialing_is_found_by_its_members() {
    for players in [2, 4, 8] {
        for seed in seeds(18_700, players) {
            let (mut w, all) = session_of(seed, players);
            let host = all[0];
            assert!(play(&mut w, host, &[1]).is_ok());
            wait_converged(&mut w, &all);
            let healed = cut_then_block(&mut w, &all, host, 2_000);
            assert!(
                w.run_until_pred(20_000, |w| fully_connected(w, &all)),
                "seed {seed}: the host was never linked again"
            );
            assert!(w.now().0 - healed < LATE_MS - 2_000, "seed {seed}");
            assert!(play(&mut w, host, &[1]).is_ok(), "seed {seed}");
            wait_converged(&mut w, &all);
            for n in &all {
                assert!(host_changes(&w, *n).is_empty(), "seed {seed}");
            }
        }
    }
}

/// A member that stays unreachable both ways is redialed by the older side
/// too, every one to four heartbeat intervals, and is linked as soon as the
/// network lets it, even long after the late redial began.
#[test]
fn the_older_side_keeps_redialing() {
    for players in [2, 4, 8] {
        for seed in seeds(18_900, players) {
            let (mut w, all) = session_of(seed, players);
            let m = newest(&all);
            let rest = without(&all, &[m]);
            w.partition(&[&[m], &rest]);
            w.run_for(30_000);
            for o in &rest {
                w.block_dials(m, *o);
            }
            w.heal();
            w.forget_split();
            let healed = w.now().0;
            assert!(
                w.run_until_pred(20_000, |w| fully_connected(w, &all)),
                "seed {seed} players {players}: not linked again"
            );
            // Already past due: the next retry comes within four heartbeats.
            assert!(w.now().0 - healed <= 9_000, "seed {seed}");
            wait_converged(&mut w, &all);
        }
    }
}
