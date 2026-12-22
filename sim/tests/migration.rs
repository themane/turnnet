//! Host migration (plan §7.6–7.7, §9 tests 3, 7, 12–14, 18–19) and graceful
//! host transfer, at 2–8 players over several seeds.

mod common;

use common::*;
use turnnet_core::config::SessionConfig;
use turnnet_core::protocol::MessageType;
use turnnet_core::session::{
    Command, Diagnostic, Lifecycle, MigrationFailure, PeerConnectivity, SessionEndReason,
    SessionEvent, SessionState,
};
use turnnet_sim::{NodeId, SimWorld};

const SEEDS_PER_COUNT: u64 = 4;

/// Long enough for a frame to cross a link (latency 20 ms + jitter 10 ms).
const IN_FLIGHT: u64 = 60;

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..SEEDS_PER_COUNT).map(move |s| base + u64::from(players) * 100 + s)
}

fn kill_host(w: &mut SimWorld, nodes: &[NodeId]) -> (NodeId, Vec<NodeId>) {
    let host = nodes[0];
    w.kill(host);
    (host, without(nodes, &[host]))
}

/// Test 12: the host commits, the commit reaches everyone, then the host
/// dies. The lowest-join-order survivor takes over at term 2 with that
/// commit, and play continues.
#[test]
fn host_dies_right_after_commit_broadcast() {
    for players in [3, 4, 8] {
        for seed in seeds(6_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            assert_eq!(
                play(&mut w, nodes[1], &[1]),
                Ok(turnnet_core::ids::CommitIndex::new(u64::from(players) + 1))
            );
            let id = submit(&mut w, nodes[0], &[1]);
            w.run_for(IN_FLIGHT);
            let (old, survivors) = kill_host(&mut w, &nodes);
            let new = wait_new_host(&mut w, &survivors, old);
            assert_eq!(new, nodes[1], "lowest join order wins (seed {seed})");
            for &n in &survivors {
                assert_eq!(term(&w, n), 2);
                assert_eq!(counter(&w, n), 2, "the last commit survived");
                assert_eq!(times_committed(&w, n, id), 1);
                assert_eq!(
                    host_changes(&w, n),
                    vec![(pid(&w, new), 2)],
                    "exactly one HostChanged"
                );
                assert!(w.node(n).game.events.iter().any(
                    |e| matches!(e, SessionEvent::HostSuspected { host } if *host == pid(&w, old))
                ));
            }
            // The new host commits in its own term; everyone follows.
            let last = *survivors.last().unwrap();
            assert!(play(&mut w, last, &[1]).is_ok());
            wait_converged(&mut w, &survivors);
            for &n in &survivors {
                assert_eq!(counter(&w, n), 3);
                let head = w.node(n).core.commit_chain().unwrap().head().clone();
                assert_eq!((head.term.get(), head.host_peer_id), (2, pid(&w, new)));
            }
        }
    }
}

/// Tests 13–14: peers are behind by different amounts when the host dies.
/// The base is the highest head; the candidate must hold it (D9), so a
/// behind lowest-join-order member is passed over and then catches up.
#[test]
fn latest_base_wins_and_behind_peers_catch_up() {
    for players in [3, 4, 8] {
        for seed in seeds(6_100, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            // nodes[1] misses two commits; on 8 players nodes[3] misses one.
            w.blackhole(host, nodes[1]);
            assert!(play(&mut w, host, &[1]).is_ok());
            if players == 8 {
                w.blackhole(host, nodes[3]);
            }
            assert!(play(&mut w, host, &[1]).is_ok());
            w.run_for(IN_FLIGHT);
            let top = w.node(nodes[2]).core.info().unwrap().commit_index;
            assert!(w.node(nodes[1]).core.info().unwrap().commit_index < top);
            let (old, survivors) = kill_host(&mut w, &nodes);
            let new = wait_new_host(&mut w, &survivors, old);
            assert_eq!(
                new, nodes[2],
                "nodes[1] is behind, so nodes[2] (seed {seed})"
            );
            for &n in &survivors {
                assert_eq!(counter(&w, n), 2, "nobody lost a commit");
                assert!(w.node(n).core.info().unwrap().commit_index >= top);
            }
        }
    }
}

/// Test 18: two migrations in a row keep state and dedupe.
#[test]
fn repeated_migration_preserves_state_and_dedupe() {
    for players in [3, 4, 8] {
        for seed in seeds(6_200, players) {
            let (mut w, nodes) = session_of(seed, players);
            let first = submit(&mut w, nodes[1], &[1]);
            assert!(w.run_until_pred(10_000, |w| result(w, nodes[1], first).is_some()));
            let (old, survivors) = kill_host(&mut w, &nodes);
            let h1 = wait_new_host(&mut w, &survivors, old);
            assert!(play(&mut w, h1, &[2]).is_ok());
            w.run_for(IN_FLIGHT);
            w.kill(h1);
            let rest = without(&survivors, &[h1]);
            if rest.len() < 2 {
                continue; // A lone survivor is C-7 (`recovery.rs`).
            }
            let h2 = wait_new_host(&mut w, &rest, h1);
            assert_eq!(term(&w, h2), 3);
            // Reusing a committed action id reports the original commit.
            let at = result(&w, nodes[1], first).unwrap().unwrap();
            if rest.contains(&nodes[1]) {
                w.command(
                    nodes[1],
                    Command::SubmitAction {
                        payload: vec![9],
                        action_id: Some(first),
                    },
                );
                assert_eq!(results(&w, nodes[1], first), vec![Ok(at), Ok(at)]);
            }
            assert!(play(&mut w, *rest.last().unwrap(), &[4]).is_ok());
            wait_converged(&mut w, &rest);
            for &n in &rest {
                assert_eq!(counter(&w, n), 7);
                assert_eq!(times_committed(&w, n, first), 1);
                let terms: Vec<u64> = host_changes(&w, n).iter().map(|c| c.1).collect();
                assert_eq!(terms, vec![2, 3]);
            }
        }
    }
}

/// Test 7: a member's action is committed by the old host, but the commit
/// never reaches it. After migration it resends the same `action_id` to the
/// new host, which finds it in the chain and does not run the rules again.
#[test]
fn same_action_id_after_migration_does_not_double_commit() {
    for players in [3, 4, 8] {
        for seed in seeds(6_300, players) {
            let (mut w, nodes) = session_of(seed, players);
            let me = *nodes.last().unwrap();
            w.blackhole(nodes[0], me);
            let id = submit(&mut w, me, &[1]);
            w.run_for(500);
            assert_eq!(result(&w, me, id), None);
            assert_eq!(times_committed(&w, nodes[1], id), 1, "others hold it");
            let (old, survivors) = kill_host(&mut w, &nodes);
            let new = wait_new_host(&mut w, &survivors, old);
            assert!(w.run_until_pred(20_000, |w| result(w, me, id).is_some()));
            assert_eq!(results(&w, me, id).len(), 1);
            assert!(matches!(result(&w, me, id), Some(Ok(_))));
            assert_eq!(
                w.node(new).game.validate_calls,
                0,
                "the new host never ran it"
            );
            wait_converged(&mut w, &survivors);
            for &n in &survivors {
                assert_eq!(times_committed(&w, n, id), 1);
                assert_eq!(counter(&w, n), 1);
            }
        }
    }
}

/// An action submitted while the host is dead waits, then goes to the new
/// host once (`HostChanged` reroutes pending actions).
#[test]
fn pending_action_is_rerouted_to_the_new_host() {
    for players in [3, 4, 8] {
        for seed in seeds(6_400, players) {
            let (mut w, nodes) = session_of(seed, players);
            let (old, survivors) = kill_host(&mut w, &nodes);
            let me = *survivors.last().unwrap();
            w.run_for(IN_FLIGHT);
            let id = submit(&mut w, me, &[3]);
            let new = wait_new_host(&mut w, &survivors, old);
            assert!(w.run_until_pred(20_000, |w| result(w, me, id).is_some()));
            assert_eq!(results(&w, me, id).len(), 1);
            assert!(matches!(result(&w, me, id), Some(Ok(_))));
            wait_converged(&mut w, &survivors);
            assert_eq!(counter(&w, new), 3);
        }
    }
}

/// Test 3: a device that joins after migration gets a fresh join order:
/// never one of a member, the departed host's included.
#[test]
fn join_after_migration_gets_fresh_join_order() {
    for players in [3, 4, 7] {
        for seed in seeds(6_500, players) {
            let (mut w, nodes) = session_of(seed, players);
            let (old, survivors) = kill_host(&mut w, &nodes);
            let new = wait_new_host(&mut w, &survivors, old);
            let late = w.add_client(client_opts());
            join(&mut w, late);
            let info = w.node(late).core.info().unwrap();
            let highest = w
                .node(new)
                .core
                .peers()
                .iter()
                .filter(|p| p.peer_id != info.my_peer_id)
                .map(|p| p.join_order)
                .max()
                .unwrap();
            assert!(info.my_join_order > highest, "fresh join order");
            // The host's join order is 0, so the next one is `players`.
            assert_eq!(info.my_join_order.get(), players);
            assert_eq!(info.host, pid(&w, new));
            let mut all = survivors.clone();
            all.push(late);
            wait_converged(&mut w, &all);
            assert!(play(&mut w, late, &[1]).is_ok());
        }
    }
}

/// Test 19: the host is cut off silently (links stay up). The others elect a
/// new host; when the split heals the old host sees the higher term, holds
/// a compatible chain, and follows.
#[test]
fn old_host_returns_and_follows() {
    for players in [3, 4, 8] {
        for seed in seeds(6_600, players) {
            let (mut w, nodes) = session_of(seed, players);
            let old = nodes[0];
            let others = without(&nodes, &[old]);
            w.silent_split(&[&[old], &others]);
            let new = wait_new_host(&mut w, &others, old);
            assert!(w.node(old).core.is_host(), "it still believes it hosts");
            assert_eq!(term(&w, old), 1);
            w.heal();
            assert!(w.run_until_pred(20_000, |w| one_host(w, &nodes, Some(old)).is_some()));
            w.forget_split();
            assert_eq!(state(&w, old), SessionState::ConnectedClient);
            assert_eq!(host_changes(&w, old), vec![(pid(&w, new), 2)]);
            assert!(conflicts(&w, old).is_empty());
            // The returning host is an ordinary member again.
            assert!(play(&mut w, old, &[1]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

/// Test 19 with an orphan tail (C-13): while cut off, the old host commits
/// its own action that nobody else holds. On return it drops that commit,
/// reports `OrphanTailDiscarded`, and adopts the new host's chain.
#[test]
fn old_host_discards_its_unacked_tail() {
    for players in [3, 4, 8] {
        for seed in seeds(6_700, players) {
            let (mut w, nodes) = session_of(seed, players);
            let old = nodes[0];
            let others = without(&nodes, &[old]);
            w.silent_split(&[&[old], &others]);
            let orphan = submit(&mut w, old, &[5]);
            assert!(matches!(result(&w, old, orphan), Some(Ok(_))));
            let new = wait_new_host(&mut w, &others, old);
            assert!(play(&mut w, new, &[1]).is_ok());
            w.heal();
            assert!(w.run_until_pred(20_000, |w| one_host(w, &nodes, Some(old)).is_some()));
            w.forget_split();
            let discards: Vec<_> = w
                .node(old)
                .diagnostics
                .iter()
                .filter(|d| matches!(d, Diagnostic::OrphanTailDiscarded { .. }))
                .collect();
            assert_eq!(discards.len(), 1, "seed {seed}");
            for &n in &nodes {
                assert_eq!(times_committed(&w, n, orphan), 0);
                assert_eq!(counter(&w, n), 1, "only the new host's action counts");
            }
            assert!(conflicts(&w, old).is_empty());
        }
    }
}

/// Lone survivor in M6 (D7): with nobody else reachable it goes
/// `Interrupted`, keeps its state, and queues actions. Ending after the grace
/// period and resuming on a reconnect are tested in `recovery.rs` (M7).
#[test]
fn lone_survivor_is_interrupted() {
    for seed in seeds(6_800, 2) {
        let (mut w, nodes) = session_of(seed, 2);
        assert!(play(&mut w, nodes[1], &[2]).is_ok());
        let (old, survivors) = kill_host(&mut w, &nodes);
        let me = survivors[0];
        assert!(w.run_until_pred(30_000, |w| state(w, me) == SessionState::Interrupted));
        assert!(failures(&w, me).contains(&MigrationFailure::NoReachablePeers));
        assert_eq!(counter(&w, me), 2);
        let id = submit(&mut w, me, &[1]);
        w.run_for(30_000);
        assert_eq!(result(&w, me, id), None, "waits for a host");
        assert_eq!(ended(&w, me), None);
        assert!(!w.node(me).core.is_host());
        let _ = old;
    }
}

// ---- graceful transfer (plan §7.7) ----

/// The host leaves: the next eligible member takes over at term 2, commits
/// the old host's `MEMBER_LEAVE` as its first commit, and play continues.
#[test]
fn host_leave_transfers_authority() {
    for players in [2, 4, 8] {
        for seed in seeds(6_900, players) {
            let (mut w, nodes) = session_of(seed, players);
            assert!(play(&mut w, nodes[1], &[1]).is_ok());
            w.run_for(3_000); // heartbeats carry host_capable
            let old = nodes[0];
            w.command(old, Command::Leave);
            assert!(w.run_until_pred(20_000, |w| ended(w, old).is_some()));
            assert_eq!(ended(&w, old), Some(SessionEndReason::Left));
            let rest = without(&nodes, &[old]);
            let new = rest[0];
            assert!(w.run_until_pred(20_000, |w| one_host(w, &rest, Some(old)) == Some(new)));
            let head = w.node(new).core.commit_chain().unwrap().head().clone();
            assert_eq!(
                head.commit_kind,
                turnnet_core::commit::CommitKind::MemberLeave
            );
            assert_eq!(head.affected_peer_id, Some(pid(&w, old)));
            assert_eq!((head.term.get(), head.host_peer_id), (2, pid(&w, new)));
            for &n in &rest {
                assert_eq!(host_changes(&w, n), vec![(pid(&w, new), 2)]);
                assert!(failures(&w, n).is_empty(), "no election ran");
            }
            assert_eq!(w.node(new).core.info().unwrap().active_players, players - 1);
            if rest.len() > 1 {
                assert!(play(&mut w, *rest.last().unwrap(), &[1]).is_ok());
            } else {
                assert!(play(&mut w, new, &[1]).is_ok());
            }
            wait_converged(&mut w, &rest);
            assert_eq!(counter(&w, new), 2);
        }
    }
}

/// D10: an action sent just as the host hands over is not stale: the board
/// did not change, only the term (and a membership commit).
#[test]
fn action_across_transfer_is_not_stale() {
    for players in [3, 4, 8] {
        for seed in seeds(7_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            w.run_for(3_000);
            let me = *nodes.last().unwrap();
            w.command(nodes[0], Command::Leave);
            let id = submit(&mut w, me, &[1]);
            assert!(w.run_until_pred(30_000, |w| result(w, me, id).is_some()));
            assert!(
                matches!(result(&w, me, id), Some(Ok(_))),
                "{:?}",
                result(&w, me, id)
            );
            let rest = without(&nodes, &[nodes[0]]);
            wait_converged(&mut w, &rest);
            assert_eq!(counter(&w, nodes[1]), 1);
        }
    }
}

/// A host whose members cannot host ends the session for everyone when it
/// leaves.
#[test]
fn host_leave_without_successor_ends_the_session() {
    for players in [2, 4, 8] {
        for seed in seeds(7_100, players) {
            let (mut w, nodes) = session_with(seed, players, |i| SessionConfig {
                host_capable: i == 0,
                ..SessionConfig::default()
            });
            w.command(nodes[0], Command::Leave);
            assert_eq!(ended(&w, nodes[0]), Some(SessionEndReason::Left));
            for &n in &nodes[1..] {
                assert!(w.run_until_pred(5_000, |w| ended(w, n).is_some()));
                assert_eq!(ended(&w, n), Some(SessionEndReason::NoEligibleHost));
            }
        }
    }
}

// ---- HM-020: `host_capable` is known from the join and the reconnect ----

/// Host plus `players - 1` members joined one after another; only the last
/// joiner may host (`last_capable`). Returns right after the last join; the
/// last joiner's heartbeats to the host are dropped.
fn session_until_last_join(seed: u64, players: u32, last_capable: bool) -> (SimWorld, Vec<NodeId>) {
    let mut w = SimWorld::new(seed);
    let host = w.add_host(host_opts(8));
    let mut nodes = vec![host];
    let cannot = SessionConfig {
        host_capable: false,
        ..SessionConfig::default()
    };
    for _ in 2..players {
        let c = w.add_client_with(client_opts(), cannot.clone());
        join(&mut w, c);
        nodes.push(c);
    }
    if players > 2 {
        settle(&mut w, &nodes);
        w.run_for(SessionConfig::default().heartbeat_interval_ms + 500);
    }
    let last = w.add_client_with(
        client_opts(),
        SessionConfig {
            host_capable: last_capable,
            ..SessionConfig::default()
        },
    );
    // No heartbeat of the newcomer reaches the host: only its join can say
    // whether it can host.
    for _ in 0..50 {
        w.drop_next(last, host, MessageType::Heartbeat);
    }
    join(&mut w, last);
    nodes.push(last);
    (w, nodes)
}

/// HM-020: the host leaves right after a member joins, before that member's
/// first heartbeat. The host knows from the join that the newcomer can host,
/// hands over to it, and nobody ends with `NoEligibleHost`.
#[test]
fn host_leave_right_after_join_hands_over_to_the_newcomer() {
    for players in [2, 4, 8] {
        for seed in seeds(7_200, players) {
            let (mut w, nodes) = session_until_last_join(seed, players, true);
            let (old, new) = (nodes[0], *nodes.last().unwrap());
            w.command(old, Command::Leave);
            assert!(w.run_until_pred(20_000, |w| ended(w, old).is_some()));
            assert_eq!(ended(&w, old), Some(SessionEndReason::Left), "seed {seed}");
            let rest = without(&nodes, &[old]);
            assert!(
                w.run_until_pred(30_000, |w| one_host(w, &rest, Some(old)) == Some(new)),
                "seed {seed}: states {:?}, ended {:?}",
                rest.iter().map(|n| state(&w, *n)).collect::<Vec<_>>(),
                rest.iter().map(|n| ended(&w, *n)).collect::<Vec<_>>()
            );
            for &n in &rest {
                assert_eq!(ended(&w, n), None, "seed {seed}");
                assert_eq!(host_changes(&w, n), vec![(pid(&w, new), 2)]);
            }
            assert_eq!(w.node(new).core.info().unwrap().active_players, players - 1);
            assert!(play(&mut w, new, &[1]).is_ok());
            wait_converged(&mut w, &rest);
            assert_eq!(counter(&w, new), 1);
        }
    }
}

/// HM-020, the other way: a newcomer whose join says it cannot host is not
/// taken for a successor before its first heartbeat either.
#[test]
fn host_leave_right_after_a_non_capable_join_ends_the_session() {
    for players in [2, 4, 8] {
        for seed in seeds(7_300, players) {
            let (mut w, nodes) = session_until_last_join(seed, players, false);
            w.command(nodes[0], Command::Leave);
            assert_eq!(ended(&w, nodes[0]), Some(SessionEndReason::Left));
            for &n in &nodes[1..] {
                assert!(w.run_until_pred(5_000, |w| ended(w, n).is_some()));
                assert_eq!(
                    ended(&w, n),
                    Some(SessionEndReason::NoEligibleHost),
                    "seed {seed}"
                );
            }
        }
    }
}

/// HM-020 on reconnect: the only member that can host was in the background
/// (its heartbeats said "not capable"), lost its links, and comes back to
/// the foreground. Its heartbeats to the host are dropped, so only the
/// reconnect's `HELLO` can say it can host again; the host leaves as soon as
/// the link is back.
#[test]
fn host_leave_right_after_reconnect_hands_over() {
    for players in [2, 4, 8] {
        for seed in seeds(7_400, players) {
            let (mut w, nodes) = session_with(seed, players, |i| SessionConfig {
                host_capable: i == 0 || i == players as usize - 1,
                ..SessionConfig::default()
            });
            let (old, me) = (nodes[0], *nodes.last().unwrap());
            w.command(me, Command::SetLifecycle(Lifecycle::Background));
            w.run_for(SessionConfig::default().heartbeat_interval_ms + 500);
            w.partition(&[&[me], &without(&nodes, &[me])]);
            let linked = |w: &SimWorld| {
                w.node(old)
                    .core
                    .peers()
                    .iter()
                    .find(|p| p.peer_id == pid(w, me))
                    .and_then(|p| p.connectivity)
                    == Some(PeerConnectivity::Connected)
            };
            assert!(w.run_until_pred(5_000, |w| !linked(w)));
            // No heartbeat of `me` reaches the host from here on: only the
            // reconnect's `HELLO` can say that `me` can host again.
            for _ in 0..50 {
                w.drop_next(me, old, MessageType::Heartbeat);
            }
            w.heal();
            w.command(me, Command::SetLifecycle(Lifecycle::Foreground));
            assert!(w.run_until_pred(15_000, linked), "seed {seed}");
            w.command(old, Command::Leave);
            assert!(w.run_until_pred(20_000, |w| ended(w, old).is_some()));
            assert_eq!(ended(&w, old), Some(SessionEndReason::Left), "seed {seed}");
            let rest = without(&nodes, &[old]);
            assert!(
                w.run_until_pred(30_000, |w| one_host(w, &rest, Some(old)) == Some(me)),
                "seed {seed}: ended {:?}",
                rest.iter().map(|n| ended(&w, *n)).collect::<Vec<_>>()
            );
            for &n in &rest {
                assert_eq!(ended(&w, n), None, "seed {seed}");
            }
            assert!(play(&mut w, me, &[1]).is_ok());
            wait_converged(&mut w, &rest);
        }
    }
}

/// HM-020 keeps heartbeats in charge: a member that could host when it
/// joined but went to the background since is skipped when the host leaves.
#[test]
fn host_leave_skips_a_member_that_went_to_background() {
    for players in [2, 4, 8] {
        for seed in seeds(7_500, players) {
            let (mut w, nodes) = session_of(seed, players);
            w.command(nodes[1], Command::SetLifecycle(Lifecycle::Background));
            w.run_for(SessionConfig::default().heartbeat_interval_ms + 500);
            let old = nodes[0];
            w.command(old, Command::Leave);
            let rest = without(&nodes, &[old]);
            if players == 2 {
                assert!(w.run_until_pred(5_000, |w| ended(w, nodes[1]).is_some()));
                assert_eq!(ended(&w, nodes[1]), Some(SessionEndReason::NoEligibleHost));
                continue;
            }
            assert!(
                w.run_until_pred(30_000, |w| one_host(w, &rest, Some(old)) == Some(nodes[2])),
                "seed {seed}"
            );
            assert!(!w.node(nodes[1]).core.is_host());
        }
    }
}
