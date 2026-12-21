//! The sans-IO session core (plan §4.5).
//!
//! `SessionCore` is a deterministic state machine. A driver feeds it
//! [`Input`]s and executes the returned [`Output`]s; see `docs/Session_API.md`.

mod actions;
mod client;
mod conflict;
mod convert;
mod core;
mod dedupe;
mod election;
mod events;
mod host;
mod leave;
mod links;
mod mesh;
mod reconnect;
mod recovery;
mod resume;
mod sync;
mod transfer;
mod types;

use bytes::Bytes;
use rand_core::RngCore;

pub use self::core::{PeerView, SessionCore, SessionInfo};
pub use self::events::{
    ActionRejectReason, CommandError, CommitHead, ConflictKind, ConflictReport, Diagnostic,
    DiscoveredSession, JoinRejectReason, LeaveReason, MigrationFailure, PeerConnectivity,
    SessionEndReason, SessionEvent,
};
pub use self::recovery::RestoreError;
pub use self::resume::{RESUME_BLOB_VERSION, ResumeError, ResumeSeat, ResumedGame};
pub use self::transfer::{MAX_EARLY as MAX_EARLY_STREAMS, TransferId};
pub use self::types::{
    CloseReason, ConnectId, ConnectPurpose, ConnectRequest, Lifecycle, LinkDownReason, LinkId,
    Millis, SessionState,
};
use crate::config::{OptionsError, SessionConfig};
use crate::ids::{ActionId, InviteId, PeerId, SessionId};
use crate::invite::{InviteOptions, TurnNetInvite};
use crate::routes::{RouteDescriptor, TransportIdentity};
use crate::visibility::StateReplicationPolicy;

/// Everything outside the core that it may depend on.
pub struct Env {
    /// Source of all randomness (ids, secrets, nonces). Tests pass a seeded RNG.
    pub rng: Box<dyn RngCore + Send>,
    pub policy: Box<dyn StateReplicationPolicy + Send>,
    pub config: SessionConfig,
    /// How other devices can dial this one.
    pub local_route: RouteDescriptor,
}

impl std::fmt::Debug for Env {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Env")
            .field("policy_id", &self.policy.policy_id())
            .field("config", &self.config)
            .field("local_route", &self.local_route)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct DiscoveryFilter {
    /// Only report sessions of this app. `None` reports all.
    pub app_id: Option<Vec<u8>>,
}

/// What the platform's discovery found.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DiscoveryEvent {
    EndpointFound(RouteDescriptor),
    EndpointLost(RouteDescriptor),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Command {
    StartDiscovery(DiscoveryFilter),
    StopDiscovery,
    JoinDiscovered(DiscoveredSession),
    /// Join the session an invite points at, presenting its capability.
    JoinInvite(TurnNetInvite),
    /// Host only: allow or refuse new players.
    SetJoinable(bool),
    /// Host only: issue an invite; it arrives as `SessionEvent::InviteCreated`.
    CreateInvite(InviteOptions),
    /// Host only: stop an invite from admitting anyone else.
    RevokeInvite(InviteId),
    /// Send a game action to the host. With `action_id: None` the core picks
    /// one; it is reported in `SessionEvent::ActionSubmitted` and reused by
    /// every retry.
    SubmitAction {
        payload: Vec<u8>,
        action_id: Option<ActionId>,
    },
    /// Host only: remove a member (a `MEMBER_REMOVE` commit).
    RemovePeer(PeerId),
    /// Leave the session gracefully (a `MEMBER_LEAVE` commit). A host with
    /// members first hands authority to the next eligible member (plan §7.7).
    Leave,
    /// Host only: end the session for everyone (`SESSION_END`). In
    /// `AuthorityConflict`, any device may end its own copy.
    End,
    /// The app moved to the foreground or background (Spec §48, D12).
    SetLifecycle(Lifecycle),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Input {
    /// A connection is ready. `connect` is set for ones the core asked for.
    LinkUp {
        link: LinkId,
        connect: Option<ConnectId>,
        observed_identity: TransportIdentity,
        inbound: bool,
    },
    LinkDown {
        link: LinkId,
        reason: LinkDownReason,
    },
    ConnectFailed {
        connect: ConnectId,
    },
    /// Bytes read from a link, in any chunking. The core reassembles frames.
    Frame {
        link: LinkId,
        bytes: Bytes,
    },
    Discovery(DiscoveryEvent),
    /// This device's own route changed: same transport identity, new
    /// addresses (a new Wi-Fi address after a DHCP renewal, say). The core
    /// raises its own `route_generation`, tells every linked member with
    /// `PEER_ROUTE_UPDATE`, and uses the new route from now on (Spec §10.2,
    /// plan P-3). Membership does not change. A route equal to the current
    /// one is ignored.
    LocalRouteChanged(RouteDescriptor),
    /// A whole frame that arrived on its own transport stream, for the
    /// `STATE_TRANSFER_BEGIN` with this id (plan P-4). Not chunked: the
    /// driver delivers the stream's bytes in one piece, after checking they
    /// are no larger than `max_frame_bytes` plus the 4-byte length prefix.
    StreamFrame {
        link: LinkId,
        transfer_id: TransferId,
        bytes: Bytes,
    },
    /// Call at or after `next_deadline()`.
    Tick,
    Command(Command),
}

/// What a hosting device tells the platform to advertise. Contains no secrets.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionAdvertisement {
    pub session_id: SessionId,
    pub app_id: Vec<u8>,
    pub player_count: u32,
    pub max_players: u32,
    pub joinable: bool,
    pub requires_capability: bool,
    pub host_display_metadata: Vec<u8>,
    pub route: RouteDescriptor,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Output {
    Send {
        link: LinkId,
        frame: Bytes,
    },
    /// Send `frame` (a whole length-prefixed frame) on a new transport
    /// stream of `link`, tagged with `transfer_id`, and deliver it to the
    /// other side as `Input::StreamFrame` (plan P-4). Its
    /// `STATE_TRANSFER_BEGIN` went out as a `Send` just before.
    SendStream {
        link: LinkId,
        transfer_id: TransferId,
        frame: Bytes,
    },
    Connect(ConnectRequest),
    Close {
        link: LinkId,
        reason: CloseReason,
    },
    /// Start, update or (with `None`) stop advertising this session.
    Advertise(Option<SessionAdvertisement>),
    /// Start or (with `None`) stop scanning for sessions.
    Discover(Option<DiscoveryFilter>),
    Event(SessionEvent),
    Diagnostic(Diagnostic),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
pub enum CreateError {
    #[error(transparent)]
    Options(#[from] OptionsError),
    #[error("commit counters overflowed")]
    Overflow,
    /// The replication policy's output for the initial state is inconsistent.
    #[error(transparent)]
    Policy(#[from] crate::visibility::PolicyError),
}
