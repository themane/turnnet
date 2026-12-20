//! Catching up with missed commits (Spec §55 test 10, plan §7.4).
//!
//! In M4 a member that misses commits while its links stay up catches up
//! through state sync. Redialing a dropped link is in `reconnect.rs`.

mod common;

use common::*;
use turnnet_core::protocol::MessageType;
use turnnet_core::session::{Command, Diagnostic};
use turnnet_sim::{Faults, NodeId, SimWorld};

fn sync_requests(w: &SimWorld, host: NodeId, from: NodeId) -> usize {
    w.delivered(host)
        .iter()
        .filter(|d| d.from == from && d.kind == MessageType::StateSyncRequest)
        .count()
}

/// Test 10: a member that misses commits syncs them, verifies them, and
/// acknowledges the new head.
#[test]
fn member_that_missed_commits_syncs_them() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(110 + u64::from(players), players);
        let (host, lagging) = (nodes[0], nodes[1]);
        w.blackhole(host, lagging);
        for _ in 0..5 {
            assert!(play(&mut w, host, &[1]).is_ok());
        }
        let others: Vec<NodeId> = nodes.iter().copied().filter(|n| *n != lagging).collect();
        wait_converged(&mut w, &others);
        let behind = counters(&w, lagging);
        assert_eq!(behind.1, 0, "lagging member saw nothing");

        w.unblackhole(host, lagging);
        // The next host heartbeat shows a higher head and triggers a sync.
        wait_converged(&mut w, &nodes);
        assert_eq!(counters(&w, lagging), counters(&w, host));
        assert_eq!(counter(&w, lagging), 5);
        assert!(sync_requests(&w, host, lagging) >= 1);

        // The adapter sees the synced head once; earlier commits are skipped.
        let shown: Vec<u64> = w
            .node(lagging)
            .game
            .commits
            .iter()
            .map(|c| c.0.get())
            .collect();
        assert!(shown.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(*shown.last().unwrap(), counters(&w, host).0);

        // The host records the ACK.
        let lag_id = w.node(lagging).core.my_peer_id().unwrap();
        let head = w.node(host).core.info().unwrap().commit_index;
        assert!(w.run_until_pred(5_000, |w| {
            w.node(host)
                .core
                .peers()
                .iter()
                .any(|p| p.peer_id == lag_id && p.acked_through == Some(head))
        }));
    }
}

/// A commit after a missed one arrives as a gap and is filled immediately.
#[test]
fn commit_gap_triggers_an_immediate_sync() {
    let (mut w, nodes) = session_of(120, 3);
    let (host, lagging) = (nodes[0], nodes[2]);
    w.set_latency(20, 0);
    w.blackhole(host, lagging);
    assert!(play(&mut w, host, &[1]).is_ok());
    w.run_for(100);
    w.unblackhole(host, lagging);
    assert!(play(&mut w, host, &[1]).is_ok());
    // Well within one heartbeat interval.
    w.run_for(200);
    assert_eq!(counters(&w, lagging), counters(&w, host));
    assert!(
        w.node(lagging)
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::CommitGap { .. }))
    );
    assert_eq!(sync_requests(&w, host, lagging), 1);
}

/// Membership changes missed during a gap are applied from the synced roster.
#[test]
fn sync_carries_membership_changes() {
    let (mut w, nodes) = session_of(121, 3);
    let (host, lagging, leaver) = (nodes[0], nodes[1], nodes[2]);
    let leaver_id = w.node(leaver).core.my_peer_id().unwrap();
    w.blackhole(host, lagging);
    w.command(leaver, Command::Leave);
    assert!(w.run_until_pred(10_000, |w| ended(w, leaver).is_some()));
    let c = w.add_client(client_opts());
    join(&mut w, c);
    w.unblackhole(host, lagging);
    wait_converged(&mut w, &[host, lagging, c]);
    let roster = w.node(lagging).core.roster().unwrap();
    assert!(!roster.is_active(leaver_id));
    assert!(roster.is_active(w.node(c).core.my_peer_id().unwrap()));
    let events = &w.node(lagging).game.events;
    assert!(events.iter().any(|e| matches!(e,
        turnnet_core::session::SessionEvent::PeerLeft { peer_id, .. } if *peer_id == leaver_id)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, turnnet_core::session::SessionEvent::PeerJoined { .. }))
    );
}

/// A pending action whose commit was missed resolves from the synced chain.
#[test]
fn sync_resolves_pending_actions() {
    let (mut w, nodes) = session_of(122, 2);
    let (host, client) = (nodes[0], nodes[1]);
    w.blackhole(host, client);
    let id = submit(&mut w, client, &[1]);
    w.run_for(1_000);
    assert_eq!(times_committed(&w, host, id), 1);
    w.unblackhole(host, client);
    assert!(w.run_until_pred(10_000, |w| result(w, client, id).is_some()));
    assert!(matches!(result(&w, client, id), Some(Ok(_))));
    assert_eq!(results(&w, client, id).len(), 1);
}

/// Random frame loss on every link: retries and syncs still get every action
/// a single outcome and every member to the same head.
#[test]
fn seed_sweep_under_frame_loss_converges() {
    let mut dropped = 0;
    for seed in 0..SEEDS {
        let players = [2, 4, 8][(seed % 3) as usize];
        let (mut w, nodes) = session_of(2_000 + seed, players);
        w.set_default_faults(Faults {
            drop_per_mille: 150,
            duplicate_per_mille: 50,
            ..Default::default()
        });
        let mut ids = Vec::new();
        for round in 0..3u8 {
            for &n in &nodes {
                ids.push((n, submit(&mut w, n, &[1 + round])));
            }
            w.run_for(1_000);
        }
        let all_resolved = |w: &SimWorld| ids.iter().all(|(n, id)| result(w, *n, *id).is_some());
        assert!(
            w.run_until_pred(120_000, all_resolved),
            "seed {seed}: actions unresolved under loss"
        );
        w.clear_faults();
        wait_converged(&mut w, &nodes);
        dropped += w.fault_counts().0;
        let committed = ids
            .iter()
            .filter(|(n, id)| matches!(result(&w, *n, *id), Some(Ok(_))))
            .count() as u64;
        for &n in &nodes {
            assert_eq!(counters(&w, n).1, committed, "seed {seed}");
            for (sub, id) in &ids {
                assert_eq!(results(&w, *sub, *id).len(), 1, "seed {seed}");
                assert!(times_committed(&w, n, *id) <= 1);
            }
        }
    }
    assert!(
        dropped > SEEDS * 5,
        "the sweep barely lost anything: {dropped}"
    );
}
