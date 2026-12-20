//! M12: large states on their own QUIC streams (Decisions STREAM-001, plan
//! P-4), over real Iroh connections on 127.0.0.1.

mod common;

use common::*;
use iroh::endpoint::{ConnectionError, VarInt, presets};
use iroh::{Endpoint, RelayMode};
use turnnet_core::config::SessionConfig;
use turnnet_core::invite::InviteOptions;
use turnnet_core::session::{Command, SessionEvent};
use turnnet_iroh::runtime::close_code;
use turnnet_iroh::{IrohRoute, RuntimeConfig};

const MIB: u32 = 1024 * 1024;

fn sixteen_mib() -> RuntimeConfig {
    RuntimeConfig {
        session: SessionConfig {
            max_state_payload: 16 * MIB as usize,
            max_frame_bytes: 16 * MIB as usize + 64 * 1024,
            ..SessionConfig::default()
        },
        ..config()
    }
}

/// Host plus joiners, all playing a game whose states are `pad` bytes.
async fn padded_session(
    cfg: RuntimeConfig,
    n: u32,
    pad: u32,
) -> (Vec<Peer>, turnnet_core::invite::TurnNetInvite) {
    let rt = runtime(cfg.clone()).await;
    let mut h = rt
        .create_session(create_opts(8), padded_game(pad), policy())
        .await
        .unwrap();
    h.command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    let invite = expect_event(&mut h, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated(i) => Some(i.clone()),
        _ => None,
    })
    .await;
    let mut peers = vec![Peer { rt, h }];
    for _ in 1..n {
        let rt = runtime(cfg.clone()).await;
        let mut h = rt
            .join_invite(client_opts(), invite.clone(), padded_game(pad), policy())
            .await
            .unwrap();
        expect_event(&mut h, "SessionJoined", |e| {
            matches!(e, SessionEvent::SessionJoined { .. }).then_some(())
        })
        .await;
        peers.push(Peer { rt, h });
    }
    for p in &mut peers {
        wait_until(&mut p.h, "mesh", |s| mesh_complete(s, n)).await;
    }
    (peers, invite)
}

async fn take_turns(peers: &mut [Peer], moves: u64) {
    let n = peers.len() as u64;
    for k in 0..moves {
        let p = &mut peers[(k % n) as usize];
        wait_until(&mut p.h, "previous moves", |s| counter(s) == k).await;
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

fn head_len(p: &Peer) -> usize {
    p.h.snapshot()
        .head_state
        .map_or(0, |r| r.public_state.len())
}

async fn one_mib(n: u32) {
    let pad = MIB - 4096;
    let (mut peers, invite) = padded_session(config(), n, pad).await;
    take_turns(&mut peers, u64::from(n) * 2).await;
    for p in &mut peers {
        wait_until(&mut p.h, "converged", |s| counter(s) == u64::from(n) * 2).await;
        assert_eq!(head_len(p), pad as usize);
    }
    if n < 8 {
        // A late joiner gets the large head in its JOIN_ACCEPT, on a stream.
        let rt = runtime(config()).await;
        let mut h = rt
            .join_invite(client_opts(), invite, padded_game(pad), policy())
            .await
            .unwrap();
        expect_event(&mut h, "SessionJoined", |e| {
            matches!(e, SessionEvent::SessionJoined { .. }).then_some(())
        })
        .await;
        let p = Peer { rt, h };
        assert_eq!(head_len(&p), pad as usize);
        assert_eq!(counter(&p.h.snapshot()), u64::from(n) * 2);
        peers.push(p);
    }
    for p in &mut peers {
        while let Some(d) = p.h.try_next_diagnostic() {
            if let turnnet_iroh::RuntimeDiagnostic::Core(
                turnnet_core::session::Diagnostic::TransferFailed { detail, .. },
            ) = d
            {
                panic!("transfer failed: {detail}");
            }
        }
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_mib_states_2() {
    one_mib(2).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn one_mib_states_4() {
    one_mib(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn one_mib_states_8() {
    one_mib(8).await;
}

/// The hard cap: a 16 MiB state, two players and a late joiner.
#[tokio::test(flavor = "multi_thread")]
async fn a_sixteen_mib_state() {
    let pad = 16 * MIB - 4096;
    let (mut peers, invite) = padded_session(sixteen_mib(), 2, pad).await;
    take_turns(&mut peers, 2).await;
    for p in &mut peers {
        wait_until(&mut p.h, "converged", |s| counter(s) == 2).await;
        assert_eq!(head_len(p), pad as usize);
    }
    let rt = runtime(sixteen_mib()).await;
    let mut h = rt
        .join_invite(client_opts(), invite, padded_game(pad), policy())
        .await
        .unwrap();
    expect_event(&mut h, "SessionJoined", |e| {
        matches!(e, SessionEvent::SessionJoined { .. }).then_some(())
    })
    .await;
    assert_eq!(
        h.snapshot().head_state.unwrap().public_state.len(),
        pad as usize
    );
    drop(h);
    rt.shutdown().await;
    shutdown(peers).await;
}

/// A stream longer than the frame limit closes the link while it is being
/// read, before it is all buffered (Spec §12.2: size-check before reading).
#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_stream_closes_the_link() {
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
    // Open the control stream with the start of a frame, so the link is up.
    let (mut s, _r) = conn.open_bi().await.unwrap();
    s.write_all(&100u32.to_be_bytes()).await.unwrap();
    let limit = SessionConfig::default().max_frame_bytes + 4;
    let mut u = conn.open_uni().await.unwrap();
    let chunk = vec![0u8; 64 * 1024];
    let _ = u.write_all(&[1u8; 16]).await;
    let mut sent = 0;
    while sent <= limit + chunk.len() {
        if u.write_all(&chunk).await.is_err() {
            break;
        }
        sent += chunk.len();
    }
    let _ = u.finish();
    let e = tokio::time::timeout(WAIT, conn.closed()).await.unwrap();
    assert!(
        matches!(&e, ConnectionError::ApplicationClosed(c) if c.error_code == VarInt::from_u32(close_code::VIOLATION)),
        "{e:?}"
    );
    ep.close().await;
    shutdown(vec![host]).await;
}
