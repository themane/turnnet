//! Events, diagnostics and rejection reasons surfaced to the app.

use thiserror::Error;

use super::{LinkId, SessionState};
use crate::commit::CommitKind;
use crate::ids::{
    ActionId, CommitIndex, Hash32, JoinOrder, MembershipEpoch, PeerId, SessionId, StateVersion,
    Term,
};
use crate::invite::TurnNetInvite;
use crate::routes::RouteDescriptor;

/// Per-peer connectivity. Never touches membership (Spec §20).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PeerConnectivity {
    Connected,
    /// No frames for `peer_suspect_after`.
    Degraded,
    /// The link is down and has not been re-established yet. The core keeps
    /// redialing while the peer is an active member.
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
    /// This device's `StateReplicationPolicy` differs from the session's.
    #[error("state replication policy does not match the session")]
    PolicyMismatch,
    #[error("protocol version not supported")]
    ProtocolMismatch,
    #[error("host did not answer in time")]
    Timeout,
    #[error("host could not be reached")]
    Unreachable,
    #[error("host sent an invalid response")]
    InvalidResponse,
}

/// Why an action was not committed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Error)]
pub enum ActionRejectReason {
    /// The game adapter refused it; `code` is the adapter's reason code. `0`
    /// means the core refused the adapter's result (for example an oversized state).
    #[error("rejected by the game rules (code {code})")]
    GameRules { code: u32 },
    /// `expected_state_version` or `expected_term` no longer matches (C-8).
    #[error("the state changed since the action was made")]
    StaleContext,
    #[error("the receiver is not the host")]
    NotAuthority,
    #[error("the sender is not an active member")]
    NotAMember,
    #[error("action payload exceeds max_action_payload")]
    PayloadTooLarge,
    #[error("the session is paused")]
    SessionPaused,
    /// This device left the session or it ended before a result arrived.
    #[error("the session ended before the action resolved")]
    SessionEnded,
}

/// Why a member is no longer in the roster.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum LeaveReason {
    Voluntary,
    /// The host removed it (`Command::RemovePeer`).
    Removed,
}

/// Why this device's session ended.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SessionEndReason {
    /// This device left (`Command::Leave`).
    Left,
    /// The host removed this device.
    Removed,
    /// The host ended the session (`Command::End`), or this device ended it.
    Ended,
    /// No member can take over as host: the host left with no eligible
    /// successor, or an election found none (test 32).
    NoEligibleHost,
    /// This device found no other member for `reconnect_grace_period` after
    /// losing its host (C-7). The app may `restore` from a saved blob later.
    NoSurvivors,
    /// Reconnecting failed: the grace period ran out while still redialing,
    /// or the host refused this device's reconnect secret (D13).
    ReconnectFailed,
}

/// A commit head as diagnostics show it: metadata only, never state.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CommitHead {
    pub term: Term,
    pub commit_index: CommitIndex,
    pub commit_hash: Hash32,
}

/// How two authorities disagree (Spec §30.1).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ConflictKind {
    SameTermDifferentHost,
    SameIndexDifferentHash,
    IncompatibleHigherTerm,
    DivergentBranches,
}

/// Redacted description of a split-brain conflict. The session is fenced:
/// no further commits, no host switching, no merge. Only `Command::End` leaves it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ConflictReport {
    pub kind: ConflictKind,
    pub local_head: CommitHead,
    pub local_host: PeerId,
    /// The other side, when known.
    pub remote_head: Option<CommitHead>,
    pub remote_host: Option<PeerId>,
}

/// Why an election round did not produce a host.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MigrationFailure {
    /// The expected candidate did not complete the round in time.
    CandidateUnresponsive,
    /// No other member answered; this device is `Interrupted`.
    NoReachablePeers,
    /// This device was the candidate but could not rebuild the state.
    CannotReconstruct,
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
    /// A member left or was removed. Not raised for this device itself; see `SessionEnded`.
    PeerLeft {
        peer_id: PeerId,
        reason: LeaveReason,
    },
    /// A commit became the head. The state itself goes to `GameAdapter::on_state_committed`.
    StateCommitted {
        commit_index: CommitIndex,
        state_version: StateVersion,
        membership_epoch: MembershipEpoch,
        kind: CommitKind,
    },
    /// `SubmitAction` was accepted for delivery. Exactly one `ActionCommitted`
    /// or `ActionRejected` with the same id follows.
    ActionSubmitted {
        action_id: ActionId,
    },
    /// This device's action is in the commit chain at `commit_index`.
    ActionCommitted {
        action_id: ActionId,
        commit_index: CommitIndex,
    },
    ActionRejected {
        action_id: ActionId,
        reason: ActionRejectReason,
    },
    /// Host only: an invite to share. It is bearer material.
    InviteCreated(TurnNetInvite),
    /// This device stopped hearing from the host and started an election.
    /// Gameplay commits pause until `HostChanged`.
    HostSuspected {
        host: PeerId,
    },
    /// A new host holds authority for `term`. Pending actions are re-sent to it.
    HostChanged {
        host: PeerId,
        term: Term,
    },
    /// An election round failed; another round follows unless the session ends.
    HostMigrationFailed {
        round: u32,
        reason: MigrationFailure,
    },
    /// Split-brain detected; the session is fenced (Spec §30.2).
    AuthorityConflict(ConflictReport),
    /// Host only: `peer_id` has been unreachable for `reconnect_grace_period`
    /// (C-6). It stays a member until the app removes it.
    PeerReconnectGraceExpired {
        peer_id: PeerId,
    },
    /// A member reconnected from a new transport identity (route rebinding,
    /// REC-004). Membership is unchanged.
    PeerRouteChanged {
        peer_id: PeerId,
        route_generation: u64,
    },
    /// This device is linked to its host again after `Reconnecting`, a
    /// restore, or an election that found nobody.
    ConnectionRestored,
    /// The app reported `Lifecycle::Background` and this device has no links
    /// left (Spec §48, REL-003). It reconnects after `Foreground`.
    SessionInterrupted,
    /// This device is no longer in the session. Terminal.
    SessionEnded {
        reason: SessionEndReason,
    },
}

/// Why a command was ignored.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Error)]
pub enum CommandError {
    #[error("only the host can do this")]
    NotHost,
    #[error("not allowed in state {0:?}")]
    WrongState(SessionState),
    #[error("no active member with that peer id")]
    UnknownPeer,
    #[error("no invite with that id")]
    UnknownInvite,
    #[error("an action with that id is already pending")]
    ActionPending,
    #[error("not supported yet: {0}")]
    Unsupported(&'static str),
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
    /// The host could not build a commit (counter overflow or a chain rule).
    HostCommitFailed {
        detail: String,
    },
    /// A state sync response could not be adopted.
    SyncFailed {
        link: LinkId,
        detail: String,
    },
    /// An action the host accepted produced a state above `max_state_payload`.
    GameStateTooLarge {
        size: usize,
    },
    /// A commit skipped ahead of our head; a state sync follows.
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
    /// A state transfer stream failed its checks or timed out; the link was
    /// closed (plan P-4).
    TransferFailed {
        link: LinkId,
        detail: &'static str,
    },
    /// This device's route changed (`Input::LocalRouteChanged`); members were
    /// told with this generation. `0` before this device is a member.
    LocalRouteChanged {
        route_generation: u64,
    },
    ClockWentBackwards,
    /// This device, a returning former host, dropped commits it authored that
    /// no other peer held, and adopted the new host's chain instead (C-13).
    OrphanTailDiscarded {
        base: CommitIndex,
        discarded: u64,
    },
    /// A reconnect or mesh hello was refused, by us or by the remote.
    ReconnectRejected {
        link: LinkId,
        reason: &'static str,
    },
    /// An election message was ignored.
    ElectionIgnored {
        link: LinkId,
        detail: &'static str,
    },
}
