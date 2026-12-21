//! NET-014: the Internet profile heartbeats every 5 s instead of 2 s, and
//! suspects a peer after 21 s and elects after 23 s (3 s later than
//! NET-013's 18 s / 20 s), while link redials keep their own 2 s pace
//! (`redial_interval_ms`). These tests run whole sessions on the Internet
//! profile's default timers (`SessionConfig::for_profile(PlayProfile::Internet)`)
//! and check:
//!
//! - the number of heartbeats, which is the point of the change;
//! - peers stay connected through loss, duplication and reordering;
//! - a silent host is replaced, within the Internet timers;
//! - a path silent for about 20 s from the last message suspects nobody;
//! - redials, and the older member's late redial after five of them
//!   (10 s), are as fast as on the LAN.
//!
//! Every test runs at 2, 4 and 8 players (2 to 8 for the main cases) over
//! several seeds, with the invariant checker on.

mod common;

use common::*;
use turnnet_core::config::{PlayProfile, SessionConfig};
use turnnet_core::protocol::MessageType;
use turnnet_core::session::{PeerConnectivity, SessionEvent};
use turnnet_sim::{Faults, NodeId, SimWorld};

fn internet() -> SessionConfig {
    SessionConfig::for_profile(PlayProfile::Internet)
}

const HEARTBEAT_MS: u64 = 5_000;
const ELECT_AFTER_MS: u64 = 23_000;
const REDIAL_MS: u64 = 2_000;
/// Five redial intervals (REC-013, NET-014).
const LATE_MS: u64 = 5 * REDIAL_MS;

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

/// A session where every device uses the Internet profile's timers.
fn internet_session(seed: u64, players: u32) -> (SimWorld, Vec<NodeId>) {
    let (mut w, all) = session_with(seed, players, |_| internet());
    // `session_with` waits one LAN heartbeat; wait one Internet heartbeat
    // so every peer has heard `host_capable` from every other.
    w.run_for(HEARTBEAT_MS);
    (w, all)
}

/// Heartbeats `n` received in `[from, to)`.
fn heartbeats_in(w: &SimWorld, n: NodeId, from: u64, to: u64) -> usize {
    w.delivered(n)
        .iter()
        .filter(|d| d.kind == MessageType::Heartbeat && (from..to).contains(&d.at.0))
        .count()
}

fn degraded_events(w: &SimWorld, n: NodeId) -> usize {
    w.node(n)
        .game
        .events
        .iter()
        .filter(|e| {
            matches!(
                e,
                SessionEvent::PeerConnectionChanged {
                    connectivity: PeerConnectivity::Degraded,
                    ..
                }
            )
        })
        .count()
}

/// The point of NET-014: idle for a minute, each device hears 12 heartbeats
/// from each other member (one every 5 s), not 30. The LAN keeps 30.
#[test]
fn idle_internet_peers_beat_every_five_seconds_2_to_8() {
    for players in 2..=8 {
        for seed in seeds(14_000, players) {
            let (mut w, all) = internet_session(seed, players);
            let from = w.now().0;
            w.run_for(60_000);
            let others = players as usize - 1;
            for n in &all {
                let got = heartbeats_in(&w, *n, from, from + 60_000);
                assert!(
                    (11 * others..=13 * others).contains(&got),
                    "seed {seed} players {players}: {got} heartbeats in a minute, \
                     want about {}",
                    12 * others
                );
            }
            assert!(fully_connected(&w, &all), "seed {seed}");
        }
    }
}

/// The LAN profile is unchanged: 30 heartbeats a minute from each member.
#[test]
fn idle_lan_peers_still_beat_every_two_seconds() {
    for players in [2, 4, 8] {
        for seed in seeds(14_200, players) {
            let (mut w, all) = session_of(seed, players);
            w.run_for(3_000);
            let from = w.now().0;
            w.run_for(60_000);
            let others = players as usize - 1;
            for n in &all {
                let got = heartbeats_in(&w, *n, from, from + 60_000);
                assert!(
                    (29 * others..=31 * others).contains(&got),
                    "seed {seed} players {players}: {got} heartbeats in a minute"
                );
            }
        }
    }
}

/// Five minutes of play with 5 % loss, 2 % duplicates, 5 % reordering and
/// 40–80 ms latency on every link: nobody is ever suspected, every move is
/// committed once, and no host changes. (Losing the three or four heartbeats
/// in a row that would reach 21 s is rare, but at 8 players and four seeds
/// it would show.)
#[test]
fn slower_heartbeats_survive_lossy_links() {
    for players in [2, 4, 8] {
        for seed in seeds(14_400, players) {
            let (mut w, all) = internet_session(seed, players);
            w.set_latency(40, 40);
            w.set_default_faults(Faults {
                drop_per_mille: 50,
                duplicate_per_mille: 20,
                reorder_per_mille: 50,
            });
            for round in 0..10u64 {
                let mover = all[(round as usize) % all.len()];
                assert!(
                    play(&mut w, mover, &[1]).is_ok(),
                    "seed {seed} players {players} round {round}"
                );
                w.run_for(30_000);
            }
            w.clear_faults();
            wait_converged(&mut w, &all);
            for n in &all {
                assert_eq!(counter(&w, *n), 10, "seed {seed}: every move once");
                assert_eq!(degraded_events(&w, *n), 0, "seed {seed}: suspected");
                assert!(host_changes(&w, *n).is_empty(), "seed {seed}: host changed");
                assert!(conflicts(&w, *n).is_empty(), "seed {seed}: conflict");
            }
        }
    }
}

/// The host dies silently (no link closes, as for a killed process on a
/// real network). The members elect a new host once 23 s have passed
/// without the host, plus the election's own collection window (now one
/// 5 s heartbeat), and play on with it.
#[test]
fn a_silent_host_is_replaced_on_internet_timers_3_to_8() {
    // Two players leave a lone member, which the migration tests cover.
    for players in 3..=8 {
        for seed in seeds(14_600, players) {
            let (mut w, all) = internet_session(seed, players);
            let host = all[0];
            assert!(play(&mut w, host, &[1]).is_ok());
            wait_converged(&mut w, &all);
            let killed = w.now().0;
            w.kill_silently(host);
            let rest = without(&all, &[host]);
            let new_host = wait_new_host(&mut w, &rest, host);
            let took = w.now().0 - killed;
            // The last heartbeat from the host came at most one interval
            // before the kill, so the election starts 18–23 s after it.
            assert!(
                took >= ELECT_AFTER_MS - HEARTBEAT_MS,
                "seed {seed} players {players}: elected after only {took} ms"
            );
            assert!(
                took <= ELECT_AFTER_MS + 3 * HEARTBEAT_MS,
                "seed {seed} players {players}: elected after {took} ms"
            );
            assert!(play(&mut w, new_host, &[1]).is_ok(), "seed {seed}");
            wait_converged(&mut w, &rest);
            for n in &rest {
                assert_eq!(counter(&w, *n), 2, "seed {seed}");
                assert_eq!(host_changes(&w, *n).len(), 1, "seed {seed}");
                assert!(conflicts(&w, *n).is_empty(), "seed {seed}");
            }
        }
    }
}

/// The worst case Docker found for the first NET-014 build: a path goes
/// silent (links stay up, frames vanish, as on a QUIC path Iroh has not
/// given up on) just before the next heartbeat was due, and stays silent for
/// 15.5 s. The member then hears nothing from the host for about 20 s:
/// under the 21 s suspicion, so nobody is even suspected, and no host
/// changes. With NET-013's 18 s it would be suspected. (Iroh's own silent
/// path is tested in Docker, where QUIC holds the messages instead of
/// losing them.)
#[test]
fn a_silent_path_just_before_a_heartbeat_suspects_nobody() {
    for players in [2, 4, 8] {
        for seed in seeds(14_800, players) {
            let (mut w, all) = internet_session(seed, players);
            let host = all[0];
            let m = *all.last().unwrap();
            assert!(play(&mut w, host, &[1]).is_ok());
            wait_converged(&mut w, &all);
            // Just after m hears a heartbeat from the host...
            let from_host = |w: &SimWorld| {
                w.delivered(m)
                    .iter()
                    .filter(|d| d.kind == MessageType::Heartbeat && d.from == host)
                    .count()
            };
            let heard = from_host(&w);
            assert!(w.run_until_pred(10_000, |w| from_host(w) > heard));
            // ...wait until the next one is nearly due, then go silent.
            w.run_for(HEARTBEAT_MS - 500);
            let rest = without(&all, &[m]);
            w.silent_split(&[&[m], &rest]);
            w.run_for(15_500);
            w.heal();
            w.forget_split();
            assert!(
                w.run_until_pred(30_000, |w| fully_connected(w, &all)),
                "seed {seed} players {players}: mesh did not come back"
            );
            assert!(play(&mut w, host, &[1]).is_ok(), "seed {seed}");
            wait_converged(&mut w, &all);
            for n in &all {
                assert_eq!(counter(&w, *n), 2, "seed {seed}");
                assert_eq!(degraded_events(&w, *n), 0, "seed {seed}: suspected");
                assert!(host_changes(&w, *n).is_empty(), "seed {seed}: host changed");
                assert!(conflicts(&w, *n).is_empty(), "seed {seed}: conflict");
            }
        }
    }
}

/// REC-013 on Internet timers: a member that can dial nobody after a short
/// cut is dialed by the older members once five redial intervals (10 s)
/// have passed, as on the LAN, not five 5 s heartbeats (25 s, the first
/// NET-014 build; Docker `rehome` then took up to 60 s). It catches up and
/// plays; no host changes.
#[test]
fn the_late_redial_keeps_its_pace_on_internet_timers() {
    for players in [2, 4, 8] {
        for seed in seeds(15_000, players) {
            let (mut w, all) = internet_session(seed, players);
            let host = all[0];
            let m = *all.last().unwrap();
            assert!(play(&mut w, host, &[1]).is_ok());
            wait_converged(&mut w, &all);
            let rest = without(&all, &[m]);
            w.partition(&[&[m], &rest]);
            w.run_for(2_000);
            for o in &rest {
                w.block_dials(m, *o);
            }
            w.heal();
            w.forget_split();
            let healed = w.now().0;
            assert!(
                w.run_until_pred(40_000, |w| fully_connected(w, &all)),
                "seed {seed} players {players}: the blocked member was never linked again"
            );
            let back = w.now().0 - healed;
            // The cut counts toward the late redial; then one to four
            // intervals of retry spacing at most.
            assert!(
                back >= LATE_MS - 2_000 - REDIAL_MS,
                "seed {seed} players {players}: linked after only {back} ms"
            );
            assert!(
                back <= LATE_MS + 4 * REDIAL_MS,
                "seed {seed} players {players}: linked only {back} ms after the heal"
            );
            wait_converged(&mut w, &all);
            assert!(play(&mut w, m, &[1]).is_ok(), "seed {seed}: it plays again");
            wait_converged(&mut w, &all);
            for n in &all {
                assert_eq!(counter(&w, *n), 2, "seed {seed}");
                assert!(host_changes(&w, *n).is_empty(), "seed {seed}: host changed");
            }
        }
    }
}
