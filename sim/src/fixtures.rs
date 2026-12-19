//! Test game adapters.

use turnnet_core::game::{ActionOutcome, GameAdapter};
use turnnet_core::ids::{CommitIndex, PeerId, StateVersion};
use turnnet_core::session::SessionEvent;
use turnnet_core::state::StateRepresentation;

/// Reason codes the fixture rules reject with.
pub mod reason {
    /// `Rules::RejectAll`.
    pub const REJECT_ALL: u32 = 1;
    /// Counter: the payload is not a single non-zero byte.
    pub const BAD_MOVE: u32 = 2;
    /// Alternating: the same player moved last.
    pub const NOT_YOUR_TURN: u32 = 7;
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
        ActionOutcome::Accepted {
            new_state: c.encode(),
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
    }

    fn on_session_event(&mut self, event: &SessionEvent) {
        self.events.push(event.clone());
    }
}
