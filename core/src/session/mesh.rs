//! Member-to-member links, liveness, and the periodic tick.

use super::Output;
use super::convert;
use super::core::{Cx, PeerState, SessionCore};
use super::events::{Diagnostic, PeerConnectivity, SessionEvent};
use super::types::{CloseReason, ConnectId, ConnectPurpose, ConnectRequest, LinkId, Millis};
use crate::hash;
use crate::ids::{PeerId, ReconnectSecret};
use crate::protocol::{pb, pb::envelope::Body};
use crate::routes::RouteDescriptor;

/// A mesh hello we cannot verify yet because the commit that admits the
/// sender has not reached us. Retried whenever the roster changes.
pub(super) struct PendingMesh {
    pub link: LinkId,
    pub hello: pb::ReconnectHello,
    pub deadline: Millis,
}

#[derive(Default)]
pub(super) struct MeshRetry {
    pub attempts: u32,
    /// `None` while a dial is in flight.
    pub due: Option<Millis>,
}

/// The result of checking a member hello.
pub(super) enum MemberAuth {
    Member(PeerId),
    Refused(pb::ReconnectRejectReason),
    /// The roster does not know the peer yet (its admission is in flight).
    Unknown,
}

impl SessionCore {
    // ---- dialing ----

    /// Whether this device should dial `peer` now, and how (plan §7.9).
    ///
    /// The newer member of a pair dials the older one, so two members never
    /// dial each other at once. The older one dials too once the link has
    /// been down for [`Self::late_redial_ms`] (REC-009, amended in M18): the
    /// newer one may be unable to reach it, for example when it can reach
    /// none of the relays the older one uses. After a restore the device
    /// dials everyone (they hold its old route). A former host restored with
    /// company reconnects to every member, since it no longer knows who hosts.
    pub(super) fn dial_purpose(&self, peer: PeerId) -> Option<ConnectPurpose> {
        let s = self.session.as_ref()?;
        let me = self.my_peer_id()?;
        let live = !matches!(
            self.state,
            super::types::SessionState::Ended | super::types::SessionState::Leaving
        );
        if peer == me || !live || self.conflict.is_some() || !s.roster.is_active(peer) {
            return None;
        }
        if self.peers.get(&peer).is_some_and(|p| p.link.is_some()) {
            return None;
        }
        let older = |p: PeerId| s.roster.get(p).map(|m| m.join_order);
        let mine = older(me)?;
        let late = self
            .peers
            .get(&peer)
            .and_then(|p| p.lost_at)
            .is_some_and(|t| self.now.since(t) >= self.late_redial_ms());
        if !self.dial_all && !self.dial_after_move.contains(&peer) && !late && older(peer)? >= mine
        {
            return None;
        }
        Some(if self.abdicated || (peer == s.host && !self.is_host()) {
            ConnectPurpose::Reconnect { peer }
        } else {
            ConnectPurpose::Mesh { peer }
        })
    }

    /// How long the older member of a pair waits after their link was lost
    /// before it dials too: five redial intervals (10 s by default, on both
    /// profiles, NET-014), so the newer member's own redial normally comes
    /// first.
    pub(super) fn late_redial_ms(&self) -> u64 {
        self.env.config.redial_interval_ms.saturating_mul(5)
    }

    /// The older member of the pair: dial `peer` once the late redial is due.
    /// Only while that is still ahead: a dial refused after it is due is
    /// refused for another reason (the link is back, the session ended).
    pub(super) fn schedule_late_redial(&mut self, peer: PeerId) {
        let Some(p) = self.peers.get(&peer) else {
            return;
        };
        let (Some(lost), None) = (p.lost_at, p.link) else {
            return;
        };
        if self
            .session
            .as_ref()
            .is_none_or(|s| !s.roster.is_active(peer))
        {
            return;
        }
        let at = lost.saturating_add(self.late_redial_ms());
        if at <= self.now {
            return;
        }
        let r = self.mesh_retry.entry(peer).or_default();
        if r.due.is_none_or(|d| at < d) {
            r.due = Some(at);
        }
    }

    /// A dial to `peer` is outstanding or its link is still authenticating.
    fn dial_in_flight(&self, peer: PeerId) -> bool {
        let to = |p: &ConnectPurpose| matches!(p, ConnectPurpose::Mesh { peer: q } | ConnectPurpose::Reconnect { peer: q } if *q == peer);
        self.connects.values().any(|c| to(&c.purpose))
            || self
                .links
                .values()
                .any(|l| l.bound.is_none() && l.purpose.as_ref().is_some_and(to))
    }

    /// Dials `peer` if this device should and no dial is outstanding.
    pub(super) fn start_mesh_dial(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        let Some(purpose) = self.dial_purpose(peer) else {
            self.mesh_retry.remove(&peer);
            self.schedule_late_redial(peer);
            return;
        };
        if self.dial_in_flight(peer) {
            // That attempt's failure schedules the next one.
            if let Some(r) = self.mesh_retry.get_mut(&peer) {
                r.due = None;
            }
            return;
        }
        let Some(route) = self.routes.get(&peer).cloned() else {
            self.mesh_retry.remove(&peer);
            return cx.diag(Diagnostic::ConnectFailed {
                purpose: "mesh: no route",
            });
        };
        self.mesh_retry.entry(peer).or_default().due = None;
        self.request_connect(cx, route, purpose);
    }

    /// Dials now every member this device should be linked to.
    pub(super) fn dial_everyone(&mut self, cx: &mut Cx<'_>) {
        let Some(s) = &self.session else { return };
        let peers: Vec<PeerId> = s.roster.active().map(|m| m.peer_id).collect();
        for p in peers {
            if let Some(r) = self.mesh_retry.get_mut(&p) {
                r.attempts = 0;
            }
            self.start_mesh_dial(cx, p);
        }
    }

    pub(super) fn request_connect(
        &mut self,
        cx: &mut Cx<'_>,
        route: RouteDescriptor,
        purpose: ConnectPurpose,
    ) -> ConnectId {
        let id = ConnectId(self.next_connect);
        self.next_connect += 1;
        let req = ConnectRequest { id, route, purpose };
        self.connects.insert(id, req.clone());
        cx.out.push(Output::Connect(req));
        id
    }

    /// First message of a member link: proves our `peer_id` with the secret.
    pub(super) fn send_member_hello(&mut self, cx: &mut Cx<'_>, link: LinkId, mesh: bool) {
        let (Some(i), Some(head)) = (&self.ident, self.head_pb()) else {
            return;
        };
        let hello = pb::ReconnectHello {
            peer_id: i.peer_id.as_bytes().to_vec(),
            reconnect_secret: i.secret.expose().to_vec(),
            head: Some(head),
            route: Some(self.env.local_route.to_pb()),
            mesh,
        };
        self.send_body(cx, link, Body::ReconnectHello(hello));
    }

    /// A dial to `peer` ended without a link: try again later, slower each
    /// time (one to four redial intervals), for as long as it is a member.
    pub(super) fn mesh_attempt_failed(&mut self, _cx: &mut Cx<'_>, peer: PeerId) {
        if self.dial_purpose(peer).is_none() {
            self.mesh_retry.remove(&peer);
            self.schedule_late_redial(peer);
            return;
        }
        let every = self.env.config.redial_interval_ms;
        let retry = self.mesh_retry.entry(peer).or_default();
        retry.attempts = retry.attempts.saturating_add(1);
        let wait = every.saturating_mul(u64::from(retry.attempts.min(4)));
        retry.due = Some(self.now.saturating_add(wait));
    }

    /// Schedules a dial to `peer` at `at` unless one is already planned sooner.
    pub(super) fn schedule_dial(&mut self, peer: PeerId, at: Millis) {
        if self.dial_purpose(peer).is_none() {
            return;
        }
        let r = self.mesh_retry.entry(peer).or_default();
        if r.due.is_none_or(|d| at < d) {
            r.due = Some(at);
        }
    }

    // ---- accepting ----

    /// Checks a member hello against the committed roster.
    pub(super) fn auth_member(&self, h: &pb::ReconnectHello) -> MemberAuth {
        let Some(s) = &self.session else {
            return MemberAuth::Unknown;
        };
        let Ok(peer) = convert::peer(&h.peer_id) else {
            return MemberAuth::Refused(pb::ReconnectRejectReason::AuthFailed);
        };
        let Some(m) = s.roster.get(peer) else {
            return MemberAuth::Unknown;
        };
        if !m.is_active() {
            return MemberAuth::Refused(pb::ReconnectRejectReason::NotAMember);
        }
        let Ok(secret) = ReconnectSecret::try_from_slice(&h.reconnect_secret) else {
            return MemberAuth::Refused(pb::ReconnectRejectReason::AuthFailed);
        };
        let verifier = hash::reconnect_verifier(s.id, peer, &secret);
        if !verifier.ct_eq(&m.reconnect_verifier) {
            return MemberAuth::Refused(pb::ReconnectRejectReason::AuthFailed);
        }
        MemberAuth::Member(peer)
    }

    /// Retries deferred mesh hellos; call after the roster changes.
    pub(super) fn retry_pending_mesh(&mut self, cx: &mut Cx<'_>) {
        let pending = std::mem::take(&mut self.pending_mesh);
        for p in pending {
            if !self.links.contains_key(&p.link) {
                continue;
            }
            if !self.accept_member_hello(cx, p.link, &p.hello) {
                self.pending_mesh.push(p);
            }
        }
    }

    // ---- liveness ----

    pub(super) fn set_link(&mut self, cx: &mut Cx<'_>, peer: PeerId, link: LinkId) {
        let now = self.now;
        let announced = self.links.get(&link).and_then(|l| l.host_capable);
        let p = self
            .peers
            .entry(peer)
            .or_insert_with(|| PeerState::new(now));
        // HM-020: what it said when the link opened; heartbeats update it.
        if let Some(capable) = announced {
            p.host_capable = capable;
            if capable {
                self.can_host.insert(peer);
            }
        }
        p.link = Some(link);
        p.last_seen = now;
        p.lost_at = None;
        p.grace_reported = false;
        self.mesh_retry.remove(&peer);
        self.interrupted_reported = false;
        self.set_connectivity(cx, peer, PeerConnectivity::Connected);
        self.member_linked(cx, peer);
    }

    pub(super) fn set_connectivity(&mut self, cx: &mut Cx<'_>, peer: PeerId, c: PeerConnectivity) {
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        if p.connectivity != c {
            p.connectivity = c;
            cx.event(SessionEvent::PeerConnectionChanged {
                peer_id: peer,
                connectivity: c,
            });
        }
    }

    pub(super) fn mark_seen(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        let now = self.now;
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        p.last_seen = now;
        if !p.heard {
            p.heard = true;
            self.pending_accept.remove(&peer);
        }
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        if p.connectivity == PeerConnectivity::Degraded {
            self.set_connectivity(cx, peer, PeerConnectivity::Connected);
            // After a silent split heals, the other side learns our authority.
            self.reannounce(cx, peer);
        }
    }

    pub(super) fn peer_link_lost(&mut self, cx: &mut Cx<'_>, peer: PeerId, link: LinkId) {
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        if p.link == Some(link) {
            p.link = None;
            p.lost_at = Some(self.now);
            self.set_connectivity(cx, peer, PeerConnectivity::Unreachable);
            self.member_unlinked(cx, peer);
        }
    }

    // ---- tick ----

    pub(super) fn on_tick(&mut self, cx: &mut Cx<'_>) {
        let now = self.now;
        let expired: Vec<LinkId> = self
            .links
            .iter()
            .filter(|(_, l)| l.bound.is_none() && l.deadline.is_some_and(|d| d <= now))
            .map(|(id, _)| *id)
            .collect();
        for link in expired {
            self.fail_link(cx, link, CloseReason::Timeout);
        }
        self.tick_transfers(cx);
        self.tick_join(cx);
        self.tick_actions(cx);
        self.tick_sync();
        self.tick_leave(cx);
        self.tick_grace(cx);
        if self.state == super::types::SessionState::Ended {
            return;
        }
        if self.conflict.is_none() {
            self.tick_election(cx);
        }

        let due: Vec<PeerId> = self
            .mesh_retry
            .iter()
            .filter(|(_, r)| r.due.is_some_and(|d| d <= now))
            .map(|(p, _)| *p)
            .collect();
        for peer in due {
            self.start_mesh_dial(cx, peer);
        }

        let suspect = self.env.config.peer_suspect_after_ms;
        let stale: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| {
                p.connectivity == PeerConnectivity::Connected && now.since(p.last_seen) >= suspect
            })
            .map(|(id, _)| *id)
            .collect();
        for peer in stale {
            self.set_connectivity(cx, peer, PeerConnectivity::Degraded);
        }

        if self.session.is_some() && now >= self.next_heartbeat {
            self.next_heartbeat = now.saturating_add(self.env.config.heartbeat_interval_ms);
            self.send_heartbeats(cx);
        }
    }

    fn send_heartbeats(&mut self, cx: &mut Cx<'_>) {
        if self.conflict.is_some() {
            return self.send_conflict_notice(cx);
        }
        let (Some(head), Some(me), Some(s)) = (self.head_pb(), self.my_peer_id(), &self.session)
        else {
            return;
        };
        let eligible = s.chain.head().migration_eligible_peers.contains(&me);
        let hb = pb::Heartbeat {
            head: Some(head),
            host_capable: self.host_capable(),
            migration_eligible: eligible,
        };
        let links: Vec<LinkId> = self
            .links
            .iter()
            .filter(|(_, l)| l.bound.is_some())
            .map(|(id, _)| *id)
            .collect();
        for link in links {
            self.send_body(cx, link, Body::Heartbeat(hb.clone()));
        }
    }
}
