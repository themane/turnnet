//! The fixed names JavaScript sees for TurnNet's enums. Each list is matched
//! exhaustively, so a value added to the runtime does not compile until it
//! has a name here, and `js/src/names.ts` is generated from these lists
//! (tests in `json.rs`).

use turnnet_core::commit::CommitKind;
use turnnet_core::config::PlayProfile;
use turnnet_core::membership::MemberStatus;
use turnnet_core::session::{
    ActionRejectReason, ConflictKind, JoinRejectReason, LeaveReason, MigrationFailure,
    PeerConnectivity, SessionEndReason, SessionState,
};
use turnnet_core::state::RepresentationKind;
use turnnet_iroh::PathKind;

macro_rules! names {
    ($($f:ident, $list:ident, $t:ident: $($v:ident $({ $($rest:tt)* })?),+;)+) => {
        $(
            #[cfg_attr(test, allow(dead_code))]
            pub(crate) fn $f(x: $t) -> &'static str {
                match x { $($t::$v $({ $($rest)* })? => stringify!($v)),+ }
            }
            #[cfg(test)]
            pub(crate) const $list: &[&str] = &[$(stringify!($v)),+];
        )+
        /// Every list with its TypeScript type name.
        #[cfg(test)]
        pub(crate) const LISTS: &[(&str, &[&str])] = &[$((stringify!($t), $list)),+];
    };
}

names! {
    session_state, SESSION_STATES, SessionState: Idle, Discovering, Hosting, Joining,
        ConnectedClient, ConnectedHost, HostSuspected, Migrating, Reconnecting, Interrupted,
        AuthorityConflict, Leaving, Ended;
    connectivity, CONNECTIVITIES, PeerConnectivity: Connected, Degraded, Unreachable;
    member_status, MEMBER_STATUSES, MemberStatus: Active, Left, Removed;
    path_kind, PATH_KINDS, PathKind: Direct, Relayed, NoPath;
    representation_kind, REPRESENTATION_KINDS, RepresentationKind: Full, PublicPrivate;
    join_reject, JOIN_REJECTS, JoinRejectReason: NotJoinable, SessionFull, CapabilityRequired,
        CapabilityInvalid, CapabilityExpired, PeerIdConflict, NotAuthority, SessionEnded,
        AppMismatch, PolicyMismatch, ProtocolMismatch, Timeout, Unreachable, InvalidResponse;
    action_reject, ACTION_REJECTS, ActionRejectReason: GameRules { .. }, StaleContext,
        NotAuthority, NotAMember, PayloadTooLarge, SessionPaused, SessionEnded;
    leave_reason, LEAVE_REASONS, LeaveReason: Voluntary, Removed;
    end_reason, END_REASONS, SessionEndReason: Left, Removed, Ended, NoEligibleHost,
        NoSurvivors, ReconnectFailed;
    commit_kind, COMMIT_KINDS, CommitKind: InitialState, GameAction, MemberJoin, MemberLeave,
        MemberRemove, PolicyMetadataChange;
    migration_failure, MIGRATION_FAILURES, MigrationFailure: CandidateUnresponsive,
        NoReachablePeers, CannotReconstruct;
    play_profile, PLAY_PROFILES, PlayProfile: LocalLan, Internet, SameRoom;
    conflict_kind, CONFLICT_KINDS, ConflictKind: SameTermDifferentHost, SameIndexDifferentHash,
        IncompatibleHigherTerm, DivergentBranches;
}

/// The `code` of every `TurnNetError` the web SDK throws, as in Kotlin's
/// `TurnNetException` plus `NotInBrowser` and `SeatInUse`.
#[cfg(test)]
pub(crate) const ERROR_CODES: &[&str] = &[
    "BadBindAddress",
    "BindFailed",
    "BadRelayConfig",
    "NotInBrowser",
    "Busy",
    "ShutDown",
    "InvalidOptions",
    "CreateFailed",
    "RestoreFailed",
    "ProfileMismatch",
    "InvalidInvite",
    "InvalidId",
    "SessionClosed",
    "SeatInUse",
];
