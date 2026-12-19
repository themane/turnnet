//! Invites and join capabilities (Spec §14, C-16).

mod common;

use common::*;
use turnnet_core::config::JoinPolicy;
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::session::{Command, CommandError, Diagnostic, JoinRejectReason};
use turnnet_sim::{NodeId, SimWorld};

fn locked_host(seed: u64, max: u32) -> (SimWorld, NodeId) {
    let mut w = SimWorld::new(seed);
    let mut opts = host_opts(max);
    opts.join_policy = JoinPolicy::RequireCapability;
    let host = w.add_host(opts);
    (w, host)
}

fn last_rejection(w: &SimWorld, n: NodeId) -> Option<CommandError> {
    w.node(n).diagnostics.iter().rev().find_map(|d| match d {
        Diagnostic::CommandRejected(e) => Some(*e),
        _ => None,
    })
}

#[test]
fn invite_admits_its_holder() {
    let (mut w, host) = locked_host(130, 4);
    let inv = invite(&mut w, host, InviteOptions::default());
    // It travels as bytes (QR code, link) and decodes to the same invite.
    let shared = TurnNetInvite::decode(&inv.encode()).unwrap();
    assert_eq!(shared, inv);
    let c = w.add_client(client_opts());
    assert_eq!(join_by_invite(&mut w, c, shared), Ok(()));
    settle(&mut w, &[host, c]);
    let info = w.node(c).core.info().unwrap();
    // Settings came with the accept, not from an advertisement.
    assert_eq!(info.max_players, 4);
    assert_eq!(info.session_id, inv.session_id);
    assert_eq!(w.node(host).core.invite_uses(inv.invite_id), Some(1));
    // A member admitted by invite plays like any other.
    assert!(play(&mut w, c, &[1]).is_ok());
}

#[test]
fn every_invite_admits_several_until_it_runs_out() {
    let (mut w, host) = locked_host(131, 8);
    let inv = invite(
        &mut w,
        host,
        InviteOptions {
            ttl_ms: None,
            max_uses: Some(2),
        },
    );
    let mut members = vec![host];
    for _ in 0..2 {
        let c = w.add_client(client_opts());
        assert_eq!(join_by_invite(&mut w, c, inv.clone()), Ok(()));
        members.push(c);
    }
    let late = w.add_client(client_opts());
    assert_eq!(
        join_by_invite(&mut w, late, inv),
        Err(JoinRejectReason::CapabilityInvalid)
    );
    settle(&mut w, &members);
    assert_eq!(w.node(host).core.info().unwrap().active_players, 3);
}

#[test]
fn expired_invite_is_refused() {
    let (mut w, host) = locked_host(132, 4);
    let inv = invite(
        &mut w,
        host,
        InviteOptions {
            ttl_ms: Some(5_000),
            max_uses: None,
        },
    );
    w.run_for(6_000);
    let c = w.add_client(client_opts());
    assert_eq!(
        join_by_invite(&mut w, c, inv),
        Err(JoinRejectReason::CapabilityExpired)
    );
}

#[test]
fn revoked_invite_is_refused_and_others_still_work() {
    let (mut w, host) = locked_host(133, 4);
    let revoked = invite(&mut w, host, InviteOptions::default());
    let kept = invite(&mut w, host, InviteOptions::default());
    assert_ne!(revoked.capability, kept.capability);
    w.command(host, Command::RevokeInvite(revoked.invite_id));
    let a = w.add_client(client_opts());
    assert_eq!(
        join_by_invite(&mut w, a, revoked),
        Err(JoinRejectReason::CapabilityInvalid)
    );
    let b = w.add_client(client_opts());
    assert_eq!(join_by_invite(&mut w, b, kept), Ok(()));
}

#[test]
fn forged_capability_is_refused() {
    let (mut w, host) = locked_host(134, 4);
    let mut inv = invite(&mut w, host, InviteOptions::default());
    inv.capability = turnnet_core::ids::JoinCapability::from_bytes([0x5a; 32]);
    let c = w.add_client(client_opts());
    assert_eq!(
        join_by_invite(&mut w, c, inv),
        Err(JoinRejectReason::CapabilityInvalid)
    );
}

#[test]
fn capacity_and_joinable_still_apply_to_invites() {
    let (mut w, host) = locked_host(135, 2);
    let inv = invite(&mut w, host, InviteOptions::default());
    let a = w.add_client(client_opts());
    assert_eq!(join_by_invite(&mut w, a, inv.clone()), Ok(()));
    let b = w.add_client(client_opts());
    assert_eq!(
        join_by_invite(&mut w, b, inv.clone()),
        Err(JoinRejectReason::SessionFull)
    );

    let (mut w, host) = locked_host(136, 4);
    let inv = invite(&mut w, host, InviteOptions::default());
    w.command(host, Command::SetJoinable(false));
    let c = w.add_client(client_opts());
    assert_eq!(
        join_by_invite(&mut w, c, inv),
        Err(JoinRejectReason::NotJoinable)
    );
}

#[test]
fn invite_for_another_app_or_protocol_is_refused_locally() {
    let (mut w, host) = locked_host(137, 4);
    let inv = invite(&mut w, host, InviteOptions::default());
    let mut other_app = inv.clone();
    other_app.app_id = b"some.other.game".to_vec();
    let c = w.add_client(client_opts());
    assert_eq!(
        join_by_invite(&mut w, c, other_app),
        Err(JoinRejectReason::AppMismatch)
    );
    let mut future = inv;
    future.protocol_major = 3;
    let d = w.add_client(client_opts());
    assert_eq!(
        join_by_invite(&mut w, d, future),
        Err(JoinRejectReason::ProtocolMismatch)
    );
    assert_eq!(w.node(host).core.info().unwrap().active_players, 1);
}

#[test]
fn open_sessions_ignore_capabilities() {
    let mut w = SimWorld::new(138);
    let host = w.add_host(host_opts(4));
    let inv = invite(&mut w, host, InviteOptions::default());
    let c = w.add_client(client_opts());
    assert_eq!(join_by_invite(&mut w, c, inv.clone()), Ok(()));
    assert_eq!(w.node(host).core.invite_uses(inv.invite_id), Some(0));
}

#[test]
fn only_the_host_manages_invites() {
    let (mut w, host) = locked_host(139, 4);
    let inv = invite(&mut w, host, InviteOptions::default());
    let c = w.add_client(client_opts());
    assert_eq!(join_by_invite(&mut w, c, inv.clone()), Ok(()));
    w.command(c, Command::CreateInvite(InviteOptions::default()));
    assert_eq!(last_rejection(&w, c), Some(CommandError::NotHost));
    w.command(c, Command::RevokeInvite(inv.invite_id));
    assert_eq!(last_rejection(&w, c), Some(CommandError::NotHost));
    w.command(
        host,
        Command::RevokeInvite(turnnet_core::ids::InviteId::from_bytes([0; 16])),
    );
    assert_eq!(last_rejection(&w, host), Some(CommandError::UnknownInvite));
}
