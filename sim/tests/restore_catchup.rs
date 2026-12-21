//! M15 (found by the Docker soak, `docker/offline.sh`, round seed 1006): a
//! member restored from its blob must catch up with the host and play on,
//! also when it reaches the other members but not the host for a while
//! after the restart (below and past the election timeout, 8 s). While it is
//! cut off, the others keep playing; nobody else suspects the host.

mod common;
use common::*;
use turnnet_sim::{NodeId, SimWorld};

fn others_play(w: &mut SimWorld, nodes: &[NodeId], moves: usize) {
    for k in 0..moves {
        let r = play(w, nodes[k % nodes.len()], &[1]);
        assert!(r.is_ok(), "move {k}: {r:?}");
        wait_converged(w, nodes);
    }
}

/// `silent`: the old process dies the way a real one does (its links stay
/// up at the others until their liveness checks drop them), and the restart
/// comes `down_ms` later.
fn case(players: u32, cut_ms: u64, seed: u64, silent: bool, down_ms: u64) {
    let s = 77_000 + u64::from(players) * 1000 + cut_ms / 100 + seed * 7 + down_ms / 250;
    let (mut w, nodes) = session_of(s, players);
    let host = nodes[0];
    let me = *nodes.last().unwrap();
    others_play(&mut w, &nodes, nodes.len());
    assert!(w.save_blob(me));
    if silent {
        w.kill_silently(me);
        w.run_for(down_ms);
    }
    // The restored node gets the next id; cut it from the host (both ways)
    // before it starts dialing.
    let me2 = NodeId(w.nodes().len() as u32);
    w.blackhole(me2, host);
    w.blackhole(host, me2);
    assert_eq!(w.restart_from_blob(me).unwrap(), me2);
    let rest = without(&nodes, &[me]);
    let start = w.now().0;
    while w.now().0 < start + cut_ms {
        // The host side plays on (the host itself moves, so no sync with the
        // cut-off member is needed for the move to commit).
        let r = play(&mut w, host, &[1]);
        assert!(r.is_ok(), "{s}: host side stalled: {r:?}");
        w.run_for(500);
    }
    w.unblackhole(me2, host);
    w.unblackhole(host, me2);
    let all: Vec<NodeId> = rest.iter().copied().chain([me2]).collect();
    assert!(
        w.run_until_pred(60_000, |w| one_host(w, &all, None) == Some(host)),
        "{s} players={players} cut={cut_ms} silent={silent} down={down_ms}: restored member did not catch up: {:?} \
         host head {:?}, restored head {:?}",
        all.iter().map(|n| state(&w, *n)).collect::<Vec<_>>(),
        counters(&w, host),
        counters(&w, me2),
    );
    assert_eq!(counter(&w, me2), counter(&w, host));
    assert!(
        play(&mut w, me2, &[1]).is_ok(),
        "{s}: restored member cannot move"
    );
    wait_converged(&mut w, &all);
    for n in &all {
        assert!(conflicts(&w, *n).is_empty(), "{s}: conflict");
        assert!(host_changes(&w, *n).is_empty(), "{s}: host changed");
    }
}

#[test]
fn restored_member_cut_from_host_catches_up() {
    for players in 3..=8u32 {
        for cut_ms in [0, 4_000, 7_000, 9_000, 12_000, 16_000] {
            case(players, cut_ms, 0, false, 0);
        }
    }
}

/// The same with a real process death: the old links linger at the others.
#[test]
fn restored_after_silent_death_catches_up() {
    for players in 3..=8u32 {
        for (cut_ms, down_ms) in [
            (0, 0),
            (0, 2_000),
            (0, 5_000),
            (7_000, 1_000),
            (9_000, 3_000),
        ] {
            case(players, cut_ms, 0, true, down_ms);
        }
    }
}

#[test]
#[ignore = "soak: 20 seeds x 6 player counts x 6 cut lengths x 2 kinds of death"]
fn restored_member_cut_from_host_catches_up_sweep() {
    for seed in 0..20u64 {
        for players in 3..=8u32 {
            for cut_ms in [0, 2_000, 6_000, 8_500, 11_000, 16_000] {
                case(players, cut_ms, seed, false, 0);
                case(players, cut_ms, seed, true, seed * 450 % 7_000);
            }
        }
    }
}
