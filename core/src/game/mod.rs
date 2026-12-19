//! The game-facing trait (plan §4.4).
//!
//! The core calls the adapter only from inside `SessionCore::handle`. Never
//! call back into the core from these methods.

use crate::ids::{CommitIndex, PeerId, StateVersion};
use crate::session::SessionEvent;
use crate::state::StateRepresentation;

/// Result of validating one action against the authoritative state.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ActionOutcome {
    Accepted {
        new_state: Vec<u8>,
        /// Optional app-defined event payload for observers. Not delivered to
        /// other devices yet: under a hidden-information policy it would need
        /// per-peer shaping like the state itself (deferred past M5, D1).
        event: Option<Vec<u8>>,
    },
    /// App-owned code; `0` is reserved.
    Rejected { reason_code: u32 },
}

pub trait GameAdapter {
    /// Runs only on the current host and must be a pure function of its inputs.
    fn validate_and_apply(&mut self, actor: PeerId, action: &[u8], state: &[u8]) -> ActionOutcome;

    /// Runs on every device, host included, after each commit becomes the head
    /// (including the initial commit and the state received when joining).
    fn on_state_committed(
        &mut self,
        visible: &StateRepresentation,
        state_version: StateVersion,
        commit_index: CommitIndex,
    );

    fn on_session_event(&mut self, event: &SessionEvent);
}

/// An adapter that accepts nothing and ignores everything. For tests and for
/// nodes that only observe.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullGame;

impl GameAdapter for NullGame {
    fn validate_and_apply(&mut self, _: PeerId, _: &[u8], _: &[u8]) -> ActionOutcome {
        ActionOutcome::Rejected { reason_code: 1 }
    }
    fn on_state_committed(&mut self, _: &StateRepresentation, _: StateVersion, _: CommitIndex) {}
    fn on_session_event(&mut self, _: &SessionEvent) {}
}
