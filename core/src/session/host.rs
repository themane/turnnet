//! Host-side handling: probes, admission, commits, ACKs.

use super::convert;
use super::core::SessionCore;
use super::core::{Cx, build_meta};
use super::events::{Diagnostic, PeerConnectivity, SessionEvent};
use super::types::{CloseReason, LinkId, SessionState};
use crate::commit::CommitKind;
use crate::config::JoinPolicy;
use crate::hash;
use crate::ids::{PeerId, ReconnectSecret};
use crate::protocol::{pb, pb::envelope::Body};
use crate::routes::RouteDescriptor;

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
        let (Ok(candidate), Some(route)) = (
            convert::peer(&req.candidate_peer_id),
            req.route.as_ref().and_then(RouteDescriptor::from_pb),
        ) else {
            return self.violation(cx, link, pb::ErrorCode::Malformed, "bad join request");
        };
        if req.display_metadata.len() > crate::membership::MAX_DISPLAY_METADATA {
            return self.violation(cx, link, pb::ErrorCode::Malformed, "metadata too long");
        }
        // Admission checks, in the order of plan §7.2.
        let s = self.session.as_ref().expect("checked above");
        let reason = if req.app_id != s.app_id {
            Some(pb::JoinRejectReason::AppMismatch)
        } else if !s.joinable {
            Some(pb::JoinRejectReason::NotJoinable)
        } else if s.roster.active_count() as u32 >= s.max_players {
            Some(pb::JoinRejectReason::SessionFull)
        } else if s.join_policy == JoinPolicy::RequireCapability {
            // Invites arrive in M4; until then no capability can be valid.
            Some(if req.join_capability.is_none() {
                pb::JoinRejectReason::CapabilityRequired
            } else {
                pb::JoinRejectReason::CapabilityInvalid
            })
        } else if s.roster.get(candidate).is_some() {
            Some(pb::JoinRejectReason::PeerIdConflict)
        } else {
            None
        };
        if let Some(r) = reason {
            return self.reject_join(cx, link, r);
        }
        self.commit_join(cx, link, candidate, route, req.display_metadata);
    }

    /// Admits `candidate`: commits `MEMBER_JOIN` and tells everyone.
    fn commit_join(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        candidate: PeerId,
        route: RouteDescriptor,
        display_metadata: Vec<u8>,
    ) {
        let secret = ReconnectSecret::random(&mut *self.env.rng);
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let verifier = hash::reconnect_verifier(s.id, candidate, &secret);
        let Some(auth) = s.auth_state.clone() else {
            return;
        };
        let new_index = s.chain.head().commit_index.next();
        let mut roster = s.roster.clone();
        let admitted = new_index.ok_or(()).and_then(|ci| {
            roster
                .admit(candidate, verifier, display_metadata, ci)
                .map_err(|_| ())
        });
        let join_order = match admitted {
            Ok(j) => j,
            Err(()) => return self.reject_join(cx, link, pb::JoinRejectReason::SessionFull),
        };
        let built = build_meta(
            &*self.env.policy,
            s.id,
            s.host,
            Some(s.chain.head()),
            s.chain.term(),
            CommitKind::MemberJoin,
            &roster,
            &auth,
            Some(candidate),
        );
        let (meta, ctx) = match built {
            Ok(b) => b,
            Err(e) => {
                cx.diag(Diagnostic::InvalidCommit {
                    link,
                    detail: e.to_string(),
                });
                return self.reject_join(cx, link, pb::JoinRejectReason::NotJoinable);
            }
        };
        let mut chain = s.chain.clone();
        if let Err(e) = chain.append(meta.clone()) {
            cx.diag(Diagnostic::InvalidCommit {
                link,
                detail: e.to_string(),
            });
            return self.reject_join(cx, link, pb::JoinRejectReason::NotJoinable);
        }
        let me = s.host;
        let head_rep = self.env.policy.build_representation(me, &auth, &ctx);

        // Commit.
        let s = self.session.as_mut().expect("checked above");
        s.chain = chain;
        s.roster = roster.clone();
        s.head_rep = head_rep;
        let session_id = s.id;
        let host = s.host;
        self.routes.insert(candidate, route.clone());
        self.bind_link(cx, link, candidate);

        // Existing members: the commit, then the new member's route.
        let others: Vec<(PeerId, LinkId)> = self
            .peers
            .iter()
            .filter(|(p, st)| **p != candidate && st.link.is_some())
            .filter_map(|(p, st)| st.link.map(|l| (*p, l)))
            .collect();
        for (peer, plink) in others {
            let rep = self.env.policy.build_representation(peer, &auth, &ctx);
            let commit = pb::StateCommit {
                meta: Some(convert::meta_to_pb(&meta)),
                roster: Some(convert::roster_to_pb(&roster)),
                state: Some(convert::rep_to_pb(&rep)),
            };
            self.send_body(cx, plink, Body::StateCommit(commit));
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

        // The new member: everything it needs to be a full participant.
        let rep = self.env.policy.build_representation(candidate, &auth, &ctx);
        let routes: Vec<pb::PeerRoute> = roster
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
                    route_generation: 0,
                    route: Some(r.to_pb()),
                    updated_at_ms: self.now.0,
                })
            })
            .collect();
        let accept = pb::JoinAccept {
            assigned_join_order: join_order.get(),
            reconnect_secret: secret.expose().to_vec(),
            roster: Some(convert::roster_to_pb(&roster)),
            commits: self
                .session
                .as_ref()
                .map(|s| s.chain.metas().iter().map(convert::meta_to_pb).collect())
                .unwrap_or_default(),
            head_state: Some(convert::rep_to_pb(&rep)),
            current_host_peer_id: host.as_bytes().to_vec(),
            routes,
        };
        self.send_body(cx, link, Body::JoinAccept(accept));

        // Local effects.
        let _ = session_id;
        self.state = SessionState::ConnectedHost;
        cx.event(SessionEvent::PeerJoined {
            peer_id: candidate,
            join_order,
        });
        self.announce_head(cx);
        self.refresh_advertisement(cx);
        self.retry_pending_mesh(cx);
        let _ = PeerConnectivity::Connected;
    }

    pub(super) fn on_state_ack(&mut self, cx: &mut Cx<'_>, link: LinkId, a: pb::StateAck) {
        let Some(head) = a.head else { return };
        let Some(s) = self.session.as_mut() else {
            return;
        };
        let bound = self.links.get(&link).and_then(|l| l.bound);
        if bound.is_none() || !s.roster.is_active(bound.unwrap_or(s.host)) {
            return;
        }
        let ci = crate::ids::CommitIndex::new(head.commit_index);
        let matches = s
            .chain
            .get(ci)
            .is_some_and(|m| m.commit_hash.as_bytes()[..] == head.commit_hash[..]);
        if matches {
            s.chain.mark_acked(ci);
        } else {
            cx.diag(Diagnostic::InvalidCommit {
                link,
                detail: "ack for a commit we do not have".into(),
            });
        }
    }
}
