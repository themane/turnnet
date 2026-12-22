//! What the app holds for a running session (plan P-1).

use tokio::sync::{mpsc, oneshot, watch};
use turnnet_core::ids::PeerId;
use turnnet_core::session::{
    Command, ConnectPurpose, Diagnostic, Lifecycle, LinkId, PeerView, SessionEvent, SessionInfo,
    SessionState,
};

use crate::runtime::DialError;
use turnnet_core::state::StateRepresentation;

/// The session's driver has stopped; commands go nowhere.
#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
#[error("the session has stopped")]
pub struct SessionClosed;

/// Developer diagnostics: the core's and the runtime's own. They carry no
/// game state, secrets, addresses or full ids (ids print as short prefixes),
/// so they are safe to log (Spec §53).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RuntimeDiagnostic {
    Core(Diagnostic),
    /// A dial the core asked for failed (the core retries on its own).
    DialFailed {
        purpose: ConnectPurpose,
        error: DialError,
    },
    /// A link went down, and why. `peer` is set for a member's link.
    LinkLost {
        link: LinkId,
        peer: Option<PeerId>,
        cause: LinkLoss,
    },
    /// A link's outbound queue went over its limit; the link was dropped (D-8).
    LinkOverflow {
        link: LinkId,
    },
    /// The transport path to a member changed. A transport event only: it
    /// never changes host, membership or game state (Decisions IROH-009).
    PathChanged {
        peer_id: PeerId,
        from: PathKind,
        to: PathKind,
    },
    /// mDNS could not start on this device (no multicast-capable interface,
    /// or the system refused the socket), or the runtime serves the Internet
    /// profile, which has no LAN discovery. `advertising`: it was for
    /// publishing a hosted session, else for discovering. The session goes
    /// on; joining by invite still works (LAN-005, LAN-006).
    MdnsUnavailable {
        advertising: bool,
    },
    /// Internet profile: `CreateInvite` waited
    /// `InternetConfig::invite_ready_timeout_ms` and this device still had no
    /// home relay, so no invite was made (IROH-011, plan P-2). An invite
    /// without a relay would usually fail across NATs. `has_direct_addrs`:
    /// the device does have network addresses (the relays are unreachable,
    /// often a firewall), else it has no network at all. Try again later.
    InviteNotReady {
        has_direct_addrs: bool,
    },
    /// TurnNet endpoints were seen on mDNS, but for
    /// [`crate::discovery::ISOLATION_WINDOW`] every probe to them got no
    /// answer at all. Typical of a Wi-Fi that isolates its clients or a
    /// firewall that lets multicast through but not QUIC. Reported once per
    /// discovery; join by invite instead (LAN-005, LAN-006).
    LanIsolationSuspected {
        endpoints_seen: usize,
        probes_timed_out: u32,
    },
}

/// Why a link went down (Spec §53.1, "QUIC connection closed").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkLoss {
    /// The remote closed it with a TurnNet close code (protocol.md §5.3);
    /// `0` is a normal close.
    ClosedByPeer { code: u32 },
    /// The remote finished its control stream.
    StreamFinished,
    /// Nothing heard for the QUIC idle timeout (30 s): the device or the
    /// network went away.
    TimedOut,
    /// The remote's QUIC stack reset the connection or the stream (often a
    /// restarted process).
    Reset,
    /// This side closed it.
    LocallyClosed,
    /// Any other QUIC or transport failure.
    Transport,
}

/// The transport path a link uses now (Spec §45.1). Path state is separate
/// from session state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PathKind {
    /// A direct IP path: on the local network, or across the Internet after
    /// hole punching.
    Direct,
    /// Through a relay (Internet profile only; never in Local LAN).
    Relayed,
    /// The connection has no usable path right now (it may come back).
    NoPath,
}

/// The path to one linked member.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PeerPath {
    pub peer_id: PeerId,
    pub path: PathKind,
    /// Round-trip time of the selected path, when known.
    pub rtt_ms: Option<u32>,
}

/// The session as of the driver's last step.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Snapshot {
    pub state: SessionState,
    pub info: Option<SessionInfo>,
    pub peers: Vec<PeerView>,
    pub host: Option<PeerId>,
    pub my_peer_id: Option<PeerId>,
    /// The head representation this device holds. Its `Debug` shows only
    /// lengths (raw game state stays out of logs).
    pub head_state: Option<StateRepresentation>,
    /// The transport path to each linked member, in roster order.
    pub paths: Vec<PeerPath>,
}

pub(crate) enum Request {
    Command(Command),
    ExportBlob(oneshot::Sender<Option<Vec<u8>>>),
    ExportResume(oneshot::Sender<Option<Vec<u8>>>),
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
            Self::ExportResume(_) => f.write_str("ExportResume"),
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

    /// The host's resume blob for continuing a dropped game in a new session
    /// (Decisions RES-001); `None` unless this device is the current host.
    /// Export it before ending the session, then decode it with
    /// `ResumedGame::decode` and pass `create_options` to `create_session`.
    pub async fn export_resume_blob(&self) -> Result<Option<Vec<u8>>, SessionClosed> {
        let (tx, rx) = oneshot::channel();
        self.requests
            .send(Request::ExportResume(tx))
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

/// The command side of a running session, split from its event streams
/// ([`SessionHandle::into_parts`]) so one task can wait for events while
/// another sends commands (Phase 5–6 plan P-2: the Kotlin bindings).
/// Clones share the session; the session stops like a process death once
/// every clone is dropped, as with [`SessionHandle`].
#[derive(Clone, Debug)]
pub struct SessionControl {
    requests: mpsc::UnboundedSender<Request>,
    snapshot: watch::Receiver<Snapshot>,
    stopped: watch::Receiver<bool>,
}

/// The session's events, split from its handle ([`SessionHandle::into_parts`]).
#[derive(Debug)]
pub struct SessionEvents(mpsc::UnboundedReceiver<SessionEvent>);

/// The session's diagnostics, split from its handle ([`SessionHandle::into_parts`]).
#[derive(Debug)]
pub struct SessionDiagnostics(mpsc::UnboundedReceiver<RuntimeDiagnostic>);

impl SessionHandle {
    /// Splits the handle into its command side and its two streams. Nothing
    /// is lost: events and diagnostics already queued stay in the streams.
    pub fn into_parts(self) -> (SessionControl, SessionEvents, SessionDiagnostics) {
        (
            SessionControl {
                requests: self.requests,
                snapshot: self.snapshot,
                stopped: self.stopped,
            },
            SessionEvents(self.events),
            SessionDiagnostics(self.diagnostics),
        )
    }
}

impl SessionControl {
    /// As [`SessionHandle::command`].
    pub fn command(&self, c: Command) -> Result<(), SessionClosed> {
        self.requests
            .send(Request::Command(c))
            .map_err(|_| SessionClosed)
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.borrow().clone()
    }

    /// A receiver that sees every later snapshot change.
    pub fn watch_snapshot(&self) -> watch::Receiver<Snapshot> {
        self.snapshot.clone()
    }

    /// As [`SessionHandle::export_recovery_blob`].
    pub async fn export_recovery_blob(&self) -> Result<Option<Vec<u8>>, SessionClosed> {
        let (tx, rx) = oneshot::channel();
        self.requests
            .send(Request::ExportBlob(tx))
            .map_err(|_| SessionClosed)?;
        rx.await.map_err(|_| SessionClosed)
    }

    /// As [`SessionHandle::export_resume_blob`].
    pub async fn export_resume_blob(&self) -> Result<Option<Vec<u8>>, SessionClosed> {
        let (tx, rx) = oneshot::channel();
        self.requests
            .send(Request::ExportResume(tx))
            .map_err(|_| SessionClosed)?;
        rx.await.map_err(|_| SessionClosed)
    }

    pub fn is_stopped(&self) -> bool {
        *self.stopped.borrow()
    }

    /// Waits until the driver stops.
    pub async fn stopped(&self) {
        let mut s = self.stopped.clone();
        let _ = s.wait_for(|s| *s).await;
    }

    /// Stops the session like a process death (links dropped, no goodbye)
    /// and waits for the driver to exit. Other clones see it stopped.
    pub async fn abort(&self) {
        let _ = self.requests.send(Request::Abort);
        self.stopped().await;
    }
}

impl SessionEvents {
    /// As [`SessionHandle::next_event`]. Cancel-safe.
    pub async fn next(&mut self) -> Option<SessionEvent> {
        self.0.recv().await
    }

    pub fn try_next(&mut self) -> Option<SessionEvent> {
        self.0.try_recv().ok()
    }
}

impl SessionDiagnostics {
    /// As [`SessionHandle::next_diagnostic`]. Cancel-safe.
    pub async fn next(&mut self) -> Option<RuntimeDiagnostic> {
        self.0.recv().await
    }

    pub fn try_next(&mut self) -> Option<RuntimeDiagnostic> {
        self.0.try_recv().ok()
    }
}
