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
