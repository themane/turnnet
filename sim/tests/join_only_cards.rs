//! M35: browser players in hidden-card games (PRIV-009, PRIV-010). They run
//! only the policy's id and kind (`JoinOnlyPolicy`), as the web SDK does, and
//! must never receive another player's cards, whatever the game's policy says.
//! Internet timers, invariant checker on.

mod common;

use common::*;
use turnnet_core::config::{PlayProfile, SessionConfig};
use turnnet_core::ids::PeerId;
use turnnet_core::session::{Command, Lifecycle, SessionEndReason, SessionState};
use turnnet_core::state::RepresentationKind;
use turnnet_core::visibility::JoinOnlyPolicy;
use turnnet_sim::{
    Faults, HiddenCards, NodeId, PUBLIC_PRIVATE_POLICY_ID, PublicPrivatePolicy, Rules, SimPolicy,
    SimWorld,
};

/// A card game whose players at the positions in `tabs` are browser players.
fn game(
    seed: u64,
    players: usize,
    tabs: &[usize],
    p: PublicPrivatePolicy,
) -> (SimWorld, Vec<NodeId>) {
    let config = |host_capable| SessionConfig {
        host_capable,
        ..SessionConfig::for_profile(PlayProfile::Internet)
    };
    let mut w = SimWorld::new(seed);
    w.set_default_rules(Rules::HiddenCards);
    w.set_default_policy(SimPolicy::PublicPrivate(p));
    let mut all = vec![w.add_host_with(host_opts(8), config(true))];
    for i in 1..players {
        let tab = tabs.contains(&i);
        w.set_default_policy(if tab {
            SimPolicy::JoinOnly(JoinOnlyPolicy {
                policy_id: PUBLIC_PRIVATE_POLICY_ID,
                kind: RepresentationKind::PublicPrivate,
            })
        } else {
            SimPolicy::PublicPrivate(p)
        });
        let n = w.add_client_with(client_opts(), config(!tab));
        join(&mut w, n);
        all.push(n);
    }
    settle(&mut w, &all);
    w.run_for(5_500); // one Internet heartbeat
    (w, all)
}

/// Unique and recognisable: `SECRET/p3/r01/`.
fn card(player: usize, round: u32) -> Vec<u8> {
    format!("SECRET/p{player}/r{round:02}/").into_bytes()
}

/// Everyone still in `nodes` (positions in `all`) draws a card.
fn deal(w: &mut SimWorld, all: &[NodeId], nodes: &[usize], round: u32) {
    let here: Vec<NodeId> = nodes.iter().map(|i| all[*i]).collect();
    for i in nodes {
        wait_converged(w, &here);
        let id = submit(w, all[*i], &card(*i, round));
        assert!(w.run_until_pred(120_000, |w| result(w, all[*i], id).is_some()));
        let r = result(w, all[*i], id);
        assert!(matches!(r, Some(Ok(_))), "player {i} round {round}: {r:?}");
    }
    wait_converged(w, &here);
}

/// No frame a browser player ever received holds another player's card, and
/// it does hold its own hand.
fn only_own_cards(w: &SimWorld, all: &[NodeId], tabs: &[usize], rounds: u32) {
    for t in tabs {
        let frames = w.delivered(all[*t]);
        for owner in (0..all.len()).filter(|o| o != t) {
            for r in 0..rounds {
                let c = card(owner, r);
                assert!(
                    !frames
                        .iter()
                        .any(|d| d.frame.windows(c.len()).any(|x| x == c)),
                    "browser player {t} received player {owner}'s card of round {r}"
                );
            }
        }
        let rep = w.node(all[*t]).core.head_state().unwrap();
        assert!(rep.recovery_material.is_none());
        let hand: Vec<u8> = (0..rounds)
            .flat_map(|r| {
                let c = card(*t, r);
                [vec![c.len() as u8], c].concat()
            })
            .collect();
        assert_eq!(
            rep.private_state.as_deref(),
            Some(&hand[..]),
            "its own hand"
        );
    }
}

/// Every hand, from a host's own copy of the full state.
fn hands_at(w: &SimWorld, host: NodeId) -> HiddenCards {
    let rep = w.node(host).core.head_state().unwrap();
    HiddenCards::decode(rep.recovery_material.as_ref().unwrap())
}

fn eligible(w: &SimWorld, n: NodeId) -> Vec<PeerId> {
    let head = w.node(n).core.commit_chain().unwrap().head();
    head.migration_eligible_peers.clone()
}

/// A policy that wants every player as a backup, browser players included,
/// at every join position, over bad links, with cuts and catch-up.
#[test]
fn a_browser_player_never_gets_other_cards() {
    for players in [2, 4, 8] {
        for tab in 1..players {
            for seed in 0..4 {
                let seed = 35_000 + players as u64 * 100 + tab as u64 * 10 + seed;
                let tabs = [tab];
                let everyone = PublicPrivatePolicy::with_backups(8);
                let (mut w, all) = game(seed, players, &tabs, everyone);
                let nodes: Vec<usize> = (0..players).collect();
                w.set_latency(80, 60);
                w.set_default_faults(Faults {
                    drop_per_mille: 30,
                    duplicate_per_mille: 30,
                    reorder_per_mille: 50,
                });
                deal(&mut w, &all, &nodes, 0);
                // Cut off for one move: it catches up by state sync.
                w.partition(&[&[all[tab]], &without(&all, &[all[tab]])]);
                w.run_for(4_000);
                w.heal();
                w.forget_split();
                deal(&mut w, &all, &nodes, 1);
                only_own_cards(&w, &all, &tabs, 2);
                let mut apps: Vec<PeerId> = nodes
                    .iter()
                    .filter(|i| **i != tab)
                    .map(|i| pid(&w, all[*i]))
                    .collect();
                apps.sort_unstable();
                assert_eq!(
                    eligible(&w, all[0]),
                    apps,
                    "seed {seed}: every app player, no tab"
                );
            }
        }
    }
}

/// The game picks "the first two who can host". The host dies, twice where
/// enough app players are left: the next one takes over with every hand
/// intact, and the browser players follow and still see only their own cards.
#[test]
fn hands_survive_a_host_change_with_browser_players() {
    // Browser players, among them the second to join; and hosts to kill.
    for (players, tabs, deaths) in [
        (4, vec![1], 1),
        (4, vec![1, 3], 1),
        (8, vec![1, 2, 5], 2),
        (8, vec![1, 2, 3, 4, 5, 7], 1),
    ] {
        for seed in 0..4 {
            let seed = 35_500 + players as u64 * 100 + tabs.len() as u64 * 10 + seed;
            let policy = PublicPrivatePolicy::capable_backups(2);
            let (mut w, all) = game(seed, players, &tabs, policy);
            let mut nodes: Vec<usize> = (0..players).collect();
            deal(&mut w, &all, &nodes, 0);
            let mut round = 1;
            for _ in 0..deaths {
                let host = *nodes
                    .iter()
                    .find(|i| w.node(all[**i]).core.is_host())
                    .unwrap();
                let hands = hands_at(&w, all[host]);
                let gone = pid(&w, all[host]);
                nodes.retain(|i| *i != host);
                w.kill_silently(all[host]);
                let rest: Vec<NodeId> = nodes.iter().map(|i| all[*i]).collect();
                let new = wait_new_host(&mut w, &rest, all[host]);
                let next = *nodes.iter().find(|i| !tabs.contains(i)).unwrap();
                assert_eq!(new, all[next], "seed {seed}: the next app player");
                let kept = hands_at(&w, new);
                assert_eq!(kept, hands, "seed {seed}: every hand is intact");
                // A dead host stays a member, and would keep its place as a
                // backup, until the game removes it.
                w.command(new, Command::RemovePeer(gone));
                deal(&mut w, &all, &nodes, round);
                round += 1;
            }
            only_own_cards(&w, &all, &tabs, round);
        }
    }
}

/// Why the list exists: "the first two players" with a browser player second
/// leaves only the host. When it dies the game ends, though an app player is
/// still there; nobody hangs and no card leaks.
#[test]
fn counting_browser_players_as_backups_loses_the_spare_host() {
    for (players, tabs) in [(4, vec![1]), (8, vec![1])] {
        let first_two = PublicPrivatePolicy::with_backups(2);
        let (mut w, all) = game(35_900, players, &tabs, first_two);
        let nodes: Vec<usize> = (0..players).collect();
        deal(&mut w, &all, &nodes, 0);
        assert_eq!(eligible(&w, all[0]), [pid(&w, all[0])]);
        w.kill_silently(all[0]);
        let rest = without(&all, &[all[0]]);
        assert!(w.run_until_pred(60_000, |w| rest.iter().all(|n| ended(w, *n).is_some())));
        for n in &rest {
            assert_eq!(ended(&w, *n), Some(SessionEndReason::NoEligibleHost));
        }
        only_own_cards(&w, &all, &tabs, 1);
    }
}

/// A phone in the background says it cannot host right now, but it is no
/// browser player: it stays a backup for when it is back.
#[test]
fn a_phone_in_the_background_stays_a_backup() {
    for players in [2, 4, 8] {
        let policy = PublicPrivatePolicy::capable_backups(8);
        let (mut w, all) = game(35_950, players, &[], policy);
        w.command(all[1], Command::SetLifecycle(Lifecycle::Background));
        w.run_for(6_000);
        let nodes: Vec<usize> = (0..players).collect();
        deal(&mut w, &all, &nodes, 0);
        assert!(eligible(&w, all[0]).contains(&pid(&w, all[1])));
        w.command(all[1], Command::SetLifecycle(Lifecycle::Foreground));
        w.run_for(6_000);
        assert_eq!(state(&w, all[1]), SessionState::ConnectedClient);
    }
}
