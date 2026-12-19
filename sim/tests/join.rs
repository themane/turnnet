//! Plan tests 1–2: create + join, with epoch and commit index advancing,
//! at every player count from 2 to 8, over a seed sweep.

mod common;

use common::*;
use turnnet_core::commit::CommitKind;
use turnnet_core::session::{Command, SessionEvent, SessionState};
use turnnet_sim::SimWorld;

fn assert_consistent(w: &SimWorld, nodes: &[turnnet_sim::NodeId], players: u32) {
    let host = w.node(nodes[0]);
    let hi = host.core.info().unwrap();
    assert_eq!(
        hi.commit_index.get(),
        u64::from(players),
        "one initial commit plus one join each"
    );
    assert_eq!(
        hi.membership_epoch.get(),
        u64::from(players),
        "epoch advances once per join"
    );
    assert_eq!(hi.state_version.get(), 0, "joins never touch state_version");
    assert_eq!(hi.active_players, players);
    assert_eq!(
        host.core.state(),
        if players > 1 {
            SessionState::ConnectedHost
        } else {
            SessionState::Hosting
        }
    );

    let mut orders = Vec::new();
    for n in nodes {
        let node = w.node(*n);
        let info = node.core.info().unwrap();
        assert_eq!(
            info.commit_hash, hi.commit_hash,
            "every peer holds the same head"
        );
        assert_eq!(info.commit_index, hi.commit_index);
        assert_eq!(info.membership_epoch, hi.membership_epoch);
        assert_eq!(info.host, hi.host);
        assert_eq!(
            node.core.roster().unwrap().hash(),
            host.core.roster().unwrap().hash()
        );
        orders.push(info.my_join_order.get());
        assert_eq!(node.core.head_state().unwrap().public_state, b"init");
        // The adapter saw an increasing run of commits ending at the head.
        let seen: Vec<u64> = node.game.commits.iter().map(|c| c.0.get()).collect();
        assert!(
            seen.windows(2).all(|p| p[1] == p[0] + 1),
            "commits delivered in order: {seen:?}"
        );
        assert_eq!(*seen.last().unwrap(), u64::from(players));
    }
    orders.sort_unstable();
    assert_eq!(
        orders,
        (0..players).collect::<Vec<_>>(),
        "join_order is dense and unique"
    );

    let chain = host.core.commit_chain().unwrap();
    assert_eq!(
        chain.get(1.into_ci()).unwrap().commit_kind,
        CommitKind::InitialState
    );
    for i in 2..=u64::from(players) {
        assert_eq!(
            chain.get(i.into_ci()).unwrap().commit_kind,
            CommitKind::MemberJoin
        );
    }
}

trait IntoCi {
    fn into_ci(self) -> turnnet_core::ids::CommitIndex;
}
impl IntoCi for u64 {
    fn into_ci(self) -> turnnet_core::ids::CommitIndex {
        turnnet_core::ids::CommitIndex::new(self)
    }
}

#[test]
fn host_alone_is_hosting() {
    let mut w = SimWorld::new(1);
    let h = w.add_host(host_opts(4));
    w.run_for(10_000);
    assert_consistent(&w, &[h], 1);
}

#[test]
fn sequential_joins_every_player_count() {
    for players in 2..=8 {
        for seed in 0..SEEDS {
            let (w, nodes) = session_of(seed, players);
            assert_consistent(&w, &nodes, players);
        }
    }
}

#[test]
fn simultaneous_joins_every_player_count() {
    for players in 2..=8 {
        for seed in 0..SEEDS {
            let mut w = SimWorld::new(seed);
            let host = w.add_host(host_opts(8));
            let clients: Vec<_> = (1..players).map(|_| w.add_client(client_opts())).collect();
            for c in &clients {
                w.command(*c, Command::StartDiscovery(Default::default()));
            }
            assert!(w.run_until_pred(5_000, |w| {
                clients.iter().all(|c| !discovered(w, *c).is_empty())
            }));
            for c in &clients {
                let d = discovered(&w, *c).pop().unwrap();
                w.command(*c, Command::JoinDiscovered(d));
            }
            assert!(
                w.run_until_pred(20_000, |w| clients.iter().all(|c| joined(w, *c))),
                "seed {seed}, {players} players: not everyone joined"
            );
            let mut all = vec![host];
            all.extend(&clients);
            settle(&mut w, &all);
            assert_consistent(&w, &all, players);
        }
    }
}

#[test]
fn host_learns_each_join_and_peers_are_told() {
    let (w, nodes) = session_of(7, 4);
    for n in &nodes {
        let joins = w
            .node(*n)
            .game
            .events
            .iter()
            .filter(|e| matches!(e, SessionEvent::PeerJoined { .. }))
            .count();
        // Everyone is told about each other member admitted after they arrived.
        let me_order = w.node(*n).core.info().unwrap().my_join_order.get() as usize;
        assert_eq!(joins, 3 - me_order, "node {n:?}");
    }
}

#[test]
fn joiner_is_told_it_joined() {
    let (w, nodes) = session_of(3, 2);
    let events = &w.node(nodes[1]).game.events;
    assert!(events.iter().any(
        |e| matches!(e, SessionEvent::SessionJoined { join_order, .. } if join_order.get() == 1)
    ));
}
