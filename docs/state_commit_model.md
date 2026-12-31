---
document: turnnet_v2_state_commit_model
version: 1.0
status: as_built_phase_1
date: 2026-12-20
source_of_truth:
  - core/src/commit/
  - core/src/session/actions.rs
  - core/src/session/sync.rs
  - core/src/session/host.rs
---

# TurnNet V2: State and Commit Model

How TurnNet keeps one authoritative game state for 2–8 players, and why an action is applied exactly once. This describes Phase 1 as built. Wire details are in [protocol.md](protocol.md); hash layouts are in protocol.md §4. Decision IDs refer to the V2 Decisions file.

## 1. One host, one chain

- At any time one member is the **host** of the current **term**. Only the host applies actions and changes membership.
- Every change is a **commit**. Commits form a hash chain: each commit's `previous_commit_hash` is the hash of the commit before it, and `commit_hash` covers every field of the commit's metadata (protocol.md §4.3).
- Every member keeps the **metadata of every commit** in the session, plus the full state for the head commit only (STATE-009, C-10). About 250 bytes per commit; casual sessions never come close to a size problem (plan §11).
- The game state itself is opaque bytes. TurnNet never reads it. Your `GameAdapter::validate_and_apply` turns `(state, action)` into a new state or a rejection.

## 2. What a commit holds

| Field | Meaning |
|---|---|
| `session_id`, `term`, `commit_index` | Where the commit sits. `commit_index` goes up by exactly 1 per commit, in every term. |
| `previous_commit_hash`, `commit_hash` | The chain links. |
| `commit_kind` | `INITIAL_STATE`, `GAME_ACTION`, `MEMBER_JOIN`, `MEMBER_LEAVE`, `MEMBER_REMOVE`, `POLICY_METADATA_CHANGE`. |
| `state_version` | Goes up by 1 on each accepted game action only. |
| `membership_epoch` | Goes up by 1 on each join, leave or removal only. |
| `host_peer_id` | The host that authored the commit. |
| `roster_hash` | Binds the member list after this commit. |
| `logical_state_hash` | Binds the authoritative game state after this commit. |
| `migration_eligible_peers`, `migration_eligibility_digest` | Who could take over as host from this commit (PRIV-008). |
| `committed_action_id` | For `GAME_ACTION`: the action this commit applied. |
| `affected_peer_id` | For membership commits: who joined, left or was removed. |

Counters only go up. The simulator's invariant checker verifies this after every step, on every device.

## 3. The life of an action

1. The app calls `SubmitAction`. The core picks a 128-bit `action_id` (or uses the app's), stores it as pending, and sends `ACTION_SUBMIT` to the host with the term, commit index and state version it saw.
2. The host checks, in order: the sender is an active member; the term is current; the `action_id` is not already in the chain; the stale-context policy (ACT-005, ACT-007); then the game's `validate_and_apply`.
3. If accepted, the host builds the next commit in one step: new state, new `state_version`, new hashes. It sends `STATE_COMMIT` to every member, with each member's own representation of the state (§6).
4. Members verify the commit (§4), adopt it, and answer `STATE_ACK`.
5. The submitter resolves its pending action when it sees a commit with that `action_id` (`ActionCommitted`) or an `ACTION_REJECT` (`ActionRejected`).

## 4. Verification before adoption

A member adopts a commit only if:

- its `previous_commit_hash` equals the member's head hash, and the index is the next one;
- `commit_hash` recomputes from the metadata;
- the representation hash matches what the commit binds, and under full replication the `logical_state_hash` matches the state.

A gap (a commit arrives ahead of the head) triggers `STATE_SYNC_REQUEST` from the member's head. The host answers with every missing commit, the roster and the head state. The member checks the hash links all the way to its own head before adopting.

If the member's head is not on the host's chain at all, the branches have diverged: the host fences the session (see [host_migration.md](host_migration.md) §6). This was found and fixed by the M8 soak (D23).

## 5. Exactly once

An action must never be applied twice, even across retries, lost messages, host changes and app restarts (ACT-001 to ACT-006).

- **Retries keep the `action_id`.** If no outcome arrives within `action_response_timeout`, or the host changes, the core resends the same action with a new `message_id`.
- **The chain is the dedupe set.** The set of committed `action_id`s is read from the chain itself (ACT-006, C-14). It survives host migration because every member holds the chain, and it survives app restarts because the recovery blob holds the chain.
- **Duplicate commit requests get the old result.** If the host already holds the `action_id`, it does not call the game again. It sends the requester the commits it is missing, so the requester learns the original outcome.
- **Message dedupe is only an optimization.** Each sender keeps a bounded window of recent `message_id`s (C-17). Correctness does not depend on it.
- **A wrong-host rejection is not an outcome.** If the action reaches a member that is no longer host (`NOT_AUTHORITY`), the action stays pending and goes to the real host after `HostChanged` (ACT-008).

The invariant checker fails a run if any chain on any device holds an `action_id` twice. The tests also check that each submitter sees at most one outcome per action.

## 6. Hidden information

The host holds the authoritative state. A `StateReplicationPolicy` decides what each member receives: the full state (trusted replication, the default), or a public part plus that member's private part (for example a hand of cards). Each member's representation has its own `representation_hash`. The commit binds the authoritative state, so members can verify their own part without seeing the others'.

Only members that received enough to rebuild the authoritative state are `migration_eligible`. The commit lists them. See [host_migration.md](host_migration.md) §3 and Game Integration Guide §7.

## 7. Membership is separate from connectivity

- **Membership** (active, left, removed) changes only by commit and moves `membership_epoch`. `join_order` comes from `next_join_order` in the chain and is never reused.
- **Connectivity** (connected, degraded, reconnecting, unreachable) is local and never commits anything. A player who drops stays a member until they leave or the app removes them. After `reconnect_grace_period` the host reports `PeerReconnectGraceExpired`, and the app decides (REL-005, C-6).

## 8. Limits

| Item | Default | Hard cap |
|---|---|---|
| Action payload | 64 KiB | 64 KiB; from a member 65,024 bytes, so that it fits a control message with its envelope |
| State payload | 1 MiB | 16 MiB |
| Control message | 64 KiB | not configurable |
| Players | 2–8 | 8 |

Oversized or malformed frames close the link; the member redials.

## 9. Where it is tested

All tests are in `sim/tests/`, at 2, 4 and 8 players (often every count from 2 to 8) over several seeds, with the invariant checker running after every step:

- `actions.rs`, `dedupe.rs`, `sync.rs`: commit, ACK, sync, duplicate `message_id`, same `action_id` resent, loss and duplication;
- `term.rs`: stale-term actions and commits refused;
- `hidden_state.rs`: per-member representations;
- `reorder.rs`: reordered frames (outside the link contract): no action commits twice;
- `chaos.rs`: random fault schedules, 1 000 seeds under `--ignored`.
