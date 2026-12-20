//! Ending sessions (plan §9 test 32, `Command::End`) and migration under
//! frame loss.

mod common;

use common::*;
use turnnet_core::config::SessionConfig;
use turnnet_core::session::{Command, CommandError, Diagnostic, SessionEndReason, SessionState};
use turnnet_sim::{Faults, PublicPrivatePolicy, Rules, SimPolicy, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

/// Test 32: the host dies and no survivor can host (`host_capable = false`).
/// Every survivor ends with `NoEligibleHost` instead of waiting forever.
#[test]
fn session_ends_when_no_survivor_can_host() {
    for players in [3, 4, 8] {
        for seed in seeds(10_000, players) {
            let (mut w, nodes) = session_with(seed, players, |i| SessionConfig {
                host_capable: i == 0,
                ..SessionConfig::default()
            });
            assert!(play(&mut w, nodes[1], &[1]).is_ok());
            let survivors = without(&nodes, &[nodes[0]]);
            w.kill(nodes[0]);
            assert!(w.run_until_pred(60_000, |w| survivors.iter().all(|n| ended(w, *n).is_some())));
            for &n in &survivors {
                assert_eq!(ended(&w, n), Some(SessionEndReason::NoEligibleHost));
                assert!(!w.node(n).core.is_host());
            }
        }
    }
}

/// Test 32 with hidden state: only the host held recovery material, so the
/// policy cannot continue after it dies.
#[test]
fn session_ends_when_policy_has_no_backup() {
    for players in [3, 4, 8] {
        for seed in seeds(10_100, players) {
            let mut w = SimWorld::new(seed);
            w.set_default_rules(Rules::HiddenCards);
            w.set_default_policy(SimPolicy::PublicPrivate(PublicPrivatePolicy::with_backups(
                1,
            )));
            let host = w.add_host(host_opts(8));
            let mut nodes = vec![host];
            for _ in 1..players {
                let c = w.add_client(client_opts());
                join(&mut w, c);
                nodes.push(c);
            }
            settle(&mut w, &nodes);
            let survivors = without(&nodes, &[host]);
            w.kill(host);
            assert!(w.run_until_pred(60_000, |w| {
                survivors
                    .iter()
                    .all(|n| ended(w, *n) == Some(SessionEndReason::NoEligibleHost))
            }));
        }
    }
}

/// `Command::End` on the host ends the session for every member; on a
/// member it is refused.
#[test]
fn host_ends_the_session_for_everyone() {
    for players in [2, 4, 8] {
        for seed in seeds(10_200, players) {
            let (mut w, nodes) = session_of(seed, players);
            w.command(nodes[1], Command::End);
            assert_eq!(
                w.node(nodes[1]).diagnostics.last(),
                Some(&Diagnostic::CommandRejected(CommandError::NotHost))
            );
            assert_eq!(state(&w, nodes[1]), SessionState::ConnectedClient);
            w.command(nodes[0], Command::End);
            assert_eq!(ended(&w, nodes[0]), Some(SessionEndReason::Ended));
            for &n in &nodes[1..] {
                assert!(w.run_until_pred(5_000, |w| ended(w, n).is_some()));
                assert_eq!(ended(&w, n), Some(SessionEndReason::Ended));
            }
            // Nobody suspects or elects afterwards.
            w.run_for(30_000);
            for &n in &nodes {
                assert_eq!(state(&w, n), SessionState::Ended);
                assert!(failures(&w, n).is_empty());
            }
        }
    }
}

/// Migration still completes with 2% frame loss and 5% duplication on every
/// link: retries and the level-triggered re-announcement cover lost
/// election messages.
#[test]
fn migration_survives_frame_loss() {
    for players in [3, 4, 8] {
        for seed in seeds(10_300, players) {
            let (mut w, nodes) = session_of(seed, players);
            assert!(play(&mut w, nodes[1], &[1]).is_ok());
            wait_converged(&mut w, &nodes);
            w.set_default_faults(Faults {
                drop_per_mille: 20,
                duplicate_per_mille: 50,
                ..Default::default()
            });
            let survivors = without(&nodes, &[nodes[0]]);
            w.kill(nodes[0]);
            let new = wait_new_host(&mut w, &survivors, nodes[0]);
            let id = submit(&mut w, *survivors.last().unwrap(), &[2]);
            assert!(w.run_until_pred(60_000, |w| {
                result(w, *survivors.last().unwrap(), id).is_some()
            }));
            w.clear_faults();
            wait_converged(&mut w, &survivors);
            for &n in &survivors {
                assert!(conflicts(&w, n).is_empty(), "seed {seed}");
                assert_eq!(counter(&w, n), 3);
                assert_eq!(times_committed(&w, n, id), 1);
            }
            let _ = new;
        }
    }
}
