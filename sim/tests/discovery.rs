//! Discovery in the simulator (plan M14): one probe per endpoint at a time,
//! repeated reports, several hosts on one network, the app filter, losses,
//! and the advertisement following the host through a migration.

mod common;

use common::*;
use turnnet_core::config::CreateSessionOptions;
use turnnet_core::membership::MemberStatus;
use turnnet_core::protocol::MessageType;
use turnnet_core::session::{
    Command, DiscoveryEvent, DiscoveryFilter, Input, PeerConnectivity, SessionEvent,
};
use turnnet_sim::{NodeId, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

fn probes_received(w: &SimWorld, host: NodeId) -> usize {
    w.delivered(host)
        .iter()
        .filter(|d| d.kind == MessageType::SessionProbe)
        .count()
}

fn lost(w: &SimWorld, n: NodeId) -> usize {
    w.node(n)
        .game
        .events
        .iter()
        .filter(|e| matches!(e, SessionEvent::SessionLost { .. }))
        .count()
}

/// Every active member sees every other active member connected (removed
/// members stay in the roster as `Removed`).
fn active_mesh(w: &SimWorld, nodes: &[NodeId]) -> bool {
    nodes.iter().all(|n| {
        let active: Vec<_> = w
            .node(*n)
            .core
            .peers()
            .into_iter()
            .filter(|p| p.status == MemberStatus::Active)
            .collect();
        active.len() == nodes.len()
            && active
                .iter()
                .filter(|p| p.connectivity.is_some())
                .all(|p| p.connectivity == Some(PeerConnectivity::Connected))
    })
}

#[test]
fn repeated_reports_of_one_endpoint_open_one_probe_at_a_time() {
    for seed in 0..8 {
        let mut w = SimWorld::new(15_000 + seed);
        w.set_latency(40, 10);
        let host = w.add_host(host_opts(8));
        let c = w.add_client(client_opts());
        w.command(c, Command::StartDiscovery(DiscoveryFilter::default()));
        let route = w.current_route(host);
        // A burst of reports, as an mDNS refresh plus address updates give.
        for _ in 0..20 {
            w.input(
                c,
                Input::Discovery(DiscoveryEvent::EndpointFound(route.clone())),
            );
        }
        w.run_for(2_000);
        assert_eq!(probes_received(&w, host), 1, "seed {seed}");
        assert_eq!(discovered(&w, c).len(), 1, "seed {seed}");
        // Once the probe is done, a later report probes again (a refresh).
        w.input(c, Input::Discovery(DiscoveryEvent::EndpointFound(route)));
        w.run_for(2_000);
        assert_eq!(probes_received(&w, host), 2, "seed {seed}");
        // Same advertisement: no second event.
        assert_eq!(discovered(&w, c).len(), 1, "seed {seed}");
    }
}

#[test]
fn a_refresh_reports_a_changed_player_count() {
    for players in [2u32, 4, 8] {
        for seed in seeds(15_100, players) {
            let (mut w, nodes) = session_of(seed, players);
            let host = nodes[0];
            let watcher = w.add_client(client_opts());
            w.command(watcher, Command::StartDiscovery(DiscoveryFilter::default()));
            assert!(w.run_until_pred(5_000, |w| !discovered(w, watcher).is_empty()));
            assert_eq!(discovered(&w, watcher)[0].player_count, players);
            // One member leaves; the next report must show it.
            w.command(*nodes.last().unwrap(), Command::Leave);
            assert!(w.run_until_pred(10_000, |w| {
                w.node(host).core.roster().unwrap().active_count() == players as usize - 1
            }));
            let route = w.current_route(host);
            w.input(
                watcher,
                Input::Discovery(DiscoveryEvent::EndpointFound(route)),
            );
            assert!(
                w.run_until_pred(5_000, |w| {
                    discovered(w, watcher).last().unwrap().player_count == players - 1
                }),
                "players {players} seed {seed}"
            );
            assert!(discovered(&w, watcher).last().unwrap().joinable);
        }
    }
}

#[test]
fn several_hosts_on_one_network_are_all_found_and_filtered_by_app() {
    for hosts in [2usize, 4, 8] {
        for seed in seeds(15_200, hosts as u32) {
            let mut w = SimWorld::new(seed);
            w.set_latency(20, 10);
            let mut ids = Vec::new();
            for h in 0..hosts {
                // Odd hosts run another app.
                let app = if h % 2 == 0 {
                    APP.to_vec()
                } else {
                    b"dev.turnnet.other/v1".to_vec()
                };
                let opts = CreateSessionOptions {
                    app_id: app,
                    ..host_opts(8)
                };
                let host = w.add_host(opts);
                ids.push(w.node(host).core.info().unwrap().session_id);
            }
            let all = w.add_client(client_opts());
            w.command(all, Command::StartDiscovery(DiscoveryFilter::default()));
            let mine = w.add_client(client_opts());
            w.command(
                mine,
                Command::StartDiscovery(DiscoveryFilter {
                    app_id: Some(APP.to_vec()),
                }),
            );
            assert!(
                w.run_until_pred(10_000, |w| discovered(w, all).len() == hosts
                    && discovered(w, mine).len() == hosts.div_ceil(2)),
                "hosts {hosts} seed {seed}: all {} mine {}",
                discovered(&w, all).len(),
                discovered(&w, mine).len()
            );
            let mut found: Vec<_> = discovered(&w, all).iter().map(|d| d.session_id).collect();
            found.sort();
            let mut want = ids.clone();
            want.sort();
            assert_eq!(found, want);
            assert!(discovered(&w, mine).iter().all(|d| d.app_id == APP));
            // The filtered client joins one of its own sessions.
            let pick = discovered(&w, mine)[0].clone();
            w.command(mine, Command::JoinDiscovered(pick));
            assert!(w.run_until_pred(10_000, |w| joined(w, mine)));
        }
    }
}

/// What is really lost on a LAN: an mDNS report, a probe, an advertisement.
/// (QUIC never drops frames inside a live link, so in-link loss is not
/// modelled here.) A lost probe or advertisement waits out
/// `probe_timeout_ms`; the next refresh then probes again and finds it.
#[test]
fn a_lost_probe_or_advertisement_is_recovered_by_the_next_refresh() {
    for players in [2u32, 4, 8] {
        for seed in seeds(15_300, players) {
            let mut w = SimWorld::new(seed);
            w.set_latency(30, 20);
            let host = w.add_host(host_opts(8));
            let mut nodes = vec![host];
            for i in 1..players {
                let c = w.add_client(client_opts());
                // Alternate: lose the probe, or lose the answer.
                if i % 2 == 1 {
                    w.drop_next(c, host, MessageType::SessionProbe);
                } else {
                    w.drop_next(host, c, MessageType::SessionAdvertisement);
                }
                let t0 = w.now().0;
                w.command(c, Command::StartDiscovery(DiscoveryFilter::default()));
                let route = w.current_route(host);
                w.run_for(1_000);
                assert!(discovered(&w, c).is_empty(), "the first probe was lost");
                // Refresh every 2 s, as the adapter does (the first reports
                // are ignored while the lost probe is still in flight).
                let mut found = false;
                for _ in 0..10 {
                    w.input(
                        c,
                        Input::Discovery(DiscoveryEvent::EndpointFound(route.clone())),
                    );
                    if w.run_until_pred(2_000, |w| !discovered(w, c).is_empty()) {
                        found = true;
                        break;
                    }
                }
                assert!(found, "players {players} seed {seed}: never discovered");
                assert!(
                    w.now().0 - t0 >= 5_000,
                    "found only after the probe timed out"
                );
                let d = discovered(&w, c).pop().unwrap();
                w.command(c, Command::JoinDiscovered(d));
                assert!(
                    w.run_until_pred(20_000, |w| joined(w, c)),
                    "players {players} seed {seed}: {:?}",
                    rejection(&w, c)
                );
                nodes.push(c);
            }
            assert_eq!(w.fault_counts().0, u64::from(players) - 1);
            settle(&mut w, &nodes);
            assert!(play(&mut w, nodes[1], &[1]).is_ok());
            wait_converged(&mut w, &nodes);
        }
    }
}

#[test]
fn after_migration_a_late_joiner_finds_the_new_host() {
    // Migration needs a second survivor (HM-011): 3, 4 and 8, as in
    // migration.rs. At 2 the survivor is alone and waits for the host.
    for players in [3u32, 4, 8] {
        for seed in seeds(15_400, players) {
            let (mut w, nodes) = session_of(seed, players);
            let old = nodes[0];
            let watcher = w.add_client(client_opts());
            w.command(watcher, Command::StartDiscovery(DiscoveryFilter::default()));
            assert!(w.run_until_pred(5_000, |w| discovered(w, watcher).len() == 1));
            let session = discovered(&w, watcher)[0].session_id;
            w.kill(old);
            assert!(w.run_until_pred(5_000, |w| lost(w, watcher) == 1));
            let survivors = without(&nodes, &[old]);
            let new = wait_new_host(&mut w, &survivors, old);
            // The app removes the dead host, so the roster matches the mesh.
            let old_pid = pid(&w, old);
            w.command(new, Command::RemovePeer(old_pid));
            assert!(
                w.run_until_pred(10_000, |w| discovered(w, watcher).len() == 2),
                "players {players} seed {seed}: new host not found"
            );
            let d = discovered(&w, watcher).pop().unwrap();
            assert_eq!(d.session_id, session, "same session, new host");
            assert_eq!(d.route, w.current_route(new));
            w.command(watcher, Command::JoinDiscovered(d));
            assert!(
                w.run_until_pred(30_000, |w| joined(w, watcher)),
                "players {players} seed {seed}: {:?}",
                rejection(&w, watcher)
            );
            let mut all = survivors.clone();
            all.push(watcher);
            assert!(
                w.run_until_pred(20_000, |w| active_mesh(w, &all)),
                "players {players} seed {seed}: mesh did not complete"
            );
            assert!(play(&mut w, watcher, &[1]).is_ok());
            wait_converged(&mut w, &all);
        }
    }
}

#[test]
fn a_session_that_ends_is_reported_lost() {
    for players in [2u32, 4, 8] {
        for seed in seeds(15_500, players) {
            let (mut w, nodes) = session_of(seed, players);
            let watcher = w.add_client(client_opts());
            w.command(watcher, Command::StartDiscovery(DiscoveryFilter::default()));
            assert!(w.run_until_pred(5_000, |w| discovered(w, watcher).len() == 1));
            w.command(nodes[0], Command::End);
            assert!(
                w.run_until_pred(5_000, |w| lost(w, watcher) == 1),
                "players {players} seed {seed}"
            );
        }
    }
}
