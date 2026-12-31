//! One session, from the page's side.

use js_sys::{Array, Uint8Array};
use tokio::sync::{Mutex, watch};
use turnnet_core::game::{ActionOutcome, GameAdapter};
use turnnet_core::ids::{ActionId, CommitIndex, PeerId, StateVersion};
use turnnet_core::session::{Command, Lifecycle, SessionEvent};
use turnnet_core::state::StateRepresentation;
use turnnet_iroh::handle::{SessionControl, SessionDiagnostics, SessionEvents};
use turnnet_iroh::{SessionHandle, Snapshot};
use wasm_bindgen::prelude::*;

use crate::error::{closed, refuse};
use crate::{json, names};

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
    now: watch::Receiver<Snapshot>,
    changes: Mutex<watch::Receiver<Snapshot>>,
    events: Mutex<SessionEvents>,
    diagnostics: Mutex<SessionDiagnostics>,
}

impl Session {
    pub(crate) fn new(h: SessionHandle) -> Self {
        let (control, events, diagnostics) = h.into_parts();
        Self {
            now: control.watch_snapshot(),
            changes: Mutex::new(control.watch_snapshot()),
            control,
            events: Mutex::new(events),
            diagnostics: Mutex::new(diagnostics),
        }
    }

    fn send(&self, c: Command) -> Result<(), JsValue> {
        self.control.command(c).map_err(closed)
    }
}

#[wasm_bindgen]
impl Session {
    /// The session now: `[json]`, and the game state behind it when it is
    /// not the one the page already holds (`known`):
    /// `[json, id, kind, publicState, privateState?]`. Recovery material
    /// never reaches the page.
    pub fn snapshot(&self, known: Option<String>) -> Array {
        let s = self.now.borrow();
        let out = Array::of1(&json::snapshot(&s).into());
        if let Some(r) = &s.head_state {
            let id = json::hex(r.representation_hash.as_bytes());
            if known.as_ref() != Some(&id) {
                out.push(&id.into());
                out.push(&names::representation_kind(r.kind).into());
                out.push(&Uint8Array::from(&r.public_state[..]));
                if let Some(p) = &r.private_state {
                    out.push(&Uint8Array::from(&p[..]));
                }
            }
        }
        out
    }

    /// Waits for the snapshot to change; `false` once the session has stopped.
    #[wasm_bindgen(js_name = snapshotChanged)]
    pub async fn snapshot_changed(&self) -> bool {
        self.changes.lock().await.changed().await.is_ok()
    }

    /// The next event as JSON; `undefined` once the session has stopped.
    #[wasm_bindgen(js_name = nextEvent)]
    pub async fn next_event(&self) -> Option<String> {
        let mut events = self.events.lock().await;
        loop {
            if let Some(e) = json::event(&events.next().await?) {
                return Some(e);
            }
        }
    }

    /// The next diagnostic as JSON; `undefined` once the session has stopped.
    #[wasm_bindgen(js_name = nextDiagnostic)]
    pub async fn next_diagnostic(&self) -> Option<String> {
        let mut diagnostics = self.diagnostics.lock().await;
        loop {
            if let Some(d) = json::diagnostic(&diagnostics.next().await?) {
                return Some(d);
            }
        }
    }

    #[wasm_bindgen(js_name = submitAction)]
    pub fn submit_action(
        &self,
        payload: Vec<u8>,
        action_id: Option<String>,
    ) -> Result<(), JsValue> {
        let action_id = match action_id {
            None => None,
            Some(s) => Some(
                parse_id(&s)
                    .ok_or_else(|| refuse("InvalidId", "an action id is 32 hex characters"))?,
            ),
        };
        self.send(Command::SubmitAction { payload, action_id })
    }

    /// What brings this player back after a reload; `undefined` before the
    /// join and once the session has stopped. Holds the reconnect secret.
    #[wasm_bindgen(js_name = exportSeat)]
    pub async fn export_seat(&self) -> Option<Vec<u8>> {
        self.control.export_recovery_blob().await.ok().flatten()
    }

    /// Stops the session here, without a word to the others.
    pub async fn stop(&self) {
        self.control.abort().await;
    }

    /// Leaves the game for good; the session then ends here.
    pub fn leave(&self) -> Result<(), JsValue> {
        self.send(Command::Leave)
    }

    /// Whether the page is in view. Coming back into view redials at once.
    #[wasm_bindgen(js_name = setVisible)]
    pub fn set_visible(&self, visible: bool) -> Result<(), JsValue> {
        self.send(Command::SetLifecycle(if visible {
            Lifecycle::Foreground
        } else {
            Lifecycle::Background
        }))
    }
}

fn parse_id(s: &str) -> Option<ActionId> {
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut id = [0; 16];
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(ActionId::from_bytes(id))
}
