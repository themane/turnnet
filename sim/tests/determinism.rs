//! Same seed, same script, same trace.

mod common;

use common::*;

#[test]
fn same_seed_gives_identical_traces() {
    for players in [2, 5, 8] {
        let run = |seed| {
            let (mut w, _) = session_of(seed, players);
            w.run_for(30_000);
            w.trace_digest()
        };
        assert_eq!(run(42), run(42), "{players} players");
        assert_ne!(
            run(42),
            run(43),
            "{players} players: different seeds should differ"
        );
    }
}

/// Actions, retries, syncs and fault injection are just as reproducible.
#[test]
fn same_seed_with_play_and_faults_gives_identical_traces() {
    let run = |seed| {
        let (mut w, nodes) = session_of(seed, 4);
        w.set_default_faults(turnnet_sim::Faults {
            drop_per_mille: 100,
            duplicate_per_mille: 100,
            ..Default::default()
        });
        for round in 0..3u8 {
            for &n in &nodes {
                submit(&mut w, n, &[1 + round]);
            }
            w.run_for(500);
        }
        w.run_for(60_000);
        (w.trace_digest(), w.fault_counts())
    };
    let a = run(7);
    assert_eq!(a, run(7));
    assert!(a.1.0 > 0 && a.1.1 > 0, "faults were exercised: {:?}", a.1);
    assert_ne!(a.0, run(8).0);
}
