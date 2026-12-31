// Generated from the Rust crate `turnnet-web`; do not edit.
// `TN_UPDATE=1 cargo test -p turnnet-web` writes it again.

export type SessionState =
  | "Idle"
  | "Discovering"
  | "Hosting"
  | "Joining"
  | "ConnectedClient"
  | "ConnectedHost"
  | "HostSuspected"
  | "Migrating"
  | "Reconnecting"
  | "Interrupted"
  | "AuthorityConflict"
  | "Leaving"
  | "Ended";

export type PeerConnectivity =
  | "Connected"
  | "Degraded"
  | "Unreachable";

export type MemberStatus =
  | "Active"
  | "Left"
  | "Removed";

export type PathKind =
  | "Direct"
  | "Relayed"
  | "NoPath";

export type RepresentationKind =
  | "Full"
  | "PublicPrivate";

export type JoinRejectReason =
  | "NotJoinable"
  | "SessionFull"
  | "CapabilityRequired"
  | "CapabilityInvalid"
  | "CapabilityExpired"
  | "PeerIdConflict"
  | "NotAuthority"
  | "SessionEnded"
  | "AppMismatch"
  | "PolicyMismatch"
  | "ProtocolMismatch"
  | "Timeout"
  | "Unreachable"
  | "InvalidResponse";

export type ActionRejectReason =
  | "GameRules"
  | "StaleContext"
  | "NotAuthority"
  | "NotAMember"
  | "PayloadTooLarge"
  | "SessionPaused"
  | "SessionEnded";

export type LeaveReason =
  | "Voluntary"
  | "Removed";

export type SessionEndReason =
  | "Left"
  | "Removed"
  | "Ended"
  | "NoEligibleHost"
  | "NoSurvivors"
  | "ReconnectFailed";

export type CommitKind =
  | "InitialState"
  | "GameAction"
  | "MemberJoin"
  | "MemberLeave"
  | "MemberRemove"
  | "PolicyMetadataChange";

export type MigrationFailure =
  | "CandidateUnresponsive"
  | "NoReachablePeers"
  | "CannotReconstruct";

export type PlayProfile =
  | "LocalLan"
  | "Internet"
  | "SameRoom";

export type ConflictKind =
  | "SameTermDifferentHost"
  | "SameIndexDifferentHash"
  | "IncompatibleHigherTerm"
  | "DivergentBranches";

export type ErrorCode =
  | "BadBindAddress"
  | "BindFailed"
  | "BadRelayConfig"
  | "NotInBrowser"
  | "Busy"
  | "ShutDown"
  | "InvalidOptions"
  | "CreateFailed"
  | "RestoreFailed"
  | "ProfileMismatch"
  | "InvalidInvite"
  | "InvalidId"
  | "SessionClosed"
  | "SeatInUse";
