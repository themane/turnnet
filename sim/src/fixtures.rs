//! Test game adapters.

use turnnet_core::game::{ActionOutcome, GameAdapter};
use turnnet_core::ids::{CommitIndex, PeerId, StateVersion};
use turnnet_core::session::SessionEvent;
use turnnet_core::state::StateRepresentation;

/// Records everything the core tells it. Its rules accept nothing yet (actions
/// arrive in milestone M4).
#[derive(Debug, Default)]
pub struct RecordingGame {
    pub events: Vec<SessionEvent>,
    /// Every committed head the adapter was shown, in order.
    pub commits: Vec<(CommitIndex, StateVersion, Vec<u8>)>,
}

impl GameAdapter for RecordingGame {
    fn validate_and_apply(&mut self, _: PeerId, _: &[u8], _: &[u8]) -> ActionOutcome {
        ActionOutcome::Rejected { reason_code: 1 }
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
