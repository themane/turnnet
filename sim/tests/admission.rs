//! Admission control and discovery.

mod common;

use common::*;
use turnnet_core::config::{ClientOptions, JoinPolicy};
use turnnet_core::session::{
    Command, CommandError, Diagnostic, DiscoveryFilter, JoinRejectReason, SessionEvent,
    SessionState,
};
use turnnet_sim::SimWorld;

#[test]
fn ninth_player_is_rejected_at_every_capacity() {
    for max in 2..=8u32 {
        let mut w = SimWorld::new(u64::from(max));
        let host = w.add_host(host_opts(max));
        for _ in 1..max {
            let c = w.add_client(client_opts());
            join(&mut w, c);
        }
        let extra = w.add_client(client_opts());
        // The advertisement already says the session is full.
        let d = discover(&mut w, extra);
        assert!(!d.joinable);
        assert_eq!(d.player_count, max);
        w.command(extra, Command::JoinDiscovered(d));
        assert!(w.run_until_pred(10_000, |w| rejection(w, extra).is_some()));
        assert_eq!(rejection(&w, extra), Some(JoinRejectReason::SessionFull));
        assert_eq!(w.node(extra).core.state(), SessionState::Idle);
        assert_eq!(w.node(host).core.info().unwrap().active_players, max);
        assert_eq!(
            w.node(host).core.info().unwrap().commit_index.get(),
            u64::from(max)
        );
    }
}

#[test]
fn closed_session_refuses_then_accepts_when_reopened() {
    let mut w = SimWorld::new(5);
    let host = w.add_host(host_opts(4));
    w.command(host, Command::SetJoinable(false));
    w.run_for(200);
    let c = w.add_client(client_opts());
    let d = discover(&mut w, c);
    assert!(!d.joinable);
    w.command(c, Command::JoinDiscovered(d));
    assert!(w.run_until_pred(10_000, |w| rejection(w, c).is_some()));
    assert_eq!(rejection(&w, c), Some(JoinRejectReason::NotJoinable));
    // Nothing was committed by the refusal.
    assert_eq!(w.node(host).core.info().unwrap().commit_index.get(), 1);

    w.command(host, Command::SetJoinable(true));
    w.run_for(200);
    w.command(c, Command::StopDiscovery);
    join(&mut w, c);
    assert_eq!(w.node(host).core.info().unwrap().commit_index.get(), 2);
}

#[test]
fn only_the_host_may_change_joinable() {
    let (mut w, nodes) = session_of(2, 2);
    w.command(nodes[1], Command::SetJoinable(false));
    w.run_for(50);
    assert!(
        w.node(nodes[1])
            .diagnostics
            .contains(&Diagnostic::CommandRejected(CommandError::NotHost))
    );
    assert!(w.node(nodes[0]).core.info().unwrap().joinable);
}

#[test]
fn app_id_is_a_version_gate() {
    let mut w = SimWorld::new(9);
    let host = w.add_host(host_opts(4));
    let other = ClientOptions {
        app_id: b"dev.turnnet.other/v1".to_vec(),
        ..client_opts()
    };

    // Discovery filtered by app hides the session.
    let filtered = w.add_client(other.clone());
    w.command(
        filtered,
        Command::StartDiscovery(DiscoveryFilter {
            app_id: Some(other.app_id.clone()),
        }),
    );
    w.run_for(2_000);
    assert!(discovered(&w, filtered).is_empty());

    // An unfiltered client sees it but is refused locally.
    let c = w.add_client(other);
    let d = discover(&mut w, c);
    assert_eq!(d.app_id, APP);
    w.command(c, Command::JoinDiscovered(d.clone()));
    w.run_for(100);
    assert_eq!(rejection(&w, c), Some(JoinRejectReason::AppMismatch));
    assert_eq!(w.node(host).core.info().unwrap().commit_index.get(), 1);

    // A client that lies about the target is refused by the host.
    let liar = w.add_client(ClientOptions {
        app_id: b"dev.turnnet.other/v1".to_vec(),
        ..client_opts()
    });
    let mut forged = d;
    forged.app_id = b"dev.turnnet.other/v1".to_vec();
    w.command(liar, Command::JoinDiscovered(forged));
    assert!(w.run_until_pred(10_000, |w| rejection(w, liar).is_some()));
    assert_eq!(rejection(&w, liar), Some(JoinRejectReason::AppMismatch));
    assert_eq!(w.node(host).core.info().unwrap().active_players, 1);
}

#[test]
fn capability_required_sessions_refuse_joins_without_an_invite() {
    let mut w = SimWorld::new(4);
    let mut opts = host_opts(4);
    opts.join_policy = JoinPolicy::RequireCapability;
    w.add_host(opts);
    let c = w.add_client(client_opts());
    let d = discover(&mut w, c);
    assert!(d.requires_capability);
    w.command(c, Command::JoinDiscovered(d));
    assert!(w.run_until_pred(10_000, |w| rejection(w, c).is_some()));
    assert_eq!(rejection(&w, c), Some(JoinRejectReason::CapabilityRequired));
}

#[test]
fn discovery_reports_a_changing_advertisement_and_loss() {
    let mut w = SimWorld::new(6);
    let host = w.add_host(host_opts(4));
    let c = w.add_client(client_opts());
    let first = discover(&mut w, c);
    assert_eq!(first.player_count, 1);
    assert_eq!(first.host_display_metadata, b"host");

    // Another player joining changes the advertisement; the scanner hears about it.
    let c2 = w.add_client(client_opts());
    join(&mut w, c2);
    assert!(w.run_until_pred(5_000, |w| discovered(w, c).len() >= 2));
    assert_eq!(discovered(&w, c).last().unwrap().player_count, 2);

    w.kill(host);
    assert!(w.run_until_pred(5_000, |w| {
        w.node(c)
            .game
            .events
            .iter()
            .any(|e| matches!(e, SessionEvent::SessionLost { .. }))
    }));
}

#[test]
fn stopping_discovery_returns_to_idle() {
    let mut w = SimWorld::new(8);
    w.add_host(host_opts(4));
    let c = w.add_client(client_opts());
    w.command(c, Command::StartDiscovery(DiscoveryFilter::default()));
    assert_eq!(w.node(c).core.state(), SessionState::Discovering);
    w.command(c, Command::StopDiscovery);
    assert_eq!(w.node(c).core.state(), SessionState::Idle);
    w.run_for(2_000);
    assert!(discovered(&w, c).is_empty());
    w.command(c, Command::StopDiscovery);
    assert!(
        w.node(c)
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::CommandRejected(CommandError::WrongState(_))))
    );
}

#[test]
fn unreachable_host_ends_the_join_after_retries() {
    let mut w = SimWorld::new(10);
    let host = w.add_host(host_opts(4));
    let c = w.add_client(client_opts());
    let d = discover(&mut w, c);
    w.kill(host);
    w.command(c, Command::JoinDiscovered(d));
    assert!(w.run_until_pred(60_000, |w| rejection(w, c).is_some()));
    assert_eq!(rejection(&w, c), Some(JoinRejectReason::Unreachable));
    assert_eq!(w.node(c).core.state(), SessionState::Idle);
}

#[test]
fn silent_host_times_out_the_join() {
    let mut w = SimWorld::new(11);
    let host = w.add_host(host_opts(4));
    let c = w.add_client(client_opts());
    let d = discover(&mut w, c);
    // The host hears the client but its answers vanish.
    w.blackhole(host, c);
    w.command(c, Command::JoinDiscovered(d));
    assert!(w.run_until_pred(120_000, |w| rejection(w, c).is_some()));
    assert_eq!(rejection(&w, c), Some(JoinRejectReason::Timeout));
}
