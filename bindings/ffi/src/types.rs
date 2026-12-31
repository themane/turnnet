//! Records and enums that cross the FFI, and their conversions.
//!
//! Identifiers cross as lowercase hex strings (32 characters for 128-bit
//! ids): full ids, as the app needs them to name peers. Treat them like the
//! Rust ids' `to_hex()`: fine for game logic, not for logs. Game state,
//! actions, invites and blobs cross as opaque bytes (ARCH-006).

use turnnet_core::commit::CommitKind as CoreCommitKind;
use turnnet_core::config::{
    JoinPolicy as CoreJoinPolicy, PlayProfile as CorePlayProfile, SessionConfig,
    StaleActionPolicy as CoreStale,
};
use turnnet_core::ids::PeerId;
use turnnet_core::membership::MemberStatus as CoreMemberStatus;
use turnnet_core::session::{
    self as cs, ActionRejectReason as CoreActionReject, ConnectPurpose as CorePurpose,
    JoinRejectReason as CoreJoinReject, SessionEndReason as CoreEnd,
};
use turnnet_core::state::{RepresentationKind as CoreKind, StateRepresentation as CoreRep};
use turnnet_core::visibility::CommitContext as CoreCtx;

use crate::error::TurnNetError;

// ---------------------------------------------------------------- ids

pub(crate) fn hex(bytes: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(D[(b >> 4) as usize] as char);
        s.push(D[(b & 15) as usize] as char);
    }
    s
}

/// Parses 32 hex characters into 16 bytes.
pub(crate) fn parse_id16(s: &str) -> Result<[u8; 16], TurnNetError> {
    let b = s.as_bytes();
    if b.len() != 32 {
        return Err(TurnNetError::InvalidId);
    }
    let nib = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(TurnNetError::InvalidId),
    };
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = (nib(b[2 * i])? << 4) | nib(b[2 * i + 1])?;
    }
    Ok(out)
}

pub(crate) fn peer_hex(p: &PeerId) -> String {
    hex(p.as_bytes())
}

// ---------------------------------------------------------------- config

/// Which play profile a runtime serves (Decisions MODE-001..003).
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum PlayProfile {
    LocalLan,
    Internet,
    /// Same room over a platform adapter (Nearby, Wi-Fi Aware). Start such
    /// a runtime with `startSameRoomRuntime`.
    SameRoom,
}

impl From<CorePlayProfile> for PlayProfile {
    fn from(p: CorePlayProfile) -> Self {
        match p {
            CorePlayProfile::LocalLan => Self::LocalLan,
            CorePlayProfile::Internet => Self::Internet,
            CorePlayProfile::SameRoom => Self::SameRoom,
        }
    }
}

impl From<PlayProfile> for CorePlayProfile {
    fn from(p: PlayProfile) -> Self {
        match p {
            PlayProfile::LocalLan => Self::LocalLan,
            PlayProfile::Internet => Self::Internet,
            PlayProfile::SameRoom => Self::SameRoom,
        }
    }
}

/// Which relays an `INTERNET` runtime uses (NET-009). There is no default.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum Relays {
    /// n0's public relays. **Development only.**
    IrohPublic,
    /// The game's own relays: 1 to 8 `https://` (or `http://` test) URLs.
    Custom { urls: Vec<String> },
}

/// The network profile and its settings.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum NetworkProfile {
    /// Same Wi-Fi/LAN, no relay, no Internet.
    LocalLan,
    /// Across the Internet with the app's relays.
    Internet {
        relays: Relays,
        /// How long `createInvite` waits for this device's home relay.
        invite_ready_timeout_ms: u64,
        /// Extra CA certificates (DER) for relays with a private CA.
        relay_root_certs: Vec<Vec<u8>>,
    },
}

/// When a member's action names an older state version (C-8).
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum StaleActionPolicy {
    Reject,
    Advisory,
}

/// Session timers and limits (milliseconds and bytes), as Rust's
/// `SessionConfig`. Get the defaults with `defaultSessionSettings`.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct SessionSettings {
    pub heartbeat_interval_ms: u64,
    pub redial_interval_ms: u64,
    pub peer_suspect_after_ms: u64,
    pub host_election_after_ms: u64,
    pub election_round_timeout_ms: u64,
    pub reconnect_grace_period_ms: u64,
    pub action_response_timeout_ms: u64,
    pub join_timeout_ms: u64,
    pub max_join_retries: u32,
    pub probe_timeout_ms: u64,
    pub stale_action_policy: StaleActionPolicy,
    pub max_frame_bytes: u64,
    pub max_control_message_bytes: u64,
    pub max_state_payload: u64,
    pub max_action_payload: u64,
    pub message_dedupe_window: u64,
    pub host_capable: bool,
    pub state_transfer_timeout_ms: u64,
}

fn us(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

impl From<&SessionConfig> for SessionSettings {
    fn from(c: &SessionConfig) -> Self {
        Self {
            heartbeat_interval_ms: c.heartbeat_interval_ms,
            redial_interval_ms: c.redial_interval_ms,
            peer_suspect_after_ms: c.peer_suspect_after_ms,
            host_election_after_ms: c.host_election_after_ms,
            election_round_timeout_ms: c.election_round_timeout_ms,
            reconnect_grace_period_ms: c.reconnect_grace_period_ms,
            action_response_timeout_ms: c.action_response_timeout_ms,
            join_timeout_ms: c.join_timeout_ms,
            max_join_retries: c.max_join_retries,
            probe_timeout_ms: c.probe_timeout_ms,
            stale_action_policy: match c.stale_action_policy {
                CoreStale::Reject => StaleActionPolicy::Reject,
                CoreStale::Advisory => StaleActionPolicy::Advisory,
            },
            max_frame_bytes: c.max_frame_bytes as u64,
            max_control_message_bytes: c.max_control_message_bytes as u64,
            max_state_payload: c.max_state_payload as u64,
            max_action_payload: c.max_action_payload as u64,
            message_dedupe_window: c.message_dedupe_window as u64,
            host_capable: c.host_capable,
            state_transfer_timeout_ms: c.state_transfer_timeout_ms,
        }
    }
}

impl From<&SessionSettings> for SessionConfig {
    fn from(s: &SessionSettings) -> Self {
        Self {
            heartbeat_interval_ms: s.heartbeat_interval_ms,
            redial_interval_ms: s.redial_interval_ms,
            peer_suspect_after_ms: s.peer_suspect_after_ms,
            host_election_after_ms: s.host_election_after_ms,
            election_round_timeout_ms: s.election_round_timeout_ms,
            reconnect_grace_period_ms: s.reconnect_grace_period_ms,
            action_response_timeout_ms: s.action_response_timeout_ms,
            join_timeout_ms: s.join_timeout_ms,
            max_join_retries: s.max_join_retries,
            probe_timeout_ms: s.probe_timeout_ms,
            stale_action_policy: match s.stale_action_policy {
                StaleActionPolicy::Reject => CoreStale::Reject,
                StaleActionPolicy::Advisory => CoreStale::Advisory,
            },
            max_frame_bytes: us(s.max_frame_bytes),
            max_control_message_bytes: us(s.max_control_message_bytes),
            max_state_payload: us(s.max_state_payload),
            max_action_payload: us(s.max_action_payload),
            message_dedupe_window: us(s.message_dedupe_window),
            host_capable: s.host_capable,
            state_transfer_timeout_ms: s.state_transfer_timeout_ms,
        }
    }
}

/// What a runtime is started with.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct RuntimeSettings {
    pub profile: NetworkProfile,
    /// Socket to bind, as `ip:port` (`127.0.0.1:0` in tests). `None`: every
    /// interface, a random port.
    pub bind: Option<String>,
    /// Timers and limits. `None`: the profile's defaults.
    pub session: Option<SessionSettings>,
}

/// Whether a session needs an invite's capability to join.
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum JoinPolicy {
    Open,
    RequireCapability,
}

/// Options for hosting a new session. The play profile is the runtime's.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct CreateOptions {
    /// 2 to 8.
    pub max_players: u32,
    pub initial_game_state: Vec<u8>,
    pub join_policy: JoinPolicy,
    /// Version gate: devices with another `app_id` are refused (1..128 bytes).
    pub app_id: Vec<u8>,
    /// App-owned metadata shown to others (name, avatar...), at most 256 bytes.
    pub display_metadata: Vec<u8>,
}

/// Options for a device that joins or discovers. The play profile is the runtime's.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct ClientOptions {
    pub app_id: Vec<u8>,
    pub display_metadata: Vec<u8>,
}

/// What the host wants from a new invite.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, uniffi::Record)]
pub struct InviteSettings {
    pub ttl_ms: Option<u64>,
    pub max_uses: Option<u32>,
}

/// What an invite says about its session, without its secret.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct InviteInfo {
    pub session_id: String,
    pub invite_id: String,
    pub app_id: Vec<u8>,
    pub play_profile: PlayProfile,
    pub host_display_metadata: Vec<u8>,
    pub protocol_major: u32,
}

/// The app moved to the foreground or background (Spec §48).
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum Lifecycle {
    Foreground,
    Background,
}

impl From<Lifecycle> for cs::Lifecycle {
    fn from(l: Lifecycle) -> Self {
        match l {
            Lifecycle::Foreground => Self::Foreground,
            Lifecycle::Background => Self::Background,
        }
    }
}

// ---------------------------------------------------------------- state

/// Shape of a state representation (Spec §22).
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum RepresentationKind {
    /// The whole authoritative state (trusted full replication).
    Full,
    /// Public state plus recipient-specific private and recovery material.
    PublicPrivate,
}

impl From<CoreKind> for RepresentationKind {
    fn from(k: CoreKind) -> Self {
        match k {
            CoreKind::Full => Self::Full,
            CoreKind::PublicPrivate => Self::PublicPrivate,
        }
    }
}

impl From<RepresentationKind> for CoreKind {
    fn from(k: RepresentationKind) -> Self {
        match k {
            RepresentationKind::Full => Self::Full,
            RepresentationKind::PublicPrivate => Self::PublicPrivate,
        }
    }
}

/// The state a device holds for a commit, in the shape the policy gave it.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct StateRepresentation {
    pub kind: RepresentationKind,
    pub public_state: Vec<u8>,
    pub private_state: Option<Vec<u8>>,
    pub recovery_material: Option<Vec<u8>>,
}

impl std::fmt::Debug for StateRepresentation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateRepresentation")
            .field("kind", &self.kind)
            .field("public_state", &self.public_state.len())
            .field("private_state", &self.private_state.as_ref().map(Vec::len))
            .field(
                "recovery_material",
                &self.recovery_material.as_ref().map(Vec::len),
            )
            .finish()
    }
}

impl From<&CoreRep> for StateRepresentation {
    fn from(r: &CoreRep) -> Self {
        Self {
            kind: r.kind.into(),
            public_state: r.public_state.clone(),
            private_state: r.private_state.clone(),
            recovery_material: r.recovery_material.clone(),
        }
    }
}

/// What a policy builds for one peer: the representation without its kind
/// (the policy's own kind is used).
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeerRepresentation {
    pub public_state: Vec<u8>,
    pub private_state: Option<Vec<u8>>,
    pub recovery_material: Option<Vec<u8>>,
}

impl std::fmt::Debug for PeerRepresentation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerRepresentation")
            .field("public_state", &self.public_state.len())
            .finish_non_exhaustive()
    }
}

/// The commit a policy is building or checking.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct CommitContext {
    pub session_id: String,
    pub term: u64,
    pub commit_index: u64,
    pub state_version: u64,
    pub membership_epoch: u64,
    /// Active members, ascending join order.
    pub active_peers: Vec<String>,
    /// The active members who can host, ascending join order: never a browser
    /// player. Pick backups for hidden information from this list. Reliable in
    /// `buildRepresentation` and `migrationCapable`; in `reconstruct`, decide
    /// by what the representation holds instead.
    #[uniffi(default = [])]
    pub host_capable_peers: Vec<String>,
}

impl From<&CoreCtx> for CommitContext {
    fn from(c: &CoreCtx) -> Self {
        Self {
            session_id: hex(c.session_id.as_bytes()),
            term: c.term.get(),
            commit_index: c.commit_index.get(),
            state_version: c.state_version.get(),
            membership_epoch: c.membership_epoch.get(),
            active_peers: c.active_peers.iter().map(peer_hex).collect(),
            host_capable_peers: c.host_capable_peers.iter().map(peer_hex).collect(),
        }
    }
}

/// What the game adapter decided about one action.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum ActionResult {
    Accepted {
        new_state: Vec<u8>,
    },
    /// App-owned code; `0` is reserved for TurnNet.
    Rejected {
        reason_code: u32,
    },
}

// ---------------------------------------------------------------- session view

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum SessionState {
    Idle,
    Discovering,
    Hosting,
    Joining,
    ConnectedClient,
    ConnectedHost,
    HostSuspected,
    Migrating,
    Reconnecting,
    Interrupted,
    AuthorityConflict,
    Leaving,
    Ended,
}

impl From<cs::SessionState> for SessionState {
    fn from(s: cs::SessionState) -> Self {
        use cs::SessionState as S;
        match s {
            S::Idle => Self::Idle,
            S::Discovering => Self::Discovering,
            S::Hosting => Self::Hosting,
            S::Joining => Self::Joining,
            S::ConnectedClient => Self::ConnectedClient,
            S::ConnectedHost => Self::ConnectedHost,
            S::HostSuspected => Self::HostSuspected,
            S::Migrating => Self::Migrating,
            S::Reconnecting => Self::Reconnecting,
            S::Interrupted => Self::Interrupted,
            S::AuthorityConflict => Self::AuthorityConflict,
            S::Leaving => Self::Leaving,
            S::Ended => Self::Ended,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum PeerConnectivity {
    Connected,
    Degraded,
    Unreachable,
}

impl From<cs::PeerConnectivity> for PeerConnectivity {
    fn from(c: cs::PeerConnectivity) -> Self {
        match c {
            cs::PeerConnectivity::Connected => Self::Connected,
            cs::PeerConnectivity::Degraded => Self::Degraded,
            cs::PeerConnectivity::Unreachable => Self::Unreachable,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum MemberStatus {
    Active,
    Left,
    Removed,
}

impl From<CoreMemberStatus> for MemberStatus {
    fn from(m: CoreMemberStatus) -> Self {
        match m {
            CoreMemberStatus::Active => Self::Active,
            CoreMemberStatus::Left => Self::Left,
            CoreMemberStatus::Removed => Self::Removed,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct SessionInfo {
    pub session_id: String,
    pub app_id: Vec<u8>,
    pub max_players: u32,
    pub joinable: bool,
    pub my_peer_id: String,
    pub my_join_order: u32,
    pub host: String,
    pub term: u64,
    pub commit_index: u64,
    pub commit_hash: String,
    pub state_version: u64,
    pub membership_epoch: u64,
    pub active_players: u32,
}

impl From<&cs::SessionInfo> for SessionInfo {
    fn from(i: &cs::SessionInfo) -> Self {
        Self {
            session_id: hex(i.session_id.as_bytes()),
            app_id: i.app_id.clone(),
            max_players: i.max_players,
            joinable: i.joinable,
            my_peer_id: peer_hex(&i.my_peer_id),
            my_join_order: i.my_join_order.get(),
            host: peer_hex(&i.host),
            term: i.term.get(),
            commit_index: i.commit_index.get(),
            commit_hash: hex(i.commit_hash.as_bytes()),
            state_version: i.state_version.get(),
            membership_epoch: i.membership_epoch.get(),
            active_players: i.active_players,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct PeerView {
    pub peer_id: String,
    pub join_order: u32,
    pub status: MemberStatus,
    /// `None` for this device itself.
    pub connectivity: Option<PeerConnectivity>,
    pub is_host: bool,
    pub acked_through: Option<u64>,
}

impl From<&cs::PeerView> for PeerView {
    fn from(p: &cs::PeerView) -> Self {
        Self {
            peer_id: peer_hex(&p.peer_id),
            join_order: p.join_order.get(),
            status: p.status.into(),
            connectivity: p.connectivity.map(Into::into),
            is_host: p.is_host,
            acked_through: p.acked_through.map(|c| c.get()),
        }
    }
}

/// The transport path a link uses now (Spec §45.1).
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum PathKind {
    Direct,
    Relayed,
    NoPath,
}

impl From<turnnet_iroh::PathKind> for PathKind {
    fn from(p: turnnet_iroh::PathKind) -> Self {
        match p {
            turnnet_iroh::PathKind::Direct => Self::Direct,
            turnnet_iroh::PathKind::Relayed => Self::Relayed,
            turnnet_iroh::PathKind::NoPath => Self::NoPath,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct PeerPath {
    pub peer_id: String,
    pub path: PathKind,
    pub rtt_ms: Option<u32>,
}

/// The session as of the driver's last step.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct Snapshot {
    pub state: SessionState,
    pub info: Option<SessionInfo>,
    pub peers: Vec<PeerView>,
    pub host: Option<String>,
    pub my_peer_id: Option<String>,
    pub head_state: Option<StateRepresentation>,
    pub paths: Vec<PeerPath>,
}

impl From<&turnnet_iroh::Snapshot> for Snapshot {
    fn from(s: &turnnet_iroh::Snapshot) -> Self {
        Self {
            state: s.state.into(),
            info: s.info.as_ref().map(Into::into),
            peers: s.peers.iter().map(Into::into).collect(),
            host: s.host.as_ref().map(peer_hex),
            my_peer_id: s.my_peer_id.as_ref().map(peer_hex),
            head_state: s.head_state.as_ref().map(Into::into),
            paths: s
                .paths
                .iter()
                .map(|p| PeerPath {
                    peer_id: peer_hex(&p.peer_id),
                    path: p.path.into(),
                    rtt_ms: p.rtt_ms,
                })
                .collect(),
        }
    }
}

// ---------------------------------------------------------------- events

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum JoinRejectReason {
    NotJoinable,
    SessionFull,
    CapabilityRequired,
    CapabilityInvalid,
    CapabilityExpired,
    PeerIdConflict,
    NotAuthority,
    SessionEnded,
    AppMismatch,
    PolicyMismatch,
    ProtocolMismatch,
    Timeout,
    Unreachable,
    InvalidResponse,
}

impl From<CoreJoinReject> for JoinRejectReason {
    fn from(r: CoreJoinReject) -> Self {
        use CoreJoinReject as R;
        match r {
            R::NotJoinable => Self::NotJoinable,
            R::SessionFull => Self::SessionFull,
            R::CapabilityRequired => Self::CapabilityRequired,
            R::CapabilityInvalid => Self::CapabilityInvalid,
            R::CapabilityExpired => Self::CapabilityExpired,
            R::PeerIdConflict => Self::PeerIdConflict,
            R::NotAuthority => Self::NotAuthority,
            R::SessionEnded => Self::SessionEnded,
            R::AppMismatch => Self::AppMismatch,
            R::PolicyMismatch => Self::PolicyMismatch,
            R::ProtocolMismatch => Self::ProtocolMismatch,
            R::Timeout => Self::Timeout,
            R::Unreachable => Self::Unreachable,
            R::InvalidResponse => Self::InvalidResponse,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum ActionRejectReason {
    /// The game adapter refused it with `code`. `0`: TurnNet refused the
    /// adapter's result (an oversized state, a failed commit) or the adapter threw.
    GameRules {
        code: u32,
    },
    StaleContext,
    NotAuthority,
    NotAMember,
    PayloadTooLarge,
    SessionPaused,
    SessionEnded,
}

impl From<CoreActionReject> for ActionRejectReason {
    fn from(r: CoreActionReject) -> Self {
        use CoreActionReject as R;
        match r {
            R::GameRules { code } => Self::GameRules { code },
            R::StaleContext => Self::StaleContext,
            R::NotAuthority => Self::NotAuthority,
            R::NotAMember => Self::NotAMember,
            R::PayloadTooLarge => Self::PayloadTooLarge,
            R::SessionPaused => Self::SessionPaused,
            R::SessionEnded => Self::SessionEnded,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum LeaveReason {
    Voluntary,
    Removed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum SessionEndReason {
    Left,
    Removed,
    Ended,
    NoEligibleHost,
    NoSurvivors,
    ReconnectFailed,
}

impl From<CoreEnd> for SessionEndReason {
    fn from(r: CoreEnd) -> Self {
        match r {
            CoreEnd::Left => Self::Left,
            CoreEnd::Removed => Self::Removed,
            CoreEnd::Ended => Self::Ended,
            CoreEnd::NoEligibleHost => Self::NoEligibleHost,
            CoreEnd::NoSurvivors => Self::NoSurvivors,
            CoreEnd::ReconnectFailed => Self::ReconnectFailed,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum CommitKind {
    InitialState,
    GameAction,
    MemberJoin,
    MemberLeave,
    MemberRemove,
    PolicyMetadataChange,
}

impl From<CoreCommitKind> for CommitKind {
    fn from(k: CoreCommitKind) -> Self {
        use CoreCommitKind as K;
        match k {
            K::InitialState => Self::InitialState,
            K::GameAction => Self::GameAction,
            K::MemberJoin => Self::MemberJoin,
            K::MemberLeave => Self::MemberLeave,
            K::MemberRemove => Self::MemberRemove,
            K::PolicyMetadataChange => Self::PolicyMetadataChange,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum MigrationFailure {
    CandidateUnresponsive,
    NoReachablePeers,
    CannotReconstruct,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum ConflictKind {
    SameTermDifferentHost,
    SameIndexDifferentHash,
    IncompatibleHigherTerm,
    DivergentBranches,
}

/// A session found by discovery. Join it with `joinDiscovered(sessionId)`.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct DiscoveredSession {
    pub session_id: String,
    pub app_id: Vec<u8>,
    pub player_count: u32,
    pub max_players: u32,
    pub joinable: bool,
    pub requires_capability: bool,
    pub host_display_metadata: Vec<u8>,
}

impl From<&cs::DiscoveredSession> for DiscoveredSession {
    fn from(d: &cs::DiscoveredSession) -> Self {
        Self {
            session_id: hex(d.session_id.as_bytes()),
            app_id: d.app_id.clone(),
            player_count: d.player_count,
            max_players: d.max_players,
            joinable: d.joinable,
            requires_capability: d.requires_capability,
            host_display_metadata: d.host_display_metadata.clone(),
        }
    }
}

/// Session events, in the order the core raised them (Session_API.md).
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum SessionEvent {
    SessionDiscovered {
        session: DiscoveredSession,
    },
    SessionLost {
        session_id: String,
    },
    SessionJoined {
        session_id: String,
        peer_id: String,
        join_order: u32,
        host: String,
    },
    JoinRejected {
        reason: JoinRejectReason,
    },
    PeerJoined {
        peer_id: String,
        join_order: u32,
    },
    PeerConnectionChanged {
        peer_id: String,
        connectivity: PeerConnectivity,
    },
    PeerLeft {
        peer_id: String,
        reason: LeaveReason,
    },
    StateCommitted {
        commit_index: u64,
        state_version: u64,
        membership_epoch: u64,
        kind: CommitKind,
    },
    ActionSubmitted {
        action_id: String,
    },
    ActionCommitted {
        action_id: String,
        commit_index: u64,
    },
    ActionRejected {
        action_id: String,
        reason: ActionRejectReason,
    },
    /// Host only. `invite` is the encoded invite to share (bearer material:
    /// treat it as a password).
    InviteCreated {
        invite: Vec<u8>,
        invite_id: String,
    },
    HostSuspected {
        host: String,
    },
    HostChanged {
        host: String,
        term: u64,
    },
    HostMigrationFailed {
        round: u32,
        reason: MigrationFailure,
    },
    AuthorityConflict {
        kind: ConflictKind,
        local_host: String,
        remote_host: Option<String>,
    },
    PeerReconnectGraceExpired {
        peer_id: String,
    },
    PeerRouteChanged {
        peer_id: String,
        route_generation: u64,
    },
    ConnectionRestored,
    SessionInterrupted,
    SessionEnded {
        reason: SessionEndReason,
    },
}

impl From<&cs::SessionEvent> for SessionEvent {
    fn from(e: &cs::SessionEvent) -> Self {
        use cs::SessionEvent as E;
        match e {
            E::SessionDiscovered(d) => Self::SessionDiscovered { session: d.into() },
            E::SessionLost { session_id } => Self::SessionLost {
                session_id: hex(session_id.as_bytes()),
            },
            E::SessionJoined {
                session_id,
                peer_id,
                join_order,
                host,
            } => Self::SessionJoined {
                session_id: hex(session_id.as_bytes()),
                peer_id: peer_hex(peer_id),
                join_order: join_order.get(),
                host: peer_hex(host),
            },
            E::JoinRejected { reason } => Self::JoinRejected {
                reason: (*reason).into(),
            },
            E::PeerJoined {
                peer_id,
                join_order,
            } => Self::PeerJoined {
                peer_id: peer_hex(peer_id),
                join_order: join_order.get(),
            },
            E::PeerConnectionChanged {
                peer_id,
                connectivity,
            } => Self::PeerConnectionChanged {
                peer_id: peer_hex(peer_id),
                connectivity: (*connectivity).into(),
            },
            E::PeerLeft { peer_id, reason } => Self::PeerLeft {
                peer_id: peer_hex(peer_id),
                reason: match reason {
                    cs::LeaveReason::Voluntary => LeaveReason::Voluntary,
                    cs::LeaveReason::Removed => LeaveReason::Removed,
                },
            },
            E::StateCommitted {
                commit_index,
                state_version,
                membership_epoch,
                kind,
            } => Self::StateCommitted {
                commit_index: commit_index.get(),
                state_version: state_version.get(),
                membership_epoch: membership_epoch.get(),
                kind: (*kind).into(),
            },
            E::ActionSubmitted { action_id } => Self::ActionSubmitted {
                action_id: hex(action_id.as_bytes()),
            },
            E::ActionCommitted {
                action_id,
                commit_index,
            } => Self::ActionCommitted {
                action_id: hex(action_id.as_bytes()),
                commit_index: commit_index.get(),
            },
            E::ActionRejected { action_id, reason } => Self::ActionRejected {
                action_id: hex(action_id.as_bytes()),
                reason: (*reason).into(),
            },
            E::InviteCreated(i) => Self::InviteCreated {
                invite: i.encode(),
                invite_id: hex(i.invite_id.as_bytes()),
            },
            E::HostSuspected { host } => Self::HostSuspected {
                host: peer_hex(host),
            },
            E::HostChanged { host, term } => Self::HostChanged {
                host: peer_hex(host),
                term: term.get(),
            },
            E::HostMigrationFailed { round, reason } => Self::HostMigrationFailed {
                round: *round,
                reason: match reason {
                    cs::MigrationFailure::CandidateUnresponsive => {
                        MigrationFailure::CandidateUnresponsive
                    }
                    cs::MigrationFailure::NoReachablePeers => MigrationFailure::NoReachablePeers,
                    cs::MigrationFailure::CannotReconstruct => MigrationFailure::CannotReconstruct,
                },
            },
            E::AuthorityConflict(r) => Self::AuthorityConflict {
                kind: match r.kind {
                    cs::ConflictKind::SameTermDifferentHost => ConflictKind::SameTermDifferentHost,
                    cs::ConflictKind::SameIndexDifferentHash => {
                        ConflictKind::SameIndexDifferentHash
                    }
                    cs::ConflictKind::IncompatibleHigherTerm => {
                        ConflictKind::IncompatibleHigherTerm
                    }
                    cs::ConflictKind::DivergentBranches => ConflictKind::DivergentBranches,
                },
                local_host: peer_hex(&r.local_host),
                remote_host: r.remote_host.as_ref().map(peer_hex),
            },
            E::PeerReconnectGraceExpired { peer_id } => Self::PeerReconnectGraceExpired {
                peer_id: peer_hex(peer_id),
            },
            E::PeerRouteChanged {
                peer_id,
                route_generation,
            } => Self::PeerRouteChanged {
                peer_id: peer_hex(peer_id),
                route_generation: *route_generation,
            },
            E::ConnectionRestored => Self::ConnectionRestored,
            E::SessionInterrupted => Self::SessionInterrupted,
            E::SessionEnded { reason } => Self::SessionEnded {
                reason: (*reason).into(),
            },
        }
    }
}

// ---------------------------------------------------------------- diagnostics

/// Why the core asked for a connection.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum ConnectPurpose {
    Probe,
    Join,
    Mesh { peer_id: String },
    Reconnect { peer_id: String },
}

impl From<CorePurpose> for ConnectPurpose {
    fn from(p: CorePurpose) -> Self {
        match p {
            CorePurpose::Probe => Self::Probe,
            CorePurpose::Join => Self::Join,
            CorePurpose::Mesh { peer } => Self::Mesh {
                peer_id: peer_hex(&peer),
            },
            CorePurpose::Reconnect { peer } => Self::Reconnect {
                peer_id: peer_hex(&peer),
            },
        }
    }
}

/// Which app callback threw (it was contained; see `Diagnostic::CallbackFailed`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum CallbackName {
    ValidateAndApply,
    OnStateCommitted,
    BuildRepresentation,
    MigrationCapable,
    Reconstruct,
}

/// Developer diagnostics. Safe to log: they carry no game state, secrets or
/// addresses, and ids in `detail` texts are short prefixes (Spec §53).
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum Diagnostic {
    /// A diagnostic of the session core. `name` is its variant (for example
    /// `CommandRejected`, `HostCommitFailed`), `detail` its redacted text.
    Core {
        name: String,
        detail: String,
    },
    /// A dial the core asked for failed; it retries on its own.
    DialFailed {
        purpose: ConnectPurpose,
        error: String,
    },
    /// A link went down. `cause` is the redacted reason.
    LinkLost {
        link: u64,
        peer_id: Option<String>,
        cause: String,
    },
    LinkOverflow {
        link: u64,
    },
    /// The path to a member changed; never changes host or membership.
    PathChanged {
        peer_id: String,
        from: PathKind,
        to: PathKind,
    },
    /// mDNS could not start, or the runtime is on the Internet profile.
    MdnsUnavailable {
        advertising: bool,
    },
    /// `createInvite` gave up waiting for this device's home relay.
    InviteNotReady {
        has_direct_addrs: bool,
    },
    LanIsolationSuspected {
        endpoints_seen: u64,
        probes_timed_out: u32,
    },
    /// An app callback (game adapter or policy) threw. It was contained: an
    /// action is rejected with code 0, a commit fails, a check counts as
    /// "no". `message` is the exception's message as the app wrote it.
    CallbackFailed {
        callback: CallbackName,
        message: String,
    },
}

fn variant_name(d: &cs::Diagnostic) -> String {
    let s = format!("{d:?}");
    s.split(['(', ' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

impl From<&turnnet_iroh::RuntimeDiagnostic> for Diagnostic {
    fn from(d: &turnnet_iroh::RuntimeDiagnostic) -> Self {
        use turnnet_iroh::RuntimeDiagnostic as D;
        match d {
            D::Core(c) => Self::Core {
                name: variant_name(c),
                detail: format!("{c:?}"),
            },
            D::DialFailed { purpose, error } => Self::DialFailed {
                purpose: (*purpose).into(),
                error: error.to_string(),
            },
            D::LinkLost { link, peer, cause } => Self::LinkLost {
                link: link.0,
                peer_id: peer.as_ref().map(peer_hex),
                cause: format!("{cause:?}"),
            },
            D::LinkOverflow { link } => Self::LinkOverflow { link: link.0 },
            D::PathChanged { peer_id, from, to } => Self::PathChanged {
                peer_id: peer_hex(peer_id),
                from: (*from).into(),
                to: (*to).into(),
            },
            D::MdnsUnavailable { advertising } => Self::MdnsUnavailable {
                advertising: *advertising,
            },
            D::InviteNotReady { has_direct_addrs } => Self::InviteNotReady {
                has_direct_addrs: *has_direct_addrs,
            },
            D::LanIsolationSuspected {
                endpoints_seen,
                probes_timed_out,
            } => Self::LanIsolationSuspected {
                endpoints_seen: *endpoints_seen as u64,
                probes_timed_out: *probes_timed_out,
            },
        }
    }
}

/// A decoded resume blob (RES-001): how to continue a dropped game in a new
/// session. Pass `createOptions` to `createSession`.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct ResumedGame {
    pub previous_session_id: String,
    pub previous_host: String,
    pub commit_index: u64,
    pub state_version: u64,
    pub create_options: CreateOptions,
    /// The old seats in join order: (old peer id, display metadata).
    pub seats: Vec<ResumeSeat>,
}

impl std::fmt::Debug for ResumedGame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResumedGame")
            .field("commit_index", &self.commit_index)
            .field("seats", &self.seats.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct ResumeSeat {
    pub peer_id: String,
    pub join_order: u32,
    pub display_metadata: Vec<u8>,
}

impl From<CoreJoinPolicy> for JoinPolicy {
    fn from(p: CoreJoinPolicy) -> Self {
        match p {
            CoreJoinPolicy::Open => Self::Open,
            CoreJoinPolicy::RequireCapability => Self::RequireCapability,
        }
    }
}

impl From<JoinPolicy> for CoreJoinPolicy {
    fn from(p: JoinPolicy) -> Self {
        match p {
            JoinPolicy::Open => Self::Open,
            JoinPolicy::RequireCapability => Self::RequireCapability,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_through_hex() {
        let b: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
        let h = hex(&b);
        assert_eq!(h.len(), 32);
        assert_eq!(parse_id16(&h).unwrap(), b);
        assert_eq!(parse_id16(&h.to_uppercase()).unwrap(), b);
        assert!(matches!(parse_id16("00"), Err(TurnNetError::InvalidId)));
        assert!(matches!(
            parse_id16(&"zz".repeat(16)),
            Err(TurnNetError::InvalidId)
        ));
    }

    #[test]
    fn session_settings_round_trip() {
        for p in [CorePlayProfile::LocalLan, CorePlayProfile::Internet] {
            let c = SessionConfig::for_profile(p);
            assert_eq!(SessionConfig::from(&SessionSettings::from(&c)), c);
        }
    }
}
