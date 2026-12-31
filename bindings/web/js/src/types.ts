// What a session looks like and reports. Names and meanings follow the
// Kotlin SDK. Ids are lowercase hex text: fine for game logic, not for logs.
import type {
  ActionRejectReason,
  CommitKind,
  ConflictKind,
  JoinRejectReason,
  LeaveReason,
  MemberStatus,
  MigrationFailure,
  PathKind,
  PeerConnectivity,
  RepresentationKind,
  SessionEndReason,
  SessionState,
} from "./names.js";

export type * from "./names.js";

export interface SessionInfo {
  readonly sessionId: string;
  readonly maxPlayers: number;
  readonly activePlayers: number;
  readonly joinable: boolean;
  readonly myJoinOrder: number;
  readonly term: number;
  readonly commitIndex: number;
  readonly commitHash: string;
  readonly stateVersion: number;
  readonly membershipEpoch: number;
}

/** A player, this one included. Those who left stay listed. */
export interface Peer {
  readonly peerId: string;
  readonly joinOrder: number;
  readonly status: MemberStatus;
  readonly isHost: boolean;
  readonly isMe: boolean;
  /** `null` for this player. */
  readonly connectivity: PeerConnectivity | null;
}

/** How this page reaches another player; in a browser always `Relayed`. */
export interface PeerPath {
  readonly peerId: string;
  readonly path: PathKind;
  readonly rttMs: number | null;
}

/** The game state this player may see. */
export interface GameState {
  readonly kind: RepresentationKind;
  /** `Full`: the whole state. `PublicPrivate`: what everyone sees. */
  readonly publicState: Uint8Array;
  /** `PublicPrivate`: what only this player sees. */
  readonly privateState?: Uint8Array;
}

/** The session at one moment. A new object after every change. */
export interface Snapshot {
  readonly state: SessionState;
  readonly host: string | null;
  readonly myPeerId: string | null;
  /** `null` before the join. */
  readonly info: SessionInfo | null;
  readonly peers: readonly Peer[];
  readonly paths: readonly PeerPath[];
  /** `null` before the join. The same object until the state changes. */
  readonly gameState: GameState | null;
}

/** Session events, in order. */
export type SessionEvent =
  | { readonly type: "SessionJoined"; readonly sessionId: string; readonly peerId: string; readonly joinOrder: number; readonly host: string }
  | { readonly type: "JoinRejected"; readonly reason: JoinRejectReason }
  | { readonly type: "PeerJoined"; readonly peerId: string; readonly joinOrder: number }
  | { readonly type: "PeerConnectionChanged"; readonly peerId: string; readonly connectivity: PeerConnectivity }
  | { readonly type: "PeerLeft"; readonly peerId: string; readonly reason: LeaveReason }
  | { readonly type: "StateCommitted"; readonly commitIndex: number; readonly stateVersion: number; readonly membershipEpoch: number; readonly kind: CommitKind }
  /** The action is on its way; exactly one of the next two follows. */
  | { readonly type: "ActionSubmitted"; readonly actionId: string }
  | { readonly type: "ActionCommitted"; readonly actionId: string; readonly commitIndex: number }
  | { readonly type: "ActionRejected"; readonly actionId: string; readonly reason: Exclude<ActionRejectReason, "GameRules"> }
  /** The game's rules refused it; `code` is the game's own. */
  | { readonly type: "ActionRejected"; readonly actionId: string; readonly reason: "GameRules"; readonly code: number }
  | { readonly type: "HostSuspected"; readonly host: string }
  | { readonly type: "HostChanged"; readonly host: string; readonly term: number }
  | { readonly type: "HostMigrationFailed"; readonly round: number; readonly reason: MigrationFailure }
  | { readonly type: "AuthorityConflict"; readonly kind: ConflictKind; readonly localHost: string; readonly remoteHost: string | null }
  | { readonly type: "PeerRouteChanged"; readonly peerId: string; readonly routeGeneration: number }
  | { readonly type: "ConnectionRestored" }
  | { readonly type: "SessionInterrupted" }
  /** The last event of a session. */
  | { readonly type: "SessionEnded"; readonly reason: SessionEndReason };

export type ConnectPurpose =
  | { readonly type: "Probe" }
  | { readonly type: "Join" }
  | { readonly type: "Mesh"; readonly peerId: string }
  | { readonly type: "Reconnect"; readonly peerId: string };

/**
 * Why the seat could not be saved: the state is too large for the tab's
 * storage (about 5 MB), the browser gives no storage, or no lock (the page
 * is not served over HTTPS). The game goes on; a reload loses the seat, or
 * comes back from an older save when there is one (`Session.seatSaved`).
 */
export type SeatProblem = "TooLarge" | "NoStorage" | "NoLock";

/** For developers. Safe to log: no game state, secrets or addresses. */
export type Diagnostic =
  | { readonly type: "Core"; readonly name: string; readonly detail: string }
  | { readonly type: "DialFailed"; readonly purpose: ConnectPurpose; readonly error: string }
  | { readonly type: "LinkLost"; readonly link: number; readonly peerId: string | null; readonly cause: string }
  | { readonly type: "LinkOverflow"; readonly link: number }
  /** Once for each new problem. */
  | { readonly type: "SeatNotSaved"; readonly problem: SeatProblem }
  | { readonly type: "PathChanged"; readonly peerId: string; readonly from: PathKind; readonly to: PathKind };
