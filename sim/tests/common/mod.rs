//! Shared scenario helpers.
#![allow(dead_code)]

use turnnet_core::config::{ClientOptions, CreateSessionOptions};
use turnnet_core::ids::{ActionId, CommitIndex};
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::session::{
    ActionRejectReason, Command, DiscoveredSession, DiscoveryFilter, JoinRejectReason,
    PeerConnectivity, SessionEndReason, SessionEvent, SessionState,
};
use turnnet_sim::{Counter, NodeId, SimWorld};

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

// ---- actions ----

/// How an action ended on the device that submitted it.
pub type ActionResult = Result<CommitIndex, ActionRejectReason>;

/// Submits `[n]` (a counter move) and returns the action id the core chose.
pub fn submit(w: &mut SimWorld, n: NodeId, payload: &[u8]) -> ActionId {
    let before = w.node(n).game.events.len();
    w.command(
        n,
        Command::SubmitAction {
            payload: payload.to_vec(),
            action_id: None,
        },
    );
    w.node(n).game.events[before..]
        .iter()
        .find_map(|e| match e {
            SessionEvent::ActionSubmitted { action_id } => Some(*action_id),
            _ => None,
        })
        .expect("submit was refused")
}

/// Every result `n` has seen for `id`, in order. Exactly one is expected.
pub fn results(w: &SimWorld, n: NodeId, id: ActionId) -> Vec<ActionResult> {
    w.node(n)
        .game
        .events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::ActionCommitted {
                action_id,
                commit_index,
            } if *action_id == id => Some(Ok(*commit_index)),
            SessionEvent::ActionRejected { action_id, reason } if *action_id == id => {
                Some(Err(*reason))
            }
            _ => None,
        })
        .collect()
}

pub fn result(w: &SimWorld, n: NodeId, id: ActionId) -> Option<ActionResult> {
    results(w, n, id).first().copied()
}

/// Submits and waits for the outcome.
pub fn play(w: &mut SimWorld, n: NodeId, payload: &[u8]) -> ActionResult {
    let id = submit(w, n, payload);
    assert!(
        w.run_until_pred(30_000, |w| result(w, n, id).is_some()),
        "action never resolved"
    );
    result(w, n, id).unwrap()
}

/// The counter value of `n`'s head state.
pub fn counter(w: &SimWorld, n: NodeId) -> u64 {
    Counter::decode(&w.node(n).core.head_state().unwrap().public_state).value
}

/// `(commit_index, state_version, membership_epoch)` of `n`'s head.
pub fn counters(w: &SimWorld, n: NodeId) -> (u64, u64, u64) {
    let i = w.node(n).core.info().unwrap();
    (
        i.commit_index.get(),
        i.state_version.get(),
        i.membership_epoch.get(),
    )
}

/// Whether every node in `nodes` holds the same head commit.
pub fn converged(w: &SimWorld, nodes: &[NodeId]) -> bool {
    let heads: Vec<_> = nodes
        .iter()
        .map(|n| w.node(*n).core.info().map(|i| i.commit_hash))
        .collect();
    heads.windows(2).all(|p| p[0] == p[1])
}

pub fn wait_converged(w: &mut SimWorld, nodes: &[NodeId]) {
    assert!(
        w.run_until_pred(30_000, |w| converged(w, nodes)),
        "nodes did not converge"
    );
}

/// How often `n`'s chain contains `id` (must be 0 or 1).
pub fn times_committed(w: &SimWorld, n: NodeId, id: ActionId) -> usize {
    w.node(n)
        .core
        .commit_chain()
        .unwrap()
        .metas()
        .iter()
        .filter(|m| m.committed_action_id == Some(id))
        .count()
}

// ---- membership ----

pub fn ended(w: &SimWorld, n: NodeId) -> Option<SessionEndReason> {
    w.node(n).game.events.iter().find_map(|e| match e {
        SessionEvent::SessionEnded { reason } => Some(*reason),
        _ => None,
    })
}

// ---- invites ----

/// Creates an invite on the host and returns it as the app would share it.
pub fn invite(w: &mut SimWorld, host: NodeId, opts: InviteOptions) -> TurnNetInvite {
    let before = w.node(host).game.events.len();
    w.command(host, Command::CreateInvite(opts));
    w.node(host).game.events[before..]
        .iter()
        .find_map(|e| match e {
            SessionEvent::InviteCreated(i) => Some(i.clone()),
            _ => None,
        })
        .expect("invite was refused")
}

/// Joins by invite and waits for admission or rejection.
pub fn join_by_invite(
    w: &mut SimWorld,
    client: NodeId,
    inv: TurnNetInvite,
) -> Result<(), JoinRejectReason> {
    w.command(client, Command::JoinInvite(inv));
    assert!(w.run_until_pred(30_000, |w| joined(w, client)
        || rejection(w, client).is_some()));
    rejection(w, client).map_or(Ok(()), Err)
}

// ---- migration ----

pub fn pid(w: &SimWorld, n: NodeId) -> turnnet_core::ids::PeerId {
    w.node(n).core.my_peer_id().unwrap()
}

pub fn term(w: &SimWorld, n: NodeId) -> u64 {
    w.node(n).core.term().unwrap().get()
}

pub fn state(w: &SimWorld, n: NodeId) -> SessionState {
    w.node(n).core.state()
}

/// Like `session_of`, with a config per player (index 0 is the host).
pub fn session_with(
    seed: u64,
    players: u32,
    config: impl Fn(usize) -> turnnet_core::config::SessionConfig,
) -> (SimWorld, Vec<NodeId>) {
    let mut w = SimWorld::new(seed);
    let host = w.add_host_with(host_opts(8), config(0));
    let mut all = vec![host];
    for i in 1..players as usize {
        let c = w.add_client_with(client_opts(), config(i));
        join(&mut w, c);
        all.push(c);
    }
    settle(&mut w, &all);
    // Heartbeats carry `host_capable`; let every peer hear them once.
    w.run_for(turnnet_core::config::SessionConfig::default().heartbeat_interval_ms + 500);
    (w, all)
}

/// Whether every node in `nodes` follows (or is) one host, other than
/// `not`, in one term, and holds its head.
pub fn one_host(w: &SimWorld, nodes: &[NodeId], not: Option<NodeId>) -> Option<NodeId> {
    let host = nodes.iter().copied().find(|n| w.node(*n).core.is_host())?;
    let hosting = matches!(
        state(w, host),
        SessionState::ConnectedHost | SessionState::Hosting
    );
    if Some(host) == not || !hosting {
        return None;
    }
    let (h, t) = (pid(w, host), term(w, host));
    let all = nodes.iter().all(|n| {
        let c = &w.node(*n).core;
        c.current_host() == Some(h)
            && c.term().map(|x| x.get()) == Some(t)
            && (*n == host || c.state() == SessionState::ConnectedClient)
    });
    (all && converged(w, nodes)).then_some(host)
}

/// Waits until the survivors agree on a new host; returns it.
pub fn wait_new_host(w: &mut SimWorld, nodes: &[NodeId], old: NodeId) -> NodeId {
    assert!(
        w.run_until_pred(60_000, |w| one_host(w, nodes, Some(old)).is_some()),
        "no new host; states: {:?}",
        nodes.iter().map(|n| state(w, *n)).collect::<Vec<_>>()
    );
    one_host(w, nodes, Some(old)).unwrap()
}

pub fn host_changes(w: &SimWorld, n: NodeId) -> Vec<(turnnet_core::ids::PeerId, u64)> {
    w.node(n)
        .game
        .events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::HostChanged { host, term } => Some((*host, term.get())),
            _ => None,
        })
        .collect()
}

pub fn conflicts(w: &SimWorld, n: NodeId) -> Vec<turnnet_core::session::ConflictReport> {
    w.node(n)
        .game
        .events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::AuthorityConflict(r) => Some(*r),
            _ => None,
        })
        .collect()
}

pub fn failures(w: &SimWorld, n: NodeId) -> Vec<turnnet_core::session::MigrationFailure> {
    w.node(n)
        .game
        .events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::HostMigrationFailed { reason, .. } => Some(*reason),
            _ => None,
        })
        .collect()
}

pub fn without(nodes: &[NodeId], gone: &[NodeId]) -> Vec<NodeId> {
    nodes
        .iter()
        .copied()
        .filter(|n| !gone.contains(n))
        .collect()
}
