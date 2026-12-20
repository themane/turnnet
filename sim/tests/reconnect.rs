//! Reconnect over cut links, redial, grace periods, lost join answers and
//! lifecycle (plan §7.9, §9 tests 9–10 with redial, C-6, D12, D14).
//!
//! `partition` cuts links (every side gets `LinkDown`); `heal` lets new
//! connections through again. Nothing is restarted here; see `recovery.rs`.

mod common;

use common::*;
use turnnet_core::config::SessionConfig;
use turnnet_core::protocol::MessageType;
use turnnet_core::session::{
    Command, Diagnostic, Lifecycle, PeerConnectivity, SessionEndReason, SessionEvent, SessionState,
};
use turnnet_sim::{NodeId, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

fn count(w: &SimWorld, n: NodeId, f: impl Fn(&SessionEvent) -> bool) -> usize {
    w.node(n).game.events.iter().filter(|e| f(e)).count()
}

fn restored(w: &SimWorld, n: NodeId) -> usize {
    count(w, n, |e| matches!(e, SessionEvent::ConnectionRestored))
}

fn epoch(w: &SimWorld, n: NodeId) -> u64 {
    counters(w, n).2
}

/// Tests 9–10 with real link loss: a member is cut off from everyone for
/// less than the election timeout. It goes `Reconnecting`, stays a member,
/// redials when the network heals, and catches up on what it missed.
#[test]
fn cut_off_member_redials_and_syncs() {
    for players in [2, 4, 8] {
        for seed in seeds(10_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            let me = *nodes.last().unwrap();
            let rest = without(&nodes, &[me]);
            let epoch_before = epoch(&w, host);
            w.partition(&[&[me], &rest]);
            assert!(w.run_until_pred(1_000, |w| state(w, me) == SessionState::Reconnecting));
            assert!(play(&mut w, host, &[2]).is_ok());
            assert!(play(&mut w, host, &[3]).is_ok());
            // Disconnected, not departed (Spec §20).
            assert!(w.node(host).core.roster().unwrap().is_active(pid(&w, me)));
            assert_eq!(epoch(&w, host), epoch_before);
            assert_eq!(counter(&w, me), 0);
            w.run_for(2_000);
            w.heal();
            assert!(
                w.run_until_pred(15_000, |w| state(w, me) == SessionState::ConnectedClient
                    && converged(w, &nodes)),
                "seed {seed}: {:?}",
                state(&w, me)
            );
            settle(&mut w, &nodes);
            assert_eq!(counter(&w, me), 5);
            assert_eq!(restored(&w, me), 1);
            assert_eq!(epoch(&w, me), epoch_before, "no membership change");
            assert!(play(&mut w, me, &[1]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

/// A member cut off past the election timeout finds nobody, goes
/// `Interrupted`, and still comes back when the network heals: the host
/// accepts its reconnect and the election is called off.
#[test]
fn long_cut_off_member_returns_after_interrupted() {
    for players in [3, 4, 8] {
        for seed in seeds(10_100, players) {
            let (mut w, nodes) = session_of(seed, players);
            let me = nodes[1];
            let rest = without(&nodes, &[me]);
            w.partition(&[&[me], &rest]);
            assert!(w.run_until_pred(20_000, |w| state(w, me) == SessionState::Interrupted));
            assert!(play(&mut w, nodes[0], &[4]).is_ok());
            w.heal();
            assert!(
                w.run_until_pred(20_000, |w| one_host(w, &nodes, None).is_some()),
                "seed {seed}: {:?}",
                state(&w, me)
            );
            settle(&mut w, &nodes);
            assert_eq!(counter(&w, me), 4);
            assert_eq!(term(&w, me), 1, "no new term: the host never left");
            assert_eq!(restored(&w, me), 1);
            assert_eq!(ended(&w, me), None);
        }
    }
}

/// Mesh links between members redial too (newer dials older), not only the
/// link to the host.
#[test]
fn member_to_member_link_redials() {
    for players in [3, 4, 8] {
        for seed in seeds(10_200, players) {
            let (mut w, nodes) = session_of(seed, players);
            let (a, b) = (nodes[1], nodes[2]);
            let old_link = w.link_between(b, a).expect("mesh link");
            w.partition(&[&[a], &without(&nodes, &[a])]);
            let seen_down = |w: &SimWorld| {
                w.node(b).core.peers().iter().any(|p| {
                    p.peer_id == pid(w, a) && p.connectivity == Some(PeerConnectivity::Unreachable)
                })
            };
            assert!(w.run_until_pred(1_000, seen_down));
            w.heal();
            settle(&mut w, &nodes);
            let new_link = w.link_between(b, a).expect("redialed");
            assert_ne!(new_link, old_link);
            let peers = w.node(b).core.peers();
            let pa = peers.iter().find(|p| p.peer_id == pid(&w, a)).unwrap();
            assert_eq!(pa.connectivity, Some(PeerConnectivity::Connected));
        }
    }
}

/// Test 19 with cut links (D6): the host is cut off, the others elect a new
/// host, and on heal the old host is dialed, learns the new term and follows.
#[test]
fn old_host_cut_off_returns_and_follows() {
    for players in [3, 4, 8] {
        for seed in seeds(10_300, players) {
            let (mut w, nodes) = session_of(seed, players);
            let old = nodes[0];
            let others = without(&nodes, &[old]);
            w.partition(&[&[old], &others]);
            let new = wait_new_host(&mut w, &others, old);
            assert!(w.node(old).core.is_host());
            assert!(play(&mut w, new, &[1]).is_ok());
            w.heal();
            assert!(
                w.run_until_pred(30_000, |w| one_host(w, &nodes, Some(old)).is_some()),
                "seed {seed}"
            );
            w.forget_split();
            settle(&mut w, &nodes);
            assert_eq!(state(&w, old), SessionState::ConnectedClient);
            assert_eq!(host_changes(&w, old), vec![(pid(&w, new), 2)]);
            assert!(conflicts(&w, old).is_empty());
            assert_eq!(counter(&w, old), 1);
            assert!(play(&mut w, old, &[1]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

/// Test 19 with an orphan tail over cut links (C-13).
#[test]
fn old_host_cut_off_discards_its_unacked_tail() {
    for players in [3, 4, 8] {
        for seed in seeds(10_400, players) {
            let (mut w, nodes) = session_of(seed, players);
            let old = nodes[0];
            let others = without(&nodes, &[old]);
            w.partition(&[&[old], &others]);
            let orphan = submit(&mut w, old, &[5]);
            assert!(matches!(result(&w, old, orphan), Some(Ok(_))));
            let new = wait_new_host(&mut w, &others, old);
            assert!(play(&mut w, new, &[1]).is_ok());
            w.heal();
            assert!(
                w.run_until_pred(30_000, |w| one_host(w, &nodes, Some(old)).is_some()),
                "seed {seed}"
            );
            w.forget_split();
            let discards = w
                .node(old)
                .diagnostics
                .iter()
                .filter(|d| matches!(d, Diagnostic::OrphanTailDiscarded { .. }))
                .count();
            assert_eq!(discards, 1);
            for &n in &nodes {
                assert_eq!(times_committed(&w, n, orphan), 0);
                assert_eq!(counter(&w, n), 1);
            }
        }
    }
}

/// C-6: the host reports a member that stays unreachable past the grace
/// period, once. The member stays in the roster until the app removes it.
#[test]
fn host_reports_grace_expiry_once() {
    for players in [2, 4, 8] {
        for seed in seeds(10_500, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            let gone = nodes[1];
            let grace = SessionConfig::default().reconnect_grace_period_ms;
            w.kill(gone);
            let expired = |w: &SimWorld| {
                count(
                    w,
                    host,
                    |e| matches!(e, SessionEvent::PeerReconnectGraceExpired { peer_id } if *peer_id == pid(w, gone)),
                )
            };
            w.run_for(grace - 2_000);
            assert_eq!(expired(&w), 0, "not before the grace period");
            w.run_for(5_000);
            assert_eq!(expired(&w), 1);
            w.run_for(grace);
            assert_eq!(expired(&w), 1, "once per outage");
            assert!(w.node(host).core.roster().unwrap().is_active(pid(&w, gone)));
            w.command(host, Command::RemovePeer(pid(&w, gone)));
            assert!(!w.node(host).core.roster().unwrap().is_active(pid(&w, gone)));
        }
    }
}

/// C-6: a member that reconnects within the grace period is not reported.
#[test]
fn no_grace_report_when_the_member_returns_in_time() {
    for seed in seeds(10_600, 3) {
        let (mut w, nodes) = session_of(seed, 3);
        let me = nodes[2];
        w.partition(&[&[me], &without(&nodes, &[me])]);
        w.run_for(5_000);
        w.heal();
        settle(&mut w, &nodes);
        w.run_for(SessionConfig::default().reconnect_grace_period_ms + 5_000);
        assert_eq!(
            count(&w, nodes[0], |e| matches!(
                e,
                SessionEvent::PeerReconnectGraceExpired { .. }
            )),
            0
        );
    }
}

/// A member the host removed while it was cut off learns it on reconnect:
/// the host refuses it as `NOT_A_MEMBER` and its session ends `Removed`.
#[test]
fn member_removed_while_away_ends_on_reconnect() {
    for players in [2, 4, 8] {
        for seed in seeds(10_700, players) {
            let (mut w, nodes) = session_of(seed, players);
            let me = *nodes.last().unwrap();
            w.partition(&[&[me], &without(&nodes, &[me])]);
            w.run_for(1_000);
            w.command(nodes[0], Command::RemovePeer(pid(&w, me)));
            w.run_for(1_000);
            w.heal();
            assert!(
                w.run_until_pred(20_000, |w| ended(w, me).is_some()),
                "seed {seed}"
            );
            assert_eq!(ended(&w, me), Some(SessionEndReason::Removed));
        }
    }
}

/// D14: the host's `JOIN_ACCEPT` is lost. The joiner times out and retries
/// with the same candidate id from the same transport; the host sends the
/// same admission again instead of refusing it. No ghost member is left.
#[test]
fn lost_join_accept_is_sent_again() {
    for players in [2, 4, 8] {
        for seed in seeds(10_800, players) {
            let mut w = SimWorld::new(seed);
            let host = w.add_host(host_opts(8));
            let mut nodes = vec![host];
            for _ in 1..players - 1 {
                let c = w.add_client(client_opts());
                join(&mut w, c);
                nodes.push(c);
            }
            let late = w.add_client(client_opts());
            w.drop_next(host, late, MessageType::JoinAccept);
            let d = discover(&mut w, late);
            w.command(late, Command::JoinDiscovered(d));
            assert!(
                w.run_until_pred(60_000, |w| joined(w, late)),
                "seed {seed}: {:?}",
                rejection(&w, late)
            );
            nodes.push(late);
            settle(&mut w, &nodes);
            let roster = w.node(host).core.roster().unwrap();
            assert_eq!(roster.active_count(), players as usize, "no ghost");
            assert_eq!(roster.members().len(), players as usize);
            assert_eq!(
                w.node(late).core.info().unwrap().my_join_order.get(),
                players - 1
            );
            assert_eq!(w.fault_counts().0, 1, "exactly the one accept was dropped");
            assert!(play(&mut w, late, &[1]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

/// D12: a backgrounded member stops being `host_capable`, so the election
/// passes it over; the host keeps hosting while backgrounded.
#[test]
fn background_member_is_not_elected() {
    for players in [3, 4, 8] {
        for seed in seeds(10_900, players) {
            let (mut w, nodes) = session_of(seed, players);
            w.command(nodes[1], Command::SetLifecycle(Lifecycle::Background));
            w.command(nodes[0], Command::SetLifecycle(Lifecycle::Background));
            // Let every member hear the new flags.
            w.run_for(SessionConfig::default().heartbeat_interval_ms + 500);
            assert!(
                play(&mut w, nodes[2], &[1]).is_ok(),
                "backgrounded host still hosts"
            );
            assert!(w.node(nodes[0]).core.is_host());
            let survivors = without(&nodes, &[nodes[0]]);
            w.kill(nodes[0]);
            let new = wait_new_host(&mut w, &survivors, nodes[0]);
            assert_eq!(new, nodes[2], "seed {seed}");
        }
    }
}

/// REL-003: in the background with every link gone, the app hears
/// `SessionInterrupted`; back in the foreground the device reconnects.
#[test]
fn background_link_loss_interrupts_then_reconnects() {
    for players in [2, 4, 8] {
        for seed in seeds(11_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let me = *nodes.last().unwrap();
            let interrupted =
                |w: &SimWorld| count(w, me, |e| matches!(e, SessionEvent::SessionInterrupted));
            w.command(me, Command::SetLifecycle(Lifecycle::Background));
            assert_eq!(interrupted(&w), 0, "links are still up");
            w.partition(&[&[me], &without(&nodes, &[me])]);
            assert!(w.run_until_pred(1_000, |w| interrupted(w) == 1));
            w.run_for(3_000);
            assert_eq!(interrupted(&w), 1, "once");
            w.heal();
            w.command(me, Command::SetLifecycle(Lifecycle::Foreground));
            assert!(
                w.run_until_pred(15_000, |w| state(w, me) == SessionState::ConnectedClient),
                "seed {seed}"
            );
            settle(&mut w, &nodes);
            assert_eq!(restored(&w, me), 1);
        }
    }
}
