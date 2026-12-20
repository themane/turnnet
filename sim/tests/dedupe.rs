//! Message and action dedupe (Spec §55 tests 5–6, §25.4, C-14, C-17).

mod common;

use common::*;
use std::collections::BTreeSet;
use turnnet_core::config::SessionConfig;
use turnnet_core::ids::ActionId;

use turnnet_core::protocol::MessageType;
use turnnet_core::session::{Command, Diagnostic};
use turnnet_sim::{Delivered, Faults};

fn duplicated(w: &turnnet_sim::SimWorld, n: turnnet_sim::NodeId) -> usize {
    w.node(n)
        .diagnostics
        .iter()
        .filter(|d| matches!(d, Diagnostic::DuplicateMessage { .. }))
        .count()
}

/// Test 5: a frame delivered twice carries the same `message_id`; the copy is
/// dropped before it reaches any handler.
#[test]
fn duplicate_message_id_is_ignored() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(30 + u64::from(players), players);
        let host = nodes[0];
        w.set_default_faults(Faults {
            drop_per_mille: 0,
            duplicate_per_mille: 1000,
            ..Default::default()
        });
        let mut ids = Vec::new();
        for &n in &nodes[1..] {
            let id = submit(&mut w, n, &[1]);
            assert!(w.run_until_pred(10_000, |w| result(w, n, id).is_some()));
            assert!(matches!(result(&w, n, id), Some(Ok(_))));
            ids.push((n, id));
            wait_converged(&mut w, &nodes);
        }
        w.run_for(5_000);
        assert!(w.fault_counts().1 > 0);
        // Every copy of a submit was seen and dropped by the host.
        assert!(duplicated(&w, host) >= ids.len());
        // Each action reached the rules once and committed once.
        assert_eq!(w.node(host).game.validate_calls, ids.len() as u64);
        for &n in &nodes {
            assert_eq!(counters(&w, n).1, ids.len() as u64);
            for (sub, id) in &ids {
                assert_eq!(times_committed(&w, n, *id), 1);
                assert_eq!(results(&w, *sub, *id).len(), 1);
            }
            // Commits reached each follower once despite duplicated frames.
            let seen: Vec<u64> = w.node(n).game.commits.iter().map(|c| c.0.get()).collect();
            assert!(seen.windows(2).all(|p| p[0] < p[1]));
        }
    }
}

/// Test 6: the client never hears back, retries with the same `action_id`
/// under new `message_id`s, and the host answers from its chain instead of
/// running the rules again.
#[test]
fn retried_action_id_does_not_double_commit() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(40 + u64::from(players), players);
        let (host, client) = (nodes[0], nodes[1]);
        w.blackhole(host, client);
        let id = submit(&mut w, client, &[1]);
        let timeout = SessionConfig::default().action_response_timeout_ms;
        // Long enough for the first send and two retries.
        w.run_for(timeout * 2 + 1_000);
        assert_eq!(result(&w, client, id), None, "the host's answers are lost");
        assert_eq!(times_committed(&w, host, id), 1);
        assert_eq!(w.node(host).game.validate_calls, 1);
        // The host saw the first send and the retries, each a new message.
        let submits: Vec<&Delivered> = w
            .delivered(host)
            .iter()
            .filter(|d| {
                d.kind == MessageType::ActionSubmit
                    && d.action_id.as_deref() == Some(&id.as_bytes()[..])
            })
            .collect();
        assert!(submits.len() >= 3, "{} submits", submits.len());
        let distinct: BTreeSet<&Vec<u8>> = submits.iter().map(|d| &d.message_id).collect();
        assert_eq!(distinct.len(), submits.len());

        w.unblackhole(host, client);
        assert!(w.run_until_pred(timeout * 2, |w| result(w, client, id).is_some()));
        let Some(Ok(ci)) = result(&w, client, id) else {
            panic!("not committed")
        };
        wait_converged(&mut w, &nodes);
        assert_eq!(w.node(host).game.validate_calls, 1, "rules ran once");
        assert_eq!(
            w.node(host).core.commit_chain().unwrap().action_commit(id),
            Some(ci)
        );
        for &n in &nodes {
            assert_eq!(times_committed(&w, n, id), 1);
            assert_eq!(counters(&w, n).1, 1);
        }
        assert_eq!(results(&w, client, id).len(), 1);
    }
}

/// The same app-chosen `action_id` from a second device is the same logical
/// action: it is reported as committed, not run again.
#[test]
fn reused_action_id_from_another_device_reports_the_existing_commit() {
    let (mut w, nodes) = session_of(50, 3);
    let id = ActionId::from_bytes([0x42; 16]);
    let submit_with = |w: &mut turnnet_sim::SimWorld, n| {
        w.command(
            n,
            Command::SubmitAction {
                payload: vec![1],
                action_id: Some(id),
            },
        )
    };
    submit_with(&mut w, nodes[1]);
    assert!(w.run_until_pred(10_000, |w| result(w, nodes[1], id).is_some()));
    // Before the commit reaches node 2, it submits the same id.
    submit_with(&mut w, nodes[2]);
    assert!(w.run_until_pred(10_000, |w| result(w, nodes[2], id).is_some()));
    let first = result(&w, nodes[1], id);
    assert!(matches!(first, Some(Ok(_))));
    assert_eq!(result(&w, nodes[2], id), first);
    // And again on the host, which already holds it.
    submit_with(&mut w, nodes[0]);
    assert_eq!(result(&w, nodes[0], id), first);
    wait_converged(&mut w, &nodes);
    assert_eq!(w.node(nodes[0]).game.validate_calls, 1);
    for &n in &nodes {
        assert_eq!(times_committed(&w, n, id), 1);
        assert_eq!(counter(&w, n), 1);
    }
}
