//! One session, from the page's side.

use tokio::sync::Mutex;
use turnnet_core::game::{ActionOutcome, GameAdapter};
use turnnet_core::ids::{CommitIndex, PeerId, StateVersion};
use turnnet_core::membership::MemberStatus;
use turnnet_core::session::{Command, PeerConnectivity, SessionEvent};
use turnnet_core::state::StateRepresentation;
use turnnet_iroh::SessionHandle;
use turnnet_iroh::handle::{SessionControl, SessionDiagnostics, SessionEvents};
use wasm_bindgen::prelude::*;

use crate::error::closed;

/// Only the host asks a game for its rules, and a page never hosts (P-2).
#[derive(Debug)]
pub(crate) struct MemberGame;

impl GameAdapter for MemberGame {
    fn validate_and_apply(&mut self, _: PeerId, _: &[u8], _: &[u8]) -> ActionOutcome {
        ActionOutcome::Rejected { reason_code: 0 }
    }
    fn on_state_committed(&mut self, _: &StateRepresentation, _: StateVersion, _: CommitIndex) {}
    fn on_session_event(&mut self, _: &SessionEvent) {}
}

#[wasm_bindgen]
#[derive(Debug)]
pub struct Session {
    control: SessionControl,
    events: Mutex<SessionEvents>,
    diagnostics: Mutex<SessionDiagnostics>,
}

impl Session {
    pub(crate) fn new(h: SessionHandle) -> Self {
        let (control, events, diagnostics) = h.into_parts();
        Self {
            control,
            events: Mutex::new(events),
            diagnostics: Mutex::new(diagnostics),
        }
    }

    fn send(&self, c: Command) -> Result<(), JsValue> {
        self.control.command(c).map_err(closed)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[wasm_bindgen]
impl Session {
    /// The session now, as JSON, without the game state. Members who left
    /// are not listed; the rest are in join order.
    pub fn snapshot(&self) -> String {
        let s = self.control.snapshot();
        let peers: Vec<String> = s
            .peers
            .iter()
            .filter(|p| p.status == MemberStatus::Active)
            .map(|p| {
                format!(
                    r#"{{"id":"{}","me":{},"host":{},"connected":{}}}"#,
                    hex(p.peer_id.as_bytes()),
                    Some(p.peer_id) == s.my_peer_id,
                    Some(p.peer_id) == s.host,
                    p.connectivity == Some(PeerConnectivity::Connected),
                )
            })
            .collect();
        let paths: Vec<String> = s
            .paths
            .iter()
            .map(|p| format!(r#""{:?}""#, p.path))
            .collect();
        let info = s.info.as_ref();
        format!(
            r#"{{"state":"{:?}","commit":{},"hash":"{}","maxPlayers":{},"paths":[{}],"peers":[{}]}}"#,
            s.state,
            info.map_or(0, |i| i.commit_index.get()),
            info.map_or_else(String::new, |i| hex(i.commit_hash.as_bytes())),
            info.map_or(0, |i| i.max_players),
            paths.join(","),
            peers.join(",")
        )
    }

    /// The game state this player may see; `undefined` before the join.
    #[wasm_bindgen(js_name = headState)]
    pub fn head_state(&self) -> Option<Vec<u8>> {
        self.control.snapshot().head_state.map(|r| r.public_state)
    }

    /// The next event; `undefined` once the session has stopped.
    #[wasm_bindgen(js_name = nextEvent)]
    pub async fn next_event(&self) -> Option<String> {
        let e = self.events.lock().await.next().await?;
        Some(format!("{e:?}"))
    }

    /// The next diagnostic; `undefined` once the session has stopped.
    #[wasm_bindgen(js_name = nextDiagnostic)]
    pub async fn next_diagnostic(&self) -> Option<String> {
        let d = self.diagnostics.lock().await.next().await?;
        Some(format!("{d:?}"))
    }

    #[wasm_bindgen(js_name = submitAction)]
    pub fn submit_action(&self, payload: Vec<u8>) -> Result<(), JsValue> {
        self.send(Command::SubmitAction {
            payload,
            action_id: None,
        })
    }

    /// Leaves the game for good; the session then ends here.
    pub fn leave(&self) -> Result<(), JsValue> {
        self.send(Command::Leave)
    }
}
