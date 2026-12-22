//! The bindings' API driven from Rust, as Kotlin drives it: in-process
//! runtimes on 127.0.0.1, real QUIC, app callbacks implemented here.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use turnnet_ffi::*;

const APP: &[u8] = b"turnnet.ffi.test";
const WAIT: Duration = Duration::from_secs(30);

/// A big-endian u64 counter; each action adds its first byte. A first byte
/// of 0 is refused with code 7; 255 makes the callback fail.
#[derive(Default)]
struct Counter {
    committed: AtomicU64,
}

fn enc(v: u64) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

fn dec(b: &[u8]) -> u64 {
    b.get(..8)
        .map_or(0, |s| u64::from_be_bytes(s.try_into().unwrap()))
}

impl GameCallbacks for Counter {
    fn validate_and_apply(
        &self,
        _actor: String,
        action: Vec<u8>,
        state: Vec<u8>,
    ) -> Result<ActionResult, CallbackError> {
        match action.first() {
            None | Some(0) => Ok(ActionResult::Rejected { reason_code: 7 }),
            Some(255) => Err(CallbackError::Failed {
                reason: "boom".into(),
            }),
            Some(&a) => Ok(ActionResult::Accepted {
                new_state: enc(dec(&state) + u64::from(a)),
            }),
        }
    }

    fn on_state_committed(
        &self,
        visible: StateRepresentation,
        _: u64,
        _: u64,
    ) -> Result<(), CallbackError> {
        self.committed
            .store(dec(&visible.public_state), Ordering::SeqCst);
        Ok(())
    }
}

fn lan() -> RuntimeSettings {
    RuntimeSettings {
        profile: NetworkProfile::LocalLan,
        bind: Some("127.0.0.1:0".into()),
        session: None,
    }
}

fn create(n: u32) -> CreateOptions {
    CreateOptions {
        max_players: n,
        initial_game_state: enc(0),
        join_policy: JoinPolicy::Open,
        app_id: APP.to_vec(),
        display_metadata: vec![],
    }
}

fn client() -> ClientOptions {
    ClientOptions {
        app_id: APP.to_vec(),
        display_metadata: vec![],
    }
}

async fn expect<T>(
    s: &Arc<NativeSession>,
    what: &str,
    mut f: impl FnMut(&SessionEvent) -> Option<T>,
) -> T {
    tokio::time::timeout(WAIT, async {
        loop {
            // `u64::MAX`: every earlier event counts as seen (no cancellation here).
            let NextItem::Item { value } = s.clone().next_event(u64::MAX, None).await else {
                panic!("stopped waiting for {what}")
            };
            let SequencedItem::Event(e) = value.item else {
                panic!("not an event")
            };
            if let Some(t) = f(&e) {
                return t;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

async fn wait_snapshot(s: &NativeSession, what: &str, f: impl Fn(&Snapshot) -> bool) {
    tokio::time::timeout(WAIT, async {
        if f(&s.snapshot()) {
            return;
        }
        while let Some(snap) = s.next_snapshot().await {
            if f(&snap) {
                return;
            }
        }
        panic!("stopped waiting for {what}");
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

fn mesh(s: &Snapshot, n: u32) -> bool {
    s.info.as_ref().is_some_and(|i| i.active_players == n)
        && s.peers
            .iter()
            .filter(|p| {
                p.status == MemberStatus::Active && Some(&p.peer_id) != s.my_peer_id.as_ref()
            })
            .all(|p| p.connectivity == Some(PeerConnectivity::Connected))
}

struct Peer {
    rt: Arc<NativeRuntime>,
    s: Arc<NativeSession>,
    game: Arc<Counter>,
}

async fn invite(s: &Arc<NativeSession>) -> Vec<u8> {
    s.create_invite(InviteSettings::default()).unwrap();
    expect(s, "InviteCreated", |e| match e {
        SessionEvent::InviteCreated { invite, .. } => Some(invite.clone()),
        _ => None,
    })
    .await
}

async fn session(n: u32) -> Vec<Peer> {
    let rt = start_runtime(lan()).await.unwrap();
    let game = Arc::new(Counter::default());
    let s = rt
        .create_session(create(n), game.clone(), None)
        .await
        .unwrap();
    let inv = invite(&s).await;
    let mut peers = vec![Peer { rt, s, game }];
    for _ in 1..n {
        let rt = start_runtime(lan()).await.unwrap();
        let game = Arc::new(Counter::default());
        let s = rt
            .join_invite(client(), inv.clone(), game.clone(), None)
            .await
            .unwrap();
        expect(&s, "SessionJoined", |e| match e {
            SessionEvent::SessionJoined { .. } => Some(()),
            SessionEvent::JoinRejected { reason } => panic!("rejected {reason:?}"),
            _ => None,
        })
        .await;
        peers.push(Peer { rt, s, game });
    }
    for p in &peers {
        wait_snapshot(&p.s, "mesh", |s| mesh(s, n)).await;
    }
    peers
}

async fn shutdown(peers: Vec<Peer>) {
    for p in peers {
        p.rt.shutdown().await;
    }
}

async fn play(n: u32) {
    let peers = session(n).await;
    let mut total = 0;
    for (i, p) in peers.iter().enumerate() {
        let add = i as u8 + 1;
        p.s.submit_action(vec![add], None).unwrap();
        expect(&p.s, "ActionCommitted", |e| match e {
            SessionEvent::ActionCommitted { .. } => Some(()),
            SessionEvent::ActionRejected { reason, .. } => panic!("rejected {reason:?}"),
            _ => None,
        })
        .await;
        total += u64::from(add);
        for q in &peers {
            wait_snapshot(&q.s, "counter", |s| {
                s.head_state.as_ref().map(|r| dec(&r.public_state)) == Some(total)
            })
            .await;
        }
    }
    for p in &peers {
        assert_eq!(p.game.committed.load(Ordering::SeqCst), total);
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plays_at_2_4_8() {
    for n in [2, 4, 8] {
        play(n).await;
    }
}

/// An adapter that fails is contained: code 0 and a `CallbackFailed`; the
/// session goes on and a good action still commits.
#[tokio::test(flavor = "multi_thread")]
async fn failing_adapter_is_contained() {
    let peers = session(2).await;
    let member = &peers[1].s;
    member.submit_action(vec![255], None).unwrap();
    let reason = expect(member, "ActionRejected", |e| match e {
        SessionEvent::ActionRejected { reason, .. } => Some(*reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, ActionRejectReason::GameRules { code: 0 });
    let d = tokio::time::timeout(WAIT, async {
        loop {
            match peers[0].s.clone().next_diagnostic(u64::MAX, None).await {
                NextItem::Item {
                    value:
                        Sequenced {
                            item: SequencedItem::Diagnostic(d @ Diagnostic::CallbackFailed { .. }),
                            ..
                        },
                } => return d,
                NextItem::Item { .. } | NextItem::TimedOut => {}
                NextItem::Stopped => panic!("stopped"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        d,
        Diagnostic::CallbackFailed {
            callback: CallbackName::ValidateAndApply,
            message: "boom".into()
        }
    );
    member.submit_action(vec![0], None).unwrap();
    let reason = expect(member, "ActionRejected", |e| match e {
        SessionEvent::ActionRejected { reason, .. } => Some(*reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, ActionRejectReason::GameRules { code: 7 });
    member.submit_action(vec![3], None).unwrap();
    expect(member, "ActionCommitted", |e| {
        matches!(e, SessionEvent::ActionCommitted { .. }).then_some(())
    })
    .await;
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals_are_typed() {
    assert!(matches!(
        start_runtime(RuntimeSettings {
            bind: Some("not an address".into()),
            ..lan()
        })
        .await,
        Err(TurnNetError::BadBindAddress)
    ));
    assert!(matches!(
        start_runtime(RuntimeSettings {
            profile: NetworkProfile::Internet {
                relays: Relays::Custom { urls: vec![] },
                invite_ready_timeout_ms: 1000,
                relay_root_certs: vec![],
            },
            ..lan()
        })
        .await,
        Err(TurnNetError::BadRelayConfig { .. })
    ));
    assert!(matches!(
        decode_invite(vec![1, 2, 3]),
        Err(TurnNetError::InvalidInvite { .. })
    ));

    let rt = start_runtime(lan()).await.unwrap();
    let game = Arc::new(Counter::default());
    for bad in [0, 1, 9] {
        assert!(matches!(
            rt.create_session(create(bad), game.clone(), None).await,
            Err(TurnNetError::InvalidOptions { .. })
        ));
    }
    let s = rt
        .create_session(create(2), game.clone(), None)
        .await
        .unwrap();
    assert!(matches!(
        rt.create_session(create(2), game.clone(), None).await,
        Err(TurnNetError::Busy)
    ));
    assert!(matches!(
        s.remove_peer("xyz".into()),
        Err(TurnNetError::InvalidId)
    ));
    assert!(matches!(
        s.join_discovered("00".repeat(16)),
        Err(TurnNetError::UnknownSession)
    ));
    let inv = invite(&s).await;
    let info = decode_invite(inv).unwrap();
    assert_eq!(info.app_id, APP);
    assert_eq!(info.play_profile, PlayProfile::LocalLan);
    assert_eq!(
        Some(info.session_id),
        s.snapshot().info.map(|i| i.session_id)
    );

    s.abort().await;
    assert!(s.is_stopped());
    assert!(matches!(s.leave(), Err(TurnNetError::SessionClosed)));
    rt.shutdown().await;
    rt.shutdown().await;
    assert!(matches!(
        rt.create_session(create(2), game, None).await,
        Err(TurnNetError::ShutDown)
    ));
}

/// M22: an event goes out again until the reader confirms it, so a read
/// cancelled on its way across the FFI loses nothing.
#[tokio::test(flavor = "multi_thread")]
async fn events_are_redelivered_until_seen() {
    let rt = start_runtime(lan()).await.unwrap();
    let s = rt
        .create_session(create(2), Arc::new(Counter::default()), None)
        .await
        .unwrap();
    s.create_invite(InviteSettings::default()).unwrap();
    s.create_invite(InviteSettings::default()).unwrap();
    let item = |n: NextItem| match n {
        NextItem::Item { value } => value,
        other => panic!("expected an item, got {other:?}"),
    };
    let first = item(s.clone().next_event(0, Some(30_000)).await);
    assert_eq!(first.seq, 1);
    // Not confirmed (a cancelled read): the same event again.
    assert_eq!(item(s.clone().next_event(0, Some(30_000)).await), first);
    // A zero timeout takes what is waiting without waiting.
    assert_eq!(item(s.clone().next_event(0, Some(0)).await), first);
    // Confirmed: the next one.
    let second = item(s.clone().next_event(1, Some(30_000)).await);
    assert_eq!(second.seq, 2);
    assert_ne!(second.item, first.item);
    // Take what else is waiting (the initial commit's events), then a
    // timeout is not the end.
    let mut after = 2;
    while let NextItem::Item { value } = s.clone().next_event(after, Some(0)).await {
        after = value.seq;
    }
    assert_eq!(
        s.clone().next_event(after, Some(50)).await,
        NextItem::TimedOut
    );
    // A read cancelled from outside loses nothing either.
    s.create_invite(InviteSettings::default()).unwrap();
    let cancelled =
        tokio::time::timeout(Duration::from_millis(1), s.clone().next_event(after, None)).await;
    let next = item(s.clone().next_event(after, Some(30_000)).await);
    assert_eq!(next.seq, after + 1, "cancelled read: {cancelled:?}");
    assert!(matches!(
        next.item,
        SequencedItem::Event(SessionEvent::InviteCreated { .. })
    ));
    let after = next.seq;
    // Diagnostics are numbered on their own.
    s.revoke_invite("00".repeat(16)).unwrap();
    s.revoke_invite("11".repeat(16)).unwrap();
    let d = item(s.clone().next_diagnostic(0, Some(30_000)).await);
    assert_eq!(d.seq, 1);
    assert!(
        matches!(&d.item, SequencedItem::Diagnostic(Diagnostic::Core { name, .. }) if name == "CommandRejected")
    );
    assert_eq!(item(s.clone().next_diagnostic(0, Some(30_000)).await), d);
    assert_eq!(
        item(s.clone().next_diagnostic(1, Some(30_000)).await).seq,
        2
    );
    // After the session stops, `Stopped` once everything was read.
    s.abort().await;
    let mut after = after;
    loop {
        match s.clone().next_event(after, Some(30_000)).await {
            NextItem::Item { value } => after = value.seq,
            NextItem::Stopped => break,
            NextItem::TimedOut => panic!("a stopped session timed out"),
        }
    }
    rt.shutdown().await;
}

#[test]
fn defaults_follow_the_profile() {
    let lan = default_session_settings(PlayProfile::LocalLan);
    let net = default_session_settings(PlayProfile::Internet);
    assert_eq!(lan.heartbeat_interval_ms, 2_000);
    assert_eq!(net.heartbeat_interval_ms, 5_000);
    assert_eq!(net.host_election_after_ms, 23_000);
    assert_eq!(player_limits(), vec![2, 8]);
}
