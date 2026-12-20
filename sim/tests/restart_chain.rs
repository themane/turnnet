//! A chain of M7 faults on one session: a member is cut off and returns,
//! restarts from its blob, the host restarts quickly, then the host dies and
//! restarts after a migration; plus a lost `JOIN_ACCEPT`. Each step must end
//! with one host and no conflict, and an in-flight action commits at most once.
//!
//! The kept test runs a few seeds, including 53002, which found a busy loop
//! (a redial due while a dial was in flight). The 1 000-run sweep is `--ignored`
//! (soak, plan §9).

mod common;
use common::*;
use turnnet_core::protocol::MessageType;
use turnnet_core::session::Command;
use turnnet_sim::{NodeId, SimWorld};

fn replace(nodes: &[NodeId], old: NodeId, new: NodeId) -> Vec<NodeId> {
    nodes
        .iter()
        .map(|n| if *n == old { new } else { *n })
        .collect()
}

#[test]
fn fault_chain() {
    for (players, seed) in [(2, 0), (3, 2), (4, 1), (5, 3), (8, 0)] {
        chain(players, seed);
    }
}

#[test]
#[ignore = "soak: 200 seeds x 5 player counts (D17)"]
fn fault_chain_sweep() {
    for players in [2u32, 3, 4, 5, 8] {
        for seed in 0..200u64 {
            chain(players, seed);
        }
    }
}

fn chain(players: u32, seed: u64) {
    {
        {
            let s = 50_000 + u64::from(players) * 1000 + seed;
            // 1. cut-off member returns
            let (mut w, nodes) = session_of(s, players);
            let me = *nodes.last().unwrap();
            w.partition(&[&[me], &without(&nodes, &[me])]);
            // 3 s to 18.5 s: below the 60 s grace period.
            w.run_for(3_000 + seed % 32 * 500);
            assert!(play(&mut w, nodes[0], &[1]).is_ok());
            w.heal();
            assert!(
                w.run_until_pred(40_000, |w| one_host(w, &nodes, None).is_some()),
                "1 {s}"
            );
            // 2. member restart
            assert!(w.save_blob(me));
            let me2 = w.restart_from_blob(me).unwrap();
            let all = replace(&nodes, me, me2);
            assert!(
                w.run_until_pred(40_000, |w| one_host(w, &all, None).is_some()),
                "2 {s}"
            );
            settle(&mut w, &all);
            // 3. host restart quick
            let old = all[0];
            assert!(w.save_blob(old));
            let id = submit(&mut w, all[1], &[2]);
            w.run_for(seed * 37 % 300);
            let back = w.restart_from_blob(old).unwrap();
            let all2 = replace(&all, old, back);
            assert!(
                w.run_until_pred(60_000, |w| one_host(w, &all2, None).is_some()),
                "3 {s}: {:?}",
                all2.iter().map(|n| state(&w, *n)).collect::<Vec<_>>()
            );
            assert!(
                w.run_until_pred(30_000, |w| result(w, all[1], id).is_some()),
                "3r {s}"
            );
            for &n in &all2 {
                assert!(times_committed(&w, n, id) <= 1);
                assert!(conflicts(&w, n).is_empty(), "3c {s}");
            }
            settle(&mut w, &all2);
            assert!(play(&mut w, back, &[1]).is_ok(), "3p {s}");
            wait_converged(&mut w, &all2);
            // 4. host dies, restarts after migration
            if players >= 3 {
                let h = one_host(&w, &all2, None).unwrap();
                assert!(w.save_blob(h));
                w.kill(h);
                let surv = without(&all2, &[h]);
                let nh = wait_new_host(&mut w, &surv, h);
                let hb = w.restart_from_blob(h).unwrap();
                let all3 = replace(&all2, h, hb);
                assert!(
                    w.run_until_pred(60_000, |w| one_host(w, &all3, None) == Some(nh)),
                    "4 {s}: {:?}",
                    all3.iter().map(|n| state(&w, *n)).collect::<Vec<_>>()
                );
                settle(&mut w, &all3);
                assert!(play(&mut w, hb, &[1]).is_ok(), "4p {s}");
            }
            // 5. lost join accept
            if players < 8 {
                let mut w = SimWorld::new(s);
                let host = w.add_host(host_opts(8));
                let late = w.add_client(client_opts());
                w.drop_next(host, late, MessageType::JoinAccept);
                let d = discover(&mut w, late);
                w.command(late, Command::JoinDiscovered(d));
                assert!(w.run_until_pred(60_000, |w| joined(w, late)), "5 {s}");
                assert_eq!(w.node(host).core.roster().unwrap().members().len(), 2);
            }
        }
    }
}
