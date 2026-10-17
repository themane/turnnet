//! Events, diagnostics and rejection reasons surfaced to the app.

use thiserror::Error;

use super::{LinkId, SessionState};
use crate::commit::CommitKind;
use crate::ids::{CommitIndex, JoinOrder, MembershipEpoch, PeerId, SessionId, StateVersion};
use crate::routes::RouteDescriptor;

/// Per-peer connectivity. Never touches membership (Spec §20).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PeerConnectivity {
    Connected,
    /// No frames for `peer_suspect_after`.
    Degraded,
    /// The link is down and has not been re-established (reconnect arrives in M7).
    Unreachable,
}

/// Why a join did not complete.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Error)]
pub enum JoinRejectReason {
    #[error("session is not accepting new players")]
    NotJoinable,
    #[error("session is full")]
    SessionFull,
    #[error("a join capability is required")]
    CapabilityRequired,
    #[error("join capability is invalid")]
    CapabilityInvalid,
    #[error("join capability expired")]
    CapabilityExpired,
    #[error("peer id is already in use")]
    PeerIdConflict,
    #[error("the contacted peer is not the session host")]
    NotAuthority,
    #[error("session has ended")]
    SessionEnded,
    #[error("app_id does not match the session")]
    AppMismatch,
    #[error("protocol version not supported")]
    ProtocolMismatch,
    #[error("host did not answer in time")]
    Timeout,
    #[error("host could not be reached")]
    Unreachable,
    #[error("host sent an invalid response")]
    InvalidResponse,
}

/// A session found by discovery, sanitized by the host.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DiscoveredSession {
    pub session_id: SessionId,
    pub route: RouteDescriptor,
    pub app_id: Vec<u8>,
    pub player_count: u32,
    pub max_players: u32,
    pub joinable: bool,
    pub requires_capability: bool,
    pub host_display_metadata: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SessionEvent {
    /// New, or changed, advertisement of a reachable session.
    SessionDiscovered(DiscoveredSession),
    SessionLost {
        session_id: SessionId,
    },
    /// This device was admitted.
    SessionJoined {
        session_id: SessionId,
        peer_id: PeerId,
        join_order: JoinOrder,
        host: PeerId,
    },
    JoinRejected {
        reason: JoinRejectReason,
    },
    PeerJoined {
        peer_id: PeerId,
        join_order: JoinOrder,
    },
    PeerConnectionChanged {
        peer_id: PeerId,
        connectivity: PeerConnectivity,
    },
    /// A commit became the head. The state itself goes to `GameAdapter::on_state_committed`.
    StateCommitted {
        commit_index: CommitIndex,
        state_version: StateVersion,
        membership_epoch: MembershipEpoch,
        kind: CommitKind,
    },
}

/// Why a command was ignored.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Error)]
pub enum CommandError {
    #[error("only the host can do this")]
    NotHost,
    #[error("not allowed in state {0:?}")]
    WrongState(SessionState),
}

/// Developer-facing observations. None of them changes state.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Diagnostic {
    CommandRejected(CommandError),
    /// A frame failed framing or stateless validation.
    MalformedFrame {
        link: LinkId,
        detail: String,
    },
    /// A message arrived that the link's stage or our state does not allow.
    UnexpectedMessage {
        link: LinkId,
        detail: &'static str,
    },
    HelloIdentityMismatch {
        link: LinkId,
    },
    ProtocolMismatch {
        link: LinkId,
        remote_major: u32,
    },
    WrongSession {
        link: LinkId,
    },
    SenderMismatch {
        link: LinkId,
    },
    /// A message from a term below ours.
    StaleTerm {
        link: LinkId,
        remote_term: u64,
        local_term: u64,
    },
    DuplicateMessage {
        link: LinkId,
    },
    /// A commit or response failed verification.
    InvalidCommit {
        link: LinkId,
        detail: String,
    },
    /// A commit skipped ahead of our head (state sync arrives in M4).
    CommitGap {
        have: CommitIndex,
        got: CommitIndex,
    },
    MeshAuthFailed {
        link: LinkId,
    },
    /// The driver reported an id or link the core does not know.
    UnknownLink {
        link: LinkId,
    },
    UnknownConnect,
    ConnectFailed {
        purpose: &'static str,
    },
    ClockWentBackwards,
}
