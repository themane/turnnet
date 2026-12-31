//! Action submission (plan §7.3, Spec §25).
//!
//! Every device, the host included, submits through `Command::SubmitAction`.
//! A client keeps each action pending and resends it with the same `action_id`
//! (and a new `message_id`) until a commit carrying that id, or an
//! `ACTION_REJECT`, arrives. The host checks the committed `action_id` set
//! before calling the game, so a retry never commits twice (C-14).

use super::core::{Cx, SessionCore};
use super::events::{ActionRejectReason, CommandError, Diagnostic, SessionEvent};
use super::host::NewCommit;
use super::types::{LinkId, Millis, SessionState};
use crate::commit::CommitKind;
use crate::config::StaleActionPolicy;
use crate::game::ActionOutcome;
use crate::ids::{ActionId, CommitIndex, PeerId, StateVersion, Term};
use crate::protocol::{pb, pb::envelope::Body};

/// What a member's action leaves free in its control message for the envelope
/// (ids, counters). Without it an action near 64 KiB passed
/// `max_action_payload`, was never sent and never got an answer (M35 finding).
const ENVELOPE_ROOM: usize = 512;

/// An action this device sent and has no result for yet.
#[derive(Clone, Debug)]
pub(super) struct PendingAction {
    pub action_id: ActionId,
    pub payload: Vec<u8>,
    pub expected_term: Term,
    pub expected_commit_index: CommitIndex,
    pub expected_state_version: StateVersion,
    /// Resend at this time if still unresolved.
    pub next_send: Millis,
    pub attempts: u32,
}

/// Where a host sends an action's outcome.
#[derive(Clone, Copy)]
enum Reply {
    /// The host's own action: raise events directly.
    Local,
    Link(LinkId),
}

/// What the submitter believed the state was.
#[derive(Clone, Copy)]
struct Expected {
    term: Term,
    state_version: StateVersion,
}

fn reject_to_pb(r: ActionRejectReason) -> (pb::ActionRejectReason, u32) {
    use pb::ActionRejectReason as P;
    match r {
        ActionRejectReason::GameRules { code } => (P::GameRules, code),
        ActionRejectReason::StaleContext => (P::StaleContext, 0),
        ActionRejectReason::NotAuthority => (P::NotAuthority, 0),
        ActionRejectReason::NotAMember => (P::NotAMember, 0),
        ActionRejectReason::PayloadTooLarge => (P::PayloadTooLarge, 0),
        ActionRejectReason::SessionPaused | ActionRejectReason::SessionEnded => {
            (P::SessionPaused, 0)
        }
    }
}

fn reject_from_pb(r: &pb::ActionReject) -> Option<ActionRejectReason> {
    use pb::ActionRejectReason as P;
    Some(match P::try_from(r.reason).ok()? {
        P::GameRules => ActionRejectReason::GameRules {
            code: r.game_reason_code,
        },
        P::StaleContext => ActionRejectReason::StaleContext,
        P::NotAuthority => ActionRejectReason::NotAuthority,
        P::NotAMember => ActionRejectReason::NotAMember,
        P::PayloadTooLarge => ActionRejectReason::PayloadTooLarge,
        P::SessionPaused => ActionRejectReason::SessionPaused,
        P::Unspecified => return None,
    })
}

impl SessionCore {
    // ---- submitting ----

    pub(super) fn submit_action(
        &mut self,
        cx: &mut Cx<'_>,
        payload: Vec<u8>,
        action_id: Option<ActionId>,
    ) {
        // During an election a client's action waits for the new host.
        let playing = matches!(
            self.state,
            SessionState::Hosting
                | SessionState::ConnectedHost
                | SessionState::ConnectedClient
                | SessionState::Reconnecting
                | SessionState::HostSuspected
                | SessionState::Migrating
                | SessionState::Interrupted
        ) && (!self.is_host() || self.may_commit());
        let Some(s) = self.session.as_ref().filter(|_| playing) else {
            return self.reject_command(cx, CommandError::WrongState(self.state));
        };
        let action_id = action_id.unwrap_or_else(|| ActionId::random(&mut *self.env.rng));
        if self
            .pending_actions
            .iter()
            .any(|a| a.action_id == action_id)
        {
            return self.reject_command(cx, CommandError::ActionPending);
        }
        cx.event(SessionEvent::ActionSubmitted { action_id });
        // Already committed (an app-chosen id reused): report the existing result.
        if let Some(commit_index) = s.chain.action_commit(action_id) {
            return cx.event(SessionEvent::ActionCommitted {
                action_id,
                commit_index,
            });
        }
        if payload.len() > self.env.config.max_action_payload {
            return cx.event(SessionEvent::ActionRejected {
                action_id,
                reason: ActionRejectReason::PayloadTooLarge,
            });
        }
        let head = s.chain.head();
        let expected = Expected {
            term: head.term,
            state_version: head.state_version,
        };
        if self.is_host() {
            let me = s.host;
            return self.host_action(cx, Reply::Local, me, action_id, payload, expected);
        }
        let largest = self
            .env
            .config
            .frame_limits()
            .max_control_message_bytes()
            .saturating_sub(ENVELOPE_ROOM);
        if payload.len() > largest {
            return cx.event(SessionEvent::ActionRejected {
                action_id,
                reason: ActionRejectReason::PayloadTooLarge,
            });
        }
        self.pending_actions.push(PendingAction {
            action_id,
            payload,
            expected_term: head.term,
            expected_commit_index: head.commit_index,
            expected_state_version: head.state_version,
            next_send: self.now,
            attempts: 0,
        });
        self.send_pending(cx, action_id);
    }

    /// Sends (or resends) one pending action to the host, if linked.
    fn send_pending(&mut self, cx: &mut Cx<'_>, action_id: ActionId) {
        let timeout = self.env.config.action_response_timeout_ms;
        let now = self.now;
        let returning = self.host_is_returning();
        let host_link = self
            .session
            .as_ref()
            .and_then(|s| self.peers.get(&s.host))
            .and_then(|p| p.link);
        let Some(a) = self
            .pending_actions
            .iter_mut()
            .find(|a| a.action_id == action_id)
        else {
            return;
        };
        a.next_send = now.saturating_add(timeout);
        // While electing, retries still go to the old host: if it is alive it
        // answers, and `HostChanged` reroutes them anyway.
        let Some(link) = host_link.filter(|_| self.pending_discard.is_none() && !returning) else {
            return;
        };
        a.attempts += 1;
        let submit = pb::ActionSubmit {
            action_payload: a.payload.clone(),
            expected_term: a.expected_term.get(),
            expected_commit_index: a.expected_commit_index.get(),
            expected_state_version: a.expected_state_version.get(),
        };
        let mut env = self.new_envelope(Body::ActionSubmit(submit));
        env.action_id = Some(action_id.as_bytes().to_vec());
        self.send_env(cx, link, &env);
    }

    /// Resends every pending action whose response is overdue.
    pub(super) fn tick_actions(&mut self, cx: &mut Cx<'_>) {
        let now = self.now;
        let due: Vec<ActionId> = self
            .pending_actions
            .iter()
            .filter(|a| a.next_send <= now)
            .map(|a| a.action_id)
            .collect();
        for id in due {
            self.send_pending(cx, id);
        }
    }

    /// After a host change: send every pending action to the new host now.
    pub(super) fn reroute_pending(&mut self, cx: &mut Cx<'_>) {
        let ids: Vec<ActionId> = self.pending_actions.iter().map(|a| a.action_id).collect();
        for id in ids {
            self.send_pending(cx, id);
        }
    }

    /// A new host runs the actions it had pending as a client itself.
    pub(super) fn host_run_pending(&mut self, cx: &mut Cx<'_>) {
        let Some(me) = self.my_peer_id() else { return };
        for a in std::mem::take(&mut self.pending_actions) {
            let expected = Expected {
                term: a.expected_term,
                state_version: a.expected_state_version,
            };
            if let Some(commit_index) = self
                .session
                .as_ref()
                .and_then(|s| s.chain.action_commit(a.action_id))
            {
                cx.event(SessionEvent::ActionCommitted {
                    action_id: a.action_id,
                    commit_index,
                });
                continue;
            }
            self.host_action(cx, Reply::Local, me, a.action_id, a.payload, expected);
        }
    }

    /// Resolves pending actions committed in `metas` (newly adopted commits).
    pub(super) fn resolve_committed(&mut self, cx: &mut Cx<'_>, from: CommitIndex) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let done: Vec<(ActionId, CommitIndex)> = s
            .chain
            .since(from)
            .iter()
            .filter_map(|m| m.committed_action_id.map(|a| (a, m.commit_index)))
            .filter(|(a, _)| self.pending_actions.iter().any(|p| p.action_id == *a))
            .collect();
        for (action_id, commit_index) in done {
            self.pending_actions.retain(|p| p.action_id != action_id);
            cx.event(SessionEvent::ActionCommitted {
                action_id,
                commit_index,
            });
        }
    }

    /// Fails every pending action; the session is over for this device.
    pub(super) fn abandon_actions(&mut self, cx: &mut Cx<'_>) {
        for a in std::mem::take(&mut self.pending_actions) {
            cx.event(SessionEvent::ActionRejected {
                action_id: a.action_id,
                reason: ActionRejectReason::SessionEnded,
            });
        }
    }

    pub(super) fn on_action_reject(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        env: &pb::Envelope,
        r: pb::ActionReject,
    ) {
        let from_host = self.link_is_host(link);
        let id = env
            .action_id
            .as_deref()
            .and_then(|b| ActionId::try_from_slice(b).ok());
        let (Some(action_id), Some(reason), true) = (id, reject_from_pb(&r), from_host) else {
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "action reject not from the host or malformed",
            });
        };
        if reason == ActionRejectReason::NotAuthority {
            // The peer we took for the host no longer is (it restarted, or
            // lost an election). Keep the action; `HostChanged` reroutes it.
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "action refused by a non-host; kept pending",
            });
        }
        let before = self.pending_actions.len();
        self.pending_actions.retain(|p| p.action_id != action_id);
        if self.pending_actions.len() == before {
            // Already resolved, e.g. a reject that crossed a retry.
            return;
        }
        cx.event(SessionEvent::ActionRejected { action_id, reason });
    }

    /// Whether `link` is bound to the current host.
    pub(super) fn link_is_host(&self, link: LinkId) -> bool {
        self.links
            .get(&link)
            .and_then(|l| l.bound)
            .zip(self.session.as_ref().map(|s| s.host))
            .is_some_and(|(b, h)| b == h)
    }

    // ---- host side ----

    pub(super) fn on_action_submit(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        env: &pb::Envelope,
        a: pb::ActionSubmit,
    ) {
        let Some(sender) = self.links.get(&link).and_then(|l| l.bound) else {
            return;
        };
        let Some(action_id) = env
            .action_id
            .as_deref()
            .and_then(|b| ActionId::try_from_slice(b).ok())
        else {
            return self.violation(
                cx,
                link,
                pb::ErrorCode::Malformed,
                "action without action_id",
            );
        };
        let reply = Reply::Link(link);
        // Spec §25.2: steps 1–3 (protocol, session, binding, term) already passed.
        if !self.is_host() {
            return self.send_action_reject(cx, reply, action_id, ActionRejectReason::NotAuthority);
        }
        if !self.may_commit() {
            // Handing over: the sender re-sends to the new host after `HostChanged`.
            return cx.diag(Diagnostic::UnexpectedMessage {
                link,
                detail: "action during host transfer",
            });
        }
        let Some(s) = self.session.as_ref() else {
            return;
        };
        // 4. Active membership.
        if !s.roster.is_active(sender) {
            return self.send_action_reject(cx, reply, action_id, ActionRejectReason::NotAMember);
        }
        // 5. Payload size.
        if a.action_payload.len() > self.env.config.max_action_payload {
            return self.send_action_reject(
                cx,
                reply,
                action_id,
                ActionRejectReason::PayloadTooLarge,
            );
        }
        // 6. Already committed: tell the sender, never call the game again (§25.4).
        if s.chain.action_commit(action_id).is_some() {
            let from = CommitIndex::new(env.commit_index.unwrap_or(0).saturating_add(1));
            return self.send_sync_response(cx, link, sender, from);
        }
        let expected = Expected {
            term: Term::new(a.expected_term),
            state_version: StateVersion::new(a.expected_state_version),
        };
        self.host_action(cx, reply, sender, action_id, a.action_payload, expected);
    }

    /// Spec §25.2 step 7 onwards, then §25.3.
    fn host_action(
        &mut self,
        cx: &mut Cx<'_>,
        reply: Reply,
        actor: PeerId,
        action_id: ActionId,
        payload: Vec<u8>,
        expected: Expected,
    ) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        // 7. Action context (C-8, refined by M6 D10): the state the submitter
        // saw must still be the head state, produced no later than its term.
        let head = s.chain.head();
        let produced_in = s
            .chain
            .metas()
            .iter()
            .rev()
            .find(|m| {
                matches!(
                    m.commit_kind,
                    CommitKind::GameAction | CommitKind::InitialState
                )
            })
            .map_or(head.term, |m| m.term);
        let stale = expected.state_version != head.state_version || produced_in > expected.term;
        if stale && self.env.config.stale_action_policy == StaleActionPolicy::Reject {
            return self.send_action_reject(cx, reply, action_id, ActionRejectReason::StaleContext);
        }
        let Some(auth) = s.auth_state.clone() else {
            return;
        };
        let roster = s.roster.clone();
        let new_state = match cx.game.validate_and_apply(actor, &payload, &auth) {
            ActionOutcome::Rejected { reason_code } => {
                let reason = ActionRejectReason::GameRules { code: reason_code };
                return self.send_action_reject(cx, reply, action_id, reason);
            }
            ActionOutcome::Accepted { new_state, .. } => new_state,
        };
        if new_state.len() > self.env.config.max_state_payload {
            cx.diag(Diagnostic::GameStateTooLarge {
                size: new_state.len(),
            });
            let reason = ActionRejectReason::GameRules { code: 0 };
            return self.send_action_reject(cx, reply, action_id, reason);
        }
        let commit = NewCommit {
            kind: CommitKind::GameAction,
            roster,
            auth: new_state,
            affected: None,
            action: Some(action_id),
        };
        let Some((meta, _)) = self.host_commit(cx, commit, None) else {
            let reason = ActionRejectReason::GameRules { code: 0 };
            return self.send_action_reject(cx, reply, action_id, reason);
        };
        self.announce_head(cx);
        if let Reply::Local = reply {
            cx.event(SessionEvent::ActionCommitted {
                action_id,
                commit_index: meta.commit_index,
            });
        }
    }

    fn send_action_reject(
        &mut self,
        cx: &mut Cx<'_>,
        reply: Reply,
        action_id: ActionId,
        reason: ActionRejectReason,
    ) {
        match reply {
            Reply::Local => cx.event(SessionEvent::ActionRejected { action_id, reason }),
            Reply::Link(link) => {
                let (r, code) = reject_to_pb(reason);
                let body = Body::ActionReject(pb::ActionReject {
                    reason: r as i32,
                    game_reason_code: code,
                });
                let mut env = self.new_envelope(body);
                env.action_id = Some(action_id.as_bytes().to_vec());
                self.send_env(cx, link, &env);
            }
        }
    }
}
