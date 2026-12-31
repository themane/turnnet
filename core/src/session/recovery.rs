//! The recovery blob: export and restore after process death (plan §7.10,
//! Spec §36, REC-001..005, D15).
//!
//! The blob is a versioned protobuf (`RecoveryBlobV1`) holding this peer's
//! identity and reconnect secret, the full commit chain, the roster, its head
//! state, the last-known routes and its pending actions. TurnNet does not
//! encrypt it; the app stores it in secure platform storage (REC-003).
//!
//! `restore` validates everything, then comes back `Reconnecting` with a
//! fresh transport identity (the driver's new `Env::local_route`) and dials
//! the members. A former host restored with other members does not resume
//! authority: its blob may be behind what it last committed, so it rejoins
//! as a voter and the members elect a host for a new term. A former host
//! that was alone resumes hosting.

use prost::Message;
use thiserror::Error;

use super::convert;
use super::core::{Cx, Identity, PeerState, Session, SessionCore};
use super::types::{Millis, SessionState};
use super::{Env, Output};
use crate::commit::CommitChain;
use crate::config::{ClientOptions, JoinPolicy, PlayProfile};
use crate::game::GameAdapter;
use crate::hash;
use crate::ids::{ActionId, CommitIndex, ReconnectSecret, StateVersion, Term};
use crate::invite::InviteStore;
use crate::protocol::pb;
use crate::routes::RouteDescriptor;
use crate::{MAX_PLAYERS, MIN_PLAYERS};

/// Blob format version written by this build.
pub const RECOVERY_BLOB_VERSION: u32 = 1;

/// Why a recovery blob was refused. Nothing is restored.
#[derive(Clone, PartialEq, Eq, Debug, Error)]
pub enum RestoreError {
    #[error("recovery blob does not decode")]
    Malformed,
    #[error("recovery blob version {0} is not supported")]
    UnsupportedVersion(u32),
    #[error("recovery blob was written under another state replication policy")]
    PolicyMismatch,
    #[error("recovery blob commit chain is invalid")]
    InvalidChain,
    #[error("recovery blob is inconsistent: {0}")]
    Inconsistent(&'static str),
    #[error("this peer is no longer an active member")]
    NotAMember,
    #[error("the reconnect secret does not match the roster")]
    BadSecret,
    #[error("a lone former host cannot rebuild its state")]
    CannotResumeHost,
}

fn profile_to_pb(p: PlayProfile) -> u32 {
    p.code()
}

/// Blobs written before the Internet profile carry 0: Local LAN.
fn profile_from_pb(v: u32) -> PlayProfile {
    PlayProfile::from_code(v).unwrap_or(PlayProfile::LocalLan)
}

impl SessionCore {
    /// The bytes to persist for process-death recovery, or `None` without a
    /// session. Call it after `StateCommitted`, membership and route events
    /// (D15). Holds the reconnect secret: store it securely.
    pub fn export_recovery_blob(&self) -> Option<Vec<u8>> {
        if self.state == SessionState::Ended {
            return None;
        }
        let (s, i) = (self.session.as_ref()?, self.ident.as_ref()?);
        let routes = self
            .routes
            .iter()
            .filter(|(p, _)| s.roster.is_active(**p))
            .map(|(p, r)| pb::PeerRoute {
                peer_id: p.as_bytes().to_vec(),
                route_generation: self.route_gen.get(p).copied().unwrap_or(0),
                route: Some(r.to_pb()),
                updated_at_ms: self.now.0,
            })
            .collect();
        let pending_actions = self
            .pending_actions
            .iter()
            .map(|a| pb::PendingActionRecord {
                action_id: a.action_id.as_bytes().to_vec(),
                payload: a.payload.clone(),
                expected_term: a.expected_term.get(),
                expected_commit_index: a.expected_commit_index.get(),
                expected_state_version: a.expected_state_version.get(),
            })
            .collect();
        let blob = pb::RecoveryBlobV1 {
            version: RECOVERY_BLOB_VERSION,
            session_id: s.id.as_bytes().to_vec(),
            app_id: s.app_id.clone(),
            max_players: s.max_players,
            requires_capability: s.join_policy == JoinPolicy::RequireCapability,
            joinable: s.joinable,
            peer_id: i.peer_id.as_bytes().to_vec(),
            reconnect_secret: i.secret.expose().to_vec(),
            commits: s.chain.metas().iter().map(convert::meta_to_pb).collect(),
            roster: Some(convert::roster_to_pb(&s.roster)),
            head_state: Some(convert::rep_to_pb(&s.head_rep)),
            host_peer_id: s.host.as_bytes().to_vec(),
            term: s.term.get(),
            routes,
            pending_actions,
            policy_id: self.env.policy.policy_id(),
            display_metadata: self.client.display_metadata.clone(),
            play_profile: profile_to_pb(self.client.play_profile),
            acked_through: s.chain.acked_through().map(|c| c.get()),
        };
        Some(blob.encode_to_vec())
    }

    /// Rebuilds a session from a recovery blob (Spec §36). `env.local_route`
    /// is this process's new transport identity; the peer keeps its
    /// `peer_id` and `join_order` and reconnects to the members.
    pub fn restore(
        blob: &[u8],
        env: Env,
        now: Millis,
        game: &mut dyn GameAdapter,
    ) -> Result<(Self, Vec<Output>), RestoreError> {
        let b = pb::RecoveryBlobV1::decode(blob).map_err(|_| RestoreError::Malformed)?;
        if b.version != RECOVERY_BLOB_VERSION {
            return Err(RestoreError::UnsupportedVersion(b.version));
        }
        if b.policy_id != env.policy.policy_id() {
            return Err(RestoreError::PolicyMismatch);
        }
        let bad = RestoreError::Inconsistent;
        let session_id = convert::session(&b.session_id).map_err(|_| bad("session id"))?;
        let me = convert::peer(&b.peer_id).map_err(|_| bad("peer id"))?;
        let host = convert::peer(&b.host_peer_id).map_err(|_| bad("host id"))?;
        let secret =
            ReconnectSecret::try_from_slice(&b.reconnect_secret).map_err(|_| bad("secret"))?;
        let metas = b
            .commits
            .iter()
            .map(convert::meta_from_pb)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| RestoreError::InvalidChain)?;
        let mut chain = CommitChain::from_metas(metas).map_err(|_| RestoreError::InvalidChain)?;
        if let Some(a) = b.acked_through {
            chain.mark_acked(CommitIndex::new(a));
        }
        let head = chain.head().clone();
        if head.session_id != session_id {
            return Err(bad("chain belongs to another session"));
        }
        let roster = b
            .roster
            .as_ref()
            .ok_or(bad("missing roster"))
            .and_then(|r| {
                convert::roster_from_pb(r, head.next_join_order).map_err(|_| bad("roster"))
            })?;
        if !roster.hash().ct_eq(&head.roster_hash) {
            return Err(bad("roster does not match the head commit"));
        }
        let member = roster
            .get(me)
            .filter(|m| m.is_active())
            .ok_or(RestoreError::NotAMember)?;
        let verifier = hash::reconnect_verifier(session_id, me, &secret);
        if !verifier.ct_eq(&member.reconnect_verifier) {
            return Err(RestoreError::BadSecret);
        }
        let term = Term::new(b.term);
        if term < head.term || roster.get(host).is_none() {
            return Err(bad("authority"));
        }
        if !(MIN_PLAYERS..=MAX_PLAYERS).contains(&b.max_players) {
            return Err(bad("max_players"));
        }
        let rep = b
            .head_state
            .as_ref()
            .ok_or(bad("missing state"))
            .and_then(|r| convert::rep_from_pb(r).map_err(|_| bad("state")))?;
        let client = ClientOptions {
            play_profile: profile_from_pb(b.play_profile),
            app_id: b.app_id.clone(),
            display_metadata: b.display_metadata.clone(),
        };
        client.validate().map_err(|_| bad("client options"))?;

        let mut core = Self::blank(env, client, now);
        core.verify_state(&head, &roster, &rep, me).map_err(bad)?;
        let others: Vec<_> = roster
            .active()
            .map(|m| m.peer_id)
            .filter(|p| *p != me)
            .collect();
        let alone = others.is_empty();
        core.ident = Some(Identity {
            peer_id: me,
            secret,
        });
        core.session = Some(Session {
            id: session_id,
            app_id: b.app_id,
            max_players: b.max_players,
            join_policy: if b.requires_capability {
                JoinPolicy::RequireCapability
            } else {
                JoinPolicy::Open
            },
            chain,
            roster,
            head_rep: rep,
            auth_state: None,
            host,
            term,
            term_floor: term,
            term_base: None,
            joinable: b.joinable,
            invites: InviteStore::default(),
        });
        for r in &b.routes {
            if let (Ok(p), Some(route)) = (
                convert::peer(&r.peer_id),
                r.route.as_ref().and_then(RouteDescriptor::from_pb),
            ) && p != me
            {
                core.routes.insert(p, route);
                core.route_gen.insert(p, r.route_generation);
            }
        }
        for p in &others {
            core.peers.insert(*p, PeerState::new(now));
        }
        for a in &b.pending_actions {
            let Ok(action_id) = ActionId::try_from_slice(&a.action_id) else {
                return Err(bad("pending action id"));
            };
            core.pending_actions.push(super::actions::PendingAction {
                action_id,
                payload: a.payload.clone(),
                expected_term: Term::new(a.expected_term),
                expected_commit_index: CommitIndex::new(a.expected_commit_index),
                expected_state_version: StateVersion::new(a.expected_state_version),
                next_send: now,
                attempts: 0,
            });
        }

        let mut cx = Cx {
            out: Vec::new(),
            game,
        };
        if host == me && alone {
            // Nobody else could have taken over: resume hosting.
            let s = core.session.as_ref().expect("just set");
            let ctx = core.context_for(s.chain.head(), &s.roster);
            let auth = core
                .env
                .policy
                .reconstruct_authoritative_state(&s.head_rep, &ctx)
                .map_err(|_| RestoreError::CannotResumeHost)?;
            let base = super::election::Base::at(s.term, me, s.chain.head());
            let s = core.session.as_mut().expect("just set");
            s.auth_state = Some(auth);
            s.term_base = Some(base);
            core.state = SessionState::Hosting;
            core.announce_head(&mut cx);
            core.refresh_advertisement(&mut cx);
            return Ok((core, cx.out));
        }
        core.abdicated = host == me;
        core.dial_all = true;
        core.state = SessionState::Reconnecting;
        core.lost_since = Some(now);
        core.announce_head(&mut cx);
        core.dial_everyone(&mut cx);
        Ok((core, cx.out))
    }
}
