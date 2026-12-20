//! Client-side handling: discovery, joining, and adopting host commits.

use std::collections::BTreeMap;

use super::convert;
use super::core::{Cx, Identity, PeerState, Session, SessionCore};
use super::events::{CommandError, Diagnostic, DiscoveredSession, JoinRejectReason, SessionEvent};
use super::types::{CloseReason, ConnectId, ConnectPurpose, LinkId, Millis, SessionState};
use super::{DiscoveryEvent, DiscoveryFilter, Output};
use crate::commit::{CommitChain, CommitKind};
use crate::config::JoinPolicy;
use crate::hash;
use crate::ids::{JoinCapability, JoinOrder, PeerId, ReconnectSecret, SessionId};
use crate::invite::{InviteStore, TurnNetInvite};
use crate::membership::Roster;
use crate::protocol::{PROTOCOL_MAJOR, pb, pb::envelope::Body};
use crate::routes::RouteDescriptor;
use crate::visibility::ReconstructError;
use crate::{MAX_PLAYERS, MIN_PLAYERS};

pub(super) struct DiscoveryState {
    pub filter: DiscoveryFilter,
    pub known: BTreeMap<SessionId, DiscoveredSession>,
}

pub(super) struct JoinAttempt {
    pub target: DiscoveredSession,
    pub candidate: PeerId,
    /// Presented in `JOIN_REQUEST` (joins by invite).
    pub capability: Option<JoinCapability>,
    pub attempts: u32,
    pub link: Option<LinkId>,
    pub connect: Option<ConnectId>,
    /// This attempt gives up at this time.
    pub deadline: Option<Millis>,
    /// The next attempt starts at this time.
    pub retry_at: Option<Millis>,
    /// Set when retrying cannot help.
    pub fatal: Option<JoinRejectReason>,
    pub last_failure: JoinRejectReason,
}

impl JoinAttempt {
    pub fn next_deadline(&self) -> Option<Millis> {
        match (self.deadline, self.retry_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

fn map_reject(r: i32) -> JoinRejectReason {
    use pb::JoinRejectReason as P;
    match P::try_from(r) {
        Ok(P::NotJoinable) => JoinRejectReason::NotJoinable,
        Ok(P::SessionFull) => JoinRejectReason::SessionFull,
        Ok(P::CapabilityRequired) => JoinRejectReason::CapabilityRequired,
        Ok(P::CapabilityInvalid) => JoinRejectReason::CapabilityInvalid,
        Ok(P::CapabilityExpired) => JoinRejectReason::CapabilityExpired,
        Ok(P::PeerIdConflict) => JoinRejectReason::PeerIdConflict,
        Ok(P::NotAuthority) => JoinRejectReason::NotAuthority,
        Ok(P::SessionEnded) => JoinRejectReason::SessionEnded,
        Ok(P::AppMismatch) => JoinRejectReason::AppMismatch,
        Ok(P::PolicyMismatch) => JoinRejectReason::PolicyMismatch,
        _ => JoinRejectReason::InvalidResponse,
    }
}

impl SessionCore {
    // ---- discovery ----

    pub(super) fn start_discovery(&mut self, cx: &mut Cx<'_>, filter: DiscoveryFilter) {
        if !matches!(self.state, SessionState::Idle | SessionState::Discovering) {
            return self.reject_command(cx, CommandError::WrongState(self.state));
        }
        self.state = SessionState::Discovering;
        self.discovery = Some(DiscoveryState {
            filter: filter.clone(),
            known: BTreeMap::new(),
        });
        cx.out.push(Output::Discover(Some(filter)));
    }

    pub(super) fn stop_discovery(&mut self, cx: &mut Cx<'_>) {
        if self.state != SessionState::Discovering {
            return self.reject_command(cx, CommandError::WrongState(self.state));
        }
        self.end_discovery(cx);
        self.state = SessionState::Idle;
    }

    fn end_discovery(&mut self, cx: &mut Cx<'_>) {
        self.discovery = None;
        cx.out.push(Output::Discover(None));
        let probes: Vec<LinkId> = self
            .links
            .iter()
            .filter(|(_, l)| l.purpose == Some(ConnectPurpose::Probe))
            .map(|(id, _)| *id)
            .collect();
        for link in probes {
            self.fail_link(cx, link, CloseReason::Done);
        }
    }

    pub(super) fn on_discovery(&mut self, cx: &mut Cx<'_>, ev: DiscoveryEvent) {
        let Some(d) = self.discovery.as_mut() else {
            return;
        };
        match ev {
            DiscoveryEvent::EndpointFound(route) => {
                // One probe per endpoint at a time: discovery reports an
                // endpoint again and again (refreshes, address updates), and
                // each report must not open another connection (plan M14).
                if !self.probe_in_flight(&route) {
                    self.request_connect(cx, route, ConnectPurpose::Probe);
                }
            }
            DiscoveryEvent::EndpointLost(route) => {
                let lost: Vec<SessionId> = d
                    .known
                    .iter()
                    .filter(|(_, s)| s.route == route)
                    .map(|(id, _)| *id)
                    .collect();
                for session_id in lost {
                    d.known.remove(&session_id);
                    cx.event(SessionEvent::SessionLost { session_id });
                }
            }
        }
    }

    /// A probe to the endpoint with this route's transport identity is being
    /// dialed or is waiting for its advertisement.
    fn probe_in_flight(&self, route: &RouteDescriptor) -> bool {
        let same = |r: &RouteDescriptor| {
            r.transport_kind == route.transport_kind
                && r.transport_identity == route.transport_identity
        };
        self.connects
            .values()
            .any(|c| c.purpose == ConnectPurpose::Probe && same(&c.route))
            || self.links.values().any(|l| {
                l.purpose == Some(ConnectPurpose::Probe) && l.route.as_ref().is_some_and(same)
            })
    }

    pub(super) fn send_probe(&mut self, cx: &mut Cx<'_>, link: LinkId) {
        let app_id = self
            .discovery
            .as_ref()
            .and_then(|d| d.filter.app_id.clone())
            .unwrap_or_default();
        let mut nonce = vec![0u8; 16];
        self.env.rng.fill_bytes(&mut nonce);
        self.send_body(
            cx,
            link,
            Body::SessionProbe(pb::SessionProbe { nonce, app_id }),
        );
    }

    pub(super) fn on_advertisement(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        a: pb::SessionAdvertisement,
    ) {
        let route = self.links.get(&link).and_then(|l| {
            (l.purpose == Some(ConnectPurpose::Probe))
                .then(|| l.route.clone())
                .flatten()
        });
        let (Some(route), Some(d)) = (route, self.discovery.as_mut()) else {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "unsolicited advertisement",
            });
        };
        let Ok(session_id) = convert::session(&a.session_id) else {
            return self.violation(cx, link, pb::ErrorCode::Malformed, "bad session id");
        };
        let found = DiscoveredSession {
            session_id,
            route,
            app_id: a.app_id,
            player_count: a.player_count,
            max_players: a.max_players,
            joinable: a.joinable,
            requires_capability: a.requires_capability,
            host_display_metadata: a.host_display_metadata,
        };
        let wanted = d
            .filter
            .app_id
            .as_ref()
            .is_none_or(|app| *app == found.app_id);
        let changed = d.known.get(&session_id) != Some(&found);
        if wanted && changed {
            d.known.insert(session_id, found.clone());
            cx.event(SessionEvent::SessionDiscovered(found));
        }
        self.fail_link(cx, link, CloseReason::Done);
    }

    // ---- joining ----

    /// Joins the session an invite names. The invite stands in for discovery.
    pub(super) fn join_invite(&mut self, cx: &mut Cx<'_>, invite: TurnNetInvite) {
        if !matches!(self.state, SessionState::Idle | SessionState::Discovering) {
            return self.reject_command(cx, CommandError::WrongState(self.state));
        }
        if invite.protocol_major != PROTOCOL_MAJOR {
            return cx.event(SessionEvent::JoinRejected {
                reason: JoinRejectReason::ProtocolMismatch,
            });
        }
        let target = DiscoveredSession {
            session_id: invite.session_id,
            route: invite.host_route,
            app_id: invite.app_id,
            player_count: 0,
            max_players: 0,
            joinable: true,
            requires_capability: true,
            host_display_metadata: invite.host_display_metadata,
        };
        self.start_join(cx, target, Some(invite.capability));
    }

    pub(super) fn start_join(
        &mut self,
        cx: &mut Cx<'_>,
        target: DiscoveredSession,
        capability: Option<JoinCapability>,
    ) {
        if !matches!(self.state, SessionState::Idle | SessionState::Discovering) {
            return self.reject_command(cx, CommandError::WrongState(self.state));
        }
        if target.app_id != self.client.app_id {
            return cx.event(SessionEvent::JoinRejected {
                reason: JoinRejectReason::AppMismatch,
            });
        }
        if self.discovery.is_some() {
            self.end_discovery(cx);
        }
        self.state = SessionState::Joining;
        let candidate = PeerId::random(&mut *self.env.rng);
        self.join = Some(JoinAttempt {
            target,
            candidate,
            capability,
            attempts: 0,
            link: None,
            connect: None,
            deadline: None,
            retry_at: None,
            fatal: None,
            last_failure: JoinRejectReason::Unreachable,
        });
        self.begin_join_attempt(cx);
    }

    fn begin_join_attempt(&mut self, cx: &mut Cx<'_>) {
        let Some(j) = self.join.as_mut() else { return };
        j.attempts += 1;
        j.retry_at = None;
        j.deadline = Some(self.now.saturating_add(self.env.config.join_timeout_ms));
        let route = j.target.route.clone();
        let id = self.request_connect(cx, route, ConnectPurpose::Join);
        if let Some(j) = self.join.as_mut() {
            j.connect = Some(id);
        }
    }

    pub(super) fn send_join_request(&mut self, cx: &mut Cx<'_>, link: LinkId) {
        let Some(j) = self.join.as_mut() else {
            return self.fail_link(cx, link, CloseReason::Done);
        };
        j.link = Some(link);
        let req = pb::JoinRequest {
            candidate_peer_id: j.candidate.as_bytes().to_vec(),
            join_capability: j.capability.as_ref().map(|c| c.expose().to_vec()),
            route: Some(self.env.local_route.to_pb()),
            display_metadata: self.client.display_metadata.clone(),
            capabilities: Some(self.capabilities_pb()),
            app_id: self.client.app_id.clone(),
        };
        self.send_body(cx, link, Body::JoinRequest(req));
    }

    /// The current attempt ended without an answer.
    pub(super) fn join_attempt_failed(&mut self, cx: &mut Cx<'_>) {
        let Some(j) = self.join.as_mut() else { return };
        j.link = None;
        j.connect = None;
        j.deadline = None;
        if let Some(reason) = j.fatal {
            return self.finish_join_failed(cx, reason);
        }
        if j.attempts > self.env.config.max_join_retries {
            let reason = j.last_failure;
            return self.finish_join_failed(cx, reason);
        }
        j.retry_at = Some(
            self.now
                .saturating_add(self.env.config.heartbeat_interval_ms),
        );
    }

    fn finish_join_failed(&mut self, cx: &mut Cx<'_>, reason: JoinRejectReason) {
        self.join = None;
        self.state = SessionState::Idle;
        cx.event(SessionEvent::JoinRejected { reason });
    }

    pub(super) fn tick_join(&mut self, cx: &mut Cx<'_>) {
        let now = self.now;
        let Some(j) = self.join.as_mut() else { return };
        if j.retry_at.is_some_and(|t| t <= now) {
            return self.begin_join_attempt(cx);
        }
        if j.deadline.is_some_and(|t| t <= now) {
            j.last_failure = JoinRejectReason::Timeout;
            match j.link {
                Some(link) => self.fail_link(cx, link, CloseReason::Timeout),
                // Still dialing: forget the dial and count the attempt as failed.
                None => {
                    if let Some(c) = j.connect {
                        self.connects.remove(&c);
                    }
                    self.join_attempt_failed(cx);
                }
            }
        }
    }

    pub(super) fn protocol_mismatch(&mut self, _cx: &mut Cx<'_>, link: LinkId) {
        let is_join = self.join.as_ref().is_some_and(|j| j.link == Some(link));
        if is_join && let Some(j) = self.join.as_mut() {
            j.fatal = Some(JoinRejectReason::ProtocolMismatch);
        }
    }

    pub(super) fn on_join_reject(&mut self, cx: &mut Cx<'_>, link: LinkId, r: pb::JoinReject) {
        let ours = self.join.as_ref().is_some_and(|j| j.link == Some(link));
        if !ours {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "unsolicited join reject",
            });
        }
        if let Some(j) = self.join.as_mut() {
            j.fatal = Some(map_reject(r.reason));
        }
        self.fail_link(cx, link, CloseReason::Done);
    }

    pub(super) fn on_join_accept(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        env: &pb::Envelope,
        a: pb::JoinAccept,
    ) {
        let ours = self.join.as_ref().is_some_and(|j| j.link == Some(link));
        if !ours {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "unsolicited join accept",
            });
        }
        let Some(j) = self.join.as_ref() else { return };
        let (target, candidate) = (j.target.clone(), j.candidate);
        match self.verify_join_accept(env, &a, &target, candidate) {
            Ok((session, identity, routes)) => {
                self.install_session(cx, link, target, session, identity, routes)
            }
            Err(detail) => {
                cx.diag(Diagnostic::InvalidCommit {
                    link,
                    detail: detail.into(),
                });
                if let Some(j) = self.join.as_mut() {
                    j.fatal = Some(JoinRejectReason::InvalidResponse);
                }
                self.fail_link(cx, link, CloseReason::Violation);
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn verify_join_accept(
        &self,
        env: &pb::Envelope,
        a: &pb::JoinAccept,
        target: &DiscoveredSession,
        candidate: PeerId,
    ) -> Result<(Session, Identity, Vec<(PeerId, RouteDescriptor)>), &'static str> {
        let metas = a
            .commits
            .iter()
            .map(convert::meta_from_pb)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "undecodable commit")?;
        let chain = CommitChain::from_metas(metas).map_err(|_| "invalid commit chain")?;
        let head = chain.head();
        if head.session_id != target.session_id {
            return Err("wrong session");
        }
        // Usually the head; later commits may follow when a lost accept is
        // sent again (D14).
        let admitted = chain.metas().iter().any(|m| {
            m.commit_kind == CommitKind::MemberJoin && m.affected_peer_id == Some(candidate)
        });
        if !admitted {
            return Err("chain does not admit us");
        }
        let host = convert::peer(&a.current_host_peer_id).map_err(|_| "bad host id")?;
        if host != head.host_peer_id || env.sender_peer_id != host.as_bytes() {
            return Err("host mismatch");
        }
        let roster = a.roster.as_ref().ok_or("missing roster").and_then(|r| {
            convert::roster_from_pb(r, head.next_join_order).map_err(|_| "bad roster")
        })?;
        if !roster.hash().ct_eq(&head.roster_hash) {
            return Err("roster hash mismatch");
        }
        let me = roster.get(candidate).ok_or("not in roster")?;
        if !me.is_active() || me.join_order != JoinOrder::new(a.assigned_join_order) {
            return Err("admission mismatch");
        }
        let secret =
            ReconnectSecret::try_from_slice(&a.reconnect_secret).map_err(|_| "bad secret")?;
        let verifier = hash::reconnect_verifier(head.session_id, candidate, &secret);
        if !verifier.ct_eq(&me.reconnect_verifier) {
            return Err("reconnect verifier mismatch");
        }
        let rep = a
            .head_state
            .as_ref()
            .ok_or("missing state")
            .and_then(|r| convert::rep_from_pb(r).map_err(|_| "bad state"))?;
        self.verify_state(head, &roster, &rep, candidate)?;
        let mut routes = Vec::new();
        for r in &a.routes {
            let peer = convert::peer(&r.peer_id).map_err(|_| "bad route peer")?;
            let route = r
                .route
                .as_ref()
                .and_then(RouteDescriptor::from_pb)
                .ok_or("bad route")?;
            routes.push((peer, route));
        }
        if !(MIN_PLAYERS..=MAX_PLAYERS).contains(&a.max_players)
            || roster.active_count() as u32 > a.max_players
        {
            return Err("bad max_players");
        }
        let session = Session {
            id: head.session_id,
            app_id: target.app_id.clone(),
            max_players: a.max_players,
            join_policy: if a.requires_capability {
                JoinPolicy::RequireCapability
            } else {
                JoinPolicy::Open
            },
            roster,
            head_rep: rep,
            auth_state: None,
            host,
            term: head.term,
            term_floor: head.term,
            term_base: None,
            joinable: a.joinable,
            chain,
            invites: InviteStore::default(),
        };
        Ok((
            session,
            Identity {
                peer_id: candidate,
                secret,
            },
            routes,
        ))
    }

    /// Checks a representation and the policy fields against a commit, as
    /// received by `me`.
    ///
    /// A peer that can rebuild the authoritative state checks it against
    /// `logical_state_hash`. A peer that cannot (hidden information) takes that
    /// hash as committed metadata (STATE-004), unless the commit lists it as
    /// migration-eligible: an eligible peer must be able to rebuild the state.
    pub(super) fn verify_state(
        &self,
        meta: &crate::commit::CommitMeta,
        roster: &Roster,
        rep: &crate::state::StateRepresentation,
        me: PeerId,
    ) -> Result<(), &'static str> {
        let policy = &*self.env.policy;
        if meta.policy_id != policy.policy_id() {
            return Err("policy mismatch");
        }
        if !meta.eligibility_digest_is_valid() {
            return Err("eligibility digest mismatch");
        }
        if rep.kind != policy.representation_kind() {
            return Err("representation kind mismatch");
        }
        if !rep.hash_is_valid() {
            return Err("representation hash mismatch");
        }
        let ctx = super::core::context_for(meta, roster);
        match policy.reconstruct_authoritative_state(rep, &ctx) {
            Ok(auth) if hash::logical_state_hash(&auth).ct_eq(&meta.logical_state_hash) => Ok(()),
            Ok(_) => Err("logical state hash mismatch"),
            Err(ReconstructError::Insufficient)
                if meta.migration_eligible_peers.binary_search(&me).is_err() =>
            {
                Ok(())
            }
            Err(ReconstructError::Insufficient) => Err("eligible but cannot rebuild the state"),
            Err(ReconstructError::WrongKind) => Err("representation kind mismatch"),
        }
    }

    fn install_session(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        target: DiscoveredSession,
        session: Session,
        identity: Identity,
        routes: Vec<(PeerId, RouteDescriptor)>,
    ) {
        let host = session.host;
        let session_id = session.id;
        let me = identity.peer_id;
        let join_order = session
            .roster
            .get(me)
            .map_or(JoinOrder::new(0), |m| m.join_order);
        let others: Vec<PeerId> = session
            .roster
            .active()
            .map(|m| m.peer_id)
            .filter(|p| *p != me)
            .collect();
        self.join = None;
        self.state = SessionState::ConnectedClient;
        self.ident = Some(identity);
        self.session = Some(session);
        self.routes.insert(host, target.route);
        for (p, r) in routes {
            self.routes.insert(p, r);
        }
        let now = self.now;
        for p in &others {
            self.peers.insert(*p, PeerState::new(now));
        }
        self.bind_link(cx, link, host);
        cx.event(SessionEvent::SessionJoined {
            session_id,
            peer_id: me,
            join_order,
            host,
        });
        self.announce_head(cx);
        for p in others.into_iter().filter(|p| *p != host) {
            self.start_mesh_dial(cx, p);
        }
        self.retry_pending_mesh(cx);
    }

    // ---- following the host ----

    pub(super) fn on_state_commit(&mut self, cx: &mut Cx<'_>, link: LinkId, c: pb::StateCommit) {
        let from_host = self
            .links
            .get(&link)
            .and_then(|l| l.bound)
            .zip(self.session.as_ref().map(|s| s.host))
            .is_some_and(|(b, h)| b == h);
        if !from_host || self.is_host() {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "state commit not from the host",
            });
        }
        let invalid = |cx: &mut Cx<'_>, detail: &str| {
            cx.diag(Diagnostic::InvalidCommit {
                link,
                detail: detail.into(),
            })
        };
        let (Some(meta_pb), Some(rep_pb)) = (c.meta.as_ref(), c.state.as_ref()) else {
            return invalid(cx, "missing meta or state");
        };
        let (Ok(meta), Ok(rep)) = (convert::meta_from_pb(meta_pb), convert::rep_from_pb(rep_pb))
        else {
            return invalid(cx, "undecodable commit");
        };
        if self.pending_discard.is_some() {
            // Our tail is about to be replaced; the sync brings this commit too.
            return self.request_sync(cx);
        }
        let Some(s) = self.session.as_ref() else {
            return;
        };
        if meta.term != s.term {
            return invalid(cx, "commit outside the host's term");
        }
        let head_index = s.chain.head_index();
        if meta.commit_index <= head_index {
            let ours = s.chain.get(meta.commit_index).map(|m| m.commit_hash);
            if ours.is_some_and(|h| h != meta.commit_hash) {
                let theirs = super::election::head_of(&meta);
                let host = s.host;
                return self.enter_conflict(
                    cx,
                    super::events::ConflictKind::SameIndexDifferentHash,
                    Some(theirs),
                    Some(host),
                );
            }
            return; // already have it
        }
        if Some(meta.commit_index) != head_index.next() {
            cx.diag(Diagnostic::CommitGap {
                have: head_index,
                got: meta.commit_index,
            });
            return self.request_sync(cx);
        }
        if meta.host_peer_id != s.host {
            return invalid(cx, "commit authored by a different host");
        }
        let new_roster = if meta.commit_kind.is_membership() {
            match c
                .roster
                .as_ref()
                .map(|r| convert::roster_from_pb(r, meta.next_join_order))
            {
                Some(Ok(r)) => r,
                _ => return invalid(cx, "membership commit without a valid roster"),
            }
        } else if c.roster.is_some() {
            return invalid(cx, "roster on a non-membership commit");
        } else {
            s.roster.clone()
        };
        if !new_roster.hash().ct_eq(&meta.roster_hash) {
            return invalid(cx, "roster hash mismatch");
        }
        let Some(me) = self.my_peer_id() else {
            return;
        };
        if let Err(why) = self.verify_state(&meta, &new_roster, &rep, me) {
            return invalid(cx, why);
        }
        let mut chain = s.chain.clone();
        if let Err(e) = chain.append(meta.clone()) {
            return invalid(cx, &e.to_string());
        }

        self.adopt(cx, chain, new_roster, rep);
    }
}
