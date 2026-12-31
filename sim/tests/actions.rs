//! Action submission and commits (Spec §55 test 4, §25).

mod common;

use common::*;
use turnnet_core::commit::CommitKind;
use turnnet_core::config::{SessionConfig, StaleActionPolicy};
use turnnet_core::ids::ActionId;
use turnnet_core::session::{ActionRejectReason, Command, CommandError, Diagnostic, SessionEvent};
use turnnet_sim::{Rules, SimWorld, reason};

/// Test 4: every accepted action moves `state_version` and `commit_index` by
/// exactly one, everywhere, and leaves `membership_epoch` alone.
#[test]
fn accepted_action_advances_state_version_and_commit_index_once() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(u64::from(players), players);
        for (i, &n) in nodes.iter().enumerate() {
            let (ci, sv, epoch) = counters(&w, nodes[0]);
            let r = play(&mut w, n, &[1]);
            assert_eq!(r.map(|c| c.get()), Ok(ci + 1), "player {i}");
            wait_converged(&mut w, &nodes);
            for &m in &nodes {
                assert_eq!(counters(&w, m), (ci + 1, sv + 1, epoch));
                assert_eq!(counter(&w, m), i as u64 + 1);
            }
        }
        let host = nodes[0];
        let head = w.node(host).core.commit_chain().unwrap().head().clone();
        assert_eq!(head.commit_kind, CommitKind::GameAction);
        assert!(head.committed_action_id.is_some());
    }
}

#[test]
fn every_device_sees_each_commit_once_in_order() {
    let (mut w, nodes) = session_of(11, 4);
    for &n in &nodes {
        submit(&mut w, n, &[2]);
    }
    w.run_for(10_000);
    wait_converged(&mut w, &nodes);
    for &n in &nodes {
        let seen: Vec<u64> = w.node(n).game.commits.iter().map(|c| c.0.get()).collect();
        assert!(seen.windows(2).all(|p| p[0] < p[1]), "{seen:?}");
        let head = w.node(n).core.info().unwrap().commit_index.get();
        assert_eq!(*seen.last().unwrap(), head);
    }
}

#[test]
fn submitter_learns_the_commit_index() {
    let (mut w, nodes) = session_of(12, 3);
    let id = submit(&mut w, nodes[2], &[1]);
    assert!(w.run_until_pred(10_000, |w| result(w, nodes[2], id).is_some()));
    let Ok(ci) = result(&w, nodes[2], id).unwrap() else {
        panic!("rejected")
    };
    let meta = w
        .node(nodes[0])
        .core
        .commit_chain()
        .unwrap()
        .get(ci)
        .cloned();
    assert_eq!(meta.unwrap().committed_action_id, Some(id));
    // Only the submitter is told about its action.
    assert!(results(&w, nodes[1], id).is_empty());
}

#[test]
fn host_actions_take_the_same_path_synchronously() {
    let (mut w, nodes) = session_of(13, 2);
    let host = nodes[0];
    let id = submit(&mut w, host, &[5]);
    // Committed inside the same `handle` call.
    assert!(matches!(result(&w, host, id), Some(Ok(_))));
    wait_converged(&mut w, &nodes);
    assert_eq!(counter(&w, nodes[1]), 5);

    // A host alone plays too.
    let mut w = SimWorld::new(14);
    let solo = w.add_host(host_opts(4));
    assert!(play(&mut w, solo, &[3]).is_ok());
    assert_eq!(counter(&w, solo), 3);
}

#[test]
fn game_rejection_commits_nothing() {
    let (mut w, nodes) = session_of(15, 3);
    let before = counters(&w, nodes[0]);
    assert_eq!(
        play(&mut w, nodes[1], &[0]),
        Err(ActionRejectReason::GameRules {
            code: reason::BAD_MOVE
        })
    );
    assert_eq!(
        play(&mut w, nodes[0], &[]),
        Err(ActionRejectReason::GameRules {
            code: reason::BAD_MOVE
        })
    );
    w.run_for(5_000);
    for &n in &nodes {
        assert_eq!(counters(&w, n), before);
    }
}

#[test]
fn turn_order_rules_reject_out_of_turn_moves() {
    let mut w = SimWorld::new(16);
    w.set_default_rules(Rules::Alternating);
    let (mut w, nodes) = {
        let host = w.add_host(host_opts(4));
        let c = w.add_client(client_opts());
        join(&mut w, c);
        settle(&mut w, &[host, c]);
        (w, vec![host, c])
    };
    assert!(play(&mut w, nodes[1], &[1]).is_ok());
    assert_eq!(
        play(&mut w, nodes[1], &[1]),
        Err(ActionRejectReason::GameRules {
            code: reason::NOT_YOUR_TURN
        })
    );
    assert_eq!(play(&mut w, nodes[0], &[1]).map(|_| ()), Ok(()));
    // The host's move commits at once; let it reach the client before it moves.
    wait_converged(&mut w, &nodes);
    assert_eq!(play(&mut w, nodes[1], &[1]).map(|_| ()), Ok(()));
    wait_converged(&mut w, &nodes);
    assert_eq!(counter(&w, nodes[0]), 3);
}

/// Two players act on the same state version: under the default policy the
/// second one is stale (C-8).
#[test]
fn concurrent_actions_on_the_same_state_are_stale_by_default() {
    let (mut w, nodes) = session_of(17, 3);
    let a = submit(&mut w, nodes[1], &[1]);
    let b = submit(&mut w, nodes[2], &[1]);
    assert!(
        w.run_until_pred(10_000, |w| result(w, nodes[1], a).is_some()
            && result(w, nodes[2], b).is_some())
    );
    let outcomes = [result(&w, nodes[1], a), result(&w, nodes[2], b)];
    assert_eq!(
        outcomes.iter().filter(|r| matches!(r, Some(Ok(_)))).count(),
        1
    );
    assert!(outcomes.contains(&Some(Err(ActionRejectReason::StaleContext))));
    wait_converged(&mut w, &nodes);
    assert_eq!(counter(&w, nodes[0]), 1);
}

#[test]
fn advisory_policy_commits_concurrent_actions() {
    let config = SessionConfig {
        stale_action_policy: StaleActionPolicy::Advisory,
        ..SessionConfig::default()
    };
    let mut w = SimWorld::new(18);
    let host = w.add_host_with(host_opts(4), config.clone());
    let mut nodes = vec![host];
    for _ in 0..2 {
        let c = w.add_client_with(client_opts(), config.clone());
        join(&mut w, c);
        nodes.push(c);
    }
    settle(&mut w, &nodes);
    let a = submit(&mut w, nodes[1], &[1]);
    let b = submit(&mut w, nodes[2], &[1]);
    assert!(
        w.run_until_pred(10_000, |w| result(w, nodes[1], a).is_some()
            && result(w, nodes[2], b).is_some())
    );
    assert!(matches!(result(&w, nodes[1], a), Some(Ok(_))));
    assert!(matches!(result(&w, nodes[2], b), Some(Ok(_))));
    wait_converged(&mut w, &nodes);
    assert_eq!(counter(&w, nodes[0]), 2);
}

#[test]
fn oversized_payload_is_rejected_locally() {
    let (mut w, nodes) = session_of(19, 2);
    let max = SessionConfig::default().max_action_payload;
    let id = submit(&mut w, nodes[1], &vec![1; max + 1]);
    assert_eq!(
        result(&w, nodes[1], id),
        Some(Err(ActionRejectReason::PayloadTooLarge))
    );
    assert_eq!(w.node(nodes[0]).game.validate_calls, 0);
}

/// A member's action travels in one 64 KiB control message with its envelope.
/// One that fits reaches the rules; one that does not is refused at once,
/// where it used to wait for ever (M35). The host sends itself nothing.
#[test]
fn a_member_action_that_cannot_be_sent_is_refused_not_lost() {
    let fits = SessionConfig::default().max_control_message_bytes - 512;
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(190 + u64::from(players), players);
        let member = *nodes.last().unwrap();
        // The counter's rules refuse it, so it did reach the host.
        assert_eq!(
            play(&mut w, member, &vec![1; fits]),
            Err(ActionRejectReason::GameRules {
                code: reason::BAD_MOVE
            })
        );
        for len in [fits + 1, 64 * 1024] {
            let id = submit(&mut w, member, &vec![1; len]);
            assert_eq!(
                result(&w, member, id),
                Some(Err(ActionRejectReason::PayloadTooLarge)),
                "{len} bytes"
            );
        }
        // Nothing is left pending, and play goes on.
        assert!(play(&mut w, member, &[1]).is_ok());
    }
}

#[test]
fn submit_needs_a_session_and_a_free_action_id() {
    let mut w = SimWorld::new(20);
    w.add_host(host_opts(4));
    let idle = w.add_client(client_opts());
    w.command(
        idle,
        Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        },
    );
    assert!(matches!(
        w.node(idle).diagnostics.last(),
        Some(Diagnostic::CommandRejected(CommandError::WrongState(_)))
    ));

    let (mut w, nodes) = session_of(21, 2);
    let id = ActionId::from_bytes([9; 16]);
    w.set_faults(
        nodes[1],
        nodes[0],
        turnnet_sim::Faults {
            drop_per_mille: 1000,
            duplicate_per_mille: 0,
            ..Default::default()
        },
    );
    let cmd = Command::SubmitAction {
        payload: vec![1],
        action_id: Some(id),
    };
    w.command(nodes[1], cmd.clone());
    w.command(nodes[1], cmd);
    assert!(matches!(
        w.node(nodes[1]).diagnostics.last(),
        Some(Diagnostic::CommandRejected(CommandError::ActionPending))
    ));
    let submitted = w
        .node(nodes[1])
        .game
        .events
        .iter()
        .filter(|e| matches!(e, SessionEvent::ActionSubmitted { .. }))
        .count();
    assert_eq!(submitted, 1);
}

/// Concurrent play from every player over many seeds: everyone converges and
/// every action resolves exactly once.
#[test]
fn seed_sweep_concurrent_play_converges() {
    for seed in 0..SEEDS {
        let players = [2, 4, 8][(seed % 3) as usize];
        let (mut w, nodes) = session_of(1_000 + seed, players);
        let mut ids = Vec::new();
        for round in 0..3 {
            for &n in &nodes {
                ids.push((n, submit(&mut w, n, &[1 + round])));
            }
            w.run_for(300);
        }
        assert!(
            w.run_until_pred(60_000, |w| ids
                .iter()
                .all(|(n, id)| result(w, *n, *id).is_some())),
            "seed {seed}: actions unresolved"
        );
        wait_converged(&mut w, &nodes);
        let committed = ids
            .iter()
            .filter(|(n, id)| matches!(result(&w, *n, *id), Some(Ok(_))))
            .count() as u64;
        for &n in &nodes {
            assert_eq!(counters(&w, n).1, committed, "seed {seed}");
            for (sub, id) in &ids {
                assert_eq!(results(&w, *sub, *id).len(), 1);
                assert!(times_committed(&w, n, *id) <= 1);
            }
        }
    }
}
