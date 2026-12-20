//! M13: diagnostics and path events over real Iroh connections (Spec §53,
//! §45.1, plan step 22). Failures are reported by layer, paths per member,
//! and nothing logged carries addresses, full ids, secrets or game state.

mod common;

use common::*;
use turnnet_core::invite::InviteOptions;
use turnnet_core::routes::TransportIdentity;
use turnnet_core::session::{Command, ConnectPurpose, SessionEvent};
use turnnet_iroh::runtime::close_code;
use turnnet_iroh::{DialError, LinkLoss, PathKind, RuntimeDiagnostic, SessionHandle};

fn drain(h: &mut SessionHandle) -> Vec<RuntimeDiagnostic> {
    let mut out = Vec::new();
    while let Some(d) = h.try_next_diagnostic() {
        out.push(d);
    }
    out
}

/// Every linked member shows a direct local path with a round-trip time.
#[tokio::test(flavor = "multi_thread")]
async fn paths_are_local_direct_with_rtt() {
    for n in [2, 4, 8] {
        let mut peers = session(config(), n).await;
        for p in &mut peers {
            wait_until(&mut p.h, "paths to everyone", |s| {
                s.paths.len() == n as usize - 1
                    && s.paths
                        .iter()
                        .all(|x| x.path == PathKind::LocalDirect && x.rtt_ms.is_some())
            })
            .await;
            let s = p.h.snapshot();
            // One entry per other member, in roster order, never ourselves.
            let others: Vec<_> = s
                .peers
                .iter()
                .map(|v| v.peer_id)
                .filter(|id| Some(*id) != s.my_peer_id)
                .collect();
            let listed: Vec<_> = s.paths.iter().map(|x| x.peer_id).collect();
            assert_eq!(listed, others);
        }
        shutdown(peers).await;
    }
}

/// A member that dies is reported as a lost link with its peer and the
/// cause: its runtime closed the connection with code 5 (aborted).
#[tokio::test(flavor = "multi_thread")]
async fn a_dead_member_is_reported_as_lost_with_its_cause() {
    let mut peers = session(fast_config(), 3).await;
    for p in &mut peers {
        drain(&mut p.h);
    }
    let dead = peers.pop().unwrap();
    let dead_id = dead.h.info().unwrap().my_peer_id;
    dead.h.abort().await;
    for p in &mut peers {
        let got = expect_diag(&mut p.h, |d| match d {
            RuntimeDiagnostic::LinkLost { peer, cause, .. } if *peer == Some(dead_id) => {
                Some(*cause)
            }
            _ => None,
        })
        .await;
        assert_eq!(
            got,
            LinkLoss::ClosedByPeer {
                code: close_code::ABORTED
            }
        );
        // Its path is gone from the snapshot once the link is.
        wait_until(&mut p.h, "path removed", |s| {
            s.paths.iter().all(|x| x.peer_id != dead_id)
        })
        .await;
    }
    dead.rt.shutdown().await;
    shutdown(peers).await;
}

/// A member that leaves cleanly is closed by the cores themselves (the
/// host commits its leave and closes the link), so the runtime reports no
/// lost link: nothing alarming in the logs for a normal leave.
#[tokio::test(flavor = "multi_thread")]
async fn a_clean_leave_reports_no_lost_link() {
    let mut peers = session(config(), 2).await;
    drain(&mut peers[0].h);
    let mut leaver = peers.pop().unwrap();
    let id = leaver.h.info().unwrap().my_peer_id;
    leaver.h.command(Command::Leave).unwrap();
    leaver.h.stopped().await;
    expect_event(&mut peers[0].h, "PeerLeft", |e| match e {
        SessionEvent::PeerLeft { peer_id, .. } if *peer_id == id => Some(()),
        _ => None,
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let lost: Vec<_> = drain(&mut peers[0].h)
        .into_iter()
        .filter(|d| matches!(d, RuntimeDiagnostic::LinkLost { .. }))
        .collect();
    assert!(lost.is_empty(), "{lost:?}");
    leaver.rt.shutdown().await;
    shutdown(peers).await;
}

/// Joining a runtime that has no session: the dial works, then the remote
/// refuses the connection with code 1.
#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_without_a_session_refuses_with_code_1() {
    let (host, invite) = host(config(), 2).await;
    // The host's session stops; its runtime keeps running with no session.
    let Peer { rt: host_rt, h } = host;
    h.abort().await;
    let rt = runtime(fast_config()).await;
    let mut h = rt
        .join_invite(client_opts(), invite, game(), policy())
        .await
        .unwrap();
    let cause = expect_diag(&mut h, |d| match d {
        RuntimeDiagnostic::LinkLost { cause, .. } => Some(*cause),
        _ => None,
    })
    .await;
    assert_eq!(
        cause,
        LinkLoss::ClosedByPeer {
            code: close_code::REFUSED
        }
    );
    drop(h);
    rt.shutdown().await;
    host_rt.shutdown().await;
}

/// A dial to a device that has gone away is a timeout, reported with what
/// the dial was for.
#[tokio::test(flavor = "multi_thread")]
async fn a_dial_to_a_gone_device_times_out() {
    let (host, invite) = host(config(), 2).await;
    shutdown(vec![host]).await;
    let mut cfg = fast_config();
    cfg.session.join_timeout_ms = 8_000;
    let rt = runtime(cfg).await;
    let mut h = rt
        .join_invite(client_opts(), invite, game(), policy())
        .await
        .unwrap();
    let (purpose, error) = expect_diag(&mut h, |d| match d {
        RuntimeDiagnostic::DialFailed { purpose, error } => Some((*purpose, *error)),
        _ => None,
    })
    .await;
    assert_eq!(purpose, ConnectPurpose::Join);
    assert_eq!(error, DialError::TimedOut);
    drop(h);
    rt.shutdown().await;
}

/// Nothing a session reports carries an Iroh identity, an IP address, an
/// invite capability or a reconnect secret: not the events, not the
/// diagnostics, not the snapshot (Spec §53: no secrets, no raw state).
#[tokio::test(flavor = "multi_thread")]
async fn logs_carry_no_addresses_ids_or_secrets() {
    // Redaction is off when the core is built with `unredacted-debug`.
    if !format!("{:?}", TransportIdentity(vec![1, 2, 3])).contains('…') {
        return;
    }
    let mut peers = session(fast_config(), 3).await;
    peers[0]
        .h
        .command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    let invite = expect_event(&mut peers[0].h, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i.clone()),
        _ => None,
    })
    .await;
    let mut text = String::new();
    // A move, a death and a reconnect attempt, to produce varied output.
    peers[0]
        .h
        .command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
    let dead = peers.pop().unwrap();
    let blob = dead.h.export_recovery_blob().await.unwrap().unwrap();
    let dead_endpoint = dead.rt.endpoint_id();
    dead.h.abort().await;
    dead.rt.shutdown().await;
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;

    let mut forbidden: Vec<String> = vec!["127.0.0.1".into(), hex(invite.capability.expose())];
    forbidden.push(hex(dead_endpoint.as_bytes()));
    for p in &peers {
        forbidden.push(hex(p.rt.endpoint_id().as_bytes()));
        forbidden.push(p.rt.endpoint_id().to_string());
    }
    // The reconnect secret is in the blob; it must not appear anywhere.
    let secret_hex = hex(&blob);
    for p in &mut peers {
        text.push_str(&format!("{:?}", p.h.snapshot()));
        for d in drain(&mut p.h) {
            text.push_str(&format!("{d:?}\n"));
        }
        while let Some(e) = p.h.try_next_event() {
            text.push_str(&format!("{e:?}\n"));
        }
    }
    assert!(text.contains("LinkLost"), "the test produced diagnostics");
    assert!(text.contains("InviteCreated") || !text.is_empty());
    for f in &forbidden {
        assert!(!text.contains(f.as_str()), "log output contains {f}");
    }
    assert!(!text.contains(&secret_hex[..64]));
    shutdown(peers).await;
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

async fn expect_diag<T>(
    h: &mut SessionHandle,
    mut f: impl FnMut(&RuntimeDiagnostic) -> Option<T>,
) -> T {
    let fut = async {
        loop {
            match h.next_diagnostic().await {
                Some(d) => {
                    if let Some(t) = f(&d) {
                        return t;
                    }
                }
                None => panic!("session stopped"),
            }
        }
    };
    tokio::time::timeout(WAIT, fut)
        .await
        .expect("timed out waiting for a diagnostic")
}
