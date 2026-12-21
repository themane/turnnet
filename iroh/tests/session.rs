//! M10: sessions over real Iroh connections on 127.0.0.1 (plan §7).
//!
//! Every count from 2 to 8: create, join by invite, full mesh, every player
//! moves once, all devices agree on the head, a client leaves, the host ends.
//! Then the failure paths: rejected joins, unreachable host, one session per
//! runtime, hostile bytes on a link, a peer that dies without a goodbye.

mod common;

use std::time::Duration;

use common::*;
use iroh::endpoint::{ConnectionError, VarInt, presets};
use iroh::{Endpoint, RelayMode};
use turnnet_core::session::{
    Command, JoinRejectReason, LeaveReason, PeerConnectivity, SessionEndReason, SessionEvent,
    SessionState,
};
use turnnet_iroh::runtime::close_code;
use turnnet_iroh::{IrohRoute, SessionError};

/// `moves` moves in turn order: each player waits until it has seen every
/// earlier move, submits, and gets exactly one result (ActionCommitted).
async fn take_turns(peers: &mut [Peer], moves: usize) {
    let n = peers.len();
    for k in 0..moves {
        let p = &mut peers[k % n];
        wait_until(&mut p.h, "previous moves", |s| counter(s) == k as u64).await;
        p.h.command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
        expect_event(&mut p.h, "ActionCommitted", |e| match e {
            SessionEvent::ActionCommitted { .. } => Some(()),
            SessionEvent::ActionRejected { reason, .. } => panic!("rejected: {reason:?}"),
            _ => None,
        })
        .await;
    }
}

async fn play(n: u32) {
    let mut peers = session(config(), n).await;

    // Every player moves once, in turn (one player acts at a time).
    take_turns(&mut peers, n as usize).await;
    for p in &mut peers {
        wait_until(&mut p.h, "counter = n", |s| counter(s) == u64::from(n)).await;
    }
    let head = peers[0].h.info().unwrap();
    for p in &peers {
        let i = p.h.info().unwrap();
        assert_eq!(
            (i.commit_index, i.commit_hash, i.state_version),
            (head.commit_index, head.commit_hash, head.state_version)
        );
    }

    // The newest client leaves; everyone else sees it and keeps a full mesh.
    let mut leaver = peers.pop().unwrap();
    let leaver_id = leaver.h.info().unwrap().my_peer_id;
    leaver.h.command(Command::Leave).unwrap();
    expect_event(&mut leaver.h, "SessionEnded(Left)", |e| match e {
        SessionEvent::SessionEnded { reason } => {
            assert_eq!(*reason, SessionEndReason::Left);
            Some(())
        }
        _ => None,
    })
    .await;
    leaver.h.stopped().await;
    for p in &mut peers {
        expect_event(&mut p.h, "PeerLeft", |e| match e {
            SessionEvent::PeerLeft { peer_id, reason } if *peer_id == leaver_id => {
                assert_eq!(*reason, LeaveReason::Voluntary);
                Some(())
            }
            _ => None,
        })
        .await;
        wait_until(&mut p.h, "mesh of n-1", |s| mesh_complete(s, n - 1)).await;
    }
    // The runtime is free for a new session once the old one has stopped.
    assert!(!leaver.rt.has_session());
    leaver.rt.shutdown().await;

    // The host ends the session for everyone.
    peers[0].h.command(Command::End).unwrap();
    for p in &mut peers {
        expect_event(&mut p.h, "SessionEnded(Ended)", |e| match e {
            SessionEvent::SessionEnded { reason } => {
                assert_eq!(*reason, SessionEndReason::Ended);
                Some(())
            }
            _ => None,
        })
        .await;
        tokio::time::timeout(WAIT, p.h.stopped()).await.unwrap();
        assert_eq!(p.h.state(), SessionState::Ended);
        // After the end the event stream finishes.
        while p.h.next_event().await.is_some() {}
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn play_2() {
    play(2).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn play_3() {
    play(3).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn play_4() {
    play(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn play_5() {
    play(5).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn play_6() {
    play(6).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn play_7() {
    play(7).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn play_8() {
    play(8).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_moves_from_everyone_commit_exactly_once() {
    // 4 players, 10 rounds: 40 moves, each committed once, in order.
    let mut peers = session(config(), 4).await;
    take_turns(&mut peers, 40).await;
    for p in &mut peers {
        wait_until(&mut p.h, "counter = 40", |s| counter(s) == 40).await;
        assert_eq!(p.h.info().unwrap().state_version.get(), 40);
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn simultaneous_moves_get_one_commit_and_stale_rejects() {
    // Not how a turn-based game plays, but it must be safe: when everyone
    // moves against the same state, one commits and the rest are refused as
    // stale (Decisions ACT-005), each with exactly one result.
    let mut peers = session(config(), 4).await;
    for p in &peers {
        p.h.command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
    }
    let mut committed = 0;
    for p in &mut peers {
        expect_event(&mut p.h, "action result", |e| match e {
            SessionEvent::ActionCommitted { .. } => {
                committed += 1;
                Some(())
            }
            SessionEvent::ActionRejected { reason, .. } => {
                assert_eq!(
                    *reason,
                    turnnet_core::session::ActionRejectReason::StaleContext
                );
                Some(())
            }
            _ => None,
        })
        .await;
    }
    assert!(committed >= 1);
    for p in &mut peers {
        wait_until(&mut p.h, "same counter", |s| counter(s) == committed).await;
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_session_rejects_the_next_player() {
    let mut peers = session(config(), 2).await;
    peers[0]
        .h
        .command(Command::CreateInvite(Default::default()))
        .unwrap();
    let invite = expect_event(&mut peers[0].h, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i.clone()),
        _ => None,
    })
    .await;
    let rt = runtime(config()).await;
    let mut h = rt
        .join_invite(client_opts(), invite, game(), policy())
        .await
        .unwrap();
    let r = expect_event(&mut h, "JoinRejected", |e| match e {
        SessionEvent::JoinRejected { reason } => Some(*reason),
        SessionEvent::SessionJoined { .. } => panic!("joined a full session"),
        _ => None,
    })
    .await;
    assert_eq!(r, JoinRejectReason::SessionFull);
    drop(h);
    rt.shutdown().await;
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_app_is_rejected_without_dialing() {
    let (host, invite) = host(config(), 4).await;
    let rt = runtime(config()).await;
    let mut opts = client_opts();
    opts.app_id = b"some.other.game".to_vec();
    let mut h = rt
        .join_invite(opts, invite, game(), policy())
        .await
        .unwrap();
    let r = expect_event(&mut h, "JoinRejected", |e| match e {
        SessionEvent::JoinRejected { reason } => Some(*reason),
        _ => None,
    })
    .await;
    assert_eq!(r, JoinRejectReason::AppMismatch);
    drop(h);
    rt.shutdown().await;
    shutdown(vec![host]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_is_gone_gives_a_rejected_join() {
    let (host, invite) = host(fast_config(), 4).await;
    shutdown(vec![host]).await;
    // Join timeout above the 5 s dial timeout, so each dial fails first.
    let mut cfg = fast_config();
    cfg.session.join_timeout_ms = 8_000;
    let rt = runtime(cfg).await;
    let mut h = rt
        .join_invite(client_opts(), invite, game(), policy())
        .await
        .unwrap();
    let r = expect_event(&mut h, "JoinRejected", |e| match e {
        SessionEvent::JoinRejected { reason } => Some(*reason),
        SessionEvent::SessionJoined { .. } => panic!("joined a stopped host"),
        _ => None,
    })
    .await;
    assert!(
        matches!(r, JoinRejectReason::Unreachable | JoinRejectReason::Timeout),
        "{r:?}"
    );
    // The dial failures were reported as runtime diagnostics.
    let mut saw_dial_failure = false;
    while let Some(d) = h.try_next_diagnostic() {
        saw_dial_failure |= matches!(d, turnnet_iroh::RuntimeDiagnostic::DialFailed { .. });
    }
    assert!(saw_dial_failure);
    drop(h);
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_session_per_runtime() {
    let rt = runtime(config()).await;
    let h = rt
        .create_session(create_opts(2), game(), policy())
        .await
        .unwrap();
    assert!(rt.has_session());
    assert!(matches!(
        rt.create_session(create_opts(2), game(), policy()).await,
        Err(SessionError::Busy)
    ));
    assert!(matches!(
        rt.idle_session(client_opts(), game(), policy()).await,
        Err(SessionError::Busy)
    ));
    // Dropping the handle stops the session and frees the runtime.
    let mut h = h;
    h.command(Command::End).unwrap();
    tokio::time::timeout(WAIT, h.stopped()).await.unwrap();
    assert!(!rt.has_session());
    let h2 = rt
        .create_session(create_opts(3), game(), policy())
        .await
        .unwrap();
    h2.abort().await;
    assert!(!rt.has_session());
    // Bad options are refused and do not hold the slot.
    assert!(matches!(
        rt.create_session(create_opts(9), game(), policy()).await,
        Err(SessionError::Create(_))
    ));
    assert!(!rt.has_session());
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_from_garbage_is_refused_and_frees_the_slot() {
    let rt = runtime(config()).await;
    assert!(matches!(
        rt.restore(b"not a blob", game(), policy()).await,
        Err(SessionError::Restore(_))
    ));
    assert!(!rt.has_session());
    rt.shutdown().await;
}

/// A non-TurnNet client that speaks ALPN `turnnet/2` but sends `bytes`.
async fn hostile(target: &turnnet_core::routes::RouteDescriptor, bytes: &[u8]) -> ConnectionError {
    let ep = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .bind()
        .await
        .unwrap();
    let addr = IrohRoute::from_descriptor(target)
        .unwrap()
        .to_endpoint_addr();
    let conn = ep.connect(addr, turnnet_iroh::ALPN).await.unwrap();
    let (mut s, _r) = conn.open_bi().await.unwrap();
    s.write_all(bytes).await.unwrap();
    let e = tokio::time::timeout(WAIT, conn.closed()).await.unwrap();
    ep.close().await;
    e
}

fn closed_with(e: &ConnectionError, code: u32) -> bool {
    matches!(e, ConnectionError::ApplicationClosed(c) if c.error_code == VarInt::from_u32(code))
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_bytes_close_only_that_link() {
    let mut peers = session(config(), 3).await;
    let route = peers[0].rt.local_route();
    let max = turnnet_core::config::SessionConfig::default().max_frame_bytes as u32;
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("zero-length frame", vec![0, 0, 0, 0]),
        ("oversized length", (max + 1).to_be_bytes().to_vec()),
        (
            "garbage envelope",
            [&5u32.to_be_bytes()[..], &[0xff; 5]].concat(),
        ),
    ];
    for (what, bytes) in cases {
        let e = hostile(&route, &bytes).await;
        assert!(
            closed_with(&e, close_code::VIOLATION),
            "{what}: expected VIOLATION, got {e:?}"
        );
    }
    // The real session is unharmed: a move still commits everywhere.
    peers[1]
        .h
        .command(Command::SubmitAction {
            payload: vec![2],
            action_id: None,
        })
        .unwrap();
    for p in &mut peers {
        wait_until(&mut p.h, "counter = 2", |s| counter(s) == 2).await;
        assert!(mesh_complete(&p.h.snapshot(), 3));
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_never_opens_a_stream_is_dropped() {
    let (host, _invite) = host(config(), 2).await;
    let ep = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .bind()
        .await
        .unwrap();
    let addr = IrohRoute::from_descriptor(&host.rt.local_route())
        .unwrap()
        .to_endpoint_addr();
    let conn = ep.connect(addr, turnnet_iroh::ALPN).await.unwrap();
    let e = tokio::time::timeout(Duration::from_secs(20), conn.closed())
        .await
        .expect("closed by the host");
    assert!(closed_with(&e, close_code::REFUSED), "{e:?}");
    ep.close().await;
    shutdown(vec![host]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_dies_is_seen_as_unreachable() {
    let mut peers = session(fast_config(), 3).await;
    let dead = peers.pop().unwrap();
    let dead_id = dead.h.info().unwrap().my_peer_id;
    dead.h.abort().await; // like a process death: no PEER_LEFT
    dead.rt.shutdown().await;
    for p in &mut peers {
        wait_until(&mut p.h, "dead peer unreachable", |s| {
            s.peers.iter().any(|v| {
                v.peer_id == dead_id && v.connectivity == Some(PeerConnectivity::Unreachable)
            })
        })
        .await;
        // Still a member: connectivity is not membership (Decisions §9).
        assert_eq!(p.h.info().unwrap().active_players, 3);
    }
    // The other two still play.
    peers[1]
        .h
        .command(Command::SubmitAction {
            payload: vec![5],
            action_id: None,
        })
        .unwrap();
    for p in &mut peers {
        wait_until(&mut p.h, "counter = 5", |s| counter(s) == 5).await;
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_blob_is_available_after_joining() {
    let peers = session(config(), 2).await;
    for p in &peers {
        let blob = p.h.export_recovery_blob().await.unwrap();
        assert!(blob.is_some_and(|b| !b.is_empty()));
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_snapshot_already_shows_what_an_event_reports() {
    // The host's own move commits inside one core step. When the app reads
    // ActionCommitted, the snapshot must already hold that commit; otherwise
    // a turn-based app reads the old state and moves twice.
    let mut peers = session(config(), 2).await;
    for round in 0..20u64 {
        let p = &mut peers[(round % 2) as usize];
        wait_until(&mut p.h, "previous move", |s| counter(s) == round).await;
        p.h.command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
        let at = expect_event(&mut p.h, "ActionCommitted", |e| match e {
            SessionEvent::ActionCommitted { commit_index, .. } => Some(*commit_index),
            _ => None,
        })
        .await;
        let s = p.h.snapshot();
        assert!(s.info.as_ref().unwrap().commit_index >= at);
        assert_eq!(counter(&s), round + 1);
    }
    shutdown(peers).await;
}

/// RES-001 over real Iroh: the host exports a resume blob, ends the session
/// and hosts a new one from it on the same runtime; the players join the new
/// session by invite (the manual acknowledgement) and play on from the same
/// state. A member has no resume blob. (Dropping the game by changing every
/// address is tested in the simulator, `sim/tests/resume.rs`.)
async fn resume_on_the_same_runtimes(n: u32) {
    let mut peers = session(config(), n).await;
    take_turns(&mut peers, n as usize).await;
    for p in &peers[1..] {
        assert_eq!(p.h.export_resume_blob().await.unwrap(), None);
    }
    let blob = peers[0]
        .h
        .export_resume_blob()
        .await
        .unwrap()
        .expect("host exports");
    let resumed = turnnet_core::session::ResumedGame::decode(&blob, &*policy()).unwrap();
    assert_eq!(resumed.seats.len(), n as usize);
    assert_eq!(resumed.max_players, n);

    peers[0].h.command(Command::End).unwrap();
    for p in &mut peers {
        tokio::time::timeout(WAIT, p.h.stopped()).await.unwrap();
        assert!(!p.rt.has_session());
    }

    let mut h = peers[0]
        .rt
        .create_session(resumed.create_options(Vec::new()), game(), policy())
        .await
        .expect("resumed session created");
    assert_eq!(counter(&h.snapshot()), u64::from(n), "the state came over");
    h.command(Command::CreateInvite(
        turnnet_core::invite::InviteOptions::default(),
    ))
    .unwrap();
    let invite = expect_event(&mut h, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i.clone()),
        _ => None,
    })
    .await;
    peers[0].h = h;
    for p in &mut peers[1..] {
        let mut h =
            p.rt.join_invite(client_opts(), invite.clone(), game(), policy())
                .await
                .expect("join started");
        expect_event(&mut h, "SessionJoined", |e| match e {
            SessionEvent::SessionJoined { .. } => Some(()),
            SessionEvent::JoinRejected { reason } => panic!("join rejected: {reason:?}"),
            _ => None,
        })
        .await;
        p.h = h;
    }
    for p in &mut peers {
        wait_until(&mut p.h, "full mesh", |s| mesh_complete(s, n)).await;
        assert_eq!(counter(&p.h.snapshot()), u64::from(n));
    }
    // take_turns counts from 0, so play one more move per player by hand.
    for (k, p) in peers.iter_mut().enumerate() {
        let want = u64::from(n) + k as u64;
        wait_until(&mut p.h, "previous moves", |s| counter(s) == want).await;
        p.h.command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
        expect_event(&mut p.h, "ActionCommitted", |e| match e {
            SessionEvent::ActionCommitted { .. } => Some(()),
            SessionEvent::ActionRejected { reason, .. } => panic!("rejected: {reason:?}"),
            _ => None,
        })
        .await;
    }
    for p in &mut peers {
        wait_until(&mut p.h, "every move", |s| counter(s) == 2 * u64::from(n)).await;
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_2() {
    resume_on_the_same_runtimes(2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_4() {
    resume_on_the_same_runtimes(4).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_8() {
    resume_on_the_same_runtimes(8).await;
}
