//! `SessionCore` state and the `handle` entry point.

use std::collections::{BTreeMap, BTreeSet};

use super::convert;
use super::dedupe::Dedupe;
use super::events::{CommandError, Diagnostic, PeerConnectivity, SessionEvent};
use super::links::Link;
use super::types::{ConnectId, ConnectRequest, LinkId, Millis, SessionState};
use super::{Command, CreateError, Env, Input, Output, SessionAdvertisement};
use crate::commit::{ChainError, CommitChain, CommitKind, CommitMeta};
use crate::config::{ClientOptions, CreateSessionOptions, JoinPolicy, OptionsError};
use crate::game::GameAdapter;
use crate::hash;
use crate::ids::{
    ActionId, CommitIndex, Hash32, JoinOrder, MembershipEpoch, MessageId, PeerId, ReconnectSecret,
    SessionId, StateVersion, Term,
};
use crate::invite::InviteStore;
use crate::membership::{MemberStatus, Roster};
use crate::protocol::{PROTOCOL_MAJOR, PROTOCOL_MINOR, pb, pb::envelope::Body};
use crate::routes::RouteDescriptor;
use crate::state::StateRepresentation;
use crate::visibility::CommitContext;

/// Output buffer plus the game adapter, threaded through handlers.
pub(super) struct Cx<'a> {
    pub out: Vec<Output>,
    pub game: &'a mut dyn GameAdapter,
}

impl Cx<'_> {
    pub fn event(&mut self, event: SessionEvent) {
        self.game.on_session_event(&event);
        self.out.push(Output::Event(event));
    }

    pub fn diag(&mut self, d: Diagnostic) {
        self.out.push(Output::Diagnostic(d));
    }
}

/// Who we are in a session.
pub(super) struct Identity {
    pub peer_id: PeerId,
    pub secret: ReconnectSecret,
}

/// The committed session as this peer knows it.
pub(super) struct Session {
    pub id: SessionId,
    pub app_id: Vec<u8>,
    pub max_players: u32,
    pub join_policy: JoinPolicy,
    pub chain: CommitChain,
    pub roster: Roster,
    /// The head representation this peer holds.
    pub head_rep: StateRepresentation,
    /// Authoritative state; host only.
    pub auth_state: Option<Vec<u8>>,
    pub host: PeerId,
    /// The current authority term. At least the head commit's term: a new
    /// host's term starts at its announcement, before its first commit.
    pub term: Term,
    /// The highest term seen on an authenticated member link (M8 D21). A
    /// candidate proposes above it, so two elections that did not hear of
    /// each other cannot both win the same term. Never below `term`.
    pub term_floor: Term,
    /// Host only: what this term builds on, re-sent in `HOST_ANNOUNCE`.
    pub term_base: Option<super::election::Base>,
    pub joinable: bool,
    /// Host only (C-16).
    pub invites: InviteStore,
}

/// Connectivity bookkeeping for one other member.
pub(super) struct PeerState {
    pub link: Option<LinkId>,
    pub connectivity: PeerConnectivity,
    pub last_seen: Millis,
    /// Host only: highest commit this peer has acknowledged.
    pub acked: Option<CommitIndex>,
    /// From the `Capabilities` its link opened with (HM-020), then from its
    /// latest heartbeat.
    pub host_capable: bool,
    pub migration_eligible: bool,
    /// Host only: when `HOST_ANNOUNCE` last went to this peer unasked.
    pub announced_at: Option<Millis>,
    /// Host only: this peer confirmed it follows us in our term (`HOST_ACK`
    /// or `STATE_ACK`). Until then its heartbeats trigger re-announcements.
    pub follows: bool,
    /// When its link went down; `None` while linked.
    pub lost_at: Option<Millis>,
    /// Host only: `PeerReconnectGraceExpired` was raised for this outage.
    pub grace_reported: bool,
    /// Any authenticated message arrived from it since it was admitted.
    pub heard: bool,
}

impl PeerState {
    pub fn new(now: Millis) -> Self {
        Self {
            link: None,
            connectivity: PeerConnectivity::Unreachable,
            last_seen: now,
            acked: None,
            host_capable: false,
            migration_eligible: false,
            announced_at: None,
            follows: false,
            lost_at: Some(now),
            grace_reported: false,
            heard: false,
        }
    }
}

pub struct SessionCore {
    pub(super) env: Env,
    pub(super) client: ClientOptions,
    pub(super) state: SessionState,
    pub(super) now: Millis,
    pub(super) ident: Option<Identity>,
    pub(super) session: Option<Session>,
    pub(super) links: BTreeMap<LinkId, Link>,
    pub(super) connects: BTreeMap<ConnectId, ConnectRequest>,
    pub(super) next_connect: u64,
    pub(super) peers: BTreeMap<PeerId, PeerState>,
    /// Members that have said, at any time, that they can host. A phone in
    /// the background says it cannot right now and stays in here; a browser
    /// player never gets in (PRIV-009).
    pub(super) can_host: BTreeSet<PeerId>,
    /// Host only: the commit it built last, and `host_capable_peers` then. A
    /// state sent again must be built as the commit was.
    pub(super) built_with: Option<(Hash32, Vec<PeerId>)>,
    pub(super) routes: BTreeMap<PeerId, RouteDescriptor>,
    pub(super) discovery: Option<super::client::DiscoveryState>,
    pub(super) join: Option<super::client::JoinAttempt>,
    pub(super) pending_mesh: Vec<super::mesh::PendingMesh>,
    pub(super) mesh_retry: BTreeMap<PeerId, super::mesh::MeshRetry>,
    pub(super) next_heartbeat: Millis,
    pub(super) dedupe: BTreeMap<super::links::DedupeKey, Dedupe>,
    /// This device's unresolved actions, in submission order.
    pub(super) pending_actions: Vec<super::actions::PendingAction>,
    /// When the outstanding `STATE_SYNC_REQUEST` was sent.
    pub(super) sync_requested_at: Option<Millis>,
    /// While `Leaving`: give up waiting for the host at this time.
    pub(super) leave_deadline: Option<Millis>,
    pub(super) election: Option<super::election::Election>,
    pub(super) transfer: Option<super::election::Transfer>,
    /// Set once the session is fenced.
    pub(super) conflict: Option<super::events::ConflictReport>,
    /// A returning former host's unacked tail waits for the new host's
    /// state before it is dropped (C-13).
    pub(super) pending_discard: Option<CommitIndex>,
    /// Restored from a former host's blob with other members: this device
    /// no longer acts as host and waits for an election (plan §7.10).
    pub(super) abdicated: bool,
    /// Since when this device has had no working host; drives the grace
    /// period (C-7, D13). `None` while following a linked host or hosting.
    pub(super) lost_since: Option<Millis>,
    pub(super) lifecycle: super::types::Lifecycle,
    /// `SessionInterrupted` was raised for the current background period.
    pub(super) interrupted_reported: bool,
    /// After a restore: dial every unlinked member, not only older ones,
    /// until the host link is back (others still hold our old route).
    pub(super) dial_all: bool,
    /// After this device's own route changed: members it dials even when it
    /// is the older side, until a link to each is back. Their copy of our
    /// route may be the old one if our update was lost (P-3, REC-012).
    pub(super) dial_after_move: std::collections::BTreeSet<PeerId>,
    /// Route generation per member (Spec §37).
    pub(super) route_gen: BTreeMap<PeerId, u64>,
    /// Host only: secrets of admitted members not heard from yet, so a lost
    /// `JOIN_ACCEPT` can be sent again (D14).
    pub(super) pending_accept: BTreeMap<PeerId, ReconnectSecret>,
}

/// Read-only summary of the session.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionInfo {
    pub session_id: SessionId,
    pub app_id: Vec<u8>,
    pub max_players: u32,
    pub joinable: bool,
    pub my_peer_id: PeerId,
    pub my_join_order: JoinOrder,
    pub host: PeerId,
    pub term: Term,
    pub commit_index: CommitIndex,
    pub commit_hash: Hash32,
    pub state_version: StateVersion,
    pub membership_epoch: MembershipEpoch,
    pub active_players: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PeerView {
    pub peer_id: PeerId,
    pub join_order: JoinOrder,
    pub status: MemberStatus,
    /// `None` for this device itself.
    pub connectivity: Option<PeerConnectivity>,
    pub is_host: bool,
    /// On the host: the highest commit this member acknowledged.
    pub acked_through: Option<CommitIndex>,
}

/// The policy's view of the commit `meta`, whose roster is `roster`.
fn context_for(
    meta: &CommitMeta,
    roster: &Roster,
    host_capable_peers: Vec<PeerId>,
) -> CommitContext {
    CommitContext {
        session_id: meta.session_id,
        term: meta.term,
        commit_index: meta.commit_index,
        state_version: meta.state_version,
        membership_epoch: meta.membership_epoch,
        active_peers: roster.active().map(|m| m.peer_id).collect(),
        host_capable_peers,
    }
}

/// Builds the next commit's metadata and the context it was built under.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_meta(
    policy: &dyn crate::visibility::StateReplicationPolicy,
    host_capable_peers: Vec<PeerId>,
    session_id: SessionId,
    host: PeerId,
    prev: Option<&CommitMeta>,
    term: Term,
    kind: CommitKind,
    roster: &Roster,
    auth_state: &[u8],
    affected: Option<PeerId>,
    action: Option<ActionId>,
) -> Result<(CommitMeta, CommitContext), ChainError> {
    let (commit_index, previous_commit_hash, state_version, membership_epoch) = match prev {
        None => (
            CommitIndex::FIRST,
            Hash32::ZERO,
            StateVersion::INITIAL,
            MembershipEpoch::INITIAL,
        ),
        Some(p) => (
            p.commit_index.next().ok_or(ChainError::Overflow)?,
            p.commit_hash,
            if kind == CommitKind::GameAction {
                p.state_version.next().ok_or(ChainError::Overflow)?
            } else {
                p.state_version
            },
            if kind.is_membership() {
                p.membership_epoch.next().ok_or(ChainError::Overflow)?
            } else {
                p.membership_epoch
            },
        ),
    };
    let ctx = CommitContext {
        session_id,
        term,
        commit_index,
        state_version,
        membership_epoch,
        active_peers: roster.active().map(|m| m.peer_id).collect(),
        host_capable_peers,
    };
    // PRIV-009: whatever the policy says, only members who can host.
    let mut eligible: Vec<PeerId> = ctx
        .host_capable_peers
        .iter()
        .copied()
        .filter(|p| policy.migration_capability_for(*p, &ctx))
        .collect();
    eligible.sort_unstable();
    eligible.dedup();
    let meta = CommitMeta {
        session_id,
        term,
        commit_index,
        previous_commit_hash,
        commit_kind: kind,
        state_version,
        membership_epoch,
        host_peer_id: host,
        roster_hash: roster.hash(),
        logical_state_hash: hash::logical_state_hash(auth_state),
        next_join_order: roster.next_join_order(),
        policy_id: policy.policy_id(),
        migration_eligibility_digest: hash::eligibility_digest(policy.policy_id(), &eligible),
        migration_eligible_peers: eligible,
        policy_metadata_digest: None,
        committed_action_id: action,
        affected_peer_id: affected,
        commit_hash: Hash32::ZERO,
    }
    .sealed();
    Ok((meta, ctx))
}

impl std::fmt::Debug for SessionCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionCore")
            .field("state", &self.state)
            .field("now", &self.now)
            .field("links", &self.links.len())
            .finish_non_exhaustive()
    }
}

impl SessionCore {
    pub(super) fn blank(env: Env, client: ClientOptions, now: Millis) -> Self {
        let next_heartbeat = now.saturating_add(env.config.heartbeat_interval_ms);
        Self {
            env,
            client,
            state: SessionState::Idle,
            now,
            ident: None,
            session: None,
            links: BTreeMap::new(),
            connects: BTreeMap::new(),
            next_connect: 1,
            peers: BTreeMap::new(),
            can_host: BTreeSet::new(),
            built_with: None,
            routes: BTreeMap::new(),
            discovery: None,
            join: None,
            pending_mesh: Vec::new(),
            mesh_retry: BTreeMap::new(),
            next_heartbeat,
            dedupe: BTreeMap::new(),
            pending_actions: Vec::new(),
            sync_requested_at: None,
            leave_deadline: None,
            election: None,
            transfer: None,
            conflict: None,
            pending_discard: None,
            abdicated: false,
            lost_since: None,
            lifecycle: super::types::Lifecycle::Foreground,
            interrupted_reported: false,
            dial_all: false,
            dial_after_move: BTreeSet::new(),
            route_gen: BTreeMap::new(),
            pending_accept: BTreeMap::new(),
        }
    }

    /// A device that will discover and join sessions.
    pub fn new_idle(opts: ClientOptions, env: Env, now: Millis) -> Result<Self, OptionsError> {
        opts.validate()?;
        Ok(Self::blank(env, opts, now))
    }

    /// Hosts a new session and commits its initial state.
    pub fn create(
        opts: CreateSessionOptions,
        mut env: Env,
        now: Millis,
        game: &mut dyn GameAdapter,
    ) -> Result<(Self, Vec<Output>), CreateError> {
        opts.validate(&env.config)?;
        let peer_id = PeerId::random(&mut *env.rng);
        let session_id = SessionId::random(&mut *env.rng);
        let secret = ReconnectSecret::random(&mut *env.rng);
        let verifier = hash::reconnect_verifier(session_id, peer_id, &secret);
        let roster = Roster::new(
            peer_id,
            verifier,
            opts.display_metadata.clone(),
            CommitIndex::FIRST,
        )
        .map_err(|_| OptionsError::DisplayMetadata)?;
        let (meta, ctx) = build_meta(
            &*env.policy,
            vec![peer_id],
            session_id,
            peer_id,
            None,
            Term::INITIAL,
            CommitKind::InitialState,
            &roster,
            &opts.initial_game_state,
            None,
            None,
        )
        .map_err(|_| CreateError::Overflow)?;
        let head_rep = crate::visibility::build_checked(
            &*env.policy,
            &opts.initial_game_state,
            &ctx,
            &meta.migration_eligible_peers,
        )?
        .pop()
        .map(|(_, rep)| rep)
        .ok_or(CreateError::Overflow)?;
        let base = super::election::Base::of(&meta, peer_id);
        let chain = CommitChain::new(meta).map_err(|_| CreateError::Overflow)?;
        let client = ClientOptions {
            play_profile: opts.play_profile,
            app_id: opts.app_id.clone(),
            display_metadata: opts.display_metadata.clone(),
        };
        let mut core = Self::blank(env, client, now);
        core.state = SessionState::Hosting;
        core.ident = Some(Identity { peer_id, secret });
        core.session = Some(Session {
            id: session_id,
            app_id: opts.app_id,
            max_players: opts.max_players,
            join_policy: opts.join_policy,
            chain,
            roster,
            head_rep,
            auth_state: Some(opts.initial_game_state),
            host: peer_id,
            term: Term::INITIAL,
            term_floor: Term::INITIAL,
            term_base: Some(base),
            joinable: true,
            invites: InviteStore::default(),
        });
        let mut cx = Cx {
            out: Vec::new(),
            game,
        };
        core.announce_head(&mut cx);
        core.refresh_advertisement(&mut cx);
        Ok((core, cx.out))
    }

    /// Feeds one input and returns what the driver must now do, in order.
    pub fn handle(&mut self, now: Millis, input: Input, game: &mut dyn GameAdapter) -> Vec<Output> {
        let mut cx = Cx {
            out: Vec::new(),
            game,
        };
        if now < self.now {
            cx.diag(Diagnostic::ClockWentBackwards);
        } else {
            self.now = now;
        }
        if self.state == SessionState::Ended {
            self.handle_ended(&mut cx, input);
            return cx.out;
        }
        match input {
            Input::LinkUp {
                link,
                connect,
                observed_identity,
                inbound,
            } => self.on_link_up(&mut cx, link, connect, observed_identity, inbound),
            Input::LinkDown { link, .. } => self.on_link_down(&mut cx, link),
            Input::ConnectFailed { connect } => self.on_connect_failed(&mut cx, connect),
            Input::Frame { link, bytes } => self.on_bytes(&mut cx, link, &bytes),
            Input::Discovery(ev) => self.on_discovery(&mut cx, ev),
            Input::LocalRouteChanged(route) => self.on_local_route_changed(&mut cx, route),
            Input::StreamFrame {
                link,
                transfer_id,
                bytes,
            } => self.on_stream_frame(&mut cx, link, transfer_id, bytes),
            Input::Tick => self.on_tick(&mut cx),
            Input::Command(c) => self.on_command(&mut cx, c),
        }
        cx.out
    }

    /// After `Ended` the core only refuses things.
    fn handle_ended(&mut self, cx: &mut Cx<'_>, input: Input) {
        match input {
            Input::LinkUp { link, .. } => cx.out.push(Output::Close {
                link,
                reason: super::CloseReason::Done,
            }),
            Input::Command(_) => self.reject_command(cx, CommandError::WrongState(self.state)),
            _ => {}
        }
    }

    fn on_command(&mut self, cx: &mut Cx<'_>, command: Command) {
        match command {
            Command::StartDiscovery(filter) => self.start_discovery(cx, filter),
            Command::StopDiscovery => self.stop_discovery(cx),
            Command::JoinDiscovered(d) => self.start_join(cx, d, None),
            Command::JoinInvite(invite) => self.join_invite(cx, invite),
            Command::SetJoinable(v) => self.set_joinable(cx, v),
            Command::CreateInvite(opts) => self.create_invite(cx, opts),
            Command::RevokeInvite(id) => self.revoke_invite(cx, id),
            Command::SubmitAction { payload, action_id } => {
                self.submit_action(cx, payload, action_id)
            }
            Command::RemovePeer(peer) => self.remove_peer(cx, peer),
            Command::Leave => self.leave(cx),
            Command::End => self.end_session(cx),
            Command::SetLifecycle(l) => self.set_lifecycle(cx, l),
        }
    }

    /// Rejects host-only commands on other devices. Returns `true` if allowed.
    pub(super) fn require_host(&self, cx: &mut Cx<'_>) -> bool {
        if self.is_host() {
            return true;
        }
        let e = if self.session.is_some() {
            CommandError::NotHost
        } else {
            CommandError::WrongState(self.state)
        };
        self.reject_command(cx, e);
        false
    }

    pub(super) fn reject_command(&self, cx: &mut Cx<'_>, e: CommandError) {
        cx.diag(Diagnostic::CommandRejected(e));
    }

    fn set_joinable(&mut self, cx: &mut Cx<'_>, value: bool) {
        if !self.require_host(cx) {
            return;
        }
        if let Some(s) = self.session.as_mut() {
            s.joinable = value;
        }
        self.refresh_advertisement(cx);
    }

    // ---- queries ----

    pub fn state(&self) -> SessionState {
        self.state
    }

    /// The play profile this device runs the session under (from its
    /// create, client or restore options).
    pub fn play_profile(&self) -> crate::config::PlayProfile {
        self.client.play_profile
    }

    /// Whether this device is the host and may commit now: not fenced, not
    /// handing over.
    pub(super) fn may_commit(&self) -> bool {
        self.is_host()
            && matches!(
                self.state,
                SessionState::Hosting | SessionState::ConnectedHost
            )
    }

    /// The current authority term.
    pub fn term(&self) -> Option<Term> {
        self.session.as_ref().map(|s| s.term)
    }

    /// The conflict that fenced this session, if any.
    pub fn conflict(&self) -> Option<&super::events::ConflictReport> {
        self.conflict.as_ref()
    }

    pub fn is_host(&self) -> bool {
        match (&self.ident, &self.session) {
            (Some(i), Some(s)) => s.host == i.peer_id && !self.abdicated,
            _ => false,
        }
    }

    /// The active members of `roster` who can host, in join order: `host`,
    /// everyone who ever said so, and everyone `head` already lists as
    /// eligible (another host heard it from them).
    pub(super) fn host_capable_peers(
        &self,
        head: &CommitMeta,
        roster: &Roster,
        host: PeerId,
    ) -> Vec<PeerId> {
        roster
            .active()
            .map(|m| m.peer_id)
            .filter(|p| {
                *p == host
                    || self.can_host.contains(p)
                    || head.migration_eligible_peers.binary_search(p).is_ok()
            })
            .collect()
    }

    /// The policy's view of the commit `meta`, whose roster is `roster`.
    pub(super) fn context_for(&self, meta: &CommitMeta, roster: &Roster) -> CommitContext {
        let capable = match &self.built_with {
            Some((hash, peers)) if *hash == meta.commit_hash => peers.clone(),
            _ => self.host_capable_peers(meta, roster, meta.host_peer_id),
        };
        context_for(meta, roster, capable)
    }

    /// Configured `host_capable`, and in the foreground (D12).
    pub(super) fn host_capable(&self) -> bool {
        self.env.config.host_capable && self.lifecycle == super::types::Lifecycle::Foreground
    }

    pub fn current_host(&self) -> Option<PeerId> {
        self.session.as_ref().map(|s| s.host)
    }

    pub fn my_peer_id(&self) -> Option<PeerId> {
        self.ident.as_ref().map(|i| i.peer_id)
    }

    pub fn info(&self) -> Option<SessionInfo> {
        let s = self.session.as_ref()?;
        let me = self.ident.as_ref()?.peer_id;
        let head = s.chain.head();
        Some(SessionInfo {
            session_id: s.id,
            app_id: s.app_id.clone(),
            max_players: s.max_players,
            joinable: s.joinable,
            my_peer_id: me,
            my_join_order: s.roster.get(me)?.join_order,
            host: s.host,
            term: s.term,
            commit_index: head.commit_index,
            commit_hash: head.commit_hash,
            state_version: head.state_version,
            membership_epoch: head.membership_epoch,
            active_players: s.roster.active_count() as u32,
        })
    }

    /// Every roster member, ascending `join_order`.
    pub fn peers(&self) -> Vec<PeerView> {
        let (Some(s), Some(me)) = (&self.session, self.my_peer_id()) else {
            return Vec::new();
        };
        s.roster
            .members()
            .iter()
            .map(|m| PeerView {
                peer_id: m.peer_id,
                join_order: m.join_order,
                status: m.status,
                connectivity: if m.peer_id == me {
                    None
                } else {
                    Some(
                        self.peers
                            .get(&m.peer_id)
                            .map_or(PeerConnectivity::Unreachable, |p| p.connectivity),
                    )
                },
                is_host: m.peer_id == s.host,
                acked_through: self.peers.get(&m.peer_id).and_then(|p| p.acked),
            })
            .collect()
    }

    /// The route this device would dial `peer` on, with its generation
    /// (`0` if never updated). For this device itself: its own current route.
    pub fn known_route(&self, peer: PeerId) -> Option<(&RouteDescriptor, u64)> {
        let g = self.route_gen.get(&peer).copied().unwrap_or(0);
        if Some(peer) == self.my_peer_id() {
            return Some((&self.env.local_route, g));
        }
        self.routes.get(&peer).map(|r| (r, g))
    }

    pub fn commit_chain(&self) -> Option<&CommitChain> {
        self.session.as_ref().map(|s| &s.chain)
    }

    pub fn roster(&self) -> Option<&Roster> {
        self.session.as_ref().map(|s| &s.roster)
    }

    /// The head representation this peer holds.
    pub fn head_state(&self) -> Option<&StateRepresentation> {
        self.session.as_ref().map(|s| &s.head_rep)
    }

    /// Earliest time the driver must call `handle(.., Input::Tick, ..)`.
    pub fn next_deadline(&self) -> Option<Millis> {
        if self.state == SessionState::Ended {
            return None;
        }
        let cfg = &self.env.config;
        let mut best: Option<Millis> = None;
        let mut consider = |t: Millis| best = Some(best.map_or(t, |b| b.min(t)));
        if self.session.is_some() && self.links.values().any(|l| l.bound.is_some()) {
            consider(self.next_heartbeat);
        }
        for p in self.peers.values() {
            if p.connectivity == PeerConnectivity::Connected {
                consider(p.last_seen.saturating_add(cfg.peer_suspect_after_ms));
            }
        }
        for l in self.links.values() {
            if let Some(d) = l.deadline {
                consider(d);
            }
        }
        for t in self.transfer_deadlines() {
            consider(t);
        }
        if let Some(t) = self.join.as_ref().and_then(|j| j.next_deadline()) {
            consider(t);
        }
        for m in &self.pending_mesh {
            consider(m.deadline);
        }
        for t in self.mesh_retry.values().filter_map(|r| r.due) {
            consider(t);
        }
        for a in &self.pending_actions {
            consider(a.next_send);
        }
        if let Some(t) = self.sync_requested_at {
            consider(t.saturating_add(cfg.action_response_timeout_ms));
        }
        if let Some(t) = self.leave_deadline {
            consider(t);
        }
        if let Some(t) = self.election_deadline() {
            consider(t);
        }
        if let Some(t) = self.grace_deadline() {
            consider(t);
        }
        best
    }

    // ---- shared helpers ----

    pub(super) fn session_id_hint(&self) -> Option<SessionId> {
        self.session
            .as_ref()
            .map(|s| s.id)
            .or_else(|| self.join.as_ref().map(|j| j.target.session_id))
    }

    pub(super) fn new_envelope(&mut self, body: Body) -> pb::Envelope {
        let message_id = MessageId::random(&mut *self.env.rng);
        let mut env = pb::Envelope {
            protocol_major: PROTOCOL_MAJOR,
            protocol_minor: PROTOCOL_MINOR,
            session_id: self
                .session_id_hint()
                .map(|s| s.as_bytes().to_vec())
                .unwrap_or_default(),
            message_id: message_id.as_bytes().to_vec(),
            body: Some(body),
            ..Default::default()
        };
        if let (Some(s), Some(i)) = (&self.session, &self.ident) {
            let head = s.chain.head();
            env.term = s.term.get();
            env.sender_peer_id = i.peer_id.as_bytes().to_vec();
            env.commit_index = Some(head.commit_index.get());
            env.state_version = Some(head.state_version.get());
            env.membership_epoch = Some(head.membership_epoch.get());
        }
        env
    }

    pub(super) fn send_body(&mut self, cx: &mut Cx<'_>, link: LinkId, body: Body) {
        let env = self.new_envelope(body);
        self.send_env(cx, link, &env);
    }

    pub(super) fn send_env(&mut self, cx: &mut Cx<'_>, link: LinkId, env: &pb::Envelope) {
        match crate::protocol::encode_envelope(env, &self.env.config.frame_limits()) {
            Ok(frame) => self.send_frame(cx, link, env, frame),
            Err(e) => cx.diag(Diagnostic::MalformedFrame {
                link,
                detail: format!("outbound: {e}"),
            }),
        }
    }

    pub(super) fn head_pb(&self) -> Option<pb::CommitHead> {
        let h = self.session.as_ref()?.chain.head();
        Some(convert::head_to_pb(h.term, h.commit_index, h.commit_hash))
    }

    pub(super) fn capabilities_pb(&self) -> pb::Capabilities {
        pb::Capabilities {
            host_capable: self.host_capable(),
            policy_id: self.env.policy.policy_id(),
            max_state_payload_bytes: self.env.config.max_state_payload as u64,
        }
    }

    /// Delivers the head commit to the adapter and raises `StateCommitted`.
    pub(super) fn announce_head(&mut self, cx: &mut Cx<'_>) {
        let Some(s) = &self.session else { return };
        let h = s.chain.head();
        let (ci, sv, epoch, kind) = (
            h.commit_index,
            h.state_version,
            h.membership_epoch,
            h.commit_kind,
        );
        cx.game.on_state_committed(&s.head_rep, sv, ci);
        cx.event(SessionEvent::StateCommitted {
            commit_index: ci,
            state_version: sv,
            membership_epoch: epoch,
            kind,
        });
    }

    pub(super) fn advertisement(&self) -> Option<SessionAdvertisement> {
        if !self.may_commit() {
            return None;
        }
        let s = self.session.as_ref()?;
        let host = s.roster.get(s.host)?;
        Some(SessionAdvertisement {
            session_id: s.id,
            app_id: s.app_id.clone(),
            player_count: s.roster.active_count() as u32,
            max_players: s.max_players,
            joinable: s.joinable && (s.roster.active_count() as u32) < s.max_players,
            requires_capability: s.join_policy == JoinPolicy::RequireCapability,
            host_display_metadata: host.display_metadata.clone(),
            route: self.env.local_route.clone(),
        })
    }

    pub(super) fn refresh_advertisement(&mut self, cx: &mut Cx<'_>) {
        let ad = self.advertisement();
        cx.out.push(Output::Advertise(ad));
    }
}
