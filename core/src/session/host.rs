//! Host-side handling: probes, admission, invites, commits, ACKs.

use super::convert;
use super::core::SessionCore;
use super::core::{Cx, build_meta};
use super::events::{CommandError, Diagnostic, SessionEvent};
use super::types::{CloseReason, LinkId, SessionState};
use crate::commit::{CommitKind, CommitMeta};
use crate::config::JoinPolicy;
use crate::hash;
use crate::ids::{ActionId, InviteId, JoinCapability, PeerId, ReconnectSecret};
use crate::invite::{self, CapabilityError, InviteOptions};
use crate::membership::Roster;
use crate::protocol::{pb, pb::envelope::Body};
use crate::routes::RouteDescriptor;
use crate::visibility::{CommitContext, representation_for};

/// A commit the host is about to make.
pub(super) struct NewCommit {
    pub kind: CommitKind,
    /// The roster after this commit.
    pub roster: Roster,
    /// The authoritative state after this commit.
    pub auth: Vec<u8>,
    pub affected: Option<PeerId>,
    pub action: Option<ActionId>,
}

impl SessionCore {
    pub(super) fn on_probe(&mut self, cx: &mut Cx<'_>, link: LinkId, p: pb::SessionProbe) {
        let usable = self.links.get(&link).is_some_and(|l| l.inbound);
        let Some(ad) = self.advertisement().filter(|_| usable) else {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "probe to a non-host",
            });
        };
        if !p.app_id.is_empty() && p.app_id != ad.app_id {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "probe app filter does not match",
            });
        }
        let body = Body::SessionAdvertisement(pb::SessionAdvertisement {
            session_id: ad.session_id.as_bytes().to_vec(),
            app_id: ad.app_id,
            player_count: ad.player_count,
            max_players: ad.max_players,
            joinable: ad.joinable,
            requires_capability: ad.requires_capability,
            host_display_metadata: ad.host_display_metadata,
            probe_nonce: p.nonce,
        });
        self.send_body(cx, link, body);
    }

    fn reject_join(&mut self, cx: &mut Cx<'_>, link: LinkId, reason: pb::JoinRejectReason) {
        self.send_body(
            cx,
            link,
            Body::JoinReject(pb::JoinReject {
                reason: reason as i32,
            }),
        );
        self.fail_link(cx, link, CloseReason::Done);
    }

    pub(super) fn on_join_request(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        env: &pb::Envelope,
        req: pb::JoinRequest,
    ) {
        let usable = self
            .links
            .get(&link)
            .is_some_and(|l| l.inbound && l.bound.is_none());
        if !usable {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "join request on a bound or outbound link",
            });
        }
        let Some(s) = &self.session else {
            return self.violation(cx, link, pb::ErrorCode::UnknownSession, "no session");
        };
        if !env.session_id.is_empty() && env.session_id != s.id.as_bytes() {
            return self.violation(cx, link, pb::ErrorCode::UnknownSession, "other session");
        }
        if !self.is_host() {
            return self.reject_join(cx, link, pb::JoinRejectReason::NotAuthority);
        }
        if !self.may_commit() {
            return self.reject_join(cx, link, pb::JoinRejectReason::NotJoinable);
        }
        let (Ok(candidate), Some(route)) = (
            convert::peer(&req.candidate_peer_id),
            req.route.as_ref().and_then(RouteDescriptor::from_pb),
        ) else {
            return self.violation(cx, link, pb::ErrorCode::Malformed, "bad join request");
        };
        if req.display_metadata.len() > crate::membership::MAX_DISPLAY_METADATA {
            return self.violation(cx, link, pb::ErrorCode::Malformed, "metadata too long");
        }
        // D14: a retry after a lost JOIN_ACCEPT, from the same transport,
        // before the member was ever heard from, gets the same answer again.
        if let Some(secret) = self.pending_accept.get(&candidate).cloned() {
            let same_transport = self
                .routes
                .get(&candidate)
                .zip(self.links.get(&link))
                .is_some_and(|(r, l)| r.transport_identity == l.observed);
            let active = self
                .session
                .as_ref()
                .is_some_and(|s| s.roster.is_active(candidate));
            if same_transport && active {
                self.bind_link(cx, link, candidate);
                self.send_join_accept(cx, link, candidate, &secret);
                return;
            }
        }
        // Admission checks, in the order of plan §7.2.
        let s = self.session.as_ref().expect("checked above");
        let mut invite = None;
        let policy_id = req.capabilities.as_ref().map(|c| c.policy_id);
        let reason = if req.app_id != s.app_id {
            Some(pb::JoinRejectReason::AppMismatch)
        } else if policy_id != Some(self.env.policy.policy_id()) {
            Some(pb::JoinRejectReason::PolicyMismatch)
        } else if !s.joinable {
            Some(pb::JoinRejectReason::NotJoinable)
        } else if s.roster.active_count() as u32 >= s.max_players {
            Some(pb::JoinRejectReason::SessionFull)
        } else if s.join_policy == JoinPolicy::RequireCapability {
            match req
                .join_capability
                .as_deref()
                .map(JoinCapability::try_from_slice)
            {
                None => Some(pb::JoinRejectReason::CapabilityRequired),
                Some(Err(_)) => Some(pb::JoinRejectReason::CapabilityInvalid),
                Some(Ok(cap)) => match s.invites.check(s.id, &cap, self.now) {
                    Ok(id) => {
                        invite = Some(id);
                        None
                    }
                    Err(CapabilityError::Invalid) => Some(pb::JoinRejectReason::CapabilityInvalid),
                    Err(CapabilityError::Expired) => Some(pb::JoinRejectReason::CapabilityExpired),
                },
            }
        } else {
            None
        };
        let reason = reason.or_else(|| {
            s.roster
                .get(candidate)
                .is_some()
                .then_some(pb::JoinRejectReason::PeerIdConflict)
        });
        if let Some(r) = reason {
            return self.reject_join(cx, link, r);
        }
        // HM-020: the join's own `Capabilities` say whether it can host.
        if let (Some(c), Some(l)) = (req.capabilities.as_ref(), self.links.get_mut(&link)) {
            l.host_capable = Some(c.host_capable);
            // Before the join commit, which may already list it as a backup.
            if c.host_capable {
                self.can_host.insert(candidate);
            }
        }
        if self.commit_join(cx, link, candidate, route, req.display_metadata)
            && let (Some(id), Some(s)) = (invite, self.session.as_mut())
        {
            s.invites.record_use(id);
        }
    }

    /// Every active member's representation for a commit, checked against the
    /// policy and against `max_state_payload`.
    pub(super) fn checked_reps(
        &self,
        auth: &[u8],
        ctx: &CommitContext,
        eligible: &[PeerId],
    ) -> Result<Vec<(PeerId, crate::state::StateRepresentation)>, String> {
        let reps = crate::visibility::build_checked(&*self.env.policy, auth, ctx, eligible)
            .map_err(|e| e.to_string())?;
        let max = self.env.config.max_state_payload;
        match reps.iter().find(|(_, r)| r.payload_len() > max) {
            Some((peer, r)) => Err(format!(
                "representation for {peer:?} is {} bytes, above max_state_payload {max}",
                r.payload_len()
            )),
            None => Ok(reps),
        }
    }

    /// Builds the next commit, appends it, and sends `STATE_COMMIT` to every
    /// linked member except `skip`. The caller raises the events.
    pub(super) fn host_commit(
        &mut self,
        cx: &mut Cx<'_>,
        c: NewCommit,
        skip: Option<PeerId>,
    ) -> Option<(CommitMeta, CommitContext)> {
        let s = self.session.as_ref()?;
        let capable = self.host_capable_peers(s.chain.head(), &c.roster, s.host);
        let built = build_meta(
            &*self.env.policy,
            capable,
            s.id,
            s.host,
            Some(s.chain.head()),
            s.term,
            c.kind,
            &c.roster,
            &c.auth,
            c.affected,
            c.action,
        );
        let mut chain = s.chain.clone();
        let appended = built.and_then(|(meta, ctx)| {
            chain.append(meta.clone())?;
            Ok((meta, ctx))
        });
        let (meta, ctx) = match appended {
            Ok(b) => b,
            Err(e) => {
                cx.diag(Diagnostic::HostCommitFailed {
                    detail: e.to_string(),
                });
                return None;
            }
        };
        let host = s.host;
        let reps = match self.checked_reps(&c.auth, &ctx, &meta.migration_eligible_peers) {
            Ok(r) => r,
            Err(detail) => {
                cx.diag(Diagnostic::HostCommitFailed { detail });
                return None;
            }
        };
        let head_rep = reps.iter().find(|(p, _)| *p == host).map_or_else(
            || representation_for(&*self.env.policy, host, &c.auth, &ctx),
            |(_, r)| r.clone(),
        );
        let s = self.session.as_mut()?;
        s.chain = chain;
        s.roster = c.roster;
        s.head_rep = head_rep;
        s.auth_state = Some(c.auth);
        self.built_with = Some((meta.commit_hash, ctx.host_capable_peers.clone()));

        let membership = c.kind.is_membership();
        let targets: Vec<(PeerId, LinkId)> = self
            .peers
            .iter()
            .filter(|(p, _)| Some(**p) != skip)
            .filter_map(|(p, st)| st.link.map(|l| (*p, l)))
            .collect();
        let s = self.session.as_ref()?;
        let roster_pb = membership.then(|| convert::roster_to_pb(&s.roster));
        let auth = s.auth_state.clone().unwrap_or_default();
        for (peer, link) in targets {
            // A member that is leaving is no longer in `reps`.
            let rep = reps.iter().find(|(p, _)| *p == peer).map_or_else(
                || representation_for(&*self.env.policy, peer, &auth, &ctx),
                |(_, r)| r.clone(),
            );
            let commit = pb::StateCommit {
                meta: Some(convert::meta_to_pb(&meta)),
                roster: roster_pb.clone(),
                state: Some(convert::rep_to_pb(&rep)),
            };
            self.send_body(cx, link, Body::StateCommit(commit));
        }
        if membership {
            self.refresh_host_state();
        }
        Some((meta, ctx))
    }

    /// `Hosting` alone, `ConnectedHost` with company.
    pub(super) fn refresh_host_state(&mut self) {
        if !self.is_host() {
            return;
        }
        if let Some(s) = &self.session {
            self.state = if s.roster.active_count() > 1 {
                SessionState::ConnectedHost
            } else {
                SessionState::Hosting
            };
        }
    }

    /// Admits `candidate`: commits `MEMBER_JOIN` and tells everyone. Returns
    /// whether the member was admitted.
    fn commit_join(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        candidate: PeerId,
        route: RouteDescriptor,
        display_metadata: Vec<u8>,
    ) -> bool {
        let secret = ReconnectSecret::random(&mut *self.env.rng);
        let Some(s) = self.session.as_ref() else {
            return false;
        };
        let verifier = hash::reconnect_verifier(s.id, candidate, &secret);
        let Some(auth) = s.auth_state.clone() else {
            return false;
        };
        let mut roster = s.roster.clone();
        let admitted = s.chain.head().commit_index.next().ok_or(()).and_then(|ci| {
            roster
                .admit(candidate, verifier, display_metadata, ci)
                .map_err(|_| ())
        });
        let Ok(join_order) = admitted else {
            self.reject_join(cx, link, pb::JoinRejectReason::SessionFull);
            return false;
        };
        let commit = NewCommit {
            kind: CommitKind::MemberJoin,
            roster,
            auth,
            affected: Some(candidate),
            action: None,
        };
        let Some((meta, ctx)) = self.host_commit(cx, commit, Some(candidate)) else {
            self.reject_join(cx, link, pb::JoinRejectReason::NotJoinable);
            return false;
        };

        // Existing members also learn how to dial the newcomer.
        self.routes.insert(candidate, route.clone());
        let others: Vec<LinkId> = self.peers.values().filter_map(|p| p.link).collect();
        for plink in others {
            let update = pb::PeerRouteUpdate {
                route: Some(pb::PeerRoute {
                    peer_id: candidate.as_bytes().to_vec(),
                    route_generation: 0,
                    route: Some(route.to_pb()),
                    updated_at_ms: self.now.0,
                }),
                sent_at_ms: self.now.0,
            };
            self.send_body(cx, plink, Body::PeerRouteUpdate(update));
        }
        self.bind_link(cx, link, candidate);
        self.pending_accept.insert(candidate, secret.clone());
        self.send_join_accept(cx, link, candidate, &secret);

        let _ = (meta, ctx);
        cx.event(SessionEvent::PeerJoined {
            peer_id: candidate,
            join_order,
        });
        self.announce_head(cx);
        self.refresh_advertisement(cx);
        self.retry_pending_mesh(cx);
        true
    }

    /// Everything a new member needs to be a full participant: the chain,
    /// roster, its head representation, routes and its reconnect secret.
    fn send_join_accept(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        candidate: PeerId,
        secret: &ReconnectSecret,
    ) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let Some(join_order) = s.roster.get(candidate).map(|m| m.join_order) else {
            return;
        };
        let host = s.host;
        let auth = s.auth_state.clone().unwrap_or_default();
        let ctx = self.context_for(s.chain.head(), &s.roster);
        let rep = representation_for(&*self.env.policy, candidate, &auth, &ctx);
        let routes: Vec<pb::PeerRoute> = s
            .roster
            .active()
            .filter(|m| m.peer_id != candidate)
            .filter_map(|m| {
                let r = if m.peer_id == host {
                    Some(self.env.local_route.clone())
                } else {
                    self.routes.get(&m.peer_id).cloned()
                }?;
                Some(pb::PeerRoute {
                    peer_id: m.peer_id.as_bytes().to_vec(),
                    route_generation: self.route_gen.get(&m.peer_id).copied().unwrap_or(0),
                    route: Some(r.to_pb()),
                    updated_at_ms: self.now.0,
                })
            })
            .collect();
        let accept = pb::JoinAccept {
            assigned_join_order: join_order.get(),
            reconnect_secret: secret.expose().to_vec(),
            roster: Some(convert::roster_to_pb(&s.roster)),
            commits: s.chain.metas().iter().map(convert::meta_to_pb).collect(),
            head_state: Some(convert::rep_to_pb(&rep)),
            current_host_peer_id: host.as_bytes().to_vec(),
            routes,
            max_players: s.max_players,
            requires_capability: s.join_policy == JoinPolicy::RequireCapability,
            joinable: s.joinable,
        };
        self.send_body(cx, link, Body::JoinAccept(accept));
    }

    pub(super) fn on_state_ack(&mut self, cx: &mut Cx<'_>, link: LinkId, a: pb::StateAck) {
        let Some(head) = a.head else { return };
        let Some(s) = self.session.as_mut() else {
            return;
        };
        let Some(peer) = self.links.get(&link).and_then(|l| l.bound) else {
            return;
        };
        if !s.roster.is_active(peer) {
            return;
        }
        let ci = crate::ids::CommitIndex::new(head.commit_index);
        let matches = s
            .chain
            .get(ci)
            .is_some_and(|m| m.commit_hash.as_bytes()[..] == head.commit_hash[..]);
        if !matches {
            return cx.diag(Diagnostic::InvalidCommit {
                link,
                detail: "ack for a commit we do not have".into(),
            });
        }
        s.chain.mark_acked(ci);
        if let Some(p) = self.peers.get_mut(&peer) {
            p.follows = true;
            if p.acked.is_none_or(|a| ci > a) {
                p.acked = Some(ci);
            }
        }
    }

    // ---- invites ----

    pub(super) fn create_invite(&mut self, cx: &mut Cx<'_>, opts: InviteOptions) {
        if !self.require_host(cx) {
            return;
        }
        let now = self.now;
        let route = self.env.local_route.clone();
        let profile = self.client.play_profile;
        let Some(s) = self.session.as_mut() else {
            return;
        };
        let (id, capability) = s.invites.create(&mut *self.env.rng, s.id, now, opts);
        let host_meta = s
            .roster
            .get(s.host)
            .map(|m| m.display_metadata.clone())
            .unwrap_or_default();
        let inv = invite::build_invite(
            s.id,
            s.app_id.clone(),
            route,
            id,
            capability,
            host_meta,
            profile,
        );
        cx.event(SessionEvent::InviteCreated(inv));
    }

    pub(super) fn revoke_invite(&mut self, cx: &mut Cx<'_>, id: InviteId) {
        if !self.require_host(cx) {
            return;
        }
        let found = self.session.as_mut().is_some_and(|s| s.invites.revoke(id));
        if !found {
            self.reject_command(cx, CommandError::UnknownInvite);
        }
    }

    /// Successful joins through invite `id`, on the host that issued it.
    pub fn invite_uses(&self, id: InviteId) -> Option<u32> {
        self.session.as_ref()?.invites.uses(id)
    }
}
