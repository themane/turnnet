//! Continuing a dropped game in a new session (Decisions RES-001, owner
//! decision 2026-12-21: host resume, no wire change).
//!
//! The game is dropped because every device's address changed at once
//! (LAN-009). The host exports a resume blob, ends the old session and hosts
//! a new one from it; the players join again by hand, which is the manual
//! acknowledgement. Nothing resumes by itself.
//!
//! Runs at 2–8 players over several seeds, with loss and duplication on the
//! resumed session's first moves, hidden cards, a host elected after migration, and the refusals.

mod common;

use common::*;
use prost::Message;
use turnnet_core::config::JoinPolicy;
use turnnet_core::protocol::pb;
use turnnet_core::session::{
    Command, RESUME_BLOB_VERSION, ResumeError, ResumedGame, SessionEndReason, SessionState,
};
use turnnet_core::visibility::{StateReplicationPolicy, TrustedFullReplication};
use turnnet_sim::{Faults, HiddenCards, NodeId, PublicPrivatePolicy, Rules, SimPolicy, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

/// Bounds a member's wait for `NoSurvivors` after everyone moved.
const DROP_WAIT_MS: u64 = 140_000;

/// Every device's address changes at once; waits until every member ended.
fn drop_game(w: &mut SimWorld, nodes: &[NodeId], host: NodeId) {
    for n in nodes {
        w.change_route(*n, true);
    }
    let members = without(nodes, &[host]);
    assert!(
        w.run_until_pred(DROP_WAIT_MS, |w| members
            .iter()
            .all(|m| ended(w, *m).is_some())),
        "the members never ended"
    );
}

/// Every player in `nodes` makes one counter move.
fn round(w: &mut SimWorld, nodes: &[NodeId], payload: u8) {
    for n in nodes {
        assert!(play(w, *n, &[payload]).is_ok());
        wait_converged(w, nodes);
    }
}

/// The host ends the old session and hosts a new one from `blob`; `players
/// - 1` new devices join it. Returns the new nodes, host first.
fn resume(
    w: &mut SimWorld,
    old_host: NodeId,
    blob: &[u8],
    players: u32,
    policy: &dyn StateReplicationPolicy,
) -> Vec<NodeId> {
    let resumed = ResumedGame::decode(blob, policy).expect("the blob decodes");
    w.command(old_host, Command::End);
    assert_eq!(state(w, old_host), SessionState::Ended);
    let host = w.add_host(resumed.create_options(b"host".to_vec()));
    let mut all = vec![host];
    for _ in 1..players {
        let c = w.add_client(client_opts());
        join(w, c);
        all.push(c);
    }
    settle(w, &all);
    all
}

#[test]
fn host_resumes_a_dropped_game_in_a_new_session() {
    for players in 2..=8u32 {
        for seed in seeds(80_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            round(&mut w, &nodes, 2);
            let before = counter(&w, host);
            let old_session = w.node(host).core.info().unwrap().session_id;
            let old_head = counters(&w, host);
            let old_seats: Vec<_> = w
                .node(host)
                .core
                .roster()
                .unwrap()
                .active()
                .map(|m| m.peer_id)
                .collect();

            drop_game(&mut w, &nodes, host);
            for m in &nodes[1..] {
                assert_eq!(ended(&w, *m), Some(SessionEndReason::NoSurvivors));
                assert_eq!(w.node(*m).core.export_resume_blob(), None, "seed {seed}");
            }
            let blob = w
                .node(host)
                .core
                .export_resume_blob()
                .expect("host exports");

            let resumed = ResumedGame::decode(&blob, &TrustedFullReplication).unwrap();
            assert_eq!(resumed.previous_session_id, old_session);
            assert_eq!(resumed.previous_host, pid(&w, host));
            assert_eq!(resumed.commit_index.get(), old_head.0);
            assert_eq!(resumed.state_version.get(), old_head.1);
            assert_eq!(resumed.max_players, 8);
            assert_eq!(resumed.join_policy, JoinPolicy::Open);
            let seats: Vec<_> = resumed.seats.iter().map(|s| s.peer_id).collect();
            assert_eq!(seats, old_seats, "seed {seed}: seats in join order");
            assert_eq!(resumed.seats[0].display_metadata, b"host");
            assert!(
                resumed.seats[1..]
                    .iter()
                    .all(|s| s.display_metadata == b"client")
            );

            let new = resume(&mut w, host, &blob, players, &TrustedFullReplication);
            let new_host = new[0];
            assert_ne!(
                w.node(new_host).core.info().unwrap().session_id,
                old_session
            );
            for n in &new {
                assert_eq!(counter(&w, *n), before, "seed {seed}: the state came over");
            }
            round(&mut w, &new, 3);
            assert_eq!(counter(&w, new_host), before + 3 * u64::from(players));
            for n in &new {
                assert!(conflicts(&w, *n).is_empty(), "seed {seed}");
            }
        }
    }
}

/// The first moves of the resumed session run under loss and duplication;
/// every move still commits exactly once. Joins run without raw frame loss,
/// as in every other simulator test: the transport never loses frames inside
/// a link, so loss before admission is not a case the core sees.
#[test]
fn resume_under_loss_and_duplication() {
    for players in [2, 4, 8] {
        let mut faults = (0, 0);
        for seed in seeds(81_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            round(&mut w, &nodes, 1);
            let before = counter(&w, host);
            drop_game(&mut w, &nodes, host);
            let blob = w.node(host).core.export_resume_blob().unwrap();

            let new = resume(&mut w, host, &blob, players, &TrustedFullReplication);
            w.set_default_faults(Faults {
                drop_per_mille: 100,
                duplicate_per_mille: 100,
                reorder_per_mille: 0,
            });
            let mut ids = Vec::new();
            for n in new.iter().chain(&new) {
                let id = submit(&mut w, *n, &[5]);
                assert!(
                    w.run_until_pred(60_000, |w| result(w, *n, id).is_some()),
                    "seed {seed}: a move never resolved"
                );
                assert!(result(&w, *n, id).unwrap().is_ok());
                ids.push((*n, id));
                // One player acts at a time: the next move is made on the
                // state this one produced.
                wait_converged(&mut w, &new);
            }
            let (dropped, duplicated) = w.fault_counts();
            faults = (faults.0 + dropped, faults.1 + duplicated);
            w.clear_faults();
            wait_converged(&mut w, &new);
            for (n, id) in ids {
                assert_eq!(
                    times_committed(&w, new[0], id),
                    1,
                    "seed {seed}: node {n:?}"
                );
            }
            assert_eq!(counter(&w, new[0]), before + 10 * u64::from(players));
        }
        assert!(
            faults.0 > 0 && faults.1 > 0,
            "{players} players: frames were dropped and duplicated: {faults:?}"
        );
    }
}

fn hidden_card(seed: u64, player: usize) -> Vec<u8> {
    format!("SECRET/s{seed}/p{player}/").into_bytes()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Hidden cards: only the host holds every hand, so the blob carries every
/// hand. The new session's joiners have new peer ids, so no old hand is
/// theirs until the game moves it with its own actions; until then nobody
/// receives another player's cards.
#[test]
fn hidden_cards_come_over_and_stay_hidden() {
    for players in [2, 4, 8] {
        for seed in seeds(82_000, players) {
            let mut w = SimWorld::new(seed);
            w.set_default_rules(Rules::HiddenCards);
            w.set_default_policy(SimPolicy::PublicPrivate(PublicPrivatePolicy::with_backups(
                1,
            )));
            let host = w.add_host(host_opts(8));
            let mut nodes = vec![host];
            for _ in 1..players {
                let c = w.add_client(client_opts());
                join(&mut w, c);
                nodes.push(c);
            }
            settle(&mut w, &nodes);
            for (i, n) in nodes.iter().enumerate() {
                assert!(play(&mut w, *n, &hidden_card(seed, i)).is_ok());
                wait_converged(&mut w, &nodes);
            }
            drop_game(&mut w, &nodes, host);
            let blob = w.node(host).core.export_resume_blob().unwrap();

            let policy = PublicPrivatePolicy::with_backups(1);
            let resumed = ResumedGame::decode(&blob, &policy).unwrap();
            let state = HiddenCards::decode(&resumed.game_state);
            assert_eq!(
                state.hands.len(),
                players as usize,
                "seed {seed}: every hand"
            );
            for i in 0..players as usize {
                assert!(contains(&resumed.game_state, &hidden_card(seed, i)));
            }
            assert_eq!(
                ResumedGame::decode(&blob, &TrustedFullReplication),
                Err(ResumeError::PolicyMismatch)
            );

            let new = resume(&mut w, host, &blob, players, &policy);
            let new_state = w.node(new[0]).core.head_state().unwrap().clone();
            for i in 0..players as usize {
                let c = hidden_card(seed, i);
                assert!(
                    contains(new_state.recovery_material.as_deref().unwrap_or(&[]), &c)
                        || contains(&new_state.public_state, &c)
                        || contains(new_state.private_state.as_deref().unwrap_or(&[]), &c),
                    "seed {seed}: the new host lost card {i}"
                );
                for n in &new[1..] {
                    assert!(
                        !w.delivered(*n).iter().any(|d| contains(&d.frame, &c)),
                        "seed {seed}: a joiner received old card {i}"
                    );
                }
            }
        }
    }
}

/// A member elected host after the first host died holds the full state and
/// can export the blob too.
#[test]
fn an_elected_host_can_resume() {
    for players in [3, 4, 8] {
        for seed in seeds(83_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            round(&mut w, &nodes, 1);
            let first = nodes[0];
            w.kill(first);
            let rest = without(&nodes, &[first]);
            let host = wait_new_host(&mut w, &rest, first);
            assert!(play(&mut w, host, &[4]).is_ok());
            wait_converged(&mut w, &rest);
            let before = counter(&w, host);

            drop_game(&mut w, &rest, host);
            let blob = w
                .node(host)
                .core
                .export_resume_blob()
                .expect("elected host exports");
            let resumed = ResumedGame::decode(&blob, &TrustedFullReplication).unwrap();
            assert_eq!(resumed.previous_host, pid(&w, host));
            let new = resume(&mut w, host, &blob, players - 1, &TrustedFullReplication);
            assert_eq!(counter(&w, new[0]), before, "seed {seed}");
            round(&mut w, &new, 1);
        }
    }
}

/// Only the current host of a live session exports, and a damaged or foreign
/// blob is refused.
#[test]
fn refusals() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(84_000 + u64::from(players), players);
        let host = nodes[0];
        round(&mut w, &nodes, 1);
        for m in &nodes[1..] {
            assert_eq!(w.node(*m).core.export_resume_blob(), None, "a member");
        }
        let idle = w.add_client(client_opts());
        assert_eq!(
            w.node(idle).core.export_resume_blob(),
            None,
            "not in a session"
        );
        let good = w.node(host).core.export_resume_blob().unwrap();
        let p = TrustedFullReplication;
        assert!(ResumedGame::decode(&good, &p).is_ok());

        assert_eq!(
            ResumedGame::decode(b"\xff\xff\xff", &p),
            Err(ResumeError::Malformed)
        );
        let edit = |f: &dyn Fn(&mut pb::ResumeBlobV1)| {
            let mut b = pb::ResumeBlobV1::decode(good.as_slice()).unwrap();
            f(&mut b);
            ResumedGame::decode(&b.encode_to_vec(), &p)
        };
        assert_eq!(
            edit(&|b| b.version = RESUME_BLOB_VERSION + 1),
            Err(ResumeError::UnsupportedVersion(RESUME_BLOB_VERSION + 1))
        );
        assert_eq!(
            edit(&|b| b.policy_id += 1),
            Err(ResumeError::PolicyMismatch)
        );
        assert_eq!(
            edit(&|b| b.game_state.push(0)),
            Err(ResumeError::StateHashMismatch)
        );
        assert_eq!(
            edit(&|b| b.logical_state_hash.pop().map(drop).unwrap()),
            Err(ResumeError::Inconsistent("state hash"))
        );
        assert_eq!(
            edit(&|b| b.max_players = 9),
            Err(ResumeError::Inconsistent("max_players"))
        );
        assert_eq!(
            edit(&|b| b.max_players = 1),
            Err(ResumeError::Inconsistent("max_players"))
        );
        assert_eq!(
            edit(&|b| b.play_profile = 0),
            Err(ResumeError::Inconsistent("play profile"))
        );
        assert_eq!(
            edit(&|b| b.seats.clear()),
            Err(ResumeError::Inconsistent("seat count"))
        );
        assert_eq!(
            edit(&|b| b.previous_host_peer_id = vec![7; 16]),
            Err(ResumeError::Inconsistent("host has no seat"))
        );
        assert_eq!(
            edit(&|b| b.seats[0].display_metadata = vec![0; 257]),
            Err(ResumeError::Inconsistent("display metadata"))
        );
        if players > 2 {
            assert_eq!(
                edit(&|b| {
                    let s = b.seats[1].clone();
                    b.seats.push(s);
                }),
                Err(ResumeError::Inconsistent("duplicate seat"))
            );
            assert_eq!(
                edit(&|b| b.seats.swap(1, 2)),
                Err(ResumeError::Inconsistent("seats out of join order"))
            );
        }

        // After the host ends the session there is nothing to export.
        w.command(host, Command::End);
        assert_eq!(w.node(host).core.export_resume_blob(), None, "after End");
    }
}
