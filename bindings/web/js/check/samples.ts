// Generated from the Rust crate `turnnet-web`; do not edit.
// `TN_UPDATE=1 cargo test -p turnnet-web` writes it again.
import type { Diagnostic, SessionEvent } from "../src/index.js";
import type { SnapshotJson } from "../src/raw.js";

export const events = [
  {"type":"SessionJoined","sessionId":"09090909090909090909090909090909","peerId":"01010101010101010101010101010101","joinOrder":2,"host":"02020202020202020202020202020202"},
  {"type":"JoinRejected","reason":"SessionFull"},
  {"type":"PeerJoined","peerId":"03030303030303030303030303030303","joinOrder":3},
  {"type":"PeerConnectionChanged","peerId":"03030303030303030303030303030303","connectivity":"Degraded"},
  {"type":"PeerLeft","peerId":"03030303030303030303030303030303","reason":"Voluntary"},
  {"type":"StateCommitted","commitIndex":5,"stateVersion":3,"membershipEpoch":2,"kind":"GameAction"},
  {"type":"ActionSubmitted","actionId":"07070707070707070707070707070707"},
  {"type":"ActionCommitted","actionId":"07070707070707070707070707070707","commitIndex":5},
  {"type":"ActionRejected","actionId":"07070707070707070707070707070707","reason":"GameRules","code":42},
  {"type":"ActionRejected","actionId":"07070707070707070707070707070707","reason":"StaleContext"},
  {"type":"HostSuspected","host":"02020202020202020202020202020202"},
  {"type":"HostChanged","host":"01010101010101010101010101010101","term":3},
  {"type":"HostMigrationFailed","round":1,"reason":"NoReachablePeers"},
  {"type":"AuthorityConflict","kind":"DivergentBranches","localHost":"01010101010101010101010101010101","remoteHost":null},
  {"type":"AuthorityConflict","kind":"DivergentBranches","localHost":"01010101010101010101010101010101","remoteHost":"02020202020202020202020202020202"},
  {"type":"PeerRouteChanged","peerId":"02020202020202020202020202020202","routeGeneration":4},
  {"type":"ConnectionRestored"},
  {"type":"SessionInterrupted"},
  {"type":"SessionEnded","reason":"Ended"},
] as const satisfies readonly SessionEvent[];

export const diagnostics = [
  {"type":"Core","name":"CommandRejected","detail":"CommandRejected(ActionPending)"},
  {"type":"Core","name":"InvalidCommit","detail":"InvalidCommit { link: LinkId(3), detail: \"a \\\"quoted\\\"\\\\\\n\\u{1} text\" }"},
  {"type":"DialFailed","purpose":{"type":"Probe"},"error":"no answer within the dial timeout"},
  {"type":"DialFailed","purpose":{"type":"Join"},"error":"no answer within the dial timeout"},
  {"type":"DialFailed","purpose":{"type":"Mesh","peerId":"02020202020202020202020202020202"},"error":"no answer within the dial timeout"},
  {"type":"DialFailed","purpose":{"type":"Reconnect","peerId":"02020202020202020202020202020202"},"error":"no answer within the dial timeout"},
  {"type":"LinkLost","link":3,"peerId":null,"cause":"ClosedByPeer { code: 1 }"},
  {"type":"LinkLost","link":3,"peerId":"02020202020202020202020202020202","cause":"TimedOut"},
  {"type":"LinkOverflow","link":3},
  {"type":"PathChanged","peerId":"02020202020202020202020202020202","from":"Relayed","to":"NoPath"},
] as const satisfies readonly Diagnostic[];

export const snapshots = [
  {"state":"Joining","host":null,"myPeerId":null,"info":null,"peers":[],"paths":[]},
  {"state":"ConnectedClient","host":"01010101010101010101010101010101","myPeerId":"02020202020202020202020202020202","info":{"sessionId":"09090909090909090909090909090909","maxPlayers":4,"activePlayers":2,"joinable":true,"myJoinOrder":2,"term":1,"commitIndex":5,"commitHash":"0000000000000000000000000000000000000000000000000000000000000000","stateVersion":3,"membershipEpoch":3},"peers":[{"peerId":"01010101010101010101010101010101","joinOrder":1,"status":"Active","isHost":true,"isMe":false,"connectivity":"Connected"},{"peerId":"02020202020202020202020202020202","joinOrder":2,"status":"Active","isHost":false,"isMe":true,"connectivity":null},{"peerId":"03030303030303030303030303030303","joinOrder":3,"status":"Left","isHost":false,"isMe":false,"connectivity":"Unreachable"}],"paths":[{"peerId":"01010101010101010101010101010101","path":"Relayed","rttMs":40},{"peerId":"03030303030303030303030303030303","path":"Relayed","rttMs":null}]},
] as const satisfies readonly SnapshotJson[];
