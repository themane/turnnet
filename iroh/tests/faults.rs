//! M11: host death, migration and restart from the recovery blob over real
//! Iroh connections on 127.0.0.1, at 2, 4 and 8 players.
//!
//! Timers are shortened (`fast_config`): a host is suspected after 1 s and an
//! election starts after 1.5 s, so these tests finish in seconds.

mod common;

use common::*;
use turnnet_core::session::{Command, SessionEvent, SessionState};
use turnnet_iroh::SessionHandle;

/// `moves` more moves in turn order among `peers`, starting from `from`.
async fn take_turns_from(peers: &mut [Peer], from: u64, moves: u64) {
    let n = peers.len() as u64;
    for k in from..from + moves {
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

fn host_of(h: &SessionHandle) -> Option<turnnet_core::ids::PeerId> {
    h.snapshot().host
}

async fn host_death(n: u32) {
    let mut peers = session(fast_config(), n).await;
    take_turns_from(&mut peers, 0, u64::from(n)).await;
    let old = peers.remove(0);
    let old_id = old.h.info().unwrap().my_peer_id;
    old.h.abort().await; // process death: no goodbye
    old.rt.shutdown().await;

    // The survivors elect one new host among themselves (Decisions HM-*).
    for p in &mut peers {
        expect_event(&mut p.h, "HostChanged", |e| match e {
            SessionEvent::HostChanged { host, .. } if *host != old_id => Some(()),
            _ => None,
        })
        .await;
    }
    let new_host = host_of(&peers[0].h).unwrap();
    for p in &mut peers {
        wait_until(&mut p.h, "same new host", |s| s.host == Some(new_host)).await;
    }
    assert_ne!(new_host, old_id);
    // The new host removes the dead one (an app decision, Decisions REL-005).
    let idx = peers
        .iter()
        .position(|p| p.h.info().unwrap().my_peer_id == new_host)
        .unwrap();
    peers[idx].h.command(Command::RemovePeer(old_id)).unwrap();
    let left = n - 1;
    for p in &mut peers {
        wait_until(&mut p.h, "dead host removed", |s| {
            s.info.as_ref().is_some_and(|i| i.active_players == left)
        })
        .await;
    }
    // Play goes on with nothing lost: every earlier move is still there.
    let before = counter(&peers[0].h.snapshot());
    assert_eq!(before, u64::from(n));
    take_turns_from(&mut peers, before, u64::from(left)).await;
    let want = before + u64::from(left);
    for p in &mut peers {
        wait_until(&mut p.h, "converged", |s| counter(s) == want).await;
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn host_death_migrates_3() {
    host_death(3).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn host_death_migrates_4() {
    host_death(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn host_death_migrates_8() {
    host_death(8).await;
}

/// Two players, host dies: no one is left to elect with, so the survivor is
/// `Interrupted` (Decisions HM-011). The host restarts from its blob with a
/// new Iroh identity and both carry on.
#[tokio::test(flavor = "multi_thread")]
async fn two_players_host_restarts_from_its_blob() {
    let mut peers = session(fast_config(), 2).await;
    take_turns_from(&mut peers, 0, 2).await;
    let old = peers.remove(0);
    let blob = old.h.export_recovery_blob().await.unwrap().unwrap();
    let old_endpoint = old.rt.endpoint_id();
    old.h.abort().await;
    old.rt.shutdown().await;
    wait_until(&mut peers[0].h, "Interrupted", |s| {
        s.state == SessionState::Interrupted
    })
    .await;

    let rt = runtime(fast_config()).await;
    assert_ne!(
        rt.endpoint_id(),
        old_endpoint,
        "a restart has a new identity"
    );
    let h = rt.restore(&blob, game(), policy()).await.unwrap();
    let mut back = vec![Peer { rt, h }, peers.remove(0)];
    for p in &mut back {
        wait_until(&mut p.h, "both linked again", |s| mesh_complete(s, 2)).await;
        wait_until(&mut p.h, "a working host", |s| {
            matches!(
                s.state,
                SessionState::ConnectedHost | SessionState::ConnectedClient
            )
        })
        .await;
    }
    // Nothing was lost, and the next moves commit.
    let from = counter(&back[0].h.snapshot());
    assert_eq!(from, 2);
    take_turns_from(&mut back, from, 4).await;
    shutdown(back).await;
}

async fn client_restart(n: u32) {
    let mut peers = session(fast_config(), n).await;
    take_turns_from(&mut peers, 0, u64::from(n)).await;
    let i = peers.len() - 1;
    let old = peers.remove(i);
    let me = old.h.info().unwrap().my_peer_id;
    let blob = old.h.export_recovery_blob().await.unwrap().unwrap();
    old.h.abort().await;
    old.rt.shutdown().await;
    // Moves go on without it.
    take_turns_from(&mut peers, u64::from(n), 2 * u64::from(n - 1)).await;

    let rt = runtime(fast_config()).await;
    let mut h = rt.restore(&blob, game(), policy()).await.unwrap();
    assert_eq!(
        h.info().unwrap().my_peer_id,
        me,
        "same player after restart"
    );
    expect_event(&mut h, "ConnectionRestored", |e| {
        matches!(e, SessionEvent::ConnectionRestored).then_some(())
    })
    .await;
    peers.push(Peer { rt, h });
    let want = u64::from(n) + 2 * u64::from(n - 1);
    for p in &mut peers {
        // The restored device caught up; everyone sees its new route and it
        // is linked to all (Decisions REC-004, REC-010).
        wait_until(&mut p.h, "caught up and meshed", |s| {
            counter(s) == want && mesh_complete(s, n)
        })
        .await;
    }
    // It plays again under the same identity; nobody was added.
    take_turns_from(&mut peers, want, u64::from(n)).await;
    for p in &peers {
        assert_eq!(p.h.info().unwrap().active_players, n);
    }
    shutdown(peers).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn client_restart_from_blob_2() {
    client_restart(2).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn client_restart_from_blob_4() {
    client_restart(4).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn client_restart_from_blob_8() {
    client_restart(8).await;
}

/// A restarted host with members still playing does not take authority back
/// from its blob (Decisions REC-008): the members elect, and it rejoins.
#[tokio::test(flavor = "multi_thread")]
async fn host_restart_with_members_rejoins_as_a_member_or_wins_a_new_term() {
    let mut peers = session(fast_config(), 4).await;
    take_turns_from(&mut peers, 0, 4).await;
    let term_before = peers[1].h.info().unwrap().term;
    let old = peers.remove(0);
    let me = old.h.info().unwrap().my_peer_id;
    let blob = old.h.export_recovery_blob().await.unwrap().unwrap();
    old.h.abort().await;
    old.rt.shutdown().await;
    let rt = runtime(fast_config()).await;
    let h = rt.restore(&blob, game(), policy()).await.unwrap();
    peers.insert(0, Peer { rt, h });
    for p in &mut peers {
        wait_until(&mut p.h, "one host in a later term", |s| {
            s.info.as_ref().is_some_and(|i| i.term > term_before) && mesh_complete(s, 4)
        })
        .await;
    }
    let host = host_of(&peers[1].h).unwrap();
    for p in &peers {
        assert_eq!(host_of(&p.h), Some(host));
    }
    assert_eq!(peers[0].h.info().unwrap().my_peer_id, me);
    take_turns_from(&mut peers, 4, 4).await;
    shutdown(peers).await;
}

/// A blob from one session cannot restore into a runtime as someone else:
/// a corrupted blob is refused before anything starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_corrupted_blob_is_refused() {
    let peers = session(config(), 2).await;
    let mut blob = peers[1].h.export_recovery_blob().await.unwrap().unwrap();
    let mid = blob.len() / 2;
    blob[mid] ^= 0xff;
    let rt = runtime(config()).await;
    assert!(rt.restore(&blob, game(), policy()).await.is_err());
    assert!(!rt.has_session());
    rt.shutdown().await;
    shutdown(peers).await;
}
