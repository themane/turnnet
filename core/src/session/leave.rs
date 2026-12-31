//! Leaving and removal (plan §7.7, Spec §20.1).
//!
//! A client leaves by sending `PEER_LEFT`; the host commits `MEMBER_LEAVE` and
//! sends it to everyone, the leaver included. The host removes a member with a
//! `MEMBER_REMOVE` commit. Either way the record stays as a tombstone, so its
//! `join_order` is never reused. A host with other members cannot leave until
//! host transfer exists (M6).

use super::Output;
use super::core::{Cx, SessionCore};
use super::events::{CommandError, Diagnostic, LeaveReason, SessionEndReason, SessionEvent};
use super::host::NewCommit;
use super::links::DedupeKey;
use super::types::{CloseReason, LinkId, SessionState};
use crate::commit::CommitKind;
use crate::ids::PeerId;
use crate::protocol::{pb, pb::envelope::Body};

impl SessionCore {
    pub(super) fn leave(&mut self, cx: &mut Cx<'_>) {
        match self.state {
            // A host alone has nobody to hand over to or tell.
            SessionState::Hosting => self.finish_session(cx, SessionEndReason::Left),
            SessionState::ConnectedHost => self.host_leave(cx),
            // No host to tell during an election; the next host keeps us as a
            // member until it removes us.
            SessionState::HostSuspected
            | SessionState::Migrating
            | SessionState::Interrupted
            | SessionState::Reconnecting => self.finish_session(cx, SessionEndReason::Left),
            SessionState::ConnectedClient => {
                let (Some(me), Some(host)) = (self.my_peer_id(), self.current_host()) else {
                    return;
                };
                let Some(link) = self.peers.get(&host).and_then(|p| p.link) else {
                    // Nobody to tell; the host keeps us as a member until it removes us.
                    return self.finish_session(cx, SessionEndReason::Left);
                };
                let body = Body::PeerLeft(pb::PeerLeft {
                    peer_id: me.as_bytes().to_vec(),
                    reason: pb::LeaveReason::Voluntary as i32,
                });
                self.send_body(cx, link, body);
                self.state = SessionState::Leaving;
                self.leave_deadline = Some(
                    self.now
                        .saturating_add(self.env.config.action_response_timeout_ms),
                );
            }
            s => self.reject_command(cx, CommandError::WrongState(s)),
        }
    }

    /// While `Leaving`, stop waiting for the host's commit at the deadline.
    pub(super) fn tick_leave(&mut self, cx: &mut Cx<'_>) {
        if self.leave_deadline.is_some_and(|t| self.now >= t) {
            self.finish_session(cx, SessionEndReason::Left);
        }
    }

    pub(super) fn remove_peer(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        if !self.require_host(cx) {
            return;
        }
        let ok = self
            .session
            .as_ref()
            .is_some_and(|s| peer != s.host && s.roster.is_active(peer));
        if !ok {
            return self.reject_command(cx, CommandError::UnknownPeer);
        }
        self.commit_departure(cx, peer, LeaveReason::Removed);
    }

    pub(super) fn on_peer_left(&mut self, cx: &mut Cx<'_>, link: LinkId, p: pb::PeerLeft) {
        let sender = self.links.get(&link).and_then(|l| l.bound);
        let claimed = super::convert::peer(&p.peer_id).ok();
        let ok = self.is_host()
            && sender.is_some()
            && sender == claimed
            && sender != self.current_host()
            && self
                .session
                .as_ref()
                .zip(sender)
                .is_some_and(|(s, peer)| s.roster.is_active(peer));
        let Some(peer) = sender.filter(|_| ok) else {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "peer left from an unexpected sender",
            });
        };
        self.commit_departure(cx, peer, LeaveReason::Voluntary);
    }

    /// Host: commits `peer`'s departure, tells everyone (it too), then lets go.
    pub(super) fn commit_departure(&mut self, cx: &mut Cx<'_>, peer: PeerId, reason: LeaveReason) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let (Some(auth), mut roster) = (s.auth_state.clone(), s.roster.clone()) else {
            return;
        };
        let (kind, marked) = match reason {
            LeaveReason::Voluntary => (CommitKind::MemberLeave, roster.mark_left(peer)),
            LeaveReason::Removed => (CommitKind::MemberRemove, roster.mark_removed(peer)),
        };
        if marked.is_err() {
            return;
        }
        let commit = NewCommit {
            kind,
            roster,
            auth,
            affected: Some(peer),
            action: None,
        };
        if self.host_commit(cx, commit, None).is_none() {
            return;
        }
        cx.event(SessionEvent::PeerLeft {
            peer_id: peer,
            reason,
        });
        self.announce_head(cx);
        self.drop_peer(cx, peer);
        self.refresh_advertisement(cx);
    }

    /// Forgets a departed member's link, route and liveness. Its roster
    /// record stays.
    pub(super) fn drop_peer(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        if let Some(link) = self.peers.remove(&peer).and_then(|p| p.link)
            && self.links.remove(&link).is_some()
        {
            cx.out.push(Output::Close {
                link,
                reason: CloseReason::Done,
            });
            self.dedupe.remove(&DedupeKey::Link(link));
        }
        self.dedupe.remove(&DedupeKey::Peer(peer));
        self.can_host.remove(&peer);
        self.routes.remove(&peer);
        self.route_gen.remove(&peer);
        self.pending_accept.remove(&peer);
        self.mesh_retry.remove(&peer);
    }

    /// Ends the session on this device. Terminal: afterwards the core only
    /// refuses input.
    pub(super) fn finish_session(&mut self, cx: &mut Cx<'_>, reason: SessionEndReason) {
        let was_host = self.is_host();
        self.abandon_actions(cx);
        let links: Vec<LinkId> = self.links.keys().copied().collect();
        for link in links {
            cx.out.push(Output::Close {
                link,
                reason: CloseReason::Done,
            });
        }
        self.links.clear();
        self.connects.clear();
        self.dedupe.clear();
        self.pending_mesh.clear();
        self.mesh_retry.clear();
        for p in self.peers.values_mut() {
            p.link = None;
        }
        self.join = None;
        self.sync_requested_at = None;
        self.leave_deadline = None;
        self.election = None;
        self.transfer = None;
        self.pending_discard = None;
        self.pending_accept.clear();
        self.lost_since = None;
        if was_host {
            cx.out.push(Output::Advertise(None));
        }
        self.state = SessionState::Ended;
        cx.event(SessionEvent::SessionEnded { reason });
    }
}
