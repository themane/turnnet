//! Link lifecycle, framing, and message dispatch.

use super::core::{Cx, SessionCore};
use super::dedupe::Dedupe;
use super::events::Diagnostic;
use super::types::{CloseReason, ConnectId, ConnectPurpose, LinkId, Millis};
use crate::ids::{MessageId, PeerId, Term};
use crate::protocol::{EnvelopeError, FrameDecoder, decode_envelope, pb, pb::envelope::Body};
use crate::routes::{RouteDescriptor, TransportIdentity, TransportKind};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum DedupeKey {
    Peer(PeerId),
    Link(LinkId),
}

pub(super) struct Link {
    pub inbound: bool,
    pub decoder: FrameDecoder,
    pub observed: TransportIdentity,
    /// Why we dialed (outbound links only).
    pub purpose: Option<ConnectPurpose>,
    pub route: Option<RouteDescriptor>,
    pub hello_ok: bool,
    /// `host_capable` from the remote's `HELLO` (or `JOIN_REQUEST`)
    /// `Capabilities`; copied to its `PeerState` when the link is bound, so
    /// the host knows it before the first heartbeat (HM-020).
    pub host_capable: Option<bool>,
    pub bound: Option<PeerId>,
    /// Unauthenticated links are dropped at this time.
    pub deadline: Option<Millis>,
    /// State transfer streams in progress (P-4).
    pub transfers: super::transfer::LinkTransfers,
}

impl SessionCore {
    pub(super) fn on_link_up(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        connect: Option<ConnectId>,
        observed: TransportIdentity,
        inbound: bool,
    ) {
        if self.links.contains_key(&link) {
            return cx.diag(Diagnostic::UnknownLink { link });
        }
        let (purpose, route) = if inbound {
            (None, None)
        } else {
            match connect.and_then(|c| self.connects.remove(&c)) {
                Some(req) => (Some(req.purpose), Some(req.route)),
                None => {
                    cx.diag(Diagnostic::UnknownConnect);
                    cx.out.push(super::Output::Close {
                        link,
                        reason: CloseReason::Violation,
                    });
                    return;
                }
            }
        };
        if let (Some(r), Some(p)) = (&route, purpose)
            && r.transport_identity != observed
        {
            cx.diag(Diagnostic::HelloIdentityMismatch { link });
            cx.out.push(super::Output::Close {
                link,
                reason: CloseReason::Violation,
            });
            self.outbound_failed(cx, p);
            return;
        }
        let cfg = &self.env.config;
        let deadline = match purpose {
            Some(ConnectPurpose::Probe) => Some(self.now.saturating_add(cfg.probe_timeout_ms)),
            Some(ConnectPurpose::Join) => None,
            Some(ConnectPurpose::Mesh { .. } | ConnectPurpose::Reconnect { .. }) | None => {
                Some(self.now.saturating_add(cfg.join_timeout_ms))
            }
        };
        self.links.insert(
            link,
            Link {
                inbound,
                decoder: FrameDecoder::new(cfg.frame_limits()),
                observed,
                purpose,
                route,
                hello_ok: false,
                host_capable: None,
                bound: None,
                deadline,
                transfers: Default::default(),
            },
        );
        if !inbound {
            self.send_hello(cx, link);
        }
    }

    fn send_hello(&mut self, cx: &mut Cx<'_>, link: LinkId) {
        let mut nonce = vec![0u8; 16];
        self.env.rng.fill_bytes(&mut nonce);
        let hello = pb::Hello {
            transport_kind: self.env.local_route.transport_kind.to_pb() as i32,
            transport_identity: self.env.local_route.transport_identity.0.clone(),
            capabilities: Some(self.capabilities_pb()),
            nonce,
        };
        self.send_body(cx, link, Body::Hello(hello));
    }

    pub(super) fn on_link_down(&mut self, cx: &mut Cx<'_>, link: LinkId) {
        let Some(l) = self.links.remove(&link) else {
            return cx.diag(Diagnostic::UnknownLink { link });
        };
        self.dedupe.remove(&DedupeKey::Link(link));
        self.link_gone(cx, link, &l);
    }

    /// Shared cleanup once a link no longer exists.
    fn link_gone(&mut self, cx: &mut Cx<'_>, link: LinkId, l: &Link) {
        self.pending_mesh.retain(|m| m.link != link);
        if let Some(peer) = l.bound {
            self.peer_link_lost(cx, peer, link);
        } else if let (false, Some(p)) = (l.inbound, l.purpose) {
            self.outbound_failed(cx, p);
        }
    }

    pub(super) fn on_connect_failed(&mut self, cx: &mut Cx<'_>, connect: ConnectId) {
        match self.connects.remove(&connect) {
            Some(req) => {
                cx.diag(Diagnostic::ConnectFailed {
                    purpose: purpose_name(req.purpose),
                });
                self.outbound_failed(cx, req.purpose);
            }
            None => cx.diag(Diagnostic::UnknownConnect),
        }
    }

    /// An outbound attempt ended before it was established.
    pub(super) fn outbound_failed(&mut self, cx: &mut Cx<'_>, purpose: ConnectPurpose) {
        match purpose {
            ConnectPurpose::Probe => {}
            ConnectPurpose::Join => self.join_attempt_failed(cx),
            ConnectPurpose::Mesh { peer } | ConnectPurpose::Reconnect { peer } => {
                self.mesh_attempt_failed(cx, peer)
            }
        }
    }

    /// Closes a link we still track and runs failure handling for it.
    pub(super) fn fail_link(&mut self, cx: &mut Cx<'_>, link: LinkId, reason: CloseReason) {
        if let Some(l) = self.links.remove(&link) {
            cx.out.push(super::Output::Close { link, reason });
            self.dedupe.remove(&DedupeKey::Link(link));
            self.link_gone(cx, link, &l);
        }
    }

    /// Sends a protocol `Error` and closes the link.
    pub(super) fn violation(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        code: pb::ErrorCode,
        detail: &str,
    ) {
        let body = Body::Error(pb::Error {
            code: code as i32,
            detail: detail.to_string(),
        });
        self.send_body(cx, link, body);
        self.fail_link(cx, link, CloseReason::Violation);
    }

    pub(super) fn on_bytes(&mut self, cx: &mut Cx<'_>, link: LinkId, bytes: &[u8]) {
        let Some(l) = self.links.get_mut(&link) else {
            return cx.diag(Diagnostic::UnknownLink { link });
        };
        let bodies = match l.decoder.feed(bytes) {
            Ok(b) => b,
            Err(e) => {
                cx.diag(Diagnostic::MalformedFrame {
                    link,
                    detail: e.to_string(),
                });
                return self.violation(cx, link, pb::ErrorCode::FrameTooLarge, "bad frame");
            }
        };
        let limits = self.env.config.frame_limits();
        for body in bodies {
            if !self.links.contains_key(&link) {
                break;
            }
            match decode_envelope(&body, &limits) {
                Ok(env) => self.dispatch_decoded(cx, link, env),
                Err(e) => {
                    cx.diag(Diagnostic::MalformedFrame {
                        link,
                        detail: e.to_string(),
                    });
                    if let EnvelopeError::ProtocolMismatch { major } = e {
                        cx.diag(Diagnostic::ProtocolMismatch {
                            link,
                            remote_major: major,
                        });
                        self.protocol_mismatch(cx, link);
                    }
                    self.violation(cx, link, e.wire_code(), "invalid envelope");
                    break;
                }
            }
        }
    }

    pub(super) fn process_envelope(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        mut env: pb::Envelope,
    ) {
        let Some(body) = env.body.take() else { return };
        let (hello_ok, bound) = match self.links.get(&link) {
            Some(l) => (l.hello_ok, l.bound),
            None => return,
        };
        // 1. Nothing but Hello (or a complaint) before the hello exchange.
        if !hello_ok && !matches!(body, Body::Hello(_) | Body::Error(_)) {
            cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "message before hello",
            });
            return self.violation(cx, link, pb::ErrorCode::Unauthenticated, "hello first");
        }
        // 2. Sender binding.
        if let Some(b) = bound
            && env.sender_peer_id != b.as_bytes()
        {
            return cx.diag(Diagnostic::SenderMismatch { link });
        }
        // 3. Session id.
        // Probes and join requests may name another session; those handlers answer it.
        let session_scoped = !matches!(
            body,
            Body::Hello(_) | Body::SessionProbe(_) | Body::JoinRequest(_)
        );
        if session_scoped
            && !env.session_id.is_empty()
            && let Some(s) = &self.session
            && env.session_id != s.id.as_bytes()
        {
            return cx.diag(Diagnostic::WrongSession { link });
        }
        // 4. Term (authenticated traffic only). Election and fencing
        // messages carry their own term rules and are checked by their handlers.
        let authority_msg = matches!(
            body,
            Body::HostSuspected(_)
                | Body::HostPropose(_)
                | Body::HostAck(_)
                | Body::HostAnnounce(_)
                | Body::HostTransfer(_)
                | Body::AuthorityConflict(_)
        );
        // Remember the highest term any member speaks in (D21), whatever
        // the message, before the term gate drops it.
        if bound.is_some()
            && let Some(s) = self.session.as_mut()
            && env.term > s.term_floor.get()
        {
            s.term_floor = Term::new(env.term);
        }
        if let Some(peer) = bound
            && !authority_msg
            && let Some(s) = &self.session
        {
            let local = s.term.get();
            if env.term < local {
                cx.diag(Diagnostic::StaleTerm {
                    link,
                    remote_term: env.term,
                    local_term: local,
                });
                // A member still in an older term missed our announcement.
                self.mark_seen(cx, peer);
                return self.reannounce(cx, peer);
            }
            if env.term > local {
                return cx.diag(Diagnostic::UnexpectedMessage {
                    link,
                    detail: "higher term",
                });
            }
        }
        // 5. Message-id dedupe.
        let key = bound.map_or(DedupeKey::Link(link), DedupeKey::Peer);
        let Ok(mid) = MessageId::try_from_slice(&env.message_id) else {
            return;
        };
        let cap = self.env.config.message_dedupe_window;
        if !self
            .dedupe
            .entry(key)
            .or_insert_with(|| Dedupe::new(cap))
            .insert(mid)
        {
            return cx.diag(Diagnostic::DuplicateMessage { link });
        }
        if let Some(b) = bound {
            self.mark_seen(cx, b);
        }
        // 6. Dispatch.
        let needs_bound = matches!(
            body,
            Body::Heartbeat(_)
                | Body::StateCommit(_)
                | Body::StateAck(_)
                | Body::PeerRouteUpdate(_)
                | Body::ActionSubmit(_)
                | Body::ActionReject(_)
                | Body::StateSyncRequest(_)
                | Body::StateSyncResponse(_)
                | Body::PeerLeft(_)
                | Body::SessionEnd(_)
        ) || authority_msg;
        if needs_bound && bound.is_none() {
            cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "unauthenticated link",
            });
            return self.violation(
                cx,
                link,
                pb::ErrorCode::Unauthenticated,
                "not authenticated",
            );
        }
        // A fenced session only keeps links alive (Spec §30.2).
        if self.conflict.is_some() && !matches!(body, Body::Hello(_) | Body::Error(_)) {
            return;
        }
        match body {
            Body::Hello(h) => self.on_hello(cx, link, h),
            Body::SessionProbe(p) => self.on_probe(cx, link, p),
            Body::SessionAdvertisement(a) => self.on_advertisement(cx, link, a),
            Body::JoinRequest(r) => self.on_join_request(cx, link, &env, r),
            Body::JoinAccept(a) => self.on_join_accept(cx, link, &env, a),
            Body::JoinReject(r) => self.on_join_reject(cx, link, r),
            Body::ReconnectHello(h) => self.on_reconnect_hello(cx, link, &env, h),
            Body::ReconnectAccept(a) => self.on_reconnect_accept(cx, link, &env, a),
            Body::ReconnectReject(r) => self.on_reconnect_reject(cx, link, r),
            Body::PeerRouteUpdate(u) => self.on_route_update(cx, link, u),
            Body::Heartbeat(h) => self.on_heartbeat(cx, link, h),
            Body::StateCommit(c) => self.on_state_commit(cx, link, c),
            Body::StateAck(a) => self.on_state_ack(cx, link, a),
            Body::ActionSubmit(a) => self.on_action_submit(cx, link, &env, a),
            Body::ActionReject(r) => self.on_action_reject(cx, link, &env, r),
            Body::StateSyncRequest(r) => self.on_state_sync_request(cx, link, r),
            Body::StateSyncResponse(r) => self.on_state_sync_response(cx, link, r),
            Body::PeerLeft(p) => self.on_peer_left(cx, link, p),
            Body::SessionEnd(e) => self.on_session_end(cx, link, e),
            Body::HostSuspected(m) => self.on_host_suspected(cx, link, m),
            Body::HostPropose(m) => self.on_host_propose(cx, link, m),
            Body::HostAck(m) => self.on_host_ack(cx, link, m),
            Body::HostAnnounce(m) => self.on_host_announce(cx, link, m),
            Body::HostTransfer(m) => self.on_host_transfer(cx, link, m),
            Body::AuthorityConflict(m) => self.on_authority_conflict(cx, link, m),
            Body::Error(e) => {
                cx.diag(Diagnostic::UnexpectedMessage {
                    link,
                    detail: "remote reported an error",
                });
                let _ = e;
                self.fail_link(cx, link, CloseReason::Violation);
            }
            _ => cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "not supported yet",
            }),
        }
    }

    fn on_hello(&mut self, cx: &mut Cx<'_>, link: LinkId, hello: pb::Hello) {
        let Some(l) = self.links.get_mut(&link) else {
            return;
        };
        if l.hello_ok {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "duplicate hello",
            });
        }
        if hello.transport_identity != l.observed.0
            || TransportKind::from_pb(hello.transport_kind).is_none()
        {
            cx.diag(Diagnostic::HelloIdentityMismatch { link });
            return self.violation(
                cx,
                link,
                pb::ErrorCode::Unauthenticated,
                "identity mismatch",
            );
        }
        l.hello_ok = true;
        l.host_capable = hello.capabilities.as_ref().map(|c| c.host_capable);
        let (inbound, purpose) = (l.inbound, l.purpose);
        if inbound {
            self.send_hello(cx, link);
        } else if let Some(p) = purpose {
            match p {
                ConnectPurpose::Probe => self.send_probe(cx, link),
                ConnectPurpose::Join => self.send_join_request(cx, link),
                ConnectPurpose::Mesh { .. } => self.send_member_hello(cx, link, true),
                ConnectPurpose::Reconnect { .. } => self.send_member_hello(cx, link, false),
            }
        }
    }

    /// Records `peer`'s authenticated link and marks it connected.
    ///
    /// A second live link to the same transport identity means both sides
    /// dialed at once: both keep the one dialed by the lower `peer_id`, so
    /// they agree. Otherwise the new link replaces the old one (a restarted
    /// peer, or one whose old link has not reported down yet).
    pub(super) fn bind_link(&mut self, cx: &mut Cx<'_>, link: LinkId, peer: PeerId) {
        let old = self
            .peers
            .get(&peer)
            .and_then(|p| p.link)
            .filter(|o| *o != link);
        if let (Some(old), Some(me)) = (old, self.my_peer_id())
            && let (Some(o), Some(n)) = (self.links.get(&old), self.links.get(&link))
            && o.observed == n.observed
        {
            let dialer = |l: &Link| if l.inbound { peer } else { me };
            if dialer(o) < dialer(n) {
                self.pending_mesh.retain(|m| m.link != link);
                return self.fail_link_quiet(cx, link);
            }
        }
        if let Some(l) = self.links.get_mut(&link) {
            l.bound = Some(peer);
            l.deadline = None;
        }
        if let Some(old) = old {
            self.fail_link_quiet(cx, old);
        }
        self.pending_mesh.retain(|m| m.link != link);
        self.set_link(cx, peer, link);
    }

    /// Closes a superseded link without running failure handling.
    fn fail_link_quiet(&mut self, cx: &mut Cx<'_>, link: LinkId) {
        if self.links.remove(&link).is_some() {
            cx.out.push(super::Output::Close {
                link,
                reason: CloseReason::Replaced,
            });
            self.dedupe.remove(&DedupeKey::Link(link));
        }
    }
}

pub(super) fn purpose_name(p: ConnectPurpose) -> &'static str {
    match p {
        ConnectPurpose::Probe => "probe",
        ConnectPurpose::Join => "join",
        ConnectPurpose::Mesh { .. } => "mesh",
        ConnectPurpose::Reconnect { .. } => "reconnect",
    }
}
