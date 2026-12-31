//! Hidden information (Spec §55 tests 28–30, plan §4.4).
//!
//! `PublicPrivatePolicy` gives every player the public state and its own hand,
//! and gives the full state as recovery material to the first `backups`
//! members by join order. Those members, and only those, are
//! migration-eligible. Election itself is M6; here eligibility is checked
//! through the committed eligible set, heartbeats and reconstruction (D3).

mod common;

use common::*;
use turnnet_core::commit::CommitMeta;
use turnnet_core::hash;
use turnnet_core::ids::PeerId;
use turnnet_core::protocol::pb::envelope::Body;
use turnnet_core::session::{Command, Diagnostic, JoinRejectReason};
use turnnet_core::state::{RepresentationKind, StateRepresentation};
use turnnet_core::visibility::{
    CommitContext, ReconstructError, StateReplicationPolicy, TrustedFullReplication,
};
use turnnet_sim::{HiddenCards, NodeId, PublicPrivatePolicy, Rules, SimPolicy, SimWorld};

/// Seeds per player count. The full sweep is M8.
const HIDDEN_SEEDS: u64 = 4;

fn hidden_world(seed: u64, policy: PublicPrivatePolicy) -> SimWorld {
    let mut w = SimWorld::new(seed);
    w.set_default_rules(Rules::HiddenCards);
    w.set_default_policy(SimPolicy::PublicPrivate(policy));
    w
}

/// A hidden-card session of `players`, mesh complete.
fn hidden_session(seed: u64, players: u32, backups: usize) -> (SimWorld, Vec<NodeId>) {
    let mut w = hidden_world(seed, PublicPrivatePolicy::with_backups(backups));
    let host = w.add_host(host_opts(8));
    let mut all = vec![host];
    for _ in 1..players {
        let c = w.add_client(client_opts());
        join(&mut w, c);
        all.push(c);
    }
    settle(&mut w, &all);
    (w, all)
}

fn card(seed: u64, player: usize, round: u32) -> Vec<u8> {
    format!("SECRET/s{seed}/p{player}/r{round}/").into_bytes()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn peer(w: &SimWorld, n: NodeId) -> PeerId {
    w.node(n).core.my_peer_id().unwrap()
}

fn head_meta(w: &SimWorld, n: NodeId) -> CommitMeta {
    w.node(n).core.commit_chain().unwrap().head().clone()
}

fn head_rep(w: &SimWorld, n: NodeId) -> StateRepresentation {
    w.node(n).core.head_state().unwrap().clone()
}

/// Every player in `nodes` draws one card per round. Each move waits for the
/// previous one to reach everyone, so no move is stale.
fn deal(w: &mut SimWorld, nodes: &[NodeId], seed: u64, rounds: std::ops::Range<u32>) {
    for r in rounds {
        for (i, n) in nodes.iter().enumerate() {
            let res = play(w, *n, &card(seed, i, r));
            assert!(res.is_ok(), "player {i} round {r}: {res:?}");
            wait_converged(w, nodes);
        }
    }
}

fn ctx_of(w: &SimWorld, n: NodeId) -> CommitContext {
    let m = head_meta(w, n);
    CommitContext {
        session_id: m.session_id,
        term: m.term,
        commit_index: m.commit_index,
        state_version: m.state_version,
        membership_epoch: m.membership_epoch,
        active_peers: w
            .node(n)
            .core
            .roster()
            .unwrap()
            .active()
            .map(|m| m.peer_id)
            .collect(),
        // Everyone in these games can host.
        host_capable_peers: w
            .node(n)
            .core
            .roster()
            .unwrap()
            .active()
            .map(|m| m.peer_id)
            .collect(),
    }
}

/// The `migration_eligible` flag of the last heartbeat `from` sent to `to`.
fn last_heartbeat_eligible(w: &SimWorld, to: NodeId, from: NodeId) -> Option<bool> {
    w.delivered(to).iter().rev().find_map(|d| match &d.body {
        Body::Heartbeat(h) if d.from == from => Some(h.migration_eligible),
        _ => None,
    })
}

/// Asserts that nothing `viewer` received holds a card of anyone but itself.
fn assert_sees_only_own_cards(
    w: &SimWorld,
    nodes: &[NodeId],
    viewer: usize,
    seed: u64,
    rounds: u32,
) {
    let delivered = w.delivered(nodes[viewer]);
    for owner in (0..nodes.len()).filter(|o| *o != viewer) {
        for r in 0..rounds {
            let c = card(seed, owner, r);
            assert!(
                !delivered.iter().any(|d| contains(&d.frame, &c)),
                "player {viewer} received player {owner}'s card from round {r}"
            );
        }
    }
}

/// Test 28: a player's hand travels only to that player and to the host. With
/// one backup (the host), no other member ever receives another player's
/// cards, through commits, join acceptance or state sync.
#[test]
fn private_payloads_reach_only_authorized_recipients() {
    for players in [2u32, 4, 8] {
        for s in 0..HIDDEN_SEEDS {
            let seed = 2800 + u64::from(players) * 100 + s;
            let (mut w, mut nodes) = hidden_session(seed, players, 1);
            let host = nodes[0];

            // One member misses the deal and must catch up by state sync.
            let lagging = nodes[1];
            w.blackhole(host, lagging);
            deal(&mut w, &nodes[..1], seed, 0..1);
            w.unblackhole(host, lagging);
            wait_converged(&mut w, &nodes);
            deal(&mut w, &nodes, seed, 1..3);

            // A late joiner is admitted with cards already dealt (when the
            // session has room).
            if players < 8 {
                let late = w.add_client(client_opts());
                join(&mut w, late);
                nodes.push(late);
                settle(&mut w, &nodes);
                wait_converged(&mut w, &nodes);
            }

            let auth = HiddenCards::decode(
                &head_rep(&w, host)
                    .recovery_material
                    .expect("the host is the backup"),
            );
            for (i, n) in nodes.iter().enumerate().skip(1) {
                assert_sees_only_own_cards(&w, &nodes, i, seed, 3);
                let rep = head_rep(&w, *n);
                assert_eq!(rep.kind, RepresentationKind::PublicPrivate);
                assert_eq!(rep.recovery_material, None, "player {i} is not a backup");
                assert_eq!(rep.public_state, auth.public());
                assert_eq!(
                    rep.private_state.as_deref(),
                    Some(&auth.hand(peer(&w, *n))[..])
                );
            }
            // Positive control: each player holds its own cards. Only the
            // host played round 0.
            for (i, n) in nodes.iter().enumerate().take(players as usize) {
                let hand = head_rep(&w, *n).private_state.unwrap();
                let first = if *n == host { 0 } else { 1 };
                for r in first..3 {
                    assert!(
                        contains(&hand, &card(seed, i, r)),
                        "player {i} lacks its card r{r}"
                    );
                }
            }
            assert!(
                w.delivered(lagging)
                    .iter()
                    .any(|d| matches!(d.body, Body::StateSyncResponse(_))),
                "the lagging member never synced"
            );
        }
    }
}

/// Test 29: every member holds the same commit but a different representation,
/// and each one's verification and ACK succeed.
#[test]
fn representation_hashes_differ_for_the_same_commit() {
    for players in [2u32, 4, 8] {
        for s in 0..HIDDEN_SEEDS {
            let seed = 2900 + u64::from(players) * 100 + s;
            let (mut w, nodes) = hidden_session(seed, players, 1);
            deal(&mut w, &nodes, seed, 0..1);

            let host = nodes[0];
            let meta = head_meta(&w, host);
            let reps: Vec<StateRepresentation> = nodes.iter().map(|n| head_rep(&w, *n)).collect();
            for n in &nodes {
                let m = head_meta(&w, *n);
                assert_eq!(m.commit_hash, meta.commit_hash);
                assert_eq!(m.logical_state_hash, meta.logical_state_hash);
            }
            for (i, a) in reps.iter().enumerate() {
                assert!(a.hash_is_valid());
                for b in &reps[i + 1..] {
                    assert_ne!(a.representation_hash, b.representation_hash);
                }
            }
            // No follower can recompute the logical state hash; they took it
            // as metadata.
            for r in &reps[1..] {
                assert_ne!(
                    hash::logical_state_hash(&r.public_state),
                    meta.logical_state_hash
                );
            }
            // The host recorded everyone's ACK of the head.
            assert!(w.run_until_pred(5_000, |w| {
                w.node(host)
                    .core
                    .peers()
                    .iter()
                    .filter(|p| !p.is_host)
                    .all(|p| p.acked_through == Some(meta.commit_index))
            }));
            for n in &nodes {
                assert!(
                    !w.node(*n)
                        .diagnostics
                        .iter()
                        .any(|d| matches!(d, Diagnostic::InvalidCommit { .. })),
                    "a member refused a hidden-state commit"
                );
            }
        }
    }

    // Contrast: under trusted full replication every member holds the same bytes.
    let (mut w, nodes) = session_of(2999, 4);
    assert!(play(&mut w, nodes[0], &[1]).is_ok());
    wait_converged(&mut w, &nodes);
    let h = head_rep(&w, nodes[0]).representation_hash;
    assert!(
        nodes
            .iter()
            .all(|n| head_rep(&w, *n).representation_hash == h)
    );
}

/// Test 30: exactly the members that receive recovery material are listed as
/// migration-eligible, can rebuild the state, and say so in heartbeats. When a
/// backup leaves, eligibility moves to the next member by join order.
#[test]
fn migration_eligibility_follows_recovery_capability() {
    for players in [3u32, 4, 8] {
        let seed = 3000 + u64::from(players);
        let (mut w, nodes) = hidden_session(seed, players, 2);
        deal(&mut w, &nodes, seed, 0..1);
        let policy = PublicPrivatePolicy::with_backups(2);

        let check = |w: &SimWorld, live: &[NodeId], backups: &[NodeId]| {
            let meta = head_meta(w, live[0]);
            let mut want: Vec<PeerId> = backups.iter().map(|n| peer(w, *n)).collect();
            want.sort_unstable();
            assert_eq!(meta.migration_eligible_peers, want);
            assert!(meta.eligibility_digest_is_valid());
            for n in live {
                let rep = head_rep(w, *n);
                let rebuilt = policy.reconstruct_authoritative_state(&rep, &ctx_of(w, *n));
                if backups.contains(n) {
                    let auth = rebuilt.expect("a backup can rebuild the state");
                    assert_eq!(hash::logical_state_hash(&auth), meta.logical_state_hash);
                } else {
                    assert_eq!(rebuilt, Err(ReconstructError::Insufficient));
                    assert_eq!(rep.recovery_material, None);
                }
            }
        };
        let heartbeats_agree = |w: &SimWorld, live: &[NodeId], backups: &[NodeId]| {
            live.iter().all(|from| {
                let to = if *from == live[0] { live[1] } else { live[0] };
                last_heartbeat_eligible(w, to, *from) == Some(backups.contains(from))
            })
        };

        check(&w, &nodes, &nodes[..2]);
        assert!(w.run_until_pred(10_000, |w| heartbeats_agree(w, &nodes, &nodes[..2])));

        // The second backup leaves; the next member by join order takes its place.
        w.command(nodes[1], Command::Leave);
        let live: Vec<NodeId> = nodes.iter().copied().filter(|n| *n != nodes[1]).collect();
        assert!(w.run_until_pred(10_000, |w| ended(w, nodes[1]).is_some()));
        wait_converged(&mut w, &live);
        let backups = [live[0], live[1]];
        check(&w, &live, &backups);
        assert!(w.run_until_pred(10_000, |w| heartbeats_agree(w, &live, &backups)));
        // A newly eligible member really holds the state, not just the flag.
        let auth = HiddenCards::decode(&head_rep(&w, live[1]).recovery_material.unwrap());
        assert_eq!(auth.moves, u64::from(players));
    }
}

/// A host whose policy lists a member as eligible without giving it recovery
/// material refuses to commit, so the join fails instead of producing a commit
/// the member would reject.
#[test]
fn host_refuses_a_policy_whose_eligibility_has_no_material() {
    let mut w = hidden_world(
        3100,
        PublicPrivatePolicy {
            overclaim: true,
            ..PublicPrivatePolicy::with_backups(1)
        },
    );
    let host = w.add_host(host_opts(4));
    let c = w.add_client(client_opts());
    let d = discover(&mut w, c);
    w.command(c, Command::JoinDiscovered(d));
    assert!(w.run_until_pred(10_000, |w| rejection(w, c).is_some()));
    assert_eq!(rejection(&w, c), Some(JoinRejectReason::NotJoinable));
    assert!(w.node(host).diagnostics.iter().any(|d| matches!(
        d,
        Diagnostic::HostCommitFailed { detail } if detail.contains("migration-eligible")
    )));
    assert_eq!(w.node(host).core.info().unwrap().active_players, 1);
}

/// A device running a different replication policy cannot join.
#[test]
fn join_with_a_different_policy_is_rejected() {
    let mut w = hidden_world(3200, PublicPrivatePolicy::with_backups(1));
    let host = w.add_host(host_opts(4));
    w.set_default_policy(SimPolicy::TrustedFull);
    let c = w.add_client(client_opts());
    let d = discover(&mut w, c);
    w.command(c, Command::JoinDiscovered(d));
    assert!(w.run_until_pred(10_000, |w| rejection(w, c).is_some()));
    assert_eq!(rejection(&w, c), Some(JoinRejectReason::PolicyMismatch));
    assert_eq!(w.node(host).core.info().unwrap().active_players, 1);
    assert_eq!(
        TrustedFullReplication.policy_id(),
        turnnet_core::visibility::TRUSTED_FULL_REPLICATION_ID
    );
}
