//! Host suspicion, election, the migration barrier and graceful transfer
//! (plan §7.6–7.7, with M6 decision D9).
//!
//! A follower that hears nothing from the host for `host_election_after`
//! suspects it and broadcasts `HOST_SUSPECTED` with its head. For one
//! `heartbeat_interval` it collects the same from the other members. Then
//! every peer computes the same answer: the base is the highest head, and the
//! candidate is the reachable, `host_capable`, migration-eligible member that
//! **holds the base** (D9) with the lowest `join_order`. The candidate sends
//! `HOST_PROPOSE`; members `HOST_ACK` it; once every member it heard from has
//! acknowledged (or the round ends with at least one ACK, HM-006) it sends
//! `HOST_ANNOUNCE` and becomes host. Gameplay commits pause in between.
//!
//! A host also re-sends `HOST_ANNOUNCE` to any member that shows an older
//! term or whose connectivity recovers. That is how a returning former host,
//! or the other side of a healed split, learns about the new authority and
//! either follows or fences (`conflict.rs`).

use std::collections::{BTreeMap, BTreeSet};

use super::convert;
use super::core::{Cx, SessionCore, context_for};
use super::events::{
    CommitHead, ConflictKind, Diagnostic, LeaveReason, MigrationFailure, PeerConnectivity,
    SessionEvent,
};
use super::types::{LinkId, Millis, SessionState};
use crate::commit::{Claim, CommitMeta, Reconciliation, reconcile};
use crate::ids::{CommitIndex, Hash32, MembershipEpoch, PeerId, StateVersion, Term};
use crate::protocol::{pb, pb::envelope::Body};

/// What a new term builds on (`MigrationBase` on the wire).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Base {
    pub new_term: Term,
    pub candidate: PeerId,
    pub commit_index: CommitIndex,
    pub commit_hash: Hash32,
    pub state_version: StateVersion,
    pub membership_epoch: MembershipEpoch,
}

impl Base {
    /// The base of the session's first term: its initial commit.
    pub fn of(meta: &CommitMeta, host: PeerId) -> Self {
        Self {
            new_term: meta.term,
            candidate: host,
            commit_index: meta.commit_index,
            commit_hash: meta.commit_hash,
            state_version: meta.state_version,
            membership_epoch: meta.membership_epoch,
        }
    }

    pub(super) fn at(new_term: Term, candidate: PeerId, head: &CommitMeta) -> Self {
        Self {
            new_term,
            candidate,
            commit_index: head.commit_index,
            commit_hash: head.commit_hash,
            state_version: head.state_version,
            membership_epoch: head.membership_epoch,
        }
    }

    pub fn to_pb(self) -> pb::MigrationBase {
        pb::MigrationBase {
            new_term: self.new_term.get(),
            candidate_peer_id: self.candidate.as_bytes().to_vec(),
            base_commit_index: self.commit_index.get(),
            base_commit_hash: self.commit_hash.as_bytes().to_vec(),
            base_state_version: self.state_version.get(),
            membership_epoch: self.membership_epoch.get(),
        }
    }

    pub fn from_pb(b: Option<&pb::MigrationBase>) -> Option<Self> {
        let b = b?;
        if b.new_term == 0 || b.base_commit_index == 0 {
            return None;
        }
        Some(Self {
            new_term: Term::new(b.new_term),
            candidate: convert::peer(&b.candidate_peer_id).ok()?,
            commit_index: CommitIndex::new(b.base_commit_index),
            commit_hash: convert::hash(&b.base_commit_hash).ok()?,
            state_version: StateVersion::new(b.base_state_version),
            membership_epoch: MembershipEpoch::new(b.membership_epoch),
        })
    }

    /// The base commit as a head, for conflict reports.
    pub fn head(self) -> CommitHead {
        CommitHead {
            term: self.new_term,
            commit_index: self.commit_index,
            commit_hash: self.commit_hash,
        }
    }

    fn holds(self, h: &CommitHead) -> bool {
        h.commit_index == self.commit_index && h.commit_hash == self.commit_hash
    }
}

/// One member's report during an election.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct View {
    pub head: CommitHead,
    pub host_capable: bool,
    pub eligible: bool,
}

pub(super) struct Proposal {
    pub base: Base,
    pub acks: BTreeSet<PeerId>,
}

pub(super) struct Election {
    pub suspected: PeerId,
    pub round: u32,
    /// Views heard this round, this device's own included.
    pub views: BTreeMap<PeerId, View>,
    /// End of view collection; `None` once decided.
    pub decide_at: Option<Millis>,
    /// The round fails at this time.
    pub deadline: Millis,
    /// Candidates that let a round fail; skipped in later rounds.
    pub excluded: BTreeSet<PeerId>,
    /// The candidate this device expects (computed or acknowledged).
    pub expected: Option<PeerId>,
    /// Set when this device is the candidate.
    pub proposal: Option<Proposal>,
    /// The proposal this device acknowledged.
    pub acked: Option<Base>,
    /// Members answered but none can host.
    pub no_candidate: bool,
    /// The suspected host restarted and gave up its authority (it came back
    /// with `RECONNECT_HELLO`); its heartbeats no longer call this off.
    pub host_returned: bool,
}

/// A graceful host handover in progress (plan §7.7).
pub(super) enum Transfer {
    /// On the leaving host: waiting for `to` to announce itself.
    Outgoing { to: PeerId },
    /// On the successor: catching up to `base` before acknowledging.
    Incoming { from: PeerId, base: Base },
}

pub(super) fn head_of(m: &CommitMeta) -> CommitHead {
    CommitHead {
        term: m.term,
        commit_index: m.commit_index,
        commit_hash: m.commit_hash,
    }
}

fn head_from_pb(h: Option<&pb::CommitHead>) -> Option<CommitHead> {
    let h = h?;
    Some(CommitHead {
        term: Term::new(h.term),
        commit_index: CommitIndex::new(h.commit_index),
        commit_hash: convert::hash(&h.commit_hash).ok()?,
    })
}

impl SessionCore {
    // ---- helpers ----

    fn my_view(&self) -> Option<View> {
        let s = self.session.as_ref()?;
        let me = self.my_peer_id()?;
        let head = s.chain.head();
        Some(View {
            head: head_of(head),
            host_capable: self.host_capable(),
            eligible: head.migration_eligible_peers.binary_search(&me).is_ok(),
        })
    }

    /// Committed join order; members this device has not seen admitted yet
    /// joined later, so they sort last.
    fn join_order_of(&self, p: PeerId) -> u32 {
        self.session
            .as_ref()
            .and_then(|s| s.roster.get(p))
            .map_or(u32::MAX, |m| m.join_order.get())
    }

    fn linked(&self, p: PeerId) -> bool {
        self.peers.get(&p).is_some_and(|ps| ps.link.is_some())
    }

    pub(super) fn send_to_peer(&mut self, cx: &mut Cx<'_>, p: PeerId, body: Body) {
        if let Some(link) = self.peers.get(&p).and_then(|ps| ps.link) {
            self.send_body(cx, link, body);
        }
    }

    /// Linked active members other than this device.
    pub(super) fn linked_members(&self) -> Vec<PeerId> {
        let (Some(s), Some(me)) = (&self.session, self.my_peer_id()) else {
            return Vec::new();
        };
        s.roster
            .active()
            .map(|m| m.peer_id)
            .filter(|p| *p != me && self.linked(*p))
            .collect()
    }

    fn bound_sender(&self, link: LinkId) -> Option<PeerId> {
        let peer = self.links.get(&link)?.bound?;
        self.session
            .as_ref()
            .filter(|s| s.roster.is_active(peer))
            .map(|_| peer)
    }

    fn ignore(&self, cx: &mut Cx<'_>, link: LinkId, detail: &'static str) {
        cx.diag(Diagnostic::ElectionIgnored { link, detail });
    }

    /// Next time the election machinery needs a tick.
    pub(super) fn election_deadline(&self) -> Option<Millis> {
        if let Some(e) = &self.election {
            return Some(e.decide_at.map_or(e.deadline, |d| d.min(e.deadline)));
        }
        let following = matches!(
            self.state,
            SessionState::ConnectedClient | SessionState::Reconnecting
        );
        if !following || self.transfer.is_some() || self.abdicated {
            return None;
        }
        let host = self.current_host()?;
        let p = self.peers.get(&host)?;
        Some(
            p.last_seen
                .saturating_add(self.env.config.host_election_after_ms),
        )
    }

    // ---- suspicion ----

    pub(super) fn tick_election(&mut self, cx: &mut Cx<'_>) {
        let now = self.now;
        let Some(e) = &self.election else {
            if self.election_deadline().is_some_and(|t| t <= now)
                && let Some(host) = self.current_host()
            {
                self.start_election(cx, host);
            }
            return;
        };
        if e.decide_at.is_some_and(|t| t <= now) {
            self.decide(cx);
        }
        if self.election.as_ref().is_some_and(|e| e.deadline <= now) {
            self.round_timeout(cx);
        }
    }

    fn start_election(&mut self, cx: &mut Cx<'_>, suspected: PeerId) {
        let (Some(view), Some(me)) = (self.my_view(), self.my_peer_id()) else {
            return;
        };
        let cfg = &self.env.config;
        let decide = self.now.saturating_add(cfg.heartbeat_interval_ms);
        self.election = Some(Election {
            suspected,
            round: 1,
            views: BTreeMap::from([(me, view)]),
            decide_at: Some(decide),
            deadline: decide.saturating_add(cfg.election_round_timeout_ms),
            excluded: BTreeSet::new(),
            expected: None,
            proposal: None,
            acked: None,
            no_candidate: false,
            host_returned: false,
        });
        self.state = SessionState::HostSuspected;
        self.lost_since.get_or_insert(self.now);
        self.sync_requested_at = None;
        cx.event(SessionEvent::HostSuspected { host: suspected });
        self.broadcast_view(cx);
    }

    fn view_body(&self) -> Option<Body> {
        let e = self.election.as_ref()?;
        let v = self.my_view()?;
        Some(Body::HostSuspected(pb::HostSuspected {
            suspected_host_peer_id: e.suspected.as_bytes().to_vec(),
            head: Some(convert::head_to_pb(
                v.head.term,
                v.head.commit_index,
                v.head.commit_hash,
            )),
            host_capable: v.host_capable,
            migration_eligible: v.eligible,
        }))
    }

    /// Sends our view to every linked member. A live suspected host ignores
    /// it; a restarted one joins the election with it.
    fn broadcast_view(&mut self, cx: &mut Cx<'_>) {
        let Some(body) = self.view_body() else { return };
        for p in self.linked_members() {
            self.send_to_peer(cx, p, body.clone());
        }
    }

    pub(super) fn on_host_suspected(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        m: pb::HostSuspected,
    ) {
        let Some(sender) = self.bound_sender(link) else {
            return self.ignore(cx, link, "suspicion from a non-member");
        };
        let (Ok(suspected), Some(head)) = (
            convert::peer(&m.suspected_host_peer_id),
            head_from_pb(m.head.as_ref()),
        ) else {
            return self.ignore(cx, link, "malformed suspicion");
        };
        if self.current_host() != Some(suspected) {
            return self.ignore(cx, link, "suspects another host");
        }
        if self.election.is_none() {
            let host_silent = self
                .peers
                .get(&suspected)
                .is_none_or(|p| p.connectivity != PeerConnectivity::Connected);
            let following = matches!(
                self.state,
                SessionState::ConnectedClient | SessionState::Reconnecting
            );
            if !following || !host_silent {
                return self.ignore(cx, link, "host is alive here");
            }
            self.start_election(cx, suspected);
        }
        let view = View {
            head,
            host_capable: m.host_capable,
            eligible: m.migration_eligible,
        };
        let Some(e) = self.election.as_mut().filter(|e| e.suspected == suspected) else {
            return;
        };
        let previous = e.views.insert(sender, view);
        let decided = e.decide_at.is_none();
        if previous.is_none() {
            // It may have missed our view: it started after we broadcast.
            if let Some(body) = self.view_body() {
                self.send_to_peer(cx, sender, body);
            }
        }
        if decided && previous != Some(view) {
            self.decide(cx);
        }
    }

    // ---- deciding ----

    fn decide(&mut self, cx: &mut Cx<'_>) {
        let (Some(e), Some(s), Some(me)) = (&self.election, &self.session, self.my_peer_id())
        else {
            return;
        };
        // Only members that sent a view are in `views`; a live suspected host
        // never does, a restarted one does and may be elected again.
        let views: Vec<(PeerId, View)> = e
            .views
            .iter()
            .filter(|(p, _)| **p == me || self.linked(**p))
            .map(|(p, v)| (*p, *v))
            .collect();
        // All heads must lie on one chain.
        let my_head = s.chain.head_index();
        for (p, v) in &views {
            let h = v.head;
            let diverged = if h.commit_index <= my_head {
                s.chain.get(h.commit_index).map(|m| m.commit_hash) != Some(h.commit_hash)
            } else {
                views.iter().any(|(_, w)| {
                    w.head.commit_index == h.commit_index && w.head.commit_hash != h.commit_hash
                })
            };
            if diverged {
                let remote = (*p != me).then_some(*p);
                return self.enter_conflict(
                    cx,
                    ConflictKind::SameIndexDifferentHash,
                    Some(h),
                    remote,
                );
            }
        }
        let Some(base) = views
            .iter()
            .map(|(_, v)| v.head)
            .max_by_key(|h| (h.commit_index, h.term))
        else {
            return;
        };
        let mut all: Vec<PeerId> = views
            .iter()
            .filter(|(_, v)| {
                v.head.commit_index == base.commit_index
                    && v.head.commit_hash == base.commit_hash
                    && v.host_capable
                    && v.eligible
            })
            .map(|(p, _)| *p)
            .collect();
        all.sort_by_key(|p| (self.join_order_of(*p), *p));
        let others = views.len() > 1;
        let e = self.election.as_mut().expect("checked above");
        let mut candidates: Vec<PeerId> = all
            .iter()
            .copied()
            .filter(|p| !e.excluded.contains(p))
            .collect();
        if candidates.is_empty() && !all.is_empty() {
            // Every candidate failed once; give them all another chance.
            e.excluded.clear();
            candidates = all;
        }
        e.decide_at = None;
        // HM-006: a host needs at least one other member; alone, wait for a
        // member to reconnect, or end after the grace period (C-7).
        let choice = if others {
            candidates.first().copied()
        } else {
            None
        };
        match choice {
            None if !others => {
                e.expected = None;
                if self.state != SessionState::Interrupted {
                    let round = e.round;
                    self.state = SessionState::Interrupted;
                    cx.event(SessionEvent::HostMigrationFailed {
                        round,
                        reason: MigrationFailure::NoReachablePeers,
                    });
                }
            }
            None => {
                e.expected = None;
                e.no_candidate = true;
                self.state = SessionState::HostSuspected;
            }
            Some(c) if c == me => {
                e.no_candidate = false;
                e.expected = Some(c);
                self.propose(cx);
            }
            Some(c) => {
                e.no_candidate = false;
                e.expected = Some(c);
                e.proposal = None;
                self.state = SessionState::Migrating;
            }
        }
    }

    fn propose(&mut self, cx: &mut Cx<'_>) {
        let (Some(s), Some(me)) = (&self.session, self.my_peer_id()) else {
            return;
        };
        let head = s.chain.head();
        let ctx = context_for(head, &s.roster);
        if self
            .env
            .policy
            .reconstruct_authoritative_state(&s.head_rep, &ctx)
            .is_err()
        {
            return self.cannot_reconstruct(cx);
        }
        // D21: above every term a member has been heard in, not just ours.
        let Some(new_term) = s.term.max(s.term_floor).next() else {
            return;
        };
        let base = Base::at(new_term, me, head);
        let timeout = self.env.config.election_round_timeout_ms;
        let now = self.now;
        let Some(e) = self.election.as_mut() else {
            return;
        };
        if e.proposal.as_ref().is_some_and(|p| p.base == base) {
            return self.maybe_activate(cx, false);
        }
        e.proposal = Some(Proposal {
            base,
            acks: BTreeSet::new(),
        });
        e.deadline = now.saturating_add(timeout);
        self.state = SessionState::Migrating;
        let body = Body::HostPropose(pb::HostPropose {
            base: Some(base.to_pb()),
        });
        for p in self.linked_members() {
            self.send_to_peer(cx, p, body.clone());
        }
    }

    fn cannot_reconstruct(&mut self, cx: &mut Cx<'_>) {
        let Some(me) = self.my_peer_id() else { return };
        let Some(e) = self.election.as_mut() else {
            return;
        };
        let round = e.round;
        e.proposal = None;
        e.excluded.insert(me);
        if let Some(v) = e.views.get_mut(&me) {
            v.eligible = false;
        }
        cx.event(SessionEvent::HostMigrationFailed {
            round,
            reason: MigrationFailure::CannotReconstruct,
        });
        self.broadcast_view(cx);
        self.decide(cx);
    }

    // ---- proposals and acknowledgements ----

    pub(super) fn on_host_propose(&mut self, cx: &mut Cx<'_>, link: LinkId, m: pb::HostPropose) {
        let Some(sender) = self.bound_sender(link) else {
            return self.ignore(cx, link, "proposal from a non-member");
        };
        let Some(base) = Base::from_pb(m.base.as_ref()).filter(|b| b.candidate == sender) else {
            return self.ignore(cx, link, "malformed proposal");
        };
        if self.election.is_none() {
            let host = self.current_host();
            let host_silent = host
                .and_then(|h| self.peers.get(&h))
                .is_none_or(|p| p.connectivity != PeerConnectivity::Connected);
            let following = matches!(
                self.state,
                SessionState::ConnectedClient | SessionState::Reconnecting
            );
            match host {
                Some(h) if following && host_silent => {
                    self.start_election(cx, h);
                }
                _ => return self.ignore(cx, link, "no election here"),
            }
        }
        let (Some(s), Some(e)) = (&self.session, &self.election) else {
            return;
        };
        if base.new_term <= s.term {
            return self.ignore(cx, link, "proposal for an old term");
        }
        let head = s.chain.head();
        if base.commit_index < head.commit_index {
            // We hold more than the proposer: tell it.
            if let Some(body) = self.view_body() {
                self.send_body(cx, link, body);
            }
            return self.ignore(cx, link, "proposal below our head");
        }
        if base.commit_index == head.commit_index && base.commit_hash != head.commit_hash {
            return self.enter_conflict(
                cx,
                ConflictKind::SameIndexDifferentHash,
                Some(base.head()),
                Some(sender),
            );
        }
        let eligible = match e.views.get(&sender) {
            Some(v) => v.host_capable && v.eligible,
            None => {
                base.commit_index > head.commit_index
                    || head.migration_eligible_peers.binary_search(&sender).is_ok()
            }
        };
        if !eligible {
            return self.ignore(cx, link, "proposer is not eligible");
        }
        let jo = self.join_order_of(sender);
        let better = e.views.iter().any(|(p, v)| {
            *p != sender
                && !e.excluded.contains(p)
                && (Some(*p) == self.my_peer_id() || self.linked(*p))
                && base.holds(&v.head)
                && v.host_capable
                && v.eligible
                && self.join_order_of(*p) < jo
        });
        if better {
            return self.ignore(cx, link, "a better candidate is reachable");
        }
        if let Some(prev) = e.acked
            && prev.new_term == base.new_term
            && prev.candidate != sender
            && self.join_order_of(prev.candidate) < jo
        {
            return self.ignore(cx, link, "already acknowledged a better candidate");
        }
        let timeout = self.env.config.election_round_timeout_ms;
        let now = self.now;
        let e = self.election.as_mut().expect("checked above");
        e.views.entry(sender).or_insert(View {
            head: base.head(),
            host_capable: true,
            eligible: true,
        });
        e.acked = Some(base);
        e.expected = Some(sender);
        e.decide_at = None;
        e.proposal = None;
        e.deadline = now.saturating_add(timeout);
        self.state = SessionState::Migrating;
        self.send_body(
            cx,
            link,
            Body::HostAck(pb::HostAck {
                base: Some(base.to_pb()),
            }),
        );
    }

    pub(super) fn on_host_ack(&mut self, cx: &mut Cx<'_>, link: LinkId, m: pb::HostAck) {
        let Some(sender) = self.bound_sender(link) else {
            return self.ignore(cx, link, "ack from a non-member");
        };
        let Some(base) = Base::from_pb(m.base.as_ref()) else {
            return self.ignore(cx, link, "malformed ack");
        };
        if let Some(Transfer::Outgoing { to }) = &self.transfer
            && *to == sender
        {
            return; // The successor announces itself next.
        }
        let Some(p) = self
            .election
            .as_mut()
            .and_then(|e| e.proposal.as_mut())
            .filter(|p| p.base == base)
        else {
            return self.ignore(cx, link, "ack for another proposal");
        };
        p.acks.insert(sender);
        self.maybe_activate(cx, false);
    }

    /// Activates once every member we heard from acknowledged, or at the
    /// round deadline with at least one ACK (HM-006: two members including us).
    fn maybe_activate(&mut self, cx: &mut Cx<'_>, at_deadline: bool) {
        let Some(me) = self.my_peer_id() else { return };
        let Some(e) = &self.election else { return };
        let Some(p) = &e.proposal else { return };
        if p.acks.is_empty() {
            return;
        }
        let waiting = e
            .views
            .keys()
            .any(|q| *q != me && !e.excluded.contains(q) && self.linked(*q) && !p.acks.contains(q));
        if waiting && !at_deadline {
            return;
        }
        let base = p.base;
        // Never activate below our own head (HM-019): the acknowledgements were
        // for a state we have moved past. Propose again at the head.
        let at_head = self
            .session
            .as_ref()
            .is_some_and(|s| base.holds(&head_of(s.chain.head())));
        if !at_head {
            if let Some(p) = self.election.as_mut().and_then(|e| e.proposal.as_mut()) {
                p.acks.clear();
            }
            return self.propose(cx);
        }
        self.activate(cx, base);
    }

    /// Becomes host for `base.new_term`. Returns whether it did.
    pub(super) fn activate(&mut self, cx: &mut Cx<'_>, base: Base) -> bool {
        let Some(me) = self.my_peer_id() else {
            return false;
        };
        let Some(s) = self.session.as_ref() else {
            return false;
        };
        let ctx = context_for(s.chain.head(), &s.roster);
        let Ok(auth) = self
            .env
            .policy
            .reconstruct_authoritative_state(&s.head_rep, &ctx)
        else {
            if self.election.is_some() {
                self.cannot_reconstruct(cx);
            }
            return false;
        };
        let s = self.session.as_mut().expect("checked above");
        s.host = me;
        s.term = base.new_term;
        s.term_base = Some(base);
        s.auth_state = Some(auth);
        let term = s.term;
        self.abdicated = false;
        self.lost_since = None;
        self.dial_all = false;
        self.transfer = None;
        self.sync_requested_at = None;
        let now = self.now;
        let ackers: BTreeSet<PeerId> = self
            .election
            .as_ref()
            .and_then(|e| e.proposal.as_ref())
            .map(|p| p.acks.clone())
            .unwrap_or_default();
        for (id, p) in &mut self.peers {
            p.acked = None;
            p.announced_at = Some(now);
            p.follows = ackers.contains(id);
        }
        self.election = None;
        self.state = SessionState::ConnectedHost;
        self.refresh_host_state();
        cx.event(SessionEvent::HostChanged { host: me, term });
        let body = Body::HostAnnounce(pb::HostAnnounce {
            base: Some(base.to_pb()),
        });
        for p in self.linked_members() {
            self.send_to_peer(cx, p, body.clone());
        }
        self.refresh_advertisement(cx);
        self.host_run_pending(cx);
        true
    }

    fn round_timeout(&mut self, cx: &mut Cx<'_>) {
        if self
            .election
            .as_ref()
            .and_then(|e| e.proposal.as_ref())
            .is_some_and(|p| !p.acks.is_empty())
        {
            return self.maybe_activate(cx, true);
        }
        let Some(me) = self.my_peer_id() else { return };
        let Some(e) = self.election.as_mut() else {
            return;
        };
        if e.no_candidate {
            // Members answered, and none of them can take over (test 32).
            return self.finish_session(cx, super::events::SessionEndReason::NoEligibleHost);
        }
        let round = e.round;
        if let Some(c) = e.expected.take() {
            e.excluded.insert(c);
        }
        let cfg = &self.env.config;
        let decide = self.now.saturating_add(cfg.heartbeat_interval_ms);
        e.round += 1;
        e.views.retain(|p, _| *p == me);
        e.decide_at = Some(decide);
        e.deadline = decide.saturating_add(cfg.election_round_timeout_ms);
        e.proposal = None;
        e.acked = None;
        if self.state != SessionState::Interrupted {
            self.state = SessionState::HostSuspected;
            cx.event(SessionEvent::HostMigrationFailed {
                round,
                reason: MigrationFailure::CandidateUnresponsive,
            });
        }
        if let Some(v) = self.my_view()
            && let Some(e) = self.election.as_mut()
        {
            e.views.insert(me, v);
        }
        self.broadcast_view(cx);
    }

    // ---- announcements ----

    /// Host: tells `peer` which authority it follows, at most once per
    /// heartbeat interval. Only after the session's first term.
    pub(super) fn reannounce(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        if !self.may_commit() {
            return;
        }
        let Some(base) = self
            .session
            .as_ref()
            .filter(|s| s.term > Term::INITIAL)
            .and_then(|s| s.term_base)
        else {
            return;
        };
        let (now, every) = (self.now, self.env.config.heartbeat_interval_ms);
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        if p.announced_at
            .is_some_and(|t| now < t.saturating_add(every))
        {
            return;
        }
        p.announced_at = Some(now);
        let body = Body::HostAnnounce(pb::HostAnnounce {
            base: Some(base.to_pb()),
        });
        self.send_to_peer(cx, peer, body);
    }

    pub(super) fn on_host_announce(&mut self, cx: &mut Cx<'_>, link: LinkId, m: pb::HostAnnounce) {
        let Some(sender) = self.bound_sender(link) else {
            return self.ignore(cx, link, "announcement from a non-member");
        };
        let Some(base) = Base::from_pb(m.base.as_ref()).filter(|b| b.candidate == sender) else {
            return self.ignore(cx, link, "malformed announcement");
        };
        let (Some(s), Some(me)) = (&self.session, self.my_peer_id()) else {
            return;
        };
        if base.new_term < s.term {
            cx.diag(Diagnostic::StaleTerm {
                link,
                remote_term: base.new_term.get(),
                local_term: s.term.get(),
            });
            return self.reannounce(cx, sender);
        }
        if base.new_term == s.term {
            if s.host == sender {
                let ours = s.chain.get(base.commit_index).map(|m| m.commit_hash);
                if ours.is_some_and(|h| h != base.commit_hash) {
                    return self.enter_conflict(
                        cx,
                        ConflictKind::SameIndexDifferentHash,
                        Some(base.head()),
                        Some(sender),
                    );
                }
                return self.send_ack(cx);
            }
            return self.enter_conflict(
                cx,
                ConflictKind::SameTermDifferentHost,
                Some(base.head()),
                Some(sender),
            );
        }
        let claim = Claim {
            term: base.new_term,
            base_commit_index: base.commit_index,
            base_commit_hash: base.commit_hash,
        };
        match reconcile(&s.chain, me, &claim) {
            Reconciliation::Compatible | Reconciliation::Behind { .. } => {
                self.follow(cx, sender, base, None);
            }
            Reconciliation::CompatibleWithOrphanTail { base: b, .. } => {
                self.follow(cx, sender, base, Some(b));
            }
            Reconciliation::Conflict(reason) => {
                let kind = match reason {
                    crate::commit::ConflictReason::HashMismatch { .. } => {
                        ConflictKind::IncompatibleHigherTerm
                    }
                    _ => ConflictKind::DivergentBranches,
                };
                self.enter_conflict(cx, kind, Some(base.head()), Some(sender));
            }
            Reconciliation::StaleTerm { .. } => {
                self.ignore(cx, link, "announcement below our head term")
            }
        }
    }

    /// Accepts `host` as the authority of `base.new_term`. With `discard`,
    /// our unacked tail above it waits for the host's state (C-13).
    fn follow(&mut self, cx: &mut Cx<'_>, host: PeerId, base: Base, discard: Option<CommitIndex>) {
        let was_host = self.is_host();
        self.abdicated = false;
        let Some(s) = self.session.as_mut() else {
            return;
        };
        s.host = host;
        s.term = base.new_term;
        s.term_base = None;
        s.auth_state = None;
        let behind = base.commit_index > s.chain.head_index();
        self.election = None;
        if matches!(self.transfer, Some(Transfer::Incoming { .. })) {
            self.transfer = None;
        }
        let leaving = matches!(self.transfer, Some(Transfer::Outgoing { .. }));
        self.state = if leaving {
            SessionState::Leaving
        } else {
            SessionState::ConnectedClient
        };
        let now = self.now;
        for p in self.peers.values_mut() {
            p.acked = None;
        }
        if let Some(p) = self.peers.get_mut(&host) {
            p.last_seen = now;
        }
        if was_host {
            self.refresh_advertisement(cx);
        }
        cx.event(SessionEvent::HostChanged {
            host,
            term: base.new_term,
        });
        if self.linked(host) && self.lost_since.take().is_some() {
            self.dial_all = false;
            cx.event(SessionEvent::ConnectionRestored);
        }
        self.sync_requested_at = None;
        if let Some(b) = discard {
            self.pending_discard = Some(b);
            if !leaving {
                self.state = SessionState::Migrating;
            }
            self.request_sync(cx);
        } else if behind {
            self.request_sync(cx);
        }
        // Tell the host we follow it, so it stops re-announcing.
        self.send_ack(cx);
        self.reroute_pending(cx);
    }

    // ---- graceful transfer ----

    /// Host leave with members: hand over to the next eligible member, or
    /// end the session if there is none (plan §7.7).
    pub(super) fn host_leave(&mut self, cx: &mut Cx<'_>) {
        let (Some(s), Some(me)) = (&self.session, self.my_peer_id()) else {
            return;
        };
        let head = s.chain.head();
        let successor = s
            .roster
            .active()
            .map(|m| m.peer_id)
            .filter(|p| *p != me)
            .filter(|p| head.migration_eligible_peers.binary_search(p).is_ok())
            .find(|p| {
                self.peers.get(p).is_some_and(|ps| {
                    ps.link.is_some()
                        && ps.connectivity == PeerConnectivity::Connected
                        && ps.host_capable
                })
            });
        let Some(to) = successor else {
            return self.end_for_all(
                cx,
                pb::EndReason::NoEligibleHost,
                super::events::SessionEndReason::Left,
            );
        };
        let Some(new_term) = s.term.next() else {
            return;
        };
        let base = Base::at(new_term, to, head);
        self.transfer = Some(Transfer::Outgoing { to });
        self.state = SessionState::Leaving;
        self.leave_deadline = Some(
            self.now
                .saturating_add(self.env.config.election_round_timeout_ms),
        );
        self.refresh_advertisement(cx);
        self.send_to_peer(
            cx,
            to,
            Body::HostTransfer(pb::HostTransfer {
                base: Some(base.to_pb()),
            }),
        );
    }

    pub(super) fn on_host_transfer(&mut self, cx: &mut Cx<'_>, link: LinkId, m: pb::HostTransfer) {
        let Some(sender) = self.bound_sender(link) else {
            return self.ignore(cx, link, "transfer from a non-member");
        };
        let (Some(s), Some(me)) = (&self.session, self.my_peer_id()) else {
            return;
        };
        let Some(base) = Base::from_pb(m.base.as_ref()) else {
            return self.ignore(cx, link, "malformed transfer");
        };
        if sender != s.host
            || self.state != SessionState::ConnectedClient
            || base.candidate != me
            || Some(base.new_term) != s.term.next()
            || !self.host_capable()
        {
            return self.ignore(cx, link, "transfer not for us");
        }
        let head = s.chain.head();
        if base.commit_index < head.commit_index {
            return self.ignore(cx, link, "transfer below our head");
        }
        if base.commit_index == head.commit_index && base.commit_hash != head.commit_hash {
            return self.enter_conflict(
                cx,
                ConflictKind::SameIndexDifferentHash,
                Some(base.head()),
                Some(sender),
            );
        }
        self.transfer = Some(Transfer::Incoming { from: sender, base });
        if base.commit_index > head.commit_index {
            return self.request_sync(cx);
        }
        self.complete_transfer(cx);
    }

    /// Successor: once we hold the base, acknowledge, take over, and commit
    /// the old host's departure as the first commit of the new term.
    pub(super) fn complete_transfer(&mut self, cx: &mut Cx<'_>) {
        let Some(Transfer::Incoming { from, base }) = self.transfer else {
            return;
        };
        let holds = self
            .session
            .as_ref()
            .and_then(|s| s.chain.get(base.commit_index))
            .is_some_and(|m| m.commit_hash == base.commit_hash);
        if !holds {
            return;
        }
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.chain.head_index() != base.commit_index)
        {
            // The old host committed more meanwhile; it will time out.
            self.transfer = None;
            return;
        }
        self.send_to_peer(
            cx,
            from,
            Body::HostAck(pb::HostAck {
                base: Some(base.to_pb()),
            }),
        );
        if self.activate(cx, base) {
            self.commit_departure(cx, from, LeaveReason::Voluntary);
        }
    }

    /// Heartbeat checks against our chain, in the sender's term.
    pub(super) fn check_heartbeat_head(
        &mut self,
        cx: &mut Cx<'_>,
        sender: PeerId,
        head: &pb::CommitHead,
    ) {
        let Some(s) = &self.session else { return };
        if head.term != s.term.get() {
            return;
        }
        let Some(theirs) = head_from_pb(Some(head)) else {
            return;
        };
        let remote_host = (sender == s.host).then_some(sender);
        match s.chain.get(theirs.commit_index) {
            Some(m) if m.commit_hash != theirs.commit_hash => self.enter_conflict(
                cx,
                ConflictKind::SameIndexDifferentHash,
                Some(theirs),
                remote_host,
            ),
            None if self.is_host() => {
                // A member ahead of its host in the host's own term.
                self.enter_conflict(cx, ConflictKind::DivergentBranches, Some(theirs), None)
            }
            _ => {}
        }
    }

    /// A heartbeat from the host we suspect: call the election off if it has
    /// not gone past suspicion here.
    pub(super) fn host_heard(&mut self, _cx: &mut Cx<'_>) {
        let cancel = self.election.as_ref().is_some_and(|e| {
            e.proposal.is_none()
                && e.acked.is_none()
                && Some(e.suspected) == self.current_host()
                && !e.host_returned
                && !e.views.contains_key(&e.suspected)
        }) && matches!(
            self.state,
            SessionState::HostSuspected | SessionState::Interrupted
        );
        if cancel {
            self.election = None;
            self.state = SessionState::ConnectedClient;
        }
    }

    /// We just adopted new commits from the host we suspect (HM-019, found by
    /// the M15 soak): it is alive and still committing, so every view,
    /// proposal and acknowledgement of this election is below our head and
    /// stale. Call the election off at any stage short of activation, and
    /// follow the host again. A restarted host is a voter, not an authority,
    /// so its elections stay (`host_is_returning`).
    pub(super) fn election_overtaken(&mut self) {
        let host = self.current_host();
        let stale = self.election.as_ref().is_some_and(|e| {
            Some(e.suspected) == host && !e.host_returned && !e.views.contains_key(&e.suspected)
        });
        if stale && !self.is_host() {
            self.election = None;
            self.state = SessionState::ConnectedClient;
        }
    }

    /// Whether heartbeats from the host should be ignored: it restarted and
    /// is a voter in our election, not our authority.
    pub(super) fn host_is_returning(&self) -> bool {
        self.election
            .as_ref()
            .is_some_and(|e| e.host_returned || e.views.contains_key(&e.suspected))
    }

    /// Our host came back with a reconnect hello: it lost its authority when
    /// its process restarted, so elect now instead of waiting for silence.
    pub(super) fn host_returned(&mut self, cx: &mut Cx<'_>, host: PeerId) {
        if self.election.is_none() {
            self.start_election(cx, host);
        }
        if let Some(e) = self.election.as_mut().filter(|e| e.suspected == host) {
            e.host_returned = true;
        }
    }

    /// A member link came up during an election: let that member hear our
    /// view, and decide again with it (C-7: a survivor accepts reconnects).
    pub(super) fn election_peer_linked(&mut self, cx: &mut Cx<'_>, peer: PeerId) {
        let open = self
            .election
            .as_ref()
            .is_some_and(|e| e.proposal.is_none() && e.acked.is_none());
        if !open {
            return;
        }
        if let Some(body) = self.view_body() {
            self.send_to_peer(cx, peer, body);
        }
        let (now, cfg) = (self.now, &self.env.config);
        let (hb, timeout) = (cfg.heartbeat_interval_ms, cfg.election_round_timeout_ms);
        let stuck = self.state == SessionState::Interrupted;
        if let Some(e) = self.election.as_mut()
            && e.decide_at.is_none()
            && (stuck || e.no_candidate)
        {
            let decide = now.saturating_add(hb);
            e.decide_at = Some(decide);
            e.deadline = decide.saturating_add(timeout);
        }
    }
}
