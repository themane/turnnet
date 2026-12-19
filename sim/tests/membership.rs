//! Committed membership: disconnects, leaving, removal (Spec §55 tests 9, 11, 31).

mod common;

use common::*;
use turnnet_core::commit::CommitKind;
use turnnet_core::membership::MemberStatus;
use turnnet_core::session::{
    Command, CommandError, Diagnostic, LeaveReason, PeerConnectivity, SessionEndReason,
    SessionEvent, SessionState,
};
use turnnet_sim::{NodeId, SimWorld};

fn left_events(w: &SimWorld, n: NodeId) -> Vec<(turnnet_core::ids::PeerId, LeaveReason)> {
    w.node(n)
        .game
        .events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::PeerLeft { peer_id, reason } => Some((*peer_id, *reason)),
            _ => None,
        })
        .collect()
}

fn status(w: &SimWorld, at: NodeId, of: NodeId) -> Option<MemberStatus> {
    let id = w.node(of).core.my_peer_id()?;
    Some(w.node(at).core.roster()?.get(id)?.status)
}

fn last_rejection(w: &SimWorld, n: NodeId) -> Option<CommandError> {
    w.node(n).diagnostics.iter().rev().find_map(|d| match d {
        Diagnostic::CommandRejected(e) => Some(*e),
        _ => None,
    })
}

/// Test 9: losing a client's link changes connectivity only; it stays a
/// member and the game goes on.
#[test]
fn disconnect_keeps_committed_membership() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(60 + u64::from(players), players);
        let (host, gone) = (nodes[0], nodes[players as usize - 1]);
        let before = counters(&w, host);
        let rest: Vec<NodeId> = nodes.iter().copied().filter(|n| *n != gone).collect();
        w.partition(&[&rest, &[gone]]);
        w.run_for(5_000);
        let gone_id = w.node(gone).core.my_peer_id().unwrap();
        let view = w.node(host).core.peers();
        let entry = view.iter().find(|p| p.peer_id == gone_id).unwrap();
        assert_eq!(entry.connectivity, Some(PeerConnectivity::Unreachable));
        assert_eq!(entry.status, MemberStatus::Active);
        assert_eq!(counters(&w, host), before, "no membership commit");
        assert_eq!(w.node(host).core.info().unwrap().active_players, players);
        // The others keep playing.
        if let Some(&other) = rest.get(1) {
            assert!(play(&mut w, other, &[1]).is_ok());
        }
        assert!(play(&mut w, host, &[1]).is_ok());
        wait_converged(&mut w, &rest);
        assert_eq!(counters(&w, host).2, before.2, "epoch unchanged");
    }
}

/// Test 11: a voluntary leave is one `MEMBER_LEAVE` commit: epoch and commit
/// index +1, state version unchanged, a tombstone in the roster.
#[test]
fn voluntary_leave_advances_epoch_and_commit_index() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(70 + u64::from(players), players);
        let host = nodes[0];
        let leaver = nodes[1];
        let leaver_id = w.node(leaver).core.my_peer_id().unwrap();
        let (ci, sv, epoch) = counters(&w, host);
        w.command(leaver, Command::Leave);
        assert_eq!(w.node(leaver).core.state(), SessionState::Leaving);
        assert!(w.run_until_pred(10_000, |w| ended(w, leaver).is_some()));
        assert_eq!(ended(&w, leaver), Some(SessionEndReason::Left));
        assert_eq!(w.node(leaver).core.state(), SessionState::Ended);

        let rest: Vec<NodeId> = nodes.iter().copied().filter(|n| *n != leaver).collect();
        wait_converged(&mut w, &rest);
        for &n in &rest {
            assert_eq!(counters(&w, n), (ci + 1, sv, epoch + 1));
            let head = w.node(n).core.commit_chain().unwrap().head().clone();
            assert_eq!(head.commit_kind, CommitKind::MemberLeave);
            assert_eq!(head.affected_peer_id, Some(leaver_id));
            assert_eq!(status(&w, n, leaver), Some(MemberStatus::Left));
            assert_eq!(
                left_events(&w, n),
                vec![(leaver_id, LeaveReason::Voluntary)]
            );
            assert!(
                !w.node(n).core.peers().iter().any(|p| p.peer_id == leaver_id
                    && p.connectivity == Some(PeerConnectivity::Connected))
            );
        }
        // The leaver saw the commit that let it go.
        assert_eq!(counters(&w, leaver), (ci + 1, sv, epoch + 1));
        let expected = if players == 2 {
            SessionState::Hosting
        } else {
            SessionState::ConnectedHost
        };
        assert_eq!(w.node(host).core.state(), expected);
        // The ended device refuses further commands.
        w.command(
            leaver,
            Command::SubmitAction {
                payload: vec![1],
                action_id: None,
            },
        );
        assert!(matches!(
            last_rejection(&w, leaver),
            Some(CommandError::WrongState(SessionState::Ended))
        ));
        assert_eq!(w.node(leaver).core.next_deadline(), None);
    }
}

#[test]
fn join_order_is_never_reused_after_a_leave() {
    let (mut w, nodes) = session_of(80, 3);
    let host = nodes[0];
    w.command(nodes[2], Command::Leave);
    assert!(w.run_until_pred(10_000, |w| ended(w, nodes[2]).is_some()));
    let c = w.add_client(client_opts());
    join(&mut w, c);
    let order = w.node(c).core.info().unwrap().my_join_order.get();
    assert_eq!(order, 3, "slot 2 belongs to the tombstone");
    assert_eq!(w.node(host).core.roster().unwrap().members().len(), 4);
    assert_eq!(w.node(host).core.info().unwrap().active_players, 3);
}

/// Test 31: after a removal the game goes on with fewer players.
#[test]
fn game_continues_with_reduced_membership() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(90 + u64::from(players), players);
        let host = nodes[0];
        let removed = nodes[players as usize - 1];
        let removed_id = w.node(removed).core.my_peer_id().unwrap();
        assert!(play(&mut w, removed, &[1]).is_ok());
        wait_converged(&mut w, &nodes);
        let (ci, sv, epoch) = counters(&w, host);

        w.command(host, Command::RemovePeer(removed_id));
        assert!(w.run_until_pred(10_000, |w| ended(w, removed).is_some()));
        assert_eq!(ended(&w, removed), Some(SessionEndReason::Removed));

        let rest: Vec<NodeId> = nodes.iter().copied().filter(|n| *n != removed).collect();
        wait_converged(&mut w, &rest);
        for &n in &rest {
            assert_eq!(counters(&w, n), (ci + 1, sv, epoch + 1));
            assert_eq!(status(&w, n, removed), Some(MemberStatus::Removed));
            assert_eq!(left_events(&w, n), vec![(removed_id, LeaveReason::Removed)]);
            assert_eq!(w.node(n).core.info().unwrap().active_players, players - 1);
        }
        for &n in &rest {
            assert!(play(&mut w, n, &[1]).is_ok());
            wait_converged(&mut w, &rest);
        }
        assert_eq!(counter(&w, host), players as u64);
        // The removed member's history stays; its state froze at removal.
        assert_eq!(counter(&w, removed), 1);
    }
}

#[test]
fn removal_frees_a_slot() {
    let mut w = SimWorld::new(100);
    let host = w.add_host(host_opts(2));
    let a = w.add_client(client_opts());
    join(&mut w, a);
    let a_id = w.node(a).core.my_peer_id().unwrap();
    w.command(host, Command::RemovePeer(a_id));
    assert!(w.run_until_pred(10_000, |w| ended(w, a).is_some()));
    let b = w.add_client(client_opts());
    join(&mut w, b);
    assert_eq!(w.node(host).core.info().unwrap().active_players, 2);
}

#[test]
fn removing_an_unreachable_member_still_commits() {
    let (mut w, nodes) = session_of(101, 3);
    let (host, gone) = (nodes[0], nodes[2]);
    w.partition(&[&[nodes[0], nodes[1]], &[gone]]);
    w.run_for(3_000);
    let gone_id = w.node(gone).core.my_peer_id().unwrap();
    w.command(host, Command::RemovePeer(gone_id));
    wait_converged(&mut w, &nodes[..2]);
    assert_eq!(status(&w, nodes[1], gone), Some(MemberStatus::Removed));
    assert_eq!(ended(&w, gone), None, "it cannot hear about it");
}

#[test]
fn remove_and_leave_are_checked() {
    let (mut w, nodes) = session_of(102, 3);
    let (host, client) = (nodes[0], nodes[1]);
    let other = w.node(nodes[2]).core.my_peer_id().unwrap();
    let host_id = w.node(host).core.my_peer_id().unwrap();

    w.command(client, Command::RemovePeer(other));
    assert_eq!(last_rejection(&w, client), Some(CommandError::NotHost));
    w.command(host, Command::RemovePeer(host_id));
    assert_eq!(last_rejection(&w, host), Some(CommandError::UnknownPeer));
    w.command(
        host,
        Command::RemovePeer(turnnet_core::ids::PeerId::from_bytes([1; 16])),
    );
    assert_eq!(last_rejection(&w, host), Some(CommandError::UnknownPeer));

    // A host with members cannot leave until host transfer exists.
    w.command(host, Command::Leave);
    assert!(matches!(
        last_rejection(&w, host),
        Some(CommandError::Unsupported(_))
    ));
    assert_eq!(w.node(host).core.state(), SessionState::ConnectedHost);

    // An idle device has nothing to leave.
    let idle = w.add_client(client_opts());
    w.command(idle, Command::Leave);
    assert_eq!(
        last_rejection(&w, idle),
        Some(CommandError::WrongState(SessionState::Idle))
    );
}

#[test]
fn a_host_alone_can_leave() {
    let mut w = SimWorld::new(103);
    let host = w.add_host(host_opts(4));
    w.command(host, Command::Leave);
    assert_eq!(ended(&w, host), Some(SessionEndReason::Left));
    // Advertising stopped: nobody can find it.
    let c = w.add_client(client_opts());
    w.command(
        c,
        Command::StartDiscovery(turnnet_core::session::DiscoveryFilter::default()),
    );
    w.run_for(3_000);
    assert!(discovered(&w, c).is_empty());
}

#[test]
fn leaving_without_an_answer_ends_after_the_timeout() {
    let (mut w, nodes) = session_of(104, 2);
    w.blackhole(nodes[1], nodes[0]);
    w.command(nodes[1], Command::Leave);
    let timeout = turnnet_core::config::SessionConfig::default().action_response_timeout_ms;
    w.run_for(timeout - 100);
    assert_eq!(ended(&w, nodes[1]), None);
    w.run_for(200);
    assert_eq!(ended(&w, nodes[1]), Some(SessionEndReason::Left));
    // The host never heard; it still holds the member (C-6: the app removes it).
    let id = w.node(nodes[1]).core.my_peer_id().unwrap();
    assert!(w.node(nodes[0]).core.roster().unwrap().is_active(id));
}

#[test]
fn pending_actions_fail_when_the_session_ends() {
    let (mut w, nodes) = session_of(105, 2);
    // Neither the action nor the leave reaches the host.
    w.blackhole(nodes[1], nodes[0]);
    let id = submit(&mut w, nodes[1], &[1]);
    w.command(nodes[1], Command::Leave);
    assert!(w.run_until_pred(30_000, |w| ended(w, nodes[1]).is_some()));
    assert_eq!(
        results(&w, nodes[1], id),
        vec![Err(turnnet_core::session::ActionRejectReason::SessionEnded)]
    );
    assert_eq!(counter(&w, nodes[0]), 0);
}
