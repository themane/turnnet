//! M20 (Phase 5–6 plan P-2): `SessionHandle::into_parts`, the split the
//! Kotlin bindings use. Commands go through the control while another task
//! waits on events; nothing queued before the split is lost; dropping every
//! part stops the session like a process death.

mod common;

use common::*;
use turnnet_core::session::{Command, SessionEvent, SessionState};
use turnnet_iroh::SessionClosed;

#[tokio::test(flavor = "multi_thread")]
async fn split_handle_commands_and_events() {
    let mut peers = session(config(), 2).await;
    let client = peers.pop().unwrap();
    let host = peers.pop().unwrap();
    let (control, mut events, mut diags) = client.h.into_parts();
    assert_eq!(control.snapshot().state, SessionState::ConnectedClient);

    // A task waits for events while the control sends the action.
    let waiter = tokio::spawn(async move {
        loop {
            match events.next().await {
                Some(SessionEvent::ActionCommitted { .. }) => return events,
                Some(_) => {}
                None => panic!("stopped"),
            }
        }
    });
    let c2 = control.clone();
    c2.command(Command::SubmitAction {
        payload: vec![1],
        action_id: None,
    })
    .unwrap();
    let mut events = tokio::time::timeout(WAIT, waiter).await.unwrap().unwrap();
    let mut watch = control.watch_snapshot();
    tokio::time::timeout(WAIT, watch.wait_for(|s| counter(s) == 1))
        .await
        .unwrap()
        .unwrap();
    assert!(control.export_recovery_blob().await.unwrap().is_some());
    assert!(
        control.export_resume_blob().await.unwrap().is_none(),
        "not host"
    );

    // Abort through one clone: every clone sees it stopped, commands fail,
    // the streams end.
    control.abort().await;
    assert!(c2.is_stopped());
    assert_eq!(c2.command(Command::Leave), Err(SessionClosed));
    assert!(c2.export_recovery_blob().await.is_err());
    while events.next().await.is_some() {}
    while diags.next().await.is_some() {}
    shutdown(vec![host]).await;
    client.rt.shutdown().await;
}

/// Dropping every part stops the session (the handle's drop rule).
#[tokio::test(flavor = "multi_thread")]
async fn dropping_all_parts_stops_the_session() {
    let mut peers = session(config(), 2).await;
    let client = peers.pop().unwrap();
    let (control, events, diags) = client.h.into_parts();
    let mut watch = control.watch_snapshot();
    drop((control, events, diags));
    // The snapshot sender goes away when the driver exits.
    tokio::time::timeout(WAIT, async { while watch.changed().await.is_ok() {} })
        .await
        .unwrap();
    assert!(!client.rt.has_session());
    shutdown(peers).await;
    client.rt.shutdown().await;
}
