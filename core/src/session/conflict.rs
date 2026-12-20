//! Split-brain fencing (plan §7.8, Spec §30) and ending a session for
//! everyone (`SESSION_END`).
//!
//! Detection happens where a mismatch first shows: an announcement that does
//! not reconcile (`election.rs`), two hosts for one term, the same commit
//! index with different hashes in a commit, sync or heartbeat. The session is
//! then fenced: no commits, no host switching, no merge, and the conflict is
//! passed on to every linked member. Only `Command::End` leaves this state.

use super::convert;
use super::core::{Cx, SessionCore};
use super::election::head_of;
use super::events::{
    ActionRejectReason, CommandError, CommitHead, ConflictKind, ConflictReport, Diagnostic,
    SessionEndReason, SessionEvent,
};
use super::types::{LinkId, SessionState};
use crate::ids::{CommitIndex, PeerId, Term};
use crate::protocol::{pb, pb::envelope::Body};

fn kind_to_pb(k: ConflictKind) -> pb::ConflictKind {
    match k {
        ConflictKind::SameTermDifferentHost => pb::ConflictKind::SameTermDifferentHost,
        ConflictKind::SameIndexDifferentHash => pb::ConflictKind::SameIndexDifferentHash,
        ConflictKind::IncompatibleHigherTerm => pb::ConflictKind::IncompatibleHigherTerm,
        ConflictKind::DivergentBranches => pb::ConflictKind::DivergentBranches,
    }
}

fn kind_from_pb(k: i32) -> ConflictKind {
    match pb::ConflictKind::try_from(k) {
        Ok(pb::ConflictKind::SameTermDifferentHost) => ConflictKind::SameTermDifferentHost,
        Ok(pb::ConflictKind::SameIndexDifferentHash) => ConflictKind::SameIndexDifferentHash,
        Ok(pb::ConflictKind::IncompatibleHigherTerm) => ConflictKind::IncompatibleHigherTerm,
        _ => ConflictKind::DivergentBranches,
    }
}

fn head_to_pb(h: CommitHead) -> pb::CommitHead {
    convert::head_to_pb(h.term, h.commit_index, h.commit_hash)
}

fn head_from_pb(h: Option<&pb::CommitHead>) -> Option<CommitHead> {
    let h = h?;
    Some(CommitHead {
        term: Term::new(h.term),
        commit_index: CommitIndex::new(h.commit_index),
        commit_hash: convert::hash(&h.commit_hash).ok()?,
    })
}

impl SessionCore {
    /// Fences the session. Idempotent.
    pub(super) fn enter_conflict(
        &mut self,
        cx: &mut Cx<'_>,
        kind: ConflictKind,
        remote_head: Option<CommitHead>,
        remote_host: Option<PeerId>,
    ) {
        if self.conflict.is_some() || self.state == SessionState::Ended {
            return;
        }
        let Some(s) = &self.session else { return };
        let report = ConflictReport {
            kind,
            local_head: head_of(s.chain.head()),
            local_host: s.host,
            remote_head,
            remote_host,
        };
        let was_host = self.may_commit();
        self.conflict = Some(report);
        self.state = SessionState::AuthorityConflict;
        self.election = None;
        self.transfer = None;
        self.pending_discard = None;
        self.sync_requested_at = None;
        self.leave_deadline = None;
        if was_host {
            self.refresh_advertisement(cx);
        }
        for a in std::mem::take(&mut self.pending_actions) {
            cx.event(SessionEvent::ActionRejected {
                action_id: a.action_id,
                reason: ActionRejectReason::SessionPaused,
            });
        }
        cx.event(SessionEvent::AuthorityConflict(report));
        self.send_conflict_notice(cx);
    }

    /// Sends this device's `AUTHORITY_CONFLICT` to every linked member. Sent
    /// on fencing and then once per heartbeat interval in place of the
    /// heartbeat (M8 D22): a notice lost in a split is sent again, so every
    /// member that can still reach a fenced one fences too.
    pub(super) fn send_conflict_notice(&mut self, cx: &mut Cx<'_>) {
        let Some(report) = self.conflict else { return };
        let body = Body::AuthorityConflict(pb::AuthorityConflict {
            kind: kind_to_pb(report.kind) as i32,
            local_head: Some(head_to_pb(report.local_head)),
            remote_head: report.remote_head.map(head_to_pb),
            local_host_peer_id: report.local_host.as_bytes().to_vec(),
            remote_host_peer_id: report
                .remote_host
                .map(|p| p.as_bytes().to_vec())
                .unwrap_or_default(),
        });
        let links: Vec<LinkId> = self
            .links
            .iter()
            .filter(|(_, l)| l.bound.is_some())
            .map(|(id, _)| *id)
            .collect();
        for link in links {
            self.send_body(cx, link, body.clone());
        }
    }

    /// Another member fenced: so do we.
    pub(super) fn on_authority_conflict(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        m: pb::AuthorityConflict,
    ) {
        let sender = self.links.get(&link).and_then(|l| l.bound);
        let member = self
            .session
            .as_ref()
            .zip(sender)
            .is_some_and(|(s, p)| s.roster.is_active(p));
        if !member {
            return cx.diag(Diagnostic::ElectionIgnored {
                link,
                detail: "conflict report from a non-member",
            });
        }
        let remote_host = convert::peer(&m.local_host_peer_id).ok();
        self.enter_conflict(
            cx,
            kind_from_pb(m.kind),
            head_from_pb(m.local_head.as_ref()),
            remote_host,
        );
    }

    /// `Command::End`.
    pub(super) fn end_session(&mut self, cx: &mut Cx<'_>) {
        if self.state == SessionState::AuthorityConflict {
            return self.finish_session(cx, SessionEndReason::Ended);
        }
        if !self.may_commit() {
            let e = if self.session.is_some() && !self.is_host() {
                CommandError::NotHost
            } else {
                CommandError::WrongState(self.state)
            };
            return self.reject_command(cx, e);
        }
        self.end_for_all(cx, pb::EndReason::HostEnded, SessionEndReason::Ended);
    }

    /// Sends `SESSION_END` to every linked member, then ends here.
    pub(super) fn end_for_all(
        &mut self,
        cx: &mut Cx<'_>,
        wire: pb::EndReason,
        local: SessionEndReason,
    ) {
        let body = Body::SessionEnd(pb::SessionEnd {
            reason: wire as i32,
        });
        for p in self.linked_members() {
            self.send_to_peer(cx, p, body.clone());
        }
        self.finish_session(cx, local);
    }

    pub(super) fn on_session_end(&mut self, cx: &mut Cx<'_>, link: LinkId, e: pb::SessionEnd) {
        if self.is_host() || !self.link_is_host(link) {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "session end not from the host",
            });
        }
        let reason = match pb::EndReason::try_from(e.reason) {
            Ok(pb::EndReason::NoEligibleHost) => SessionEndReason::NoEligibleHost,
            _ => SessionEndReason::Ended,
        };
        self.finish_session(cx, reason);
    }
}
