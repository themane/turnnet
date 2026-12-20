//! Local route changes (plan P-3, Spec §10.2): a device keeps its transport
//! identity but gets a new address. The simulator only lets a dial through
//! to a node's current address, so a member that never learns the new route
//! can never reach it again.
//!
//! Every test runs at 2, 4 and 8 players over several seeds, with the
//! invariant checker on.

mod common;

use common::*;
use turnnet_core::session::{Diagnostic, SessionEvent, SessionState};
use turnnet_sim::{Faults, NodeId, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..6).map(move |s| base + u64::from(players) * 100 + s)
}

/// Every other node's route for `n` is `n`'s current route, at generation `g`.
fn everyone_knows(w: &SimWorld, nodes: &[NodeId], n: NodeId, g: u64) -> bool {
    let want = w.current_route(n);
    let p = pid(w, n);
    nodes.iter().filter(|m| **m != n).all(|m| {
        w.node(*m)
            .core
            .known_route(p)
            .is_some_and(|(r, rg)| *r == want && rg == g)
    })
}

/// Every other node dials `n` at its current route, with a generation no
/// higher than `n`'s own.
///
/// Under raw loss a node that stayed linked to `n` the whole time may keep an
/// older route: the update was lost inside a live link, which a real
/// transport never does, and it needs no route while linked. Such a node only
/// needs a generation no higher than `n`'s own.
fn everyone_routes_right(w: &SimWorld, nodes: &[NodeId], n: NodeId) -> bool {
    let want = w.current_route(n);
    let p = pid(w, n);
    let own = own_generation(w, n);
    nodes.iter().filter(|m| **m != n).all(|m| {
        let linked = w.link_between(*m, n).is_some();
        w.node(*m)
            .core
            .known_route(p)
            .is_some_and(|(r, g)| g <= own && (*r == want || linked))
    })
}

/// What each node knows about `n`, for failure messages.
fn report(w: &SimWorld, nodes: &[NodeId], n: NodeId) -> String {
    let want = w.current_route(n);
    let p = pid(w, n);
    nodes
        .iter()
        .map(|m| {
            let k = w.node(*m).core.known_route(p);
            format!(
                "\n  node {:?} {:?} route_ok={} gen={:?} peers={:?}",
                m,
                state(w, *m),
                k.is_some_and(|(r, _)| *r == want),
                k.map(|(_, g)| g),
                w.node(*m)
                    .core
                    .peers()
                    .iter()
                    .map(|v| v.connectivity)
                    .collect::<Vec<_>>()
            )
        })
        .collect()
}

fn own_generation(w: &SimWorld, n: NodeId) -> u64 {
    w.node(n).core.known_route(pid(w, n)).unwrap().1
}

/// Members learn a member's new route while their links stay up; when all
/// links later break, everyone redials it at the new address.
#[test]
fn member_route_change_is_learned_and_used_for_redials() {
    for players in [2, 4, 8] {
        for seed in seeds(70_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let mover = nodes[(seed as usize % (nodes.len() - 1)) + 1];
            w.change_route(mover, false);
            assert!(
                w.run_until_pred(5_000, |w| everyone_knows(w, &nodes, mover, 1)),
                "seed {seed}: route not learned"
            );
            assert_eq!(own_generation(&w, mover), 1);
            // Links survived (path migration): no reconnect was needed.
            assert!(fully_connected(&w, &nodes));
            // Everyone told the app about the move.
            let mp = pid(&w, mover);
            for m in without(&nodes, &[mover]) {
                assert!(w.node(m).game.events.iter().any(|e| matches!(
                    e,
                    SessionEvent::PeerRouteChanged { peer_id, route_generation: 1 } if *peer_id == mp
                )));
            }
            // Now cut every link of the mover: only the new address works.
            w.partition(&[&[mover], &without(&nodes, &[mover])]);
            w.run_for(1_000);
            w.heal();
            settle(&mut w, &nodes);
            assert!(play(&mut w, mover, &[3]).is_ok());
            wait_converged(&mut w, &nodes);
            assert_eq!(counter(&w, nodes[0]), 3);
        }
    }
}

/// The address changes and every link breaks at the same moment: the moved
/// member reconnects from its side, and the members that dial it (newer
/// members, REC-009) use the route it sent once linked again.
#[test]
fn route_change_with_broken_links_reconnects() {
    for players in [2, 4, 8] {
        for seed in seeds(71_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let mover = nodes[1];
            w.change_route(mover, true);
            assert!(
                w.run_until_pred(30_000, |w| fully_connected(w, &nodes)
                    && everyone_knows(w, &nodes, mover, 1)),
                "seed {seed}: mesh did not recover"
            );
            assert!(play(&mut w, *nodes.last().unwrap(), &[2]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

/// The host moves. Members learn its route; after the host's links break,
/// they reconnect to it at the new address, and the host keeps authority.
#[test]
fn host_route_change() {
    for players in [2, 4, 8] {
        for seed in seeds(72_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            let term = term(&w, host);
            w.change_route(host, false);
            assert!(w.run_until_pred(5_000, |w| everyone_knows(w, &nodes, host, 1)));
            w.partition(&[&[host], &without(&nodes, &[host])]);
            w.run_for(1_000); // shorter than the election timeout
            w.heal();
            settle(&mut w, &nodes);
            assert_eq!(one_host(&w, &nodes, None), Some(host), "seed {seed}");
            assert_eq!(super_term(&w, &nodes), term, "seed {seed}: no election");
            assert!(play(&mut w, nodes[players as usize - 1], &[4]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

fn super_term(w: &SimWorld, nodes: &[NodeId]) -> u64 {
    nodes.iter().map(|n| term(w, *n)).max().unwrap()
}

/// A member that was cut off while another moved learns the new route from
/// the host when it reconnects (the host passes on members' own updates and
/// lists current routes in `RECONNECT_ACCEPT`), and can then reach it.
#[test]
fn a_member_away_during_the_move_learns_it_later() {
    for players in [4, 8] {
        for seed in seeds(73_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let away = *nodes.last().unwrap();
            let mover = nodes[1];
            w.partition(&[&[away], &without(&nodes, &[away])]);
            w.run_for(500);
            w.change_route(mover, false);
            w.run_for(1_000);
            w.heal();
            assert!(
                w.run_until_pred(30_000, |w| fully_connected(w, &nodes)
                    && everyone_knows(w, &nodes, mover, 1)),
                "seed {seed}"
            );
            assert!(play(&mut w, away, &[1]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

/// Two moves in a row: the generation counts up, and every node ends with
/// the latest route, never an older one.
#[test]
fn repeated_moves_keep_the_latest_route() {
    for players in [2, 4, 8] {
        for seed in seeds(74_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let mover = nodes[players as usize / 2];
            w.change_route(mover, false);
            w.run_for(10);
            w.change_route(mover, false);
            w.run_for(10);
            w.change_route(mover, false);
            assert!(
                w.run_until_pred(5_000, |w| everyone_knows(w, &nodes, mover, 3)),
                "seed {seed}"
            );
            w.partition(&[&[mover], &without(&nodes, &[mover])]);
            w.run_for(500);
            w.heal();
            settle(&mut w, &nodes);
        }
    }
}

/// After a restart from its blob, the host rebinds the device's route and
/// assigns it a generation. A later move must count up from there, or the
/// others would ignore it as older.
#[test]
fn a_move_after_a_restart_counts_up_from_the_rebound_generation() {
    for players in [2, 4, 8] {
        for seed in seeds(75_000, players) {
            let (mut w, mut nodes) = session_of(seed, players);
            let old = *nodes.last().unwrap();
            assert!(w.save_blob(old));
            let new = w.restart_from_blob(old).unwrap();
            nodes = without(&nodes, &[old]);
            nodes.push(new);
            settle(&mut w, &nodes);
            let rebound = w.node(nodes[0]).core.known_route(pid(&w, new)).unwrap().1;
            assert!(rebound >= 1, "seed {seed}: host rebound the route");
            assert_eq!(own_generation(&w, new), rebound);
            w.change_route(new, false);
            assert!(
                w.run_until_pred(5_000, |w| everyone_knows(w, &nodes, new, rebound + 1)),
                "seed {seed}"
            );
            w.partition(&[&[new], &without(&nodes, &[new])]);
            w.run_for(500);
            w.heal();
            settle(&mut w, &nodes);
        }
    }
}

/// A route change under frame loss and duplication still ends with every
/// node on the latest route (lost updates are covered by the host's route
/// list on reconnect and by links that prove the route).
#[test]
fn route_change_under_loss_and_duplication() {
    for players in [2, 4, 8] {
        for seed in seeds(76_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            w.set_default_faults(Faults {
                drop_per_mille: 50,
                duplicate_per_mille: 50,
                ..Faults::default()
            });
            let mover = nodes[1];
            w.change_route(mover, true);
            w.run_for(3_000);
            w.clear_faults();
            assert!(
                w.run_until_pred(60_000, |w| fully_connected(w, &nodes)
                    && everyone_knows(w, &nodes, mover, 1)),
                "seed {seed}: {}",
                report(&w, &nodes, mover)
            );
            assert!(play(&mut w, mover, &[1]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

/// Failure paths: a route equal to the current one changes nothing; a
/// device that is not a member yet only remembers the new route and joins
/// with it.
#[test]
fn unchanged_route_and_not_yet_a_member() {
    let (mut w, nodes) = session_of(1, 3);
    let n = nodes[1];
    let same = w.current_route(n);
    let before = w.delivered(nodes[0]).len();
    w.input(n, turnnet_core::session::Input::LocalRouteChanged(same));
    w.run_for(100);
    assert_eq!(own_generation(&w, n), 0);
    assert!(
        !w.node(n)
            .diagnostics
            .iter()
            .any(|d| matches!(d, Diagnostic::LocalRouteChanged { .. }))
    );
    // Heartbeats may arrive, but no route update did.
    assert!(
        w.delivered(nodes[0])[before..]
            .iter()
            .all(|d| d.kind != turnnet_core::protocol::MessageType::PeerRouteUpdate)
    );

    // A client moves before joining: the host stores the route it joined with.
    let late = w.add_client(client_opts());
    let moved = w.change_route(late, false);
    w.run_for(100);
    assert!(w.node(late).diagnostics.iter().any(|d| matches!(
        d,
        Diagnostic::LocalRouteChanged {
            route_generation: 0
        }
    )));
    join(&mut w, late);
    let mut all = nodes.clone();
    all.push(late);
    settle(&mut w, &all);
    let (r, _) = w.node(nodes[0]).core.known_route(pid(&w, late)).unwrap();
    assert_eq!(*r, moved);
    assert_eq!(state(&w, late), SessionState::ConnectedClient);
}

/// Soak (TEST-007): 200 seeds × {2, 4, 8}, a random member or the host moves,
/// with or without its links breaking, under loss and duplication, sometimes
/// twice. Run with `cargo test --release -- --ignored`.
#[test]
#[ignore]
fn route_change_soak() {
    for players in [2u32, 4, 8] {
        for seed in 0..200u64 {
            let seed = 77_000_000 + u64::from(players) * 1_000 + seed;
            let (mut w, nodes) = session_of(seed, players);
            let mover = nodes[(seed % u64::from(players)) as usize];
            let drop_links = seed % 3 != 0;
            let moves = 1 + (seed % 2);
            w.set_default_faults(Faults {
                drop_per_mille: (seed % 4 * 25) as u32,
                duplicate_per_mille: (seed % 5 * 20) as u32,
                ..Faults::default()
            });
            for _ in 0..moves {
                w.change_route(mover, drop_links);
                w.run_for(200 + seed % 700);
            }
            w.run_for(2_000);
            w.clear_faults();
            // Raw frame loss is outside the PeerLink contract (a real link
            // delivers in order or goes down), and a lost update is not
            // resent on a live link. So under loss only the safe property is
            // required (see `everyone_routes_right`). Without loss, the exact
            // route and generation everywhere.
            let lossless = seed % 4 == 0;
            assert!(
                w.run_until_pred(90_000, |w| fully_connected(w, &nodes)
                    && if lossless {
                        everyone_knows(w, &nodes, mover, moves)
                    } else {
                        everyone_routes_right(w, &nodes, mover)
                    }),
                "seed {seed}: {}",
                report(&w, &nodes, mover)
            );
            assert!(play(&mut w, mover, &[1]).is_ok(), "seed {seed}");
            wait_converged(&mut w, &nodes);
        }
    }
}
