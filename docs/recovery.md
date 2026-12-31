---
document: turnnet_v2_recovery
version: 1.0
status: as_built_phase_1
date: 2026-12-20
source_of_truth:
  - core/src/session/reconnect.rs
  - core/src/session/recovery.rs
  - core/proto/turnnet/v2/turnnet.proto (RecoveryBlobV1)
---

# TurnNet V2: Reconnect and Recovery

How a player gets back into a session after a lost connection, a network change, or the app being killed. This describes Phase 1 as built. Message fields are in [protocol.md](protocol.md) §3.9.

## 1. Three cases

| What happened | What the device still has | Mechanism |
|---|---|---|
| A link dropped | Everything, in memory | Redial (§2) |
| The device's network address changed | Everything, in memory | Redial with a new transport identity; route rebinding (§3). In Phase 1 only a restart changes the identity. |
| The app was killed | Only what the app saved | The recovery blob (§4) |

In every case the player keeps their `peer_id` and `join_order`. Reconnecting never changes membership and never commits anything.

## 2. Redial

- When the link to the host drops, the device enters `Reconnecting` and dials the host, then other members.
- Between members, the **newer** member of each pair (higher `join_order`) redials the older one. If both dial at once, the link dialed by the lower `peer_id` is kept (REC-009).
- The **older** member dials too once the link has been down for five redial intervals (`redial_interval`, 10 s by default; NET-014), for the case where the newer one cannot reach it, such as a device that can reach none of the relays the others use (REC-013).
- Redials repeat every one to four redial intervals (2 s each by default) for as long as the other device is an active member.
- On a new link the device sends `RECONNECT_HELLO` with its reconnect secret. The roster stores only a hash of each secret (`reconnect_verifier`), so any later host can check it (REC-006, C-11). Knowing a `peer_id` alone never authenticates.
- A member that follows a linked host answers `NOT_AUTHORITY` with the host's route (C-18), and the device dials the host. A member without a linked host (electing, or alone) accepts the link, so survivors can elect together (C-7).
- The host answers `RECONNECT_ACCEPT` with the roster, host and routes, then catches the device up through the normal sync (REC-010). `ConnectionRestored` is raised.
- If the grace period runs out while still `Reconnecting`, the session ends with `ReconnectFailed` (REL-006, D13). The app may still try `restore` from a saved blob.

## 3. Route rebinding

When a member comes back from a new transport identity (new address, new device key after restart), the host checks the secret, binds the new route to the same `peer_id`, increases its `route_generation`, and sends `PEER_ROUTE_UPDATE` to everyone (`PeerRouteChanged`). Route updates are accepted from the host or the peer itself, and only with a higher generation (REC-011).

Phase 1 has no input for a running process whose own route changes; Iroh's route watcher arrives in Phase 2.

## 4. The recovery blob

The app asks for the blob with `export_recovery_blob()` and stores it. There is no blob-changed event (REC-007, D15). Save it after `StateCommitted` and after membership and route events.

`RecoveryBlobV1` holds:

- session id, app id, max players, joinable, whether joins need an invite;
- this device's `peer_id`, reconnect secret and display metadata;
- the full commit chain, the roster and this device's head state representation;
- the host, the term, and the highest commit another member acknowledged;
- the last-known routes of the other members;
- pending actions, with their `action_id`s;
- the replication policy id and the play profile.

**The blob is not encrypted by TurnNet.** It contains the reconnect secret and the player's view of the game state, including their private cards. Store it in secure platform storage (Keychain, Keystore) (REC-003). The config is not stored: `restore` uses the config it is given, since timers are local policy (REL-001).

## 5. Restore

`SessionCore::restore(blob, env, now, game)` refuses a blob that:

- does not decode, or has a version other than 1;
- was written under another replication policy;
- has a broken chain (hash links, counters), or a state or roster that does not match its head commit;
- names a peer that is not an active member, or a secret that does not match the roster's verifier.

A valid blob comes back `Reconnecting` with a fresh transport identity and dials the members.

- **Pending actions survive.** They are resent with their original `action_id`. If the host committed one before the crash, the device learns that result; it is never applied twice.
- **Old blobs are fine.** A blob from several commits ago catches up through sync.
- **A restored former host** with other members active does not resume authority, since its blob may be behind its last commit. It sends `RECONNECT_HELLO{mesh=false}` to every member; a member whose host sends that starts an election at once, with the restored device as a voter (REC-008). One extra term per host restart.
- **A restored former host that was alone** resumes hosting.
- A restored device that reaches nobody ends after the grace period: `ReconnectFailed` while still reconnecting, `NoSurvivors` after an election found nobody.
- A device the host removed while it was away ends with `Removed` when it reconnects.

## 5.1 A dropped game: the resume blob (RES-001)

A restore needs someone reachable at a known route. When every device changed address at once nobody is (LAN-009): members end `NoSurvivors` and a restore from their blob ends again. The game can still continue in a **new** session:

1. The host's app calls `export_resume_blob()` while it is still hosting. Only the current host can: it alone holds every player's hidden state.
2. It ends the old session, decodes the blob with `ResumedGame::decode` and creates a new session from `create_options`.
3. The players join the new session by hand (invite, QR or discovery). That is the manual acknowledgement; TurnNet never resumes by itself.
4. The game matches each joiner to an old seat from `ResumedGame::seats` (the host's player confirms) and moves that seat's data to the new peer id with ordinary actions.

The new session has a new session id and new peer ids. The resume blob holds hidden information but no reconnect secret; store it like the recovery blob.

## 5.2 In a browser (M36)

The web SDK does all of this itself; `bindings/web/README.md` shows the calls.

- **The seat is the recovery blob,** in the tab's session storage. It is saved after `SessionJoined`, `StateCommitted`, `ActionSubmitted`, `ActionRejected`, `HostChanged`, `PeerRouteChanged` and `ConnectionRestored`. It survives a reload and is gone when the tab closes (REC-014).
- **`TurnNet.restore`** brings the player back after a reload. It refuses a damaged seat and a host's.
- **One tab per seat:** a browser lock. A duplicated tab gets `SeatInUse`.
- **Forgotten** on `Left`, `Removed` and `Ended`. **Kept** on `ReconnectFailed`, `NoSurvivors` and `NoEligibleHost`: the player may try `restore` again.
- **Back online or in view:** if the relay is still not connected after 1 s, the SDK goes on over a new endpoint, restored from the seat, behind the same `Session` object. Moves made during the change wait and are then sent. Without this a tab that was offline for 30 s took 41 s to return, since Iroh does not hurry its next attempt.

## 6. Backgrounding

Apps report `Lifecycle::Background` and `Foreground`. In the background the device stops being `host_capable` (it is not elected). A backgrounded host keeps its role until the others elect someone else; it follows on return. `SessionInterrupted` is raised if the device has no links left in the background (REL-007, D12).

## 7. Where it is tested

All in `sim/tests/`, at 2, 4 and 8 players (several at 3, 5 or 7) over several seeds:

- `reconnect.rs`: cut links and redial, cut off past the election timeout, mesh redial, grace expiry, removed while away, lost `JOIN_ACCEPT` (D14), background;
- `recovery.rs`: identity kept and route rebound, old blobs, pending action survives a restart exactly once, restored host and election, lone host resumes, bad blobs refused;
- `security.rs`: wrong secret, unknown peer, malformed frames on a member link;
- `restart_chain.rs`: one session through a chain of cut-offs and restarts; 1 000 runs under `--ignored`;
- `reorder.rs`: restarts with reordered frames;
- `chaos.rs`: random restarts from saved blobs mixed with other faults;
- `everyone_moves.rs`: every address changes at once, the game closes (LAN-009);
- `resume.rs`: a dropped game resumed in a new session, under loss and duplication, with hidden cards, after an election, and bad blobs refused (RES-001). Over real Iroh: `iroh/tests/session.rs` `resume_2/4/8`.

In Chrome (`bindings/web/tests/`): `recovery.spec.mjs` (reloads, duplicated tab, damaged and too large seats), `faults.spec.mjs` (host death, offline, relay loss), `hidden.spec.mjs` and `mixed.spec.mjs` (all of it at once at 8 players).

Not tested in Phase 1: real transports, devices, real mobile backgrounding, route changes of a running process.
