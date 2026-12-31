//! Test game adapters.

use turnnet_core::game::{ActionOutcome, GameAdapter};
use turnnet_core::ids::{CommitIndex, PeerId, StateVersion};
use turnnet_core::session::SessionEvent;
use turnnet_core::state::{RepresentationKind, StateRepresentation};
use turnnet_core::visibility::{
    CommitContext, JoinOnlyPolicy, ReconstructError, StateReplicationPolicy, TrustedFullReplication,
};

/// Reason codes the fixture rules reject with.
pub mod reason {
    /// `Rules::RejectAll`.
    pub const REJECT_ALL: u32 = 1;
    /// Counter: the payload is not a single non-zero byte.
    pub const BAD_MOVE: u32 = 2;
    /// Alternating: the same player moved last.
    pub const NOT_YOUR_TURN: u32 = 7;
    /// Hidden cards: the card is empty or longer than [`super::MAX_CARD`].
    pub const BAD_CARD: u32 = 3;
}

/// Which game the adapter plays. Every rule set is a pure function of
/// `(actor, action, state)`, as `GameAdapter::validate_and_apply` requires.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Rules {
    /// Accepts nothing.
    RejectAll,
    /// `CounterGame`: anyone may add `n` with the one-byte payload `[n]`, `n > 0`.
    #[default]
    Counter,
    /// `TurnGame`: like `Counter`, but nobody may move twice in a row.
    Alternating,
    /// `HiddenCardGame`: the payload is a card the actor draws into its hidden
    /// hand. Pair it with [`PublicPrivatePolicy`].
    HiddenCards,
    /// `Counter`, with every new state padded to this many bytes, for
    /// large-state tests (state transfer streams, plan P-4). The counter
    /// still reads from the first 24 bytes.
    PaddedCounter(u32),
}

/// A counter state: 8-byte big-endian value, then the last mover's id (if any).
/// Anything else (such as the sessions' initial `b"init"`) reads as zero.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Counter {
    pub value: u64,
    pub last: Option<PeerId>,
}

impl Counter {
    pub fn decode(state: &[u8]) -> Self {
        let value = state
            .get(..8)
            .and_then(|b| <[u8; 8]>::try_from(b).ok())
            .map_or(0, u64::from_be_bytes);
        let last = state
            .get(8..24)
            .and_then(|b| PeerId::try_from_slice(b).ok());
        Self { value, last }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.value.to_be_bytes().to_vec();
        if let Some(p) = self.last {
            out.extend_from_slice(p.as_bytes());
        }
        out
    }
}

/// Records everything the core tells it, and plays [`Rules`].
#[derive(Debug, Default)]
pub struct RecordingGame {
    pub rules: Rules,
    /// How often the core asked the rules to validate an action.
    pub validate_calls: u64,
    pub events: Vec<SessionEvent>,
    /// Every committed head the adapter was shown, in order.
    pub commits: Vec<(CommitIndex, StateVersion, Vec<u8>)>,
    /// The full representation of each head in `commits`.
    pub representations: Vec<StateRepresentation>,
}

impl RecordingGame {
    pub fn with_rules(rules: Rules) -> Self {
        Self {
            rules,
            ..Self::default()
        }
    }
}

impl GameAdapter for RecordingGame {
    fn validate_and_apply(&mut self, actor: PeerId, action: &[u8], state: &[u8]) -> ActionOutcome {
        self.validate_calls += 1;
        if self.rules == Rules::HiddenCards {
            if action.is_empty() || action.len() > MAX_CARD {
                return ActionOutcome::Rejected {
                    reason_code: reason::BAD_CARD,
                };
            }
            let mut h = HiddenCards::decode(state);
            h.moves += 1;
            h.hands.entry(actor).or_default().push(action.to_vec());
            return ActionOutcome::Accepted {
                new_state: h.encode(),
                event: None,
            };
        }
        let step = match (self.rules, action) {
            (Rules::RejectAll, _) => {
                return ActionOutcome::Rejected {
                    reason_code: reason::REJECT_ALL,
                };
            }
            (_, [n]) if *n > 0 => u64::from(*n),
            _ => {
                return ActionOutcome::Rejected {
                    reason_code: reason::BAD_MOVE,
                };
            }
        };
        let mut c = Counter::decode(state);
        if self.rules == Rules::Alternating && c.last == Some(actor) {
            return ActionOutcome::Rejected {
                reason_code: reason::NOT_YOUR_TURN,
            };
        }
        c.value += step;
        c.last = Some(actor);
        let mut new_state = c.encode();
        if let Rules::PaddedCounter(n) = self.rules {
            // Varies with the value, so each state is different.
            let fill = (c.value % 251) as u8;
            new_state.resize((n as usize).max(new_state.len()), fill);
        }
        ActionOutcome::Accepted {
            new_state,
            event: None,
        }
    }

    fn on_state_committed(
        &mut self,
        visible: &StateRepresentation,
        state_version: StateVersion,
        commit_index: CommitIndex,
    ) {
        self.commits
            .push((commit_index, state_version, visible.public_state.clone()));
        self.representations.push(visible.clone());
    }

    fn on_session_event(&mut self, event: &SessionEvent) {
        self.events.push(event.clone());
    }
}

// ---- hidden information (plan §4.4, tests 28–30) ----

/// Longest card [`Rules::HiddenCards`] accepts.
pub const MAX_CARD: usize = 32;

/// `HiddenCardGame` state: a move count and each player's hand. Every card is
/// app bytes, so tests can draw unique markers and look for them in frames.
///
/// Encoding: `moves:u64 ‖ count:u32 ‖ (peer_id ‖ cards:u32 ‖ (len:u8 ‖ card)*)*`,
/// players ascending. Anything else (such as the initial `b"init"`) is empty.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct HiddenCards {
    pub moves: u64,
    pub hands: std::collections::BTreeMap<PeerId, Vec<Vec<u8>>>,
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if b.len() < n {
        return None;
    }
    let (head, rest) = b.split_at(n);
    *b = rest;
    Some(head)
}

fn take_u32(b: &mut &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(take(b, 4)?.try_into().ok()?))
}

impl HiddenCards {
    pub fn decode(state: &[u8]) -> Self {
        Self::try_decode(state).unwrap_or_default()
    }

    fn try_decode(mut b: &[u8]) -> Option<Self> {
        let b = &mut b;
        let moves = u64::from_be_bytes(take(b, 8)?.try_into().ok()?);
        let mut hands = std::collections::BTreeMap::new();
        for _ in 0..take_u32(b)? {
            let peer = PeerId::try_from_slice(take(b, 16)?).ok()?;
            let mut cards = Vec::new();
            for _ in 0..take_u32(b)? {
                let len = usize::from(*take(b, 1)?.first()?);
                cards.push(take(b, len)?.to_vec());
            }
            hands.insert(peer, cards);
        }
        b.is_empty().then_some(Self { moves, hands })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.moves.to_be_bytes().to_vec();
        out.extend_from_slice(&(self.hands.len() as u32).to_be_bytes());
        for (peer, cards) in &self.hands {
            out.extend_from_slice(peer.as_bytes());
            out.extend_from_slice(&(cards.len() as u32).to_be_bytes());
            for c in cards {
                out.push(c.len() as u8);
                out.extend_from_slice(c);
            }
        }
        out
    }

    /// What everyone sees: `moves:u64 ‖ count:u32 ‖ (peer_id ‖ hand_size:u32)*`.
    pub fn public(&self) -> Vec<u8> {
        let mut out = self.moves.to_be_bytes().to_vec();
        out.extend_from_slice(&(self.hands.len() as u32).to_be_bytes());
        for (peer, cards) in &self.hands {
            out.extend_from_slice(peer.as_bytes());
            out.extend_from_slice(&(cards.len() as u32).to_be_bytes());
        }
        out
    }

    /// One player's hand, as that player receives it: `(len:u8 ‖ card)*`.
    pub fn hand(&self, peer: PeerId) -> Vec<u8> {
        let mut out = Vec::new();
        for c in self.hands.get(&peer).into_iter().flatten() {
            out.push(c.len() as u8);
            out.extend_from_slice(c);
        }
        out
    }
}

/// Policy id of [`PublicPrivatePolicy`] ("HDN1").
pub const PUBLIC_PRIVATE_POLICY_ID: u32 = 0x4844_4E31;

/// Public state for all, each player's own hand as private state, and the
/// full state as (plaintext, D4) recovery material for `backups` active
/// members by join order, after skipping the first `skip`. Those members, and
/// only those, are migration-eligible.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PublicPrivatePolicy {
    pub backups: usize,
    /// Active members (by join order) passed over before the backups start.
    pub skip: usize,
    /// A broken policy: claims every member is eligible while still giving
    /// recovery material only to the backups.
    pub overclaim: bool,
    /// Count only members who can host (`CommitContext::host_capable_peers`),
    /// so a browser player does not use up a backup's place.
    pub among_capable: bool,
}

impl PublicPrivatePolicy {
    pub const fn with_backups(backups: usize) -> Self {
        Self {
            backups,
            skip: 0,
            overclaim: false,
            among_capable: false,
        }
    }

    /// The first `backups` members who can host.
    pub const fn capable_backups(backups: usize) -> Self {
        Self {
            backups,
            skip: 0,
            overclaim: false,
            among_capable: true,
        }
    }

    /// Backups start after the first `skip` active members.
    pub const fn skipping(skip: usize, backups: usize) -> Self {
        Self {
            backups,
            skip,
            overclaim: false,
            among_capable: false,
        }
    }

    fn is_backup(&self, peer: PeerId, ctx: &CommitContext) -> bool {
        let from = if self.among_capable {
            &ctx.host_capable_peers
        } else {
            &ctx.active_peers
        };
        from.iter()
            .position(|p| *p == peer)
            .is_some_and(|i| i >= self.skip && i < self.skip + self.backups)
    }
}

impl StateReplicationPolicy for PublicPrivatePolicy {
    fn policy_id(&self) -> u32 {
        PUBLIC_PRIVATE_POLICY_ID
    }

    fn representation_kind(&self) -> RepresentationKind {
        RepresentationKind::PublicPrivate
    }

    fn build_public_state(&self, auth: &[u8], _: &CommitContext) -> Vec<u8> {
        HiddenCards::decode(auth).public()
    }

    fn build_private_state_for(
        &self,
        peer: PeerId,
        auth: &[u8],
        _: &CommitContext,
    ) -> Option<Vec<u8>> {
        Some(HiddenCards::decode(auth).hand(peer))
    }

    fn build_recovery_material_for(
        &self,
        peer: PeerId,
        auth: &[u8],
        ctx: &CommitContext,
    ) -> Option<Vec<u8>> {
        self.is_backup(peer, ctx).then(|| auth.to_vec())
    }

    fn migration_capability_for(&self, peer: PeerId, ctx: &CommitContext) -> bool {
        self.overclaim || self.is_backup(peer, ctx)
    }

    fn reconstruct_authoritative_state(
        &self,
        rep: &StateRepresentation,
        _: &CommitContext,
    ) -> Result<Vec<u8>, ReconstructError> {
        if rep.kind != RepresentationKind::PublicPrivate {
            return Err(ReconstructError::WrongKind);
        }
        rep.recovery_material
            .clone()
            .ok_or(ReconstructError::Insufficient)
    }
}

/// Which replication policy a simulated node runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SimPolicy {
    #[default]
    TrustedFull,
    PublicPrivate(PublicPrivatePolicy),
    /// A browser player's: the policy's id and kind only.
    JoinOnly(JoinOnlyPolicy),
}

impl SimPolicy {
    pub fn boxed(self) -> Box<dyn StateReplicationPolicy + Send> {
        match self {
            Self::TrustedFull => Box::new(TrustedFullReplication),
            Self::PublicPrivate(p) => Box::new(p),
            Self::JoinOnly(p) => Box::new(p),
        }
    }
}
