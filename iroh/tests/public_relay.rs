//! M19 opt-in smoke test through n0's public relays (Decisions TEST-012,
//! TEST-014). Never in CI, never by default: it sends encrypted test traffic,
//! and this machine's public IP, to an outside service.
//!
//! ```bash
//! TN_PUBLIC_RELAY=1 cargo test -p turnnet-iroh --test public_relay -- --ignored --nocapture
//! ```
//!
//! Two runtimes in this process, with `RelayConfig::IrohPublic`: the host's
//! QUIC socket on IPv4 loopback, the member's on IPv6 loopback. They have no
//! direct path to each other, so every packet between them goes through one
//! of n0's relays over the real Internet. They join by invite and play.

mod common;

use std::time::{Duration, Instant};

use common::*;
use turnnet_core::config::{ClientOptions, CreateSessionOptions, PlayProfile};
use turnnet_core::invite::InviteOptions;
use turnnet_core::session::{Command, SessionEvent};
use turnnet_iroh::{InternetConfig, IrohRoute, PathKind, Profile, RelayConfig, RuntimeConfig};

fn public(bind: &str) -> RuntimeConfig {
    RuntimeConfig {
        bind: Some(bind.parse().unwrap()),
        ..RuntimeConfig::for_profile(Profile::Internet(InternetConfig::new(
            RelayConfig::IrohPublic,
        )))
    }
}

/// Generous: the public Internet, not loopback.
const NET_WAIT: Duration = Duration::from_secs(60);

async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(NET_WAIT, f)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "sends traffic to n0's public relays; run with TN_PUBLIC_RELAY=1 and --ignored"]
async fn two_players_through_a_public_relay() {
    if std::env::var("TN_PUBLIC_RELAY").as_deref() != Ok("1") {
        eprintln!("skipped: set TN_PUBLIC_RELAY=1 to send traffic to n0's public relays");
        return;
    }
    let start = Instant::now();
    let host_rt = runtime(public("127.0.0.1:0")).await;
    let mut host = host_rt
        .create_session(
            CreateSessionOptions {
                play_profile: PlayProfile::Internet,
                ..create_opts(2)
            },
            game(),
            policy(),
        )
        .await
        .unwrap();
    host.command(Command::CreateInvite(InviteOptions::default()))
        .unwrap();
    let invite = within("the invite (the host must reach a public relay)", async {
        loop {
            match host.next_event().await {
                Some(SessionEvent::InviteCreated(i)) => return i,
                Some(_) => {}
                None => panic!("host stopped"),
            }
        }
    })
    .await;
    let route = IrohRoute::from_descriptor(&invite.host_route).unwrap();
    let relay = route.relay_url.clone().expect("the invite names a relay");
    eprintln!(
        "invite after {} ms, host relay {relay}",
        start.elapsed().as_millis()
    );

    let member_rt = runtime(public("[::1]:0")).await;
    let mut member = member_rt
        .join_invite(
            ClientOptions {
                play_profile: PlayProfile::Internet,
                ..client_opts()
            },
            invite,
            game(),
            policy(),
        )
        .await
        .unwrap();
    within("SessionJoined", async {
        loop {
            match member.next_event().await {
                Some(SessionEvent::SessionJoined { .. }) => return,
                Some(SessionEvent::JoinRejected { reason }) => panic!("rejected: {reason:?}"),
                Some(_) => {}
                None => panic!("member stopped"),
            }
        }
    })
    .await;
    eprintln!("joined after {} ms", start.elapsed().as_millis());

    // Six moves, in turn, over the relay.
    let mut peers = [&mut host, &mut member];
    for k in 0..6u64 {
        let p = &mut peers[(k % 2) as usize];
        within("previous moves", p.wait_for(|s| counter(s) == k)).await;
        p.command(Command::SubmitAction {
            payload: vec![1],
            action_id: None,
        })
        .unwrap();
    }
    for p in peers.iter_mut() {
        within("every move", p.wait_for(|s| counter(s) == 6)).await;
    }
    let s = host.snapshot();
    let path = s.paths.first().copied().expect("the host is linked");
    eprintln!(
        "6 moves done after {} ms; host's path {:?}, rtt {:?} ms",
        start.elapsed().as_millis(),
        path.path,
        path.rtt_ms
    );
    assert_eq!(path.path, PathKind::Relayed, "no direct path is possible");
    let a = host.info().unwrap().commit_hash;
    let b = member.info().unwrap().commit_hash;
    assert_eq!(a, b, "same head on both");

    drop(host);
    drop(member);
    host_rt.shutdown().await;
    member_rt.shutdown().await;
}
