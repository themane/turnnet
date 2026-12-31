//! The TypeScript SDK's types are held to what this crate sends:
//! `js/src/names.ts` is generated from `names.rs`, and `js/check/samples.ts`
//! holds one of everything, which the TypeScript compiler checks against the
//! SDK's types. Both are in git; this test fails when they are out of date.
//! `TN_UPDATE=1 cargo test -p turnnet-web` rewrites them.

use std::fmt::Write;

use turnnet_core::commit::CommitKind;
use turnnet_core::ids::*;
use turnnet_core::membership::MemberStatus;
use turnnet_core::session::*;
use turnnet_iroh::{DialError, LinkLoss, PathKind, PeerPath};

use super::*;
use crate::names;

const HEADER: &str = "// Generated from the Rust crate `turnnet-web`; do not edit.\n// `TN_UPDATE=1 cargo test -p turnnet-web` writes it again.\n";

fn peer(b: u8) -> PeerId {
    PeerId::from_bytes([b; 16])
}

fn up_to_date(path: &str, want: &str) {
    let path = format!("{}/js/{path}", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("TN_UPDATE").is_some() {
        std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, want).unwrap();
    }
    // Git may check text out with Windows line ends.
    let have = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert!(
        have == want,
        "{path} is out of date: TN_UPDATE=1 cargo test -p turnnet-web"
    );
}

#[test]
fn names_are_up_to_date() {
    let mut out = HEADER.to_owned();
    let codes = [("ErrorCode", names::ERROR_CODES)];
    for (ty, list) in names::LISTS.iter().chain(&codes) {
        let union: Vec<String> = list.iter().map(|v| format!("  | \"{v}\"")).collect();
        let _ = write!(out, "\nexport type {ty} =\n{};\n", union.join("\n"));
    }
    up_to_date("src/names.ts", &out);
}

fn events() -> Vec<SessionEvent> {
    use SessionEvent as E;
    let action_id = ActionId::from_bytes([7; 16]);
    let commit_index = CommitIndex::new(5);
    let head = CommitHead {
        term: Term::new(2),
        commit_index,
        commit_hash: Hash32::ZERO,
    };
    let conflict = |remote_host| {
        E::AuthorityConflict(ConflictReport {
            kind: ConflictKind::DivergentBranches,
            local_head: head,
            local_host: peer(1),
            remote_head: None,
            remote_host,
        })
    };
    vec![
        E::SessionJoined {
            session_id: SessionId::from_bytes([9; 16]),
            peer_id: peer(1),
            join_order: JoinOrder::new(2),
            host: peer(2),
        },
        E::JoinRejected {
            reason: JoinRejectReason::SessionFull,
        },
        E::PeerJoined {
            peer_id: peer(3),
            join_order: JoinOrder::new(3),
        },
        E::PeerConnectionChanged {
            peer_id: peer(3),
            connectivity: PeerConnectivity::Degraded,
        },
        E::PeerLeft {
            peer_id: peer(3),
            reason: LeaveReason::Voluntary,
        },
        E::StateCommitted {
            commit_index,
            state_version: StateVersion::new(3),
            membership_epoch: MembershipEpoch::new(2),
            kind: CommitKind::GameAction,
        },
        E::ActionSubmitted { action_id },
        E::ActionCommitted {
            action_id,
            commit_index,
        },
        E::ActionRejected {
            action_id,
            reason: ActionRejectReason::GameRules { code: 42 },
        },
        E::ActionRejected {
            action_id,
            reason: ActionRejectReason::StaleContext,
        },
        E::HostSuspected { host: peer(2) },
        E::HostChanged {
            host: peer(1),
            term: Term::new(3),
        },
        E::HostMigrationFailed {
            round: 1,
            reason: MigrationFailure::NoReachablePeers,
        },
        conflict(None),
        conflict(Some(peer(2))),
        E::PeerRouteChanged {
            peer_id: peer(2),
            route_generation: 4,
        },
        E::ConnectionRestored,
        E::SessionInterrupted,
        E::SessionEnded {
            reason: SessionEndReason::Ended,
        },
    ]
}

fn diagnostics() -> Vec<RuntimeDiagnostic> {
    use RuntimeDiagnostic as D;
    let link = LinkId(3);
    let dial = |purpose| D::DialFailed {
        purpose,
        error: DialError::TimedOut,
    };
    vec![
        D::Core(Diagnostic::CommandRejected(CommandError::ActionPending)),
        // Quotes and control characters stay valid JSON.
        D::Core(Diagnostic::InvalidCommit {
            link,
            detail: "a \"quoted\"\\\n\u{1} text".into(),
        }),
        dial(ConnectPurpose::Probe),
        dial(ConnectPurpose::Join),
        dial(ConnectPurpose::Mesh { peer: peer(2) }),
        dial(ConnectPurpose::Reconnect { peer: peer(2) }),
        D::LinkLost {
            link,
            peer: None,
            cause: LinkLoss::ClosedByPeer { code: 1 },
        },
        D::LinkLost {
            link,
            peer: Some(peer(2)),
            cause: LinkLoss::TimedOut,
        },
        D::LinkOverflow { link },
        D::PathChanged {
            peer_id: peer(2),
            from: PathKind::Relayed,
            to: PathKind::NoPath,
        },
    ]
}

fn snapshots() -> Vec<Snapshot> {
    let empty = Snapshot {
        state: SessionState::Joining,
        info: None,
        peers: Vec::new(),
        host: None,
        my_peer_id: None,
        head_state: None,
        paths: Vec::new(),
    };
    let view = |b, connectivity, status| PeerView {
        peer_id: peer(b),
        join_order: JoinOrder::new(b.into()),
        status,
        connectivity,
        is_host: b == 1,
        acked_through: None,
    };
    let path = |b, rtt_ms| PeerPath {
        peer_id: peer(b),
        path: PathKind::Relayed,
        rtt_ms,
    };
    let playing = Snapshot {
        state: SessionState::ConnectedClient,
        info: Some(SessionInfo {
            session_id: SessionId::from_bytes([9; 16]),
            app_id: b"app".to_vec(),
            max_players: 4,
            joinable: true,
            my_peer_id: peer(2),
            my_join_order: JoinOrder::new(2),
            host: peer(1),
            term: Term::new(1),
            commit_index: CommitIndex::new(5),
            commit_hash: Hash32::ZERO,
            state_version: StateVersion::new(3),
            membership_epoch: MembershipEpoch::new(3),
            active_players: 2,
        }),
        peers: vec![
            view(1, Some(PeerConnectivity::Connected), MemberStatus::Active),
            view(2, None, MemberStatus::Active),
            view(3, Some(PeerConnectivity::Unreachable), MemberStatus::Left),
        ],
        host: Some(peer(1)),
        my_peer_id: Some(peer(2)),
        head_state: None,
        paths: vec![path(1, Some(40)), path(3, None)],
    };
    vec![empty, playing]
}

/// One of every event, diagnostic and snapshot a page can get, as TypeScript
/// that only compiles if the SDK's types describe exactly this.
#[test]
fn samples_are_up_to_date() {
    let list = |v: Vec<String>| v.iter().map(|s| format!("  {s},\n")).collect::<String>();
    let mut out = HEADER.to_owned();
    for (name, ty, items) in [
        (
            "events",
            "SessionEvent",
            events().iter().map(|e| event(e).unwrap()).collect(),
        ),
        (
            "diagnostics",
            "Diagnostic",
            diagnostics()
                .iter()
                .map(|d| diagnostic(d).unwrap())
                .collect(),
        ),
        (
            "snapshots",
            "SnapshotJson",
            snapshots().iter().map(snapshot).collect::<Vec<_>>(),
        ),
    ] {
        let _ = write!(
            out,
            "\nexport const {name} = [\n{}] as const satisfies readonly {ty}[];\n",
            list(items)
        );
    }
    let out = out.replacen(
        "\nexport const",
        "import type { Diagnostic, SessionEvent } from \"../src/index.js\";\nimport type { SnapshotJson } from \"../src/raw.js\";\n\nexport const",
        1,
    );
    up_to_date("check/samples.ts", &out);
}

/// What only a host, a discovering or a LAN device gets is left out.
#[test]
fn host_only_events_do_not_reach_a_page() {
    assert_eq!(
        event(&SessionEvent::PeerReconnectGraceExpired { peer_id: peer(1) }),
        None
    );
    assert_eq!(
        diagnostic(&RuntimeDiagnostic::MdnsUnavailable { advertising: true }),
        None
    );
}
