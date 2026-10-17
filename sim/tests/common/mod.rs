//! Shared scenario helpers.
#![allow(dead_code)]

use turnnet_core::config::{ClientOptions, CreateSessionOptions};
use turnnet_core::session::{
    Command, DiscoveredSession, DiscoveryFilter, JoinRejectReason, PeerConnectivity, SessionEvent,
    SessionState,
};
use turnnet_sim::{NodeId, SimWorld};

pub const APP: &[u8] = b"dev.turnnet.test/v1";
pub const SEEDS: u64 = 32;

pub fn host_opts(max_players: u32) -> CreateSessionOptions {
    CreateSessionOptions {
        max_players,
        app_id: APP.to_vec(),
        initial_game_state: b"init".to_vec(),
        display_metadata: b"host".to_vec(),
        ..Default::default()
    }
}

pub fn client_opts() -> ClientOptions {
    ClientOptions {
        app_id: APP.to_vec(),
        display_metadata: b"client".to_vec(),
        ..Default::default()
    }
}

pub fn discovered(w: &SimWorld, n: NodeId) -> Vec<DiscoveredSession> {
    w.node(n)
        .game
        .events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::SessionDiscovered(d) => Some(d.clone()),
            _ => None,
        })
        .collect()
}

pub fn rejection(w: &SimWorld, n: NodeId) -> Option<JoinRejectReason> {
    w.node(n).game.events.iter().find_map(|e| match e {
        SessionEvent::JoinRejected { reason } => Some(*reason),
        _ => None,
    })
}

/// Starts discovery on `client` and waits for it to find a session.
pub fn discover(w: &mut SimWorld, client: NodeId) -> DiscoveredSession {
    w.command(client, Command::StartDiscovery(DiscoveryFilter::default()));
    assert!(
        w.run_until_pred(5_000, |w| !discovered(w, client).is_empty()),
        "client never discovered a session"
    );
    discovered(w, client).pop().unwrap()
}

pub fn joined(w: &SimWorld, n: NodeId) -> bool {
    w.node(n).core.state() == SessionState::ConnectedClient
}

/// Joins `client` to the host's session and waits until admitted.
pub fn join(w: &mut SimWorld, client: NodeId) {
    let d = discover(w, client);
    w.command(client, Command::JoinDiscovered(d));
    assert!(
        w.run_until_pred(10_000, |w| joined(w, client)),
        "client was not admitted; rejection: {:?}",
        rejection(w, client)
    );
}

/// A host plus `players - 1` clients, joined one after another, mesh complete.
pub fn session_of(seed: u64, players: u32) -> (SimWorld, Vec<NodeId>) {
    let mut w = SimWorld::new(seed);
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

pub fn fully_connected(w: &SimWorld, nodes: &[NodeId]) -> bool {
    nodes.iter().all(|n| {
        w.node(*n)
            .core
            .peers()
            .iter()
            .filter(|p| p.connectivity.is_some())
            .all(|p| p.connectivity == Some(PeerConnectivity::Connected))
            && w.node(*n).core.peers().len() == nodes.len()
    })
}

/// Waits until every node sees every other node connected.
pub fn settle(w: &mut SimWorld, nodes: &[NodeId]) {
    assert!(
        w.run_until_pred(20_000, |w| fully_connected(w, nodes)),
        "mesh did not complete"
    );
}
