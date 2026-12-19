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

enum MeshAuth {
    Accepted,
    Rejected,
    Deferred,
}

impl SessionCore {
    // ---- dialing ----

    /// Dials `peer` to complete the mesh.
    pub(super) fn start_mesh_dial(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        let Some(route) = self.routes.get(&peer).cloned() else {
            return cx.diag(Diagnostic::ConnectFailed {
                purpose: "mesh: no route",
            });
        };
        self.mesh_retry.entry(peer).or_default().due = None;
        self.request_connect(cx, route, ConnectPurpose::Mesh { peer });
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

    pub(super) fn send_mesh_hello(&mut self, cx: &mut Cx<'_>, link: LinkId, _peer: PeerId) {
        let (Some(i), Some(head)) = (&self.ident, self.head_pb()) else {
            return;
        };
        let hello = pb::ReconnectHello {
            peer_id: i.peer_id.as_bytes().to_vec(),
            reconnect_secret: i.secret.expose().to_vec(),
            head: Some(head),
            route: Some(self.env.local_route.to_pb()),
            mesh: true,
        };
        self.send_body(cx, link, Body::ReconnectHello(hello));
    }

    pub(super) fn mesh_attempt_failed(&mut self, _cx: &mut Cx<'_>, peer: PeerId) {
        let Some(s) = &self.session else { return };
        if !s.roster.is_active(peer) || self.peers.get(&peer).is_some_and(|p| p.link.is_some()) {
            return;
        }
        let limit = 1 + self.env.config.max_join_retries;
        let retry = self.mesh_retry.entry(peer).or_default();
        retry.attempts += 1;
        if retry.attempts >= limit {
            // Give up for now; reconnect handling arrives with M7.
            self.mesh_retry.remove(&peer);
        } else {
            retry.due = Some(
                self.now
                    .saturating_add(self.env.config.heartbeat_interval_ms),
            );
        }
    }

    // ---- accepting ----

    pub(super) fn on_reconnect_hello(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        env: &pb::Envelope,
        h: pb::ReconnectHello,
    ) {
        let usable = self
            .links
            .get(&link)
            .is_some_and(|l| l.inbound && l.bound.is_none());
        if !usable {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "reconnect hello on a bound or outbound link",
            });
        }
        if h.peer_id != env.sender_peer_id || h.peer_id.len() != 16 {
            return self.violation(cx, link, pb::ErrorCode::Unauthenticated, "sender mismatch");
        }
        if !h.mesh {
            // Reconnect to the host is milestone M7.
            return self.reject_reconnect(cx, link, pb::ReconnectRejectReason::NotAuthority);
        }
        match self.try_auth_mesh(cx, link, &h) {
            MeshAuth::Accepted | MeshAuth::Rejected => {}
            MeshAuth::Deferred => {
                let deadline = self
                    .links
                    .get(&link)
                    .and_then(|l| l.deadline)
                    .unwrap_or(self.now.saturating_add(self.env.config.join_timeout_ms));
                self.pending_mesh.push(PendingMesh {
                    link,
                    hello: h,
                    deadline,
                });
            }
        }
    }

    fn try_auth_mesh(&mut self, cx: &mut Cx<'_>, link: LinkId, h: &pb::ReconnectHello) -> MeshAuth {
        let (Some(s), Some(_)) = (&self.session, &self.ident) else {
            return MeshAuth::Deferred;
        };
        let Ok(peer) = convert::peer(&h.peer_id) else {
            self.reject_reconnect(cx, link, pb::ReconnectRejectReason::AuthFailed);
            return MeshAuth::Rejected;
        };
        let Some(m) = s.roster.get(peer) else {
            return MeshAuth::Deferred;
        };
        let reject = |this: &mut Self, cx: &mut Cx<'_>, r| {
            cx.diag(Diagnostic::MeshAuthFailed { link });
            this.reject_reconnect(cx, link, r);
            MeshAuth::Rejected
        };
        if !m.is_active() {
            return reject(self, cx, pb::ReconnectRejectReason::NotAMember);
        }
        let Ok(secret) = ReconnectSecret::try_from_slice(&h.reconnect_secret) else {
            return reject(self, cx, pb::ReconnectRejectReason::AuthFailed);
        };
        let verifier = hash::reconnect_verifier(s.id, peer, &secret);
        if !verifier.ct_eq(&m.reconnect_verifier) {
            return reject(self, cx, pb::ReconnectRejectReason::AuthFailed);
        }
        let accept = pb::ReconnectAccept {
            roster: Some(convert::roster_to_pb(&s.roster)),
            commits: Vec::new(),
            head_state: None,
            current_host_peer_id: s.host.as_bytes().to_vec(),
            routes: Vec::new(),
            assigned_route_generation: 0,
        };
        self.send_body(cx, link, Body::ReconnectAccept(accept));
        self.bind_link(cx, link, peer);
        MeshAuth::Accepted
    }

    fn reject_reconnect(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        reason: pb::ReconnectRejectReason,
    ) {
        let (host, term) = self
            .session
            .as_ref()
            .map(|s| (s.host.as_bytes().to_vec(), s.term.get()))
            .unwrap_or_default();
        let body = Body::ReconnectReject(pb::ReconnectReject {
            reason: reason as i32,
            current_host_peer_id: host,
            current_term: term,
            host_route: None,
        });
        self.send_body(cx, link, body);
        self.fail_link(cx, link, CloseReason::Violation);
    }

    /// Retries deferred mesh hellos; call after the roster changes.
    pub(super) fn retry_pending_mesh(&mut self, cx: &mut Cx<'_>) {
        let pending = std::mem::take(&mut self.pending_mesh);
        for p in pending {
            if !self.links.contains_key(&p.link) {
                continue;
            }
            if let MeshAuth::Deferred = self.try_auth_mesh(cx, p.link, &p.hello) {
                self.pending_mesh.push(p);
            }
        }
    }

    pub(super) fn on_reconnect_accept(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        env: &pb::Envelope,
        _a: pb::ReconnectAccept,
    ) {
        let target = self
            .links
            .get(&link)
            .and_then(|l| match (l.inbound, l.bound, l.purpose) {
                (false, None, Some(ConnectPurpose::Mesh { peer })) => Some(peer),
                _ => None,
            });
        let Some(peer) = target else {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "unsolicited reconnect accept",
            });
        };
        if env.sender_peer_id != peer.as_bytes() {
            cx.diag(Diagnostic::MeshAuthFailed { link });
            return self.fail_link(cx, link, CloseReason::Violation);
        }
        self.bind_link(cx, link, peer);
    }

    pub(super) fn on_reconnect_reject(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        _r: pb::ReconnectReject,
    ) {
        cx.diag(Diagnostic::MeshAuthFailed { link });
        self.fail_link(cx, link, CloseReason::Violation);
    }

    pub(super) fn on_route_update(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        u: pb::PeerRouteUpdate,
    ) {
        let from_host = self
            .links
            .get(&link)
            .and_then(|l| l.bound)
            .zip(self.session.as_ref().map(|s| s.host))
            .is_some_and(|(b, h)| b == h);
        if !from_host {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "route update from a non-host",
            });
        }
        let Some(pr) = u.route else { return };
        let (Ok(peer), Some(route)) = (
            convert::peer(&pr.peer_id),
            pr.route.as_ref().and_then(RouteDescriptor::from_pb),
        ) else {
            return cx.diag(Diagnostic::MalformedFrame {
                link,
                detail: "route update".into(),
            });
        };
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.roster.is_active(peer))
        {
            self.routes.insert(peer, route);
        }
    }

    // ---- liveness ----

    pub(super) fn set_link(&mut self, cx: &mut Cx<'_>, peer: PeerId, link: LinkId) {
        let now = self.now;
        let p = self
            .peers
            .entry(peer)
            .or_insert_with(|| PeerState::new(now));
        p.link = Some(link);
        p.last_seen = now;
        self.mesh_retry.remove(&peer);
        self.set_connectivity(cx, peer, PeerConnectivity::Connected);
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
            self.set_connectivity(cx, peer, PeerConnectivity::Unreachable);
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
        self.tick_join(cx);
        self.tick_actions(cx);
        self.tick_sync();
        self.tick_leave(cx);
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
        let (Some(head), Some(me), Some(s)) = (self.head_pb(), self.my_peer_id(), &self.session)
        else {
            return;
        };
        let eligible = s.chain.head().migration_eligible_peers.contains(&me);
        let hb = pb::Heartbeat {
            head: Some(head),
            host_capable: self.env.config.host_capable,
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
