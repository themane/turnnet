//! Process death and the recovery blob (plan §7.10, §9 tests 26–27, C-7,
//! REC-001..004, D13, D15).
//!
//! `restart_from_blob` kills a node and starts a new one, with a **new**
//! transport identity, from the blob the app last saved.

mod common;

use common::*;
use prost::Message;
use turnnet_core::config::SessionConfig;
use turnnet_core::protocol::pb::{self, envelope::Body};
use turnnet_core::session::{
    ActionRejectReason, Diagnostic, RestoreError, SessionEndReason, SessionEvent, SessionState,
};
use turnnet_sim::{NodeId, PublicPrivatePolicy, SimPolicy, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

fn count(w: &SimWorld, n: NodeId, f: impl Fn(&SessionEvent) -> bool) -> usize {
    w.node(n).game.events.iter().filter(|e| f(e)).count()
}

fn grace() -> u64 {
    SessionConfig::default().reconnect_grace_period_ms
}

fn replace(nodes: &[NodeId], old: NodeId, new: NodeId) -> Vec<NodeId> {
    nodes
        .iter()
        .map(|n| if *n == old { new } else { *n })
        .collect()
}

/// Test 26: a restored member keeps its identity and session context: same
/// `peer_id`, `join_order`, chain and state, no membership change.
/// Test 27: it comes back from a new transport identity; the host rebinds
/// the route (generation 1), tells everyone, and the mesh completes again.
#[test]
fn restored_member_keeps_identity_and_rebinds_route() {
    for players in [2, 4, 8] {
        for seed in seeds(12_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            let me = nodes[1];
            assert!(play(&mut w, me, &[3]).is_ok());
            wait_converged(&mut w, &nodes);
            assert!(w.save_blob(me));
            let before = w.node(me).core.info().unwrap();
            let me2 = w.restart_from_blob(me).expect("restore");
            assert_ne!(me2, me, "new transport identity");
            let after = w.node(me2).core.info().unwrap();
            assert_eq!(after.my_peer_id, before.my_peer_id);
            assert_eq!(after.my_join_order, before.my_join_order);
            assert_eq!(after.session_id, before.session_id);
            assert_eq!(after.commit_hash, before.commit_hash);
            assert_eq!(counter(&w, me2), 3);
            assert_eq!(state(&w, me2), SessionState::Reconnecting);

            let all = replace(&nodes, me, me2);
            settle(&mut w, &all);
            assert!(
                w.run_until_pred(10_000, |w| state(w, me2) == SessionState::ConnectedClient),
                "seed {seed}"
            );
            assert_eq!(
                count(&w, me2, |e| matches!(e, SessionEvent::ConnectionRestored)),
                1
            );
            // Route rebinding, not a new member (REC-004).
            assert_eq!(
                count(&w, host, |e| matches!(
                    e,
                    SessionEvent::PeerRouteChanged { peer_id, route_generation: 1 }
                        if *peer_id == before.my_peer_id
                )),
                1
            );
            assert_eq!(counters(&w, host).2, before.membership_epoch.get());
            assert_eq!(
                w.node(host).core.roster().unwrap().members().len(),
                players as usize
            );
            assert!(play(&mut w, me2, &[1]).is_ok());
            wait_converged(&mut w, &all);
            for &n in &all {
                assert_eq!(counter(&w, n), 4);
            }
        }
    }
}

/// A restored member whose blob is behind catches up: it saved early,
/// the host committed more, then it restarted.
#[test]
fn restored_member_with_an_old_blob_catches_up() {
    for players in [2, 4, 8] {
        for seed in seeds(12_100, players) {
            let (mut w, nodes) = session_of(seed, players);
            let me = *nodes.last().unwrap();
            assert!(w.save_blob(me));
            assert!(play(&mut w, nodes[0], &[2]).is_ok());
            assert!(play(&mut w, nodes[0], &[5]).is_ok());
            wait_converged(&mut w, &nodes);
            let me2 = w.restart_from_blob(me).unwrap();
            assert_eq!(counter(&w, me2), 0);
            let all = replace(&nodes, me, me2);
            wait_converged(&mut w, &all);
            settle(&mut w, &all);
            assert_eq!(counter(&w, me2), 7);
        }
    }
}

/// Exactly-once across process death: an action pending in the blob is
/// re-sent with the same `action_id` after restore, whether or not the host
/// had already committed it.
#[test]
fn pending_action_survives_restart_exactly_once() {
    for committed_before_crash in [false, true] {
        for players in [2, 4, 8] {
            for seed in seeds(12_200, players) {
                let (mut w, nodes) = session_of(seed, players);
                let host = nodes[0];
                let me = nodes[1];
                if committed_before_crash {
                    // The host commits it, but the answer never arrives.
                    w.blackhole(host, me);
                } else {
                    // The action never reaches the host.
                    w.blackhole(me, host);
                }
                let id = submit(&mut w, me, &[4]);
                w.run_for(500);
                assert_eq!(result(&w, me, id), None);
                assert!(w.save_blob(me));
                let me2 = w.restart_from_blob(me).unwrap();
                w.unblackhole(host, me);
                w.unblackhole(me, host);
                assert!(
                    w.run_until_pred(20_000, |w| result(w, me2, id).is_some()),
                    "seed {seed}"
                );
                assert!(matches!(result(&w, me2, id), Some(Ok(_))));
                assert_eq!(results(&w, me2, id).len(), 1);
                let all = replace(&nodes, me, me2);
                wait_converged(&mut w, &all);
                for &n in &all {
                    assert_eq!(times_committed(&w, n, id), 1);
                    assert_eq!(counter(&w, n), 4);
                }
            }
        }
    }
}

/// A former host restarts before the others noticed. It does not resume
/// authority from a possibly stale blob: the members see it return, elect
/// at once (it may win again), and play continues in a new term.
#[test]
fn restarted_host_rejoins_and_a_new_term_starts() {
    for players in [2, 3, 4, 8] {
        for seed in seeds(12_300, players) {
            let (mut w, nodes) = session_of(seed, players);
            let old = nodes[0];
            assert!(play(&mut w, nodes[1], &[2]).is_ok());
            wait_converged(&mut w, &nodes);
            assert!(w.save_blob(old));
            let id = submit(&mut w, nodes[1], &[3]);
            w.run_for(5);
            let back = w.restart_from_blob(old).unwrap();
            assert!(!w.node(back).core.is_host(), "authority is not resumed");
            let all = replace(&nodes, old, back);
            assert!(
                w.run_until_pred(60_000, |w| one_host(w, &all, None).is_some()),
                "seed {seed}: {:?}",
                all.iter().map(|n| state(&w, *n)).collect::<Vec<_>>()
            );
            let h = one_host(&w, &all, None).unwrap();
            assert_eq!(term(&w, h), 2);
            settle(&mut w, &all);
            assert!(w.run_until_pred(20_000, |w| result(w, nodes[1], id).is_some()));
            let value = counter(&w, h);
            assert!(
                value == 2 || value == 5,
                "the in-flight action counts at most once"
            );
            for &n in &all {
                assert!(times_committed(&w, n, id) <= 1);
                assert!(conflicts(&w, n).is_empty());
            }
            assert!(play(&mut w, back, &[1]).is_ok());
            wait_converged(&mut w, &all);
        }
    }
}

/// A former host restarts after the others elected a new host. The members
/// it dials answer `NOT_AUTHORITY` with the new host's route (C-18); it
/// follows the new host and plays on as a member.
#[test]
fn restarted_host_after_migration_follows_the_new_host() {
    for players in [3, 4, 8] {
        for seed in seeds(12_400, players) {
            let (mut w, nodes) = session_of(seed, players);
            let old = nodes[0];
            assert!(w.save_blob(old));
            w.kill(old);
            let survivors = without(&nodes, &[old]);
            let new = wait_new_host(&mut w, &survivors, old);
            assert!(play(&mut w, new, &[6]).is_ok());
            let back = w.restart_from_blob(old).unwrap();
            let all = replace(&nodes, old, back);
            assert!(
                w.run_until_pred(30_000, |w| one_host(w, &all, None) == Some(new)),
                "seed {seed}"
            );
            settle(&mut w, &all);
            assert_eq!(counter(&w, back), 6);
            assert_eq!(w.node(back).core.current_host(), Some(pid(&w, new)));
            // Some member that follows a linked host redirected it (C-18).
            let redirects = survivors
                .iter()
                .filter(|n| **n != new)
                .flat_map(|n| w.node(*n).diagnostics.iter())
                .filter(|d| {
                    matches!(
                        d,
                        Diagnostic::ReconnectRejected {
                            reason: "not authority",
                            ..
                        }
                    )
                })
                .count();
            let pointed = w.delivered(back).iter().any(|d| match &d.body {
                Body::ReconnectReject(r) => {
                    r.reason == pb::ReconnectRejectReason::NotAuthority as i32
                        && r.current_host_peer_id == pid(&w, new).as_bytes()
                        && r.host_route.is_some()
                }
                _ => false,
            });
            assert!(pointed && redirects > 0, "seed {seed}");
            assert!(play(&mut w, back, &[1]).is_ok());
            wait_converged(&mut w, &all);
        }
    }
}

/// C-7: the lone survivor of a 2-player session gives up after the grace
/// period with `NoSurvivors`; its queued action is rejected.
#[test]
fn lone_survivor_ends_after_grace() {
    for seed in seeds(12_500, 2) {
        let (mut w, nodes) = session_of(seed, 2);
        let me = nodes[1];
        w.kill(nodes[0]);
        assert!(w.run_until_pred(30_000, |w| state(w, me) == SessionState::Interrupted));
        let id = submit(&mut w, me, &[1]);
        w.run_for(grace() - 15_000);
        assert_eq!(ended(&w, me), None, "still waiting within the grace period");
        assert!(w.run_until_pred(20_000, |w| ended(w, me).is_some()));
        assert_eq!(ended(&w, me), Some(SessionEndReason::NoSurvivors));
        assert_eq!(
            result(&w, me, id),
            Some(Err(ActionRejectReason::SessionEnded))
        );
    }
}

/// C-7: the lone survivor accepts the host's reconnect within the grace
/// period; the two elect a host for term 2 and the survivor's queued action
/// commits once.
#[test]
fn lone_survivor_accepts_the_restarted_host() {
    for seed in seeds(12_600, 2) {
        let (mut w, nodes) = session_of(seed, 2);
        let (old, me) = (nodes[0], nodes[1]);
        assert!(play(&mut w, me, &[2]).is_ok());
        assert!(w.save_blob(old));
        w.kill(old);
        assert!(w.run_until_pred(30_000, |w| state(w, me) == SessionState::Interrupted));
        let id = submit(&mut w, me, &[3]);
        w.run_for(10_000);
        let back = w.restart_from_blob(old).unwrap();
        let all = [back, me];
        assert!(
            w.run_until_pred(30_000, |w| one_host(w, &all, None).is_some()),
            "seed {seed}: {:?}",
            all.iter().map(|n| state(&w, *n)).collect::<Vec<_>>()
        );
        assert_eq!(term(&w, me), 2);
        assert!(w.run_until_pred(20_000, |w| result(w, me, id).is_some()));
        assert!(
            matches!(result(&w, me, id), Some(Ok(_))),
            "seed {seed}: {:?} host {:?} me {:?}",
            result(&w, me, id),
            one_host(&w, &all, None),
            me
        );
        wait_converged(&mut w, &all);
        assert_eq!(counter(&w, back), 5);
        assert_eq!(ended(&w, me), None);
    }
}

/// A former host that was alone resumes hosting from its blob.
#[test]
fn lone_host_resumes_hosting() {
    let mut w = SimWorld::new(12_700);
    let host = w.add_host(host_opts(4));
    assert!(play(&mut w, host, &[7]).is_ok());
    assert!(w.save_blob(host));
    let back = w.restart_from_blob(host).unwrap();
    assert!(w.node(back).core.is_host());
    assert_eq!(state(&w, back), SessionState::Hosting);
    assert_eq!(counter(&w, back), 7);
    let c = w.add_client(client_opts());
    join(&mut w, c);
    assert!(play(&mut w, c, &[1]).is_ok());
    wait_converged(&mut w, &[back, c]);
}

/// D13 / grace: a restored former host that reaches nobody gives up with
/// `ReconnectFailed` once the grace period ends.
#[test]
fn restored_device_that_reaches_nobody_ends() {
    for players in [2, 4, 8] {
        for seed in seeds(12_800, players) {
            let (mut w, nodes) = session_of(seed, players);
            assert!(w.save_blob(nodes[0]));
            for &n in &nodes {
                w.kill(n);
            }
            let back = w.restart_from_blob(nodes[0]).unwrap();
            w.run_for(grace() - 1_000);
            assert_eq!(ended(&w, back), None);
            assert!(w.run_until_pred(5_000, |w| ended(w, back).is_some()));
            assert_eq!(ended(&w, back), Some(SessionEndReason::ReconnectFailed));
        }
    }
}

/// A restored client that reaches nobody runs an election, finds nobody,
/// and ends with `NoSurvivors` after the grace period (C-7).
#[test]
fn restored_client_that_reaches_nobody_ends() {
    for seed in seeds(12_900, 4) {
        let (mut w, nodes) = session_of(seed, 4);
        assert!(w.save_blob(nodes[2]));
        for &n in &nodes {
            w.kill(n);
        }
        let back = w.restart_from_blob(nodes[2]).unwrap();
        assert!(w.run_until_pred(grace() + 5_000, |w| ended(w, back).is_some()));
        assert_eq!(ended(&w, back), Some(SessionEndReason::NoSurvivors));
    }
}

/// Failure paths: a blob is checked completely before anything is restored.
#[test]
fn bad_blobs_are_refused() {
    let (mut w, nodes) = session_of(13_000, 3);
    let me = nodes[1];
    assert!(w.save_blob(me));
    let good = w.node(me).saved_blob.clone().unwrap();
    let restore = |w: &mut SimWorld, blob: Vec<u8>| {
        let n = w.add_client(client_opts());
        w.kill(n);
        // A dead node of the right policy holds the blob to restore.
        w.set_saved_blob(n, blob);
        w.restart_from_blob(n).err()
    };
    let decoded = pb::RecoveryBlobV1::decode(good.as_slice()).unwrap();

    assert_eq!(
        restore(&mut w, b"not a blob".to_vec()),
        Some(RestoreError::Malformed)
    );
    let mut v2 = decoded.clone();
    v2.version = 2;
    assert_eq!(
        restore(&mut w, v2.encode_to_vec()),
        Some(RestoreError::UnsupportedVersion(2))
    );
    let mut secret = decoded.clone();
    secret.reconnect_secret[0] ^= 1;
    assert_eq!(
        restore(&mut w, secret.encode_to_vec()),
        Some(RestoreError::BadSecret)
    );
    let mut chain = decoded.clone();
    chain.commits[0].commit_hash[0] ^= 1;
    assert_eq!(
        restore(&mut w, chain.encode_to_vec()),
        Some(RestoreError::InvalidChain)
    );
    let mut state = decoded.clone();
    if let Some(s) = state.head_state.as_mut() {
        s.public_state.push(1);
    }
    assert!(matches!(
        restore(&mut w, state.encode_to_vec()),
        Some(RestoreError::Inconsistent(_))
    ));
    let mut stranger = decoded.clone();
    stranger.peer_id = vec![7; 16];
    assert_eq!(
        restore(&mut w, stranger.encode_to_vec()),
        Some(RestoreError::NotAMember)
    );
    // Another state replication policy cannot restore it.
    w.set_default_policy(SimPolicy::PublicPrivate(PublicPrivatePolicy::with_backups(
        1,
    )));
    assert_eq!(restore(&mut w, good), Some(RestoreError::PolicyMismatch));
}

/// No blob without a session, or after the session ended.
#[test]
fn no_blob_without_a_live_session() {
    let (mut w, nodes) = session_of(13_100, 2);
    let idle = w.add_client(client_opts());
    assert!(!w.save_blob(idle));
    w.command(nodes[1], turnnet_core::session::Command::Leave);
    assert!(w.run_until_pred(15_000, |w| ended(w, nodes[1]).is_some()));
    assert!(!w.save_blob(nodes[1]));
}
