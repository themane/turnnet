//! The Game Integration Guide §12 example, verbatim, so the guide stays
//! true to the API.

use turnnet_core::config::{ClientOptions, CreateSessionOptions};
use turnnet_core::session::{Command, DiscoveryFilter, SessionEvent, SessionState};
use turnnet_sim::{Counter, Faults, SimWorld};

#[test]
fn guide_section_12_example() {
    for seed in 0..8u64 {
        let mut w = SimWorld::new(seed);
        let host = w.add_host(CreateSessionOptions {
            max_players: 4,
            app_id: b"com.example.ludo/v1".to_vec(),
            initial_game_state: b"init".to_vec(),
            ..Default::default()
        });
        let client = w.add_client(ClientOptions {
            app_id: b"com.example.ludo/v1".to_vec(),
            ..Default::default()
        });

        // Discover and join.
        w.command(client, Command::StartDiscovery(DiscoveryFilter::default()));
        w.run_until_pred(5_000, |w| {
            w.node(client)
                .game
                .events
                .iter()
                .any(|e| matches!(e, SessionEvent::SessionDiscovered(_)))
        });
        let found = w
            .node(client)
            .game
            .events
            .iter()
            .find_map(|e| match e {
                SessionEvent::SessionDiscovered(d) => Some(d.clone()),
                _ => None,
            })
            .unwrap();
        w.command(client, Command::JoinDiscovered(found));
        w.run_until_pred(10_000, |w| {
            w.node(client).core.state() == SessionState::ConnectedClient
        });

        // A move, with 5% frame loss.
        w.set_default_faults(Faults {
            drop_per_mille: 50,
            ..Default::default()
        });
        w.command(
            client,
            Command::SubmitAction {
                payload: vec![1],
                action_id: None,
            },
        );
        w.run_for(10_000);

        // Not in the guide: what the example should have done.
        w.clear_faults();
        w.run_for(20_000);
        for n in [host, client] {
            let s = &w.node(n).core.head_state().unwrap().public_state;
            assert_eq!(Counter::decode(s).value, 1, "seed {seed}");
        }
    }
}
