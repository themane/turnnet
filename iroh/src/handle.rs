//! What the app holds for a running session (plan P-1).

use tokio::sync::{mpsc, oneshot, watch};
use turnnet_core::ids::PeerId;
use turnnet_core::session::{
    Command, Diagnostic, Lifecycle, LinkId, PeerView, SessionEvent, SessionInfo, SessionState,
};
use turnnet_core::state::StateRepresentation;

/// The session's driver has stopped; commands go nowhere.
#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
#[error("the session has stopped")]
pub struct SessionClosed;

/// Developer diagnostics: the core's and the runtime's own. Never game data.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RuntimeDiagnostic {
    Core(Diagnostic),
    /// A dial the core asked for failed (the core retries on its own).
    DialFailed {
        reason: String,
    },
    /// A link's outbound queue went over its limit; the link was dropped (D-8).
    LinkOverflow {
        link: LinkId,
    },
}

/// The session as of the driver's last step.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Snapshot {
    pub state: SessionState,
    pub info: Option<SessionInfo>,
    pub peers: Vec<PeerView>,
    pub host: Option<PeerId>,
    pub my_peer_id: Option<PeerId>,
    /// The head representation this device holds.
    pub head_state: Option<StateRepresentation>,
}

pub(crate) enum Request {
    Command(Command),
    ExportBlob(oneshot::Sender<Option<Vec<u8>>>),
    /// Stop like a process death: links dropped without flushing.
    Abort,
}

/// A running session. Dropping it stops the session like a process death
/// (links dropped, no goodbye); send `Command::Leave` first to leave cleanly.
#[derive(Debug)]
pub struct SessionHandle {
    pub(crate) requests: mpsc::UnboundedSender<Request>,
    pub(crate) events: mpsc::UnboundedReceiver<SessionEvent>,
    pub(crate) diagnostics: mpsc::UnboundedReceiver<RuntimeDiagnostic>,
    pub(crate) snapshot: watch::Receiver<Snapshot>,
    pub(crate) stopped: watch::Receiver<bool>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Command(c) => f.debug_tuple("Command").field(c).finish(),
            Self::ExportBlob(_) => f.write_str("ExportBlob"),
            Self::Abort => f.write_str("Abort"),
        }
    }
}

impl SessionHandle {
    /// Sends a command to the core. Results arrive as events (and, for
    /// refused commands, as `Diagnostic::CommandRejected`).
    pub fn command(&self, c: Command) -> Result<(), SessionClosed> {
        self.requests
            .send(Request::Command(c))
            .map_err(|_| SessionClosed)
    }

    pub fn set_lifecycle(&self, l: Lifecycle) -> Result<(), SessionClosed> {
        self.command(Command::SetLifecycle(l))
    }

    /// The next session event, in the order the core raised them. `None`
    /// once the session has stopped and every event was read. The snapshot
    /// is updated before an event is handed out, so it already reflects it.
    pub async fn next_event(&mut self) -> Option<SessionEvent> {
        self.events.recv().await
    }

    /// An event if one is waiting.
    pub fn try_next_event(&mut self) -> Option<SessionEvent> {
        self.events.try_recv().ok()
    }

    pub async fn next_diagnostic(&mut self) -> Option<RuntimeDiagnostic> {
        self.diagnostics.recv().await
    }

    pub fn try_next_diagnostic(&mut self) -> Option<RuntimeDiagnostic> {
        self.diagnostics.try_recv().ok()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.borrow().clone()
    }

    pub fn state(&self) -> SessionState {
        self.snapshot.borrow().state
    }

    pub fn info(&self) -> Option<SessionInfo> {
        self.snapshot.borrow().info.clone()
    }

    pub fn peers(&self) -> Vec<PeerView> {
        self.snapshot.borrow().peers.clone()
    }

    /// Waits until the snapshot satisfies `f` or the session stops; returns
    /// whether `f` held.
    pub async fn wait_for(&mut self, mut f: impl FnMut(&Snapshot) -> bool) -> bool {
        self.snapshot.wait_for(|s| f(s)).await.is_ok()
    }

    /// The recovery blob to store for a restart; `None` before joining.
    pub async fn export_recovery_blob(&self) -> Result<Option<Vec<u8>>, SessionClosed> {
        let (tx, rx) = oneshot::channel();
        self.requests
            .send(Request::ExportBlob(tx))
            .map_err(|_| SessionClosed)?;
        rx.await.map_err(|_| SessionClosed)
    }

    /// Whether the driver has stopped (session ended, aborted or runtime shut down).
    pub fn is_stopped(&self) -> bool {
        *self.stopped.borrow()
    }

    /// Waits until the driver stops.
    pub async fn stopped(&mut self) {
        let _ = self.stopped.wait_for(|s| *s).await;
    }

    /// Stops the session like a process death and waits for the driver to exit.
    pub async fn abort(mut self) {
        let _ = self.requests.send(Request::Abort);
        self.stopped().await;
    }
}
