//! Following the host: adopting commits, catching up with state sync, and
//! the follower side of heartbeats (plan §7.4).
//!
//! A follower that sees a commit beyond `head + 1`, or a host heartbeat whose
//! head is ahead of its own, sends `STATE_SYNC_REQUEST(from = head + 1)`. The
//! host answers with every commit from there, the current roster, and the
//! head representation for that follower. The follower verifies the whole
//! answer before adopting any of it. One request is outstanding at a time.

use super::convert;
use super::core::{Cx, PeerState, SessionCore};
use super::events::{Diagnostic, LeaveReason, SessionEndReason, SessionEvent};
use super::types::LinkId;
use crate::commit::CommitChain;
use crate::ids::{CommitIndex, JoinOrder, PeerId};
use crate::membership::{MemberStatus, Roster};
use crate::protocol::{pb, pb::envelope::Body};
use crate::state::StateRepresentation;
use crate::visibility::representation_for;

fn leave_reason(status: MemberStatus) -> LeaveReason {
    match status {
        MemberStatus::Removed => LeaveReason::Removed,
        MemberStatus::Active | MemberStatus::Left => LeaveReason::Voluntary,
    }
}

impl SessionCore {
    /// Makes a verified chain, roster and representation the local head, then
    /// raises events, resolves actions and ACKs. `chain` must extend ours.
    pub(super) fn adopt(
        &mut self,
        cx: &mut Cx<'_>,
        chain: CommitChain,
        roster: Roster,
        rep: StateRepresentation,
    ) {
        let (Some(s), Some(me)) = (self.session.as_ref(), self.my_peer_id()) else {
            return;
        };
        let kept = self
            .pending_discard
            .map_or(s.chain.head_index(), |b| b.min(s.chain.head_index()));
        let first_new = kept.next().unwrap_or(CommitIndex::FIRST);
        let joined: Vec<(PeerId, JoinOrder)> = roster
            .active()
            .filter(|m| m.peer_id != me && s.roster.get(m.peer_id).is_none())
            .map(|m| (m.peer_id, m.join_order))
            .collect();
        let departed: Vec<(PeerId, LeaveReason)> = s
            .roster
            .active()
            .filter_map(|m| {
                let now = roster.get(m.peer_id)?;
                (!now.is_active()).then(|| (m.peer_id, leave_reason(now.status)))
            })
            .collect();
        let Some(s) = self.session.as_mut() else {
            return;
        };
        s.chain = chain;
        s.roster = roster;
        s.head_rep = rep;
        if self.session.as_ref().map(|s| s.chain.head_index()) > Some(kept) {
            self.election_overtaken();
        }

        let now = self.now;
        for (peer, join_order) in joined {
            self.peers
                .entry(peer)
                .or_insert_with(|| PeerState::new(now));
            cx.event(SessionEvent::PeerJoined {
                peer_id: peer,
                join_order,
            });
        }
        let mut my_end = None;
        for (peer, reason) in departed {
            if peer == me {
                my_end = Some(match reason {
                    LeaveReason::Voluntary => SessionEndReason::Left,
                    LeaveReason::Removed => SessionEndReason::Removed,
                });
            } else {
                cx.event(SessionEvent::PeerLeft {
                    peer_id: peer,
                    reason,
                });
                self.drop_peer(cx, peer);
            }
        }
        self.announce_head(cx);
        self.resolve_committed(cx, first_new);
        if let Some(reason) = my_end {
            return self.finish_session(cx, reason);
        }
        self.send_ack(cx);
        self.retry_pending_mesh(cx);
        self.complete_transfer(cx);
    }

    pub(super) fn send_ack(&mut self, cx: &mut Cx<'_>) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let Some(link) = self.peers.get(&s.host).and_then(|p| p.link) else {
            return;
        };
        let head = s.chain.head();
        let ack = pb::StateAck {
            head: self.head_pb(),
            state_version: head.state_version.get(),
            membership_epoch: head.membership_epoch.get(),
            representation_hash: Some(s.head_rep.representation_hash.as_bytes().to_vec()),
        };
        self.send_body(cx, link, Body::StateAck(ack));
    }

    // ---- follower ----

    /// Asks the host for everything after our head, unless a request is outstanding.
    pub(super) fn request_sync(&mut self, cx: &mut Cx<'_>) {
        if self.is_host() || self.sync_requested_at.is_some() {
            return;
        }
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let Some(link) = self.peers.get(&s.host).and_then(|p| p.link) else {
            return;
        };
        // After an orphan tail, ask from the base: we need its state back.
        let (from, local_head) = match self.pending_discard {
            Some(b) => (
                b,
                s.chain
                    .get(b)
                    .map(|m| super::convert::head_to_pb(m.term, m.commit_index, m.commit_hash)),
            ),
            None => (
                s.chain.head_index().next().unwrap_or(CommitIndex::FIRST),
                self.head_pb(),
            ),
        };
        let req = pb::StateSyncRequest {
            from_commit_index: from.get(),
            local_head,
        };
        self.sync_requested_at = Some(self.now);
        self.send_body(cx, link, Body::StateSyncRequest(req));
    }

    /// Forgets an unanswered request so the next trigger sends a new one.
    pub(super) fn tick_sync(&mut self) {
        let timeout = self.env.config.action_response_timeout_ms;
        if self
            .sync_requested_at
            .is_some_and(|t| self.now >= t.saturating_add(timeout))
        {
            self.sync_requested_at = None;
        }
    }

    pub(super) fn on_heartbeat(&mut self, cx: &mut Cx<'_>, link: LinkId, hb: pb::Heartbeat) {
        let Some(sender) = self.links.get(&link).and_then(|l| l.bound) else {
            return;
        };
        if let Some(p) = self.peers.get_mut(&sender) {
            p.host_capable = hb.host_capable;
            p.migration_eligible = hb.migration_eligible;
            if hb.host_capable {
                self.can_host.insert(sender);
            }
        }
        let Some(head) = hb.head else { return };
        if self.pending_discard.is_none() {
            self.check_heartbeat_head(cx, sender, &head);
        }
        if self.is_host() {
            if self.peers.get(&sender).is_some_and(|p| !p.follows) {
                self.reannounce(cx, sender);
            }
            return;
        }
        if !self.link_is_host(link) || self.host_is_returning() {
            return;
        }
        self.host_heard(cx);
        let Some(s) = self.session.as_ref() else {
            return;
        };
        if head.commit_index > s.chain.head_index().get() || self.pending_discard.is_some() {
            self.request_sync(cx);
        }
    }

    pub(super) fn on_state_sync_response(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        r: pb::StateSyncResponse,
    ) {
        if self.is_host() || !self.link_is_host(link) {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "state sync response not from the host",
            });
        }
        self.sync_requested_at = None;
        match self.verify_sync(&r) {
            Ok(Some((chain, roster, rep))) => {
                let discarded = self.pending_discard.take().map(|b| {
                    let had = self
                        .session
                        .as_ref()
                        .map_or(0, |s| s.chain.head_index().get());
                    (b, had.saturating_sub(b.get()))
                });
                if discarded.is_some() && self.state == super::types::SessionState::Migrating {
                    self.state = super::types::SessionState::ConnectedClient;
                }
                if let Some((base, n)) = discarded.filter(|(_, n)| *n > 0) {
                    cx.diag(Diagnostic::OrphanTailDiscarded { base, discarded: n });
                }
                self.pending_discard = discarded.map(|(b, _)| b);
                self.adopt(cx, chain, roster, rep);
                self.pending_discard = None;
            }
            Ok(None) => {}
            Err("diverged from our chain") => self.enter_conflict(
                cx,
                super::events::ConflictKind::SameIndexDifferentHash,
                None,
                self.current_host(),
            ),
            Err(detail) => cx.diag(Diagnostic::SyncFailed {
                link,
                detail: detail.into(),
            }),
        }
    }

    /// The chain, roster and state a sync response would give us, or `None`
    /// if it holds nothing new.
    fn verify_sync(
        &self,
        r: &pb::StateSyncResponse,
    ) -> Result<Option<(CommitChain, Roster, StateRepresentation)>, &'static str> {
        let s = self.session.as_ref().ok_or("no session")?;
        let metas = r
            .commits
            .iter()
            .map(convert::meta_from_pb)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "undecodable commit")?;
        let mut chain = s.chain.clone();
        if let Some(b) = self.pending_discard {
            chain.truncate_to(b);
        }
        let added = chain.merge(&metas).map_err(|e| match e {
            crate::commit::SyncError::Diverged { .. } => "diverged from our chain",
            crate::commit::SyncError::Gap { .. } => "gap before the first commit",
            _ => "invalid commit",
        })?;
        if added == 0 && self.pending_discard.is_none() {
            return Ok(None);
        }
        // Earlier terms had other hosts; ours must be our host's alone.
        let first_new = chain.head_index().get() + 1 - added as u64;
        if chain
            .since(CommitIndex::new(first_new))
            .iter()
            .any(|m| m.term > s.term || (m.term == s.term && m.host_peer_id != s.host))
        {
            return Err("commit authored by a different host");
        }
        let head = chain.head();
        let roster = r.roster.as_ref().ok_or("missing roster").and_then(|p| {
            convert::roster_from_pb(p, head.next_join_order).map_err(|_| "bad roster")
        })?;
        if !roster.hash().ct_eq(&head.roster_hash) {
            return Err("roster hash mismatch");
        }
        let rep = r
            .head_state
            .as_ref()
            .ok_or("missing state")
            .and_then(|p| convert::rep_from_pb(p).map_err(|_| "bad state"))?;
        let me = self.my_peer_id().ok_or("no identity")?;
        self.verify_state(head, &roster, &rep, me)?;
        Ok(Some((chain, roster, rep)))
    }

    // ---- host ----

    pub(super) fn on_state_sync_request(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        r: pb::StateSyncRequest,
    ) {
        let Some(peer) = self.links.get(&link).and_then(|l| l.bound) else {
            return;
        };
        let active = self
            .session
            .as_ref()
            .is_some_and(|s| s.roster.is_active(peer));
        if !self.is_host() || !active {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "state sync request to a non-host or from a non-member",
            });
        }
        let s = self.session.as_ref().expect("checked above");
        if let Some(h) = &r.local_head {
            let ours = s.chain.get(CommitIndex::new(h.commit_index));
            if ours.is_some_and(|m| m.commit_hash.as_bytes()[..] != h.commit_hash[..]) {
                // A member holds a different commit at an index we hold: the
                // branches diverged (plan §7.8). Fence, and pass it on.
                cx.diag(Diagnostic::SyncFailed {
                    link,
                    detail: "requester's head is not on our chain".into(),
                });
                let remote = convert::hash(&h.commit_hash).ok().map(|commit_hash| {
                    super::events::CommitHead {
                        term: crate::ids::Term::new(h.term),
                        commit_index: CommitIndex::new(h.commit_index),
                        commit_hash,
                    }
                });
                return self.enter_conflict(
                    cx,
                    super::events::ConflictKind::SameIndexDifferentHash,
                    remote,
                    None,
                );
            }
        }
        let from = CommitIndex::new(r.from_commit_index.max(1));
        self.send_sync_response(cx, link, peer, from);
    }

    /// Sends `peer` every commit from `from`, the roster and its head
    /// representation. Sends nothing if `from` is beyond our head.
    pub(super) fn send_sync_response(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        peer: PeerId,
        from: CommitIndex,
    ) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let (Some(auth), true) = (&s.auth_state, from <= s.chain.head_index()) else {
            return;
        };
        let ctx = self.context_for(s.chain.head(), &s.roster);
        let rep = representation_for(&*self.env.policy, peer, auth, &ctx);
        let resp = pb::StateSyncResponse {
            commits: s
                .chain
                .since(from)
                .iter()
                .map(convert::meta_to_pb)
                .collect(),
            roster: Some(convert::roster_to_pb(&s.roster)),
            head_state: Some(convert::rep_to_pb(&rep)),
        };
        self.send_body(cx, link, Body::StateSyncResponse(resp));
    }
}
