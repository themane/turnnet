---
document: turnnet_v2_host_migration
version: 1.0
status: as_built_phase_1
date: 2026-12-20
source_of_truth:
  - core/src/session/election.rs
  - core/src/session/conflict.rs
  - core/src/commit/reconcile.rs
---

# TurnNet V2: Host Migration and Split-Brain Fencing

What happens when the host disappears, leaves, or when two hosts appear. This describes Phase 1 as built. Message fields are in [protocol.md](protocol.md) §3.8. Decision IDs refer to the V2 Decisions file; D-numbers refer to the Phase 1 Plan's milestone tables.

## 1. Terms

- Authority is counted in **terms**. The first host has term 1. Each new host takes a higher term.
- A term starts when its host announces it (`HOST_ANNOUNCE`), before its first commit. So a device's term can be above its head commit's term (HM-015).
- Every envelope carries its sender's term. Traffic from an older term is refused (`StaleTerm`); a member in an older term is re-sent the announcement (HM-014).
- **Term floor (D21).** Each device remembers the highest term it has seen on any authenticated member link. A candidate proposes a term above both its own term and that floor. Without this, two elections that never heard of each other could both win the same term. The M8 soak found that case.

## 2. When an election starts

- A member that hears nothing from the host for `host_election_after` (8 s by default) suspects it, enters `HostSuspected`, and sends `HOST_SUSPECTED` with its view: its head commit, whether it is `host_capable`, whether it is migration-eligible.
- A single lost link does not start an election. It only marks connectivity and starts redialing.
- Gameplay is paused from suspicion until a new host announces. Actions stay pending and go to the new host.

## 3. Who wins

After collecting views for one heartbeat interval, each member works out the same answer:

1. **Base.** The highest head among the views. All heads must lie on one chain; if two heads conflict, the session fences (§6).
2. **Candidates.** Members that hold the base, are `host_capable` (not in the background, REL-007), and are migration-eligible in the base commit (they can rebuild hidden state, PRIV-008). The suspected host is excluded.
3. **Winner.** The lowest `join_order` among the candidates (HM-013).

The winner sends `HOST_PROPOSE`. A member acknowledges (`HOST_ACK`) if the proposed term is above its own, the base is at or above its head, and it knows no better reachable candidate. The candidate activates with at least one acknowledgement from another member (HM-006): a host needs at least one other player.

If a round stalls (`election_round_timeout`), the unresponsive candidate is skipped for that round and the next one is tried. `HostMigrationFailed` reports each failed round.

**The host comes back in time (HM-019, M15).** A heartbeat from the suspected host calls the election off while nothing has been proposed or acknowledged. Once something has, the election goes on, unless the device adopts new commits from that host. Then the host is plainly alive, every proposal and acknowledgement is below the device's head, and the election is called off at any stage short of activation. A candidate also never activates on a base below its own head: it proposes again at the head. If the host returns but commits nothing new, the candidate may still activate, and the returning host follows it, since it holds the base and nothing after it (§5, "Compatible").

## 4. After the election

- The new host sends `HOST_ANNOUNCE` with its term and base. Members check the base against their own chain (§5), follow, and become `ConnectedClient`. `HostChanged` is raised.
- Members behind the base are sent the missing commits.
- Pending actions are resent to the new host with their original `action_id`, so none is applied twice (see [state_commit_model.md](state_commit_model.md) §5).
- Invites from the old host are no longer valid (INV-007). The new host creates new ones if needed.

## 5. Accepting a new authority

A member compares an announcement's base with its own chain (`reconcile`, plan §7.8):

| Result | Meaning | Action |
|---|---|---|
| Compatible | We hold the base and nothing after it | Follow |
| Behind | Our head is below the base | Follow, then sync and verify the links |
| Orphan tail | We hold the base, plus commits we authored as host that nobody else acknowledged | Drop those commits, report `OrphanTailDiscarded`, follow (HM-012, C-13) |
| Conflict | Anything else, or a tail someone acknowledged | Fence (§6) |

Commits that another member acknowledged are never dropped.

## 6. Split brain and fencing

A network split can leave each side with its own host. When the sides meet again and their chains disagree, TurnNet **fences** instead of merging: merging two game histories is never safe for a card game or board game.

Fencing starts wherever the disagreement first shows:

- two hosts announce the same term;
- one commit index with two different hashes, in a commit, a sync or a heartbeat;
- an announcement whose base does not reconcile (§5);
- a member asks the host to sync from a head that is not on the host's chain (D23, found by the M8 soak).

A fenced device:

- enters `AuthorityConflict` and raises `AuthorityConflict` once, with redacted heads of both branches;
- rejects pending and new actions, commits nothing, switches no host, merges nothing;
- sends `AUTHORITY_CONFLICT` to every linked member, then **repeats it every heartbeat interval** in place of the heartbeat (D22). A notice lost during a split is sent again, so every member that can still reach a fenced one fences too. The M8 soak found this case.

Only `Command::End` leaves the fenced state in Phase 1. The app then decides what to tell players (for example: "the game split; start a new one").

Splits shorter than the election timeout do not fence: nobody elects, and the host's followers catch up when frames flow again.

## 7. Graceful host change

- **Transfer.** A host that leaves picks a successor by the same rules (§3), sends `HOST_TRANSFER`, and after the successor's acknowledgement the successor announces and commits the old host's departure as the first commit of its term.
- **No successor.** If nobody can take over, the session ends for everyone (`SessionEnded{NoEligibleHost}`).
- **Background.** A host that goes to the background keeps its role but stops being `host_capable`. If it goes silent, the members elect someone else; when it returns, it follows (REL-007, D12).

## 8. Lone survivors and returning hosts

- **Alone.** A member that finds no other member during an election goes `Interrupted`, keeps accepting reconnects, and ends with `NoSurvivors` after `reconnect_grace_period` if nobody returns (HM-011, C-7).
- **Old host returns.** A former host that comes back follows the newer term (§5), dropping only its unacknowledged tail.
- **Restored host.** A former host restored from its recovery blob while others are active does not resume: its blob may be older than its last commit. It reconnects, and the members elect a host for a new term with it as a voter (REC-008). See [recovery.md](recovery.md).

## 9. Known limits

- Two **lone** survivors that follow different dead hosts in different terms ignore each other's election messages ("suspects another host") and both end with `NoSurvivors`. Safe (nothing forks or merges), but the session ends. Seen only in the soak at 4 players with overlapping splits and two host deaths. Plan §11.
- A failed round skips its candidate, so a lost `HOST_PROPOSE` can give the term to the next member in line. Safe, but the host may not be the lowest join order.
- A member that holds the dying host's last commit but was unreachable during the election fences when it returns (C-13). Correct, but harsh. Plan §11.

## 10. Where it is tested

All in `sim/tests/`, at 2–8 players over several seeds, with the invariant checker after every step (at most one host per term, unless the two were elected on different sides of a split and fence within 20 s; followers of one host never disagree on a commit for more than 20 s without fencing):

- `election.rs`, `migration.rs`: candidate rules, host death right after a commit and while a member is behind, repeated migration, transfer, old host returns; transfer right after a join or a reconnect, before any heartbeat (HM-020);
- `conflict.rs`: same-term dual host, incompatible higher term, partition branches fence and never merge;
- `lifecycle.rs`: background host, `host_capable` flips;
- `soak_findings.rs`: the D21–D23 cases, scripted;
- `stale_election.rs`: the host returns after a proposal and an acknowledgement, at 4–8 players (HM-019);
- `reorder.rs`: host death with reordered frames;
- `chaos.rs`: random schedules of kills, restarts, splits and noise; 1 000 seeds under `--ignored`.
