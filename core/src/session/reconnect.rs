//! Reconnect authentication, route rebinding, grace periods and lifecycle
//! (plan §7.9, C-6, C-7, C-18, D12, D13).
//!
//! Every member link starts with `RECONNECT_HELLO`, which proves the sender's
//! `peer_id` with its reconnect secret against the committed verifier (C-11).
//! `mesh = true` asks for a plain member link. `mesh = false` asks the
//! receiver to take the sender back as its host would:
//!
//! - the host accepts, rebinds the route if the transport identity changed
//!   (`route_generation` + 1, `PEER_ROUTE_UPDATE` to everyone), re-announces
//!   its term and sends whatever commits the sender lacks;
//! - a member that follows a linked host answers `NOT_AUTHORITY` with the
//!   host's id, term and route (C-18), and the sender dials that host;
//! - a member without a working host (electing, `Interrupted`) accepts it as
//!   a member link, so the two can elect together (C-7). If the sender is
//!   that member's own host, the host restarted and gave up its authority:
//!   the member starts an election at once.

use super::convert;
use super::core::{Cx, SessionCore};
use super::events::{Diagnostic, SessionEndReason, SessionEvent};
use super::mesh::{MemberAuth, PendingMesh};
use super::types::{CloseReason, ConnectPurpose, Lifecycle, LinkId, Millis, SessionState};
use crate::ids::{CommitIndex, PeerId};
use crate::protocol::{pb, pb::envelope::Body};
use crate::routes::RouteDescriptor;

impl SessionCore {
    // ---- receiving a hello ----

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
        if !self.accept_member_hello(cx, link, &h) {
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

    /// Answers a member hello. Returns `false` if it must wait for the
    /// commit that admits the sender.
    pub(super) fn accept_member_hello(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        h: &pb::ReconnectHello,
    ) -> bool {
        let peer = match self.auth_member(h) {
            MemberAuth::Member(p) => p,
            MemberAuth::Unknown if !self.is_host() => return false,
            MemberAuth::Unknown => {
                self.refuse(cx, link, pb::ReconnectRejectReason::NotAMember);
                return true;
            }
            MemberAuth::Refused(r) => {
                cx.diag(Diagnostic::MeshAuthFailed { link });
                self.refuse(cx, link, r);
                return true;
            }
        };
        if self.is_host() {
            self.host_accept(cx, link, peer, h);
        } else if !h.mesh && self.live_host_other_than(peer) {
            self.refuse(cx, link, pb::ReconnectRejectReason::NotAuthority);
        } else {
            self.member_accept(cx, link, peer, h);
        }
        true
    }

    /// We follow a linked host that is not `peer`.
    fn live_host_other_than(&self, peer: PeerId) -> bool {
        let Some(s) = &self.session else { return false };
        self.state == SessionState::ConnectedClient
            && s.host != peer
            && self.peers.get(&s.host).is_some_and(|p| p.link.is_some())
    }

    /// The route in a hello, if it names the transport the link came from.
    fn hello_route(&self, link: LinkId, h: &pb::ReconnectHello) -> Option<RouteDescriptor> {
        let route = h.route.as_ref().and_then(RouteDescriptor::from_pb)?;
        let observed = &self.links.get(&link)?.observed;
        (route.transport_identity == *observed).then_some(route)
    }

    fn host_accept(&mut self, cx: &mut Cx<'_>, link: LinkId, peer: PeerId, h: &pb::ReconnectHello) {
        // Route rebinding: same peer_id, new transport (REC-004), or the same
        // transport at a new address that its own update could not announce
        // because it had no links when it moved (P-3).
        let mut generation = self.route_gen.get(&peer).copied().unwrap_or(0);
        if let Some(route) = self.hello_route(link, h) {
            let moved = self.routes.get(&peer).is_some_and(|r| *r != route);
            if moved {
                generation += 1;
                self.route_gen.insert(peer, generation);
                self.broadcast_route(cx, peer, &route, generation);
                cx.event(SessionEvent::PeerRouteChanged {
                    peer_id: peer,
                    route_generation: generation,
                });
            }
            self.routes.insert(peer, route);
        }
        let Some(s) = &self.session else { return };
        let mut routes = vec![pb::PeerRoute {
            peer_id: s.host.as_bytes().to_vec(),
            route_generation: self.route_gen.get(&s.host).copied().unwrap_or(0),
            route: Some(self.env.local_route.to_pb()),
            updated_at_ms: self.now.0,
        }];
        for m in s.roster.active().filter(|m| m.peer_id != s.host) {
            if let Some(r) = self.routes.get(&m.peer_id) {
                routes.push(pb::PeerRoute {
                    peer_id: m.peer_id.as_bytes().to_vec(),
                    route_generation: self.route_gen.get(&m.peer_id).copied().unwrap_or(0),
                    route: Some(r.to_pb()),
                    updated_at_ms: self.now.0,
                });
            }
        }
        let accept = pb::ReconnectAccept {
            roster: Some(convert::roster_to_pb(&s.roster)),
            commits: Vec::new(),
            head_state: None,
            current_host_peer_id: s.host.as_bytes().to_vec(),
            routes,
            assigned_route_generation: generation,
        };
        self.send_body(cx, link, Body::ReconnectAccept(accept));
        self.bind_link(cx, link, peer);
        self.pending_accept.remove(&peer);
        if let Some(p) = self.peers.get_mut(&peer) {
            p.heard = true;
            p.announced_at = None;
        }
        // It may be in an older term (a returning former host, the other
        // side of a split): tell it ours. Same term: it acknowledges.
        self.reannounce(cx, peer);
        // Same branch and behind: send what it missed.
        let Some(head) = &h.head else { return };
        let Some(s) = &self.session else { return };
        let ours = s.chain.get(CommitIndex::new(head.commit_index));
        let on_chain = ours.is_some_and(|m| m.commit_hash.as_bytes()[..] == head.commit_hash[..]);
        let behind = head.commit_index < s.chain.head_index().get();
        if on_chain
            && behind
            && let Some(l) = self.peers.get(&peer).and_then(|p| p.link)
        {
            let from = CommitIndex::new(head.commit_index + 1);
            self.send_sync_response(cx, l, peer, from);
        }
    }

    fn broadcast_route(
        &mut self,
        cx: &mut Cx<'_>,
        peer: PeerId,
        route: &RouteDescriptor,
        generation: u64,
    ) {
        let targets: Vec<LinkId> = self
            .peers
            .iter()
            .filter(|(p, _)| **p != peer)
            .filter_map(|(_, st)| st.link)
            .collect();
        for l in targets {
            let update = pb::PeerRouteUpdate {
                route: Some(pb::PeerRoute {
                    peer_id: peer.as_bytes().to_vec(),
                    route_generation: generation,
                    route: Some(route.to_pb()),
                    updated_at_ms: self.now.0,
                }),
                sent_at_ms: self.now.0,
            };
            self.send_body(cx, l, Body::PeerRouteUpdate(update));
        }
    }

    fn member_accept(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        peer: PeerId,
        h: &pb::ReconnectHello,
    ) {
        let Some(s) = &self.session else { return };
        let accept = pb::ReconnectAccept {
            roster: Some(convert::roster_to_pb(&s.roster)),
            commits: Vec::new(),
            head_state: None,
            current_host_peer_id: s.host.as_bytes().to_vec(),
            routes: Vec::new(),
            assigned_route_generation: 0,
        };
        // Our own host asking to be taken back: its process restarted.
        let host_restarted = !h.mesh && s.host == peer;
        self.send_body(cx, link, Body::ReconnectAccept(accept));
        if let Some(route) = self.hello_route(link, h) {
            self.learn_route(peer, route, None);
        }
        self.bind_link(cx, link, peer);
        if host_restarted {
            self.host_returned(cx, peer);
        }
    }

    pub(super) fn refuse(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        reason: pb::ReconnectRejectReason,
    ) {
        let (host, term) = self
            .session
            .as_ref()
            .map(|s| (s.host, s.term.get()))
            .unzip();
        let host_route = host.and_then(|h| {
            let route = if self.is_host() {
                Some(self.env.local_route.clone())
            } else {
                self.routes.get(&h).cloned()
            }?;
            Some(pb::PeerRoute {
                peer_id: h.as_bytes().to_vec(),
                route_generation: self.route_gen.get(&h).copied().unwrap_or(0),
                route: Some(route.to_pb()),
                updated_at_ms: self.now.0,
            })
        });
        cx.diag(Diagnostic::ReconnectRejected {
            link,
            reason: reject_name(reason),
        });
        let body = Body::ReconnectReject(pb::ReconnectReject {
            reason: reason as i32,
            current_host_peer_id: host.map(|h| h.as_bytes().to_vec()).unwrap_or_default(),
            current_term: term.unwrap_or_default(),
            host_route: if reason == pb::ReconnectRejectReason::NotAuthority {
                host_route
            } else {
                None
            },
        });
        self.send_body(cx, link, body);
        self.fail_link(cx, link, CloseReason::Violation);
    }

    // ---- the dialing side ----

    /// The peer an outbound, still unauthenticated member link was dialed for.
    fn dialed_peer(&self, link: LinkId) -> Option<(PeerId, ConnectPurpose)> {
        let l = self.links.get(&link)?;
        if l.inbound || l.bound.is_some() {
            return None;
        }
        match l.purpose? {
            p @ (ConnectPurpose::Mesh { peer } | ConnectPurpose::Reconnect { peer }) => {
                Some((peer, p))
            }
            _ => None,
        }
    }

    pub(super) fn on_reconnect_accept(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        env: &pb::Envelope,
        a: pb::ReconnectAccept,
    ) {
        let Some((peer, _)) = self.dialed_peer(link) else {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "unsolicited reconnect accept",
            });
        };
        if env.sender_peer_id != peer.as_bytes() {
            cx.diag(Diagnostic::MeshAuthFailed { link });
            return self.fail_link(cx, link, CloseReason::Violation);
        }
        // The host vouches for every member's current route.
        if a.current_host_peer_id == peer.as_bytes() {
            for r in &a.routes {
                if let (Ok(p), Some(route)) = (
                    convert::peer(&r.peer_id),
                    r.route.as_ref().and_then(RouteDescriptor::from_pb),
                ) && p != peer
                    && Some(p) != self.my_peer_id()
                {
                    self.learn_route(p, route, Some(r.route_generation));
                }
            }
        }
        if let Some(route) = self.links.get(&link).and_then(|l| l.route.clone()) {
            self.learn_route(peer, route, None);
        }
        // The host may have rebound our route (REC-004); later updates of our
        // own route must count up from its generation.
        if a.current_host_peer_id == peer.as_bytes()
            && let Some(me) = self.my_peer_id()
        {
            let g = self.route_gen.entry(me).or_insert(0);
            *g = (*g).max(a.assigned_route_generation);
        }
        self.bind_link(cx, link, peer);
    }

    pub(super) fn on_reconnect_reject(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        r: pb::ReconnectReject,
    ) {
        let Some((peer, purpose)) = self.dialed_peer(link) else {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "unsolicited reconnect reject",
            });
        };
        let reason = pb::ReconnectRejectReason::try_from(r.reason)
            .unwrap_or(pb::ReconnectRejectReason::Unspecified);
        cx.diag(Diagnostic::ReconnectRejected {
            link,
            reason: reject_name(reason),
        });
        let from_my_host = self.current_host() == Some(peer) && !self.is_host();
        match reason {
            pb::ReconnectRejectReason::NotAuthority => {
                self.fail_link(cx, link, CloseReason::Done);
                if matches!(purpose, ConnectPurpose::Reconnect { .. }) {
                    self.dial_named_host(cx, peer, &r);
                }
            }
            pb::ReconnectRejectReason::NotAMember if from_my_host => {
                self.finish_session(cx, SessionEndReason::Removed);
            }
            pb::ReconnectRejectReason::AuthFailed if from_my_host => {
                self.finish_session(cx, SessionEndReason::ReconnectFailed);
            }
            _ => self.fail_link(cx, link, CloseReason::Violation),
        }
    }

    /// C-18: the peer we asked is not the host; dial the one it named.
    fn dial_named_host(&mut self, cx: &mut Cx<'_>, asked: PeerId, r: &pb::ReconnectReject) {
        let Ok(host) = convert::peer(&r.current_host_peer_id) else {
            return;
        };
        let me = self.my_peer_id();
        let active = self
            .session
            .as_ref()
            .is_some_and(|s| s.roster.is_active(host));
        if host == asked || Some(host) == me || !active {
            return;
        }
        if let Some(route) = r
            .host_route
            .as_ref()
            .and_then(|p| p.route.as_ref().map(|x| (x, p.route_generation)))
            .and_then(|(x, g)| RouteDescriptor::from_pb(x).map(|x| (x, g)))
        {
            self.learn_route(host, route.0, Some(route.1));
        }
        let linked = self.peers.get(&host).is_some_and(|p| p.link.is_some());
        let dialing = self
            .connects
            .values()
            .any(|c| matches!(c.purpose, ConnectPurpose::Reconnect { peer } if peer == host));
        if linked || dialing {
            return;
        }
        if let Some(route) = self.routes.get(&host).cloned() {
            self.request_connect(cx, route, ConnectPurpose::Reconnect { peer: host });
        }
    }

    // ---- routes ----

    /// Records a route for `peer`. A route with a generation replaces ours
    /// only if the generation is higher, or if we had none. A route proven by
    /// an authenticated link (`None`) always replaces it. Returns whether
    /// the route changed.
    pub(super) fn learn_route(
        &mut self,
        peer: PeerId,
        route: RouteDescriptor,
        generation: Option<u64>,
    ) -> bool {
        let current = self.routes.get(&peer);
        let known_gen = self.route_gen.get(&peer).copied();
        if let (Some(g), Some(_)) = (generation, current)
            && known_gen.is_some_and(|k| g <= k)
        {
            return false;
        }
        let changed = current != Some(&route);
        if let Some(g) = generation {
            self.route_gen.insert(peer, g);
        }
        self.routes.insert(peer, route);
        changed
    }

    pub(super) fn on_route_update(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        u: pb::PeerRouteUpdate,
    ) {
        let Some(sender) = self.links.get(&link).and_then(|l| l.bound) else {
            return;
        };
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
        // Spec §37: from the host, which authenticated the peer, or from the
        // peer itself.
        if self.current_host() != Some(sender) && sender != peer {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "route update from a non-host",
            });
        }
        let active = self
            .session
            .as_ref()
            .is_some_and(|s| s.roster.is_active(peer));
        if !active || Some(peer) == self.my_peer_id() {
            return;
        }
        if self.learn_route(peer, route.clone(), Some(pr.route_generation))
            && pr.route_generation > 0
        {
            // A member reporting its own new route: the host passes it on, so
            // members not linked to it right now learn it too (P-3).
            if sender == peer && self.is_host() {
                self.broadcast_route(cx, peer, &route, pr.route_generation);
            }
            cx.event(SessionEvent::PeerRouteChanged {
                peer_id: peer,
                route_generation: pr.route_generation,
            });
            if let Some(r) = self.mesh_retry.get_mut(&peer) {
                r.attempts = 0;
            }
            self.start_mesh_dial(cx, peer);
        }
    }

    /// `Input::LocalRouteChanged` (plan P-3, Spec §10.2).
    pub(super) fn on_local_route_changed(&mut self, cx: &mut Cx<'_>, route: RouteDescriptor) {
        if route == self.env.local_route {
            return;
        }
        self.env.local_route = route.clone();
        let Some(me) = self.my_peer_id().filter(|_| self.session.is_some()) else {
            // Not a member yet: the new route goes into the next join request.
            return cx.diag(Diagnostic::LocalRouteChanged {
                route_generation: 0,
            });
        };
        let generation = self.route_gen.get(&me).copied().unwrap_or(0) + 1;
        self.route_gen.insert(me, generation);
        let targets: Vec<LinkId> = self.peers.values().filter_map(|p| p.link).collect();
        for l in targets {
            let update = pb::PeerRouteUpdate {
                route: Some(pb::PeerRoute {
                    peer_id: me.as_bytes().to_vec(),
                    route_generation: generation,
                    route: Some(route.to_pb()),
                    updated_at_ms: self.now.0,
                }),
                sent_at_ms: self.now.0,
            };
            self.send_body(cx, l, Body::PeerRouteUpdate(update));
        }
        cx.diag(Diagnostic::LocalRouteChanged {
            route_generation: generation,
        });
        // A member we are not linked to cannot get the update now, and a link
        // that looks up may already be broken (the move can break it), so the
        // update can be lost and leave a member with our old route. Until a
        // new link to a member is authenticated, we dial it ourselves whenever
        // we have none, whatever the join order (REC-012). Simultaneous dials
        // are settled as usual (REC-009).
        self.dial_after_move = self
            .session
            .as_ref()
            .map(|s| {
                s.roster
                    .active()
                    .map(|m| m.peer_id)
                    .filter(|p| *p != me)
                    .collect()
            })
            .unwrap_or_default();
        for p in self.dial_after_move.clone() {
            self.start_mesh_dial(cx, p);
        }
        // Scanners dial the advertised route.
        if self.is_host() {
            self.refresh_advertisement(cx);
        }
    }

    // ---- link state changes ----

    /// A member's link was authenticated (any direction).
    pub(super) fn member_linked(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        // First link to this member since our route changed: it may hold our
        // route without its generation (learned from the link alone, the
        // update lost on a broken link). Send the update on this link.
        if self.dial_after_move.remove(&peer)
            && let (Some(me), Some(l)) = (
                self.my_peer_id(),
                self.peers.get(&peer).and_then(|p| p.link),
            )
        {
            let update = pb::PeerRouteUpdate {
                route: Some(pb::PeerRoute {
                    peer_id: me.as_bytes().to_vec(),
                    route_generation: self.route_gen.get(&me).copied().unwrap_or(0),
                    route: Some(self.env.local_route.to_pb()),
                    updated_at_ms: self.now.0,
                }),
                sent_at_ms: self.now.0,
            };
            self.send_body(cx, l, Body::PeerRouteUpdate(update));
        }
        let my_host = self.current_host() == Some(peer) && !self.is_host() && !self.abdicated;
        if my_host {
            let electing = self.election.as_ref().is_some_and(|e| {
                e.proposal.is_none()
                    && e.acked.is_none()
                    && e.suspected == peer
                    && !e.host_returned
                    && !e.views.contains_key(&peer)
            });
            if electing {
                self.election = None;
                self.state = SessionState::ConnectedClient;
            }
            if self.state == SessionState::Reconnecting {
                self.state = SessionState::ConnectedClient;
            }
            if self.state == SessionState::ConnectedClient && self.lost_since.take().is_some() {
                self.dial_all = false;
                cx.event(SessionEvent::ConnectionRestored);
                self.reroute_pending(cx);
                self.dial_everyone(cx);
            }
            return;
        }
        self.election_peer_linked(cx, peer);
    }

    /// A member's link went down.
    pub(super) fn member_unlinked(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        let my_host = self.current_host() == Some(peer) && !self.is_host();
        if my_host && self.state == SessionState::ConnectedClient {
            self.state = SessionState::Reconnecting;
            self.lost_since.get_or_insert(self.now);
        }
        self.schedule_dial(peer, self.now);
        // The older member of the pair: dial too if it stays lost (REC-009).
        if self.dial_purpose(peer).is_none() {
            self.schedule_late_redial(peer);
        }
        self.maybe_interrupted(cx);
    }

    /// REL-003: in the background with no links left, tell the app.
    fn maybe_interrupted(&mut self, cx: &mut Cx<'_>) {
        let linked = self.links.values().any(|l| l.bound.is_some());
        if self.lifecycle == Lifecycle::Background
            && self.session.is_some()
            && self.state != SessionState::Ended
            && !linked
            && !self.interrupted_reported
        {
            self.interrupted_reported = true;
            cx.event(SessionEvent::SessionInterrupted);
        }
    }

    pub(super) fn set_lifecycle(&mut self, cx: &mut Cx<'_>, l: Lifecycle) {
        self.lifecycle = l;
        match l {
            Lifecycle::Background => self.maybe_interrupted(cx),
            Lifecycle::Foreground => {
                self.interrupted_reported = false;
                self.dial_everyone(cx);
            }
        }
    }

    // ---- grace periods ----

    pub(super) fn grace_deadline(&self) -> Option<Millis> {
        let grace = self.env.config.reconnect_grace_period_ms;
        let mut best = self
            .lost_since
            .filter(|_| {
                matches!(
                    self.state,
                    SessionState::Reconnecting | SessionState::Interrupted
                )
            })
            .map(|t| t.saturating_add(grace));
        if self.is_host() {
            for p in self.peers.values().filter(|p| !p.grace_reported) {
                if let Some(t) = p.lost_at {
                    let t = t.saturating_add(grace);
                    best = Some(best.map_or(t, |b| b.min(t)));
                }
            }
        }
        best
    }

    pub(super) fn tick_grace(&mut self, cx: &mut Cx<'_>) {
        let (now, grace) = (self.now, self.env.config.reconnect_grace_period_ms);
        if self.is_host() {
            let expired: Vec<PeerId> = self
                .peers
                .iter()
                .filter(|(_, p)| !p.grace_reported)
                .filter(|(_, p)| p.lost_at.is_some_and(|t| now >= t.saturating_add(grace)))
                .map(|(id, _)| *id)
                .collect();
            for peer in expired {
                if let Some(p) = self.peers.get_mut(&peer) {
                    p.grace_reported = true;
                }
                cx.event(SessionEvent::PeerReconnectGraceExpired { peer_id: peer });
            }
        }
        let expired = self
            .lost_since
            .is_some_and(|t| now >= t.saturating_add(grace));
        match self.state {
            SessionState::Interrupted if expired => {
                self.finish_session(cx, SessionEndReason::NoSurvivors)
            }
            SessionState::Reconnecting if expired => {
                self.finish_session(cx, SessionEndReason::ReconnectFailed)
            }
            _ => {}
        }
    }
}

fn reject_name(r: pb::ReconnectRejectReason) -> &'static str {
    use pb::ReconnectRejectReason as R;
    match r {
        R::NotAuthority => "not authority",
        R::AuthFailed => "auth failed",
        R::NotAMember => "not a member",
        R::IncompatibleHistory => "incompatible history",
        R::SessionEnded => "session ended",
        R::Unspecified => "unspecified",
    }
}
