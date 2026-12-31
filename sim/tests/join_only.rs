//! M34: sessions that mix players who can host with join-only players
//! (`host_capable = false`), as browser players are (PLAT-002, web plan P-3,
//! P-5). Everything runs on the Internet profile's timers, the only profile a
//! browser has, at 2, 4 and 8 players, several seeds, invariant checker on.
//!
//! A hidden browser page may be suspended: it runs no timers and handles
//! nothing, and the others only notice silence (`SimWorld::freeze`).

mod common;

use common::*;
use turnnet_core::config::{PlayProfile, SessionConfig};
use turnnet_core::session::{SessionEndReason, SessionState};
use turnnet_sim::{Faults, NodeId, SimWorld};

/// A QUIC connection with a silent peer is given up after this long.
const QUIC_IDLE_MS: u64 = 30_000;

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

/// The first `capable` players (the host is the first) can host; the rest are
/// join-only.
fn mixed(seed: u64, players: u32, capable: usize) -> (SimWorld, Vec<NodeId>) {
    let (mut w, all) = session_with(seed, players, |i| SessionConfig {
        host_capable: i < capable,
        ..SessionConfig::for_profile(PlayProfile::Internet)
    });
    // One Internet heartbeat: everyone has heard who can host.
    w.run_for(5_000);
    (w, all)
}

/// Suspends `who` for `ms`; the others go on, playing one move halfway.
/// After the QUIC idle timeout their links to it break. Returns once the
/// device runs again.
fn suspend(w: &mut SimWorld, all: &[NodeId], who: NodeId, ms: u64) {
    let rest = without(all, &[who]);
    w.freeze(who);
    w.run_for(ms / 2);
    assert!(play(w, rest[0], &[1]).is_ok(), "the others play on");
    w.run_for((ms / 2).min(QUIC_IDLE_MS));
    if ms > QUIC_IDLE_MS {
        w.partition(&[&[who], &rest]);
        w.run_for(ms.saturating_sub(ms / 2 + QUIC_IDLE_MS));
        w.heal();
        w.forget_split();
    }
    w.thaw(who);
}

/// Everyone plays in turn over links that lose, repeat, delay and reorder
/// messages, with join-only players cut off now and then. Every move counts
/// once and the host never changes.
#[test]
fn mixed_sessions_play_through_loss_delay_and_cuts() {
    for players in [2, 4, 8] {
        for capable in [1, players as usize / 2] {
            for seed in seeds(34_000 + capable as u64 * 10, players) {
                let (mut w, all) = mixed(seed, players, capable);
                w.set_latency(80, 60);
                w.set_default_faults(Faults {
                    drop_per_mille: 30,
                    duplicate_per_mille: 30,
                    reorder_per_mille: 50,
                });
                let guest = *all.last().unwrap();
                for round in 0..3 {
                    for n in &all {
                        // A move on an old state is refused; see the last one first.
                        wait_converged(&mut w, &all);
                        // Each lost message costs a 10 s retry, so allow several.
                        let id = submit(&mut w, *n, &[1]);
                        assert!(w.run_until_pred(120_000, |w| result(w, *n, id).is_some()));
                        assert!(
                            matches!(result(&w, *n, id), Some(Ok(_))),
                            "seed {seed} round {round}: {:?}",
                            result(&w, *n, id)
                        );
                    }
                    w.partition(&[&[guest], &without(&all, &[guest])]);
                    w.run_for(4_000);
                    w.heal();
                    w.forget_split();
                    assert!(
                        w.run_until_pred(20_000, |w| state(w, guest)
                            == SessionState::ConnectedClient),
                        "seed {seed} round {round}: {:?}",
                        state(&w, guest)
                    );
                }
                w.clear_faults();
                settle(&mut w, &all);
                wait_converged(&mut w, &all);
                for n in &all {
                    assert_eq!(counter(&w, *n), 3 * u64::from(players), "seed {seed}");
                    assert!(host_changes(&w, *n).is_empty(), "seed {seed}");
                }
            }
        }
    }
}

/// A join-only player suspended for 20 s to 3 min keeps its seat (this game
/// does not remove it) and is back in play within 10 s of its return, with
/// every move it missed. Nobody else is disturbed.
#[test]
fn a_suspended_join_only_player_comes_back() {
    for players in [2, 4, 8] {
        for (k, ms) in [20_000, 45_000, 90_000, 180_000].into_iter().enumerate() {
            for seed in seeds(34_100 + k as u64 * 10, players) {
                let (mut w, all) = mixed(seed, players, 1);
                let (host, guest) = (all[0], *all.last().unwrap());
                let me = pid(&w, guest);
                let epoch = counters(&w, host).2;
                assert!(play(&mut w, guest, &[1]).is_ok());
                suspend(&mut w, &all, guest, ms);
                let back = |w: &SimWorld| {
                    state(w, guest) == SessionState::ConnectedClient && converged(w, &all)
                };
                assert!(
                    w.run_until_pred(10_000, back),
                    "seed {seed} after {ms} ms: {:?}",
                    state(&w, guest)
                );
                assert!(play(&mut w, guest, &[1]).is_ok(), "seed {seed}: it plays");
                wait_converged(&mut w, &all);
                assert_eq!(pid(&w, guest), me, "the same seat");
                for n in &all {
                    assert_eq!(counter(&w, *n), 3, "seed {seed}");
                    assert_eq!(counters(&w, *n).2, epoch, "seed {seed}: membership");
                    assert!(host_changes(&w, *n).is_empty(), "seed {seed}");
                    assert_eq!(ended(&w, *n), None, "seed {seed}");
                }
            }
        }
    }
}

/// The host dies without a word. One of the players who can host takes over,
/// never a join-only one. With nobody left who can, every player gets a clear
/// ending and none hangs: "no player can host" within a minute, or, for a
/// player left alone, "no survivors" once its wait for the host is over.
#[test]
fn only_a_capable_player_replaces_a_dead_host() {
    for players in [2, 4, 8] {
        // Capable survivors: none, one, several.
        for left in [0, 1, 3] {
            if left + 1 > players as usize {
                continue;
            }
            for seed in seeds(34_300 + left as u64 * 10, players) {
                let (mut w, all) = mixed(seed, players, left + 1);
                assert!(play(&mut w, *all.last().unwrap(), &[1]).is_ok());
                wait_converged(&mut w, &all);
                let rest = without(&all, &[all[0]]);
                w.kill_silently(all[0]);
                if left == 0 {
                    // Alone, a player first waits for the host to come back
                    // (C-7): it is told after 23 s and ends a minute later.
                    let (reason, within) = if players == 2 {
                        (SessionEndReason::NoSurvivors, 90_000)
                    } else {
                        (SessionEndReason::NoEligibleHost, 60_000)
                    };
                    if players == 2 {
                        assert!(w.run_until_pred(30_000, |w| state(w, rest[0])
                            == SessionState::Interrupted));
                        assert!(!failures(&w, rest[0]).is_empty(), "the app is told");
                    }
                    assert!(
                        w.run_until_pred(within, |w| rest.iter().all(|n| ended(w, *n).is_some())),
                        "seed {seed} players {players}: {:?}",
                        rest.iter().map(|n| state(&w, *n)).collect::<Vec<_>>()
                    );
                    for n in &rest {
                        assert_eq!(ended(&w, *n), Some(reason), "seed {seed}");
                        assert!(!w.node(*n).core.is_host());
                    }
                    continue;
                }
                if players == 2 {
                    continue; // A lone capable survivor: the migration tests.
                }
                let new = wait_new_host(&mut w, &rest, all[0]);
                assert!(all[1..=left].contains(&new), "seed {seed}: {new:?} hosts");
                assert!(play(&mut w, *rest.last().unwrap(), &[1]).is_ok());
                wait_converged(&mut w, &rest);
                for n in &rest {
                    assert_eq!(counter(&w, *n), 2, "seed {seed}");
                    assert!(conflicts(&w, *n).is_empty(), "seed {seed}");
                }
            }
        }
    }
}

/// The host dies while a join-only player is suspended. On its return the
/// player finds the new host and plays on with it.
#[test]
fn a_player_suspended_through_a_host_change_follows_the_new_host() {
    for players in [4, 8] {
        for (k, ms) in [60_000u64, 150_000].into_iter().enumerate() {
            for seed in seeds(34_500 + k as u64 * 10, players) {
                let (mut w, all) = mixed(seed, players, 2);
                let guest = *all.last().unwrap();
                assert!(play(&mut w, guest, &[1]).is_ok());
                wait_converged(&mut w, &all);
                w.freeze(guest);
                w.kill_silently(all[0]);
                let awake = without(&all, &[all[0], guest]);
                let started = w.now().0;
                w.run_for(QUIC_IDLE_MS);
                w.partition(&[&[guest], &awake]);
                let new = wait_new_host(&mut w, &awake, all[0]);
                assert_eq!(new, all[1], "seed {seed}");
                assert!(play(&mut w, new, &[1]).is_ok());
                let used = w.now().0 - started;
                w.run_for(ms.saturating_sub(used));
                w.heal();
                w.forget_split();
                w.thaw(guest);
                let rest = without(&all, &[all[0]]);
                assert!(
                    w.run_until_pred(10_000, |w| one_host(w, &rest, None) == Some(new)),
                    "seed {seed} after {ms} ms: {:?}",
                    state(&w, guest)
                );
                assert!(play(&mut w, guest, &[1]).is_ok(), "seed {seed}");
                wait_converged(&mut w, &rest);
                for n in &rest {
                    assert_eq!(counter(&w, *n), 3, "seed {seed}");
                    assert!(conflicts(&w, *n).is_empty(), "seed {seed}");
                }
            }
        }
    }
}
