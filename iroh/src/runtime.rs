//! The TurnNet runtime: one Iroh endpoint per runtime (Decisions IROH-002) and
//! at most one active session on it (plan P-1).
//!
//! In `LOCAL_LAN` the endpoint has relays disabled and no address lookup, so it
//! never needs or contacts the Internet (LAN-002). mDNS discovery runs beside
//! the endpoint, not as its address lookup (LAN-008, `discovery.rs`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::endpoint::{Connection, VarInt, presets};
use iroh::{Endpoint, EndpointId, RelayMode};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use turnnet_core::config::{ClientOptions, CreateSessionOptions, SessionConfig};
use turnnet_core::game::GameAdapter;
use turnnet_core::invite::TurnNetInvite;
use turnnet_core::routes::RouteDescriptor;
use turnnet_core::session::{Command, Env, Input, SessionCore};
use turnnet_core::visibility::StateReplicationPolicy;

use crate::discovery::Lan;
use crate::driver::{Clock, Driver};
use crate::handle::SessionHandle;
use crate::route::{IrohRoute, RouteError};

/// The only ALPN a TurnNet endpoint offers or accepts (Spec §8, Decisions IROH-003).
pub const ALPN: &[u8] = b"turnnet/2";

/// QUIC application close codes used by TurnNet (protocol.md §5.3).
pub mod close_code {
    /// Normal close.
    pub const NORMAL: u32 = 0;
    /// The runtime could not take the connection (no session, queue full,
    /// shutting down, no control stream).
    pub const REFUSED: u32 = 1;
    /// The core closed the link because the remote broke the protocol.
    pub const VIOLATION: u32 = 2;
    /// The core closed the link after a timeout.
    pub const TIMEOUT: u32 = 3;
    /// The link's outbound queue went over its limit (plan D-8).
    pub const OVERFLOW: u32 = 4;
    /// The session stopped without a goodbye (handle dropped or aborted).
    pub const ABORTED: u32 = 5;
}

/// How many accepted connections may wait for the session driver.
pub(crate) const INCOMING_QUEUE: usize = 16;

/// Longest a dial may take. A LAN handshake takes milliseconds; without this a
/// dial to a device that has gone away waits for the 30 s QUIC idle timeout.
/// The core retries dials on its own schedule (REC-009).
pub const DIAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Smallest per-link outbound limit (plan §4.6 `max_pending_outbound_bytes`).
pub const MIN_PENDING_OUTBOUND_BYTES: usize = 4 * 1024 * 1024;

/// Which play profile the runtime serves. Phases 2-3 have Local LAN only.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Profile {
    /// Same Wi-Fi/LAN, no relay, no Internet (Decisions MODE-002).
    #[default]
    LocalLan,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RuntimeConfig {
    pub profile: Profile,
    /// Socket to bind. `None`: every IPv4 and IPv6 interface, a random port.
    pub bind: Option<SocketAddr>,
    /// The Phase 1 session timers and limits, used by every session.
    pub session: SessionConfig,
}

impl RuntimeConfig {
    /// Frames a link may have queued but not yet written: at least 4 MiB and
    /// at least two of the largest frames.
    pub fn max_pending_outbound_bytes(&self) -> usize {
        MIN_PENDING_OUTBOUND_BYTES.max(self.session.max_frame_bytes.saturating_mul(2))
    }

    /// Longest state stream accepted: one whole frame (plan P-4).
    pub fn max_stream_bytes(&self) -> usize {
        self.session.max_frame_bytes + turnnet_core::protocol::FRAME_HEADER_LEN
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("invalid bind address")]
    BadBindAddress,
    #[error("could not bind the Iroh endpoint: {0}")]
    Bind(String),
}

/// Why a dial failed, by layer (Spec §53.1). Carries no addresses, ids or
/// transport error text, so it is safe to log.
#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
pub enum DialError {
    /// The route itself is unusable (not Iroh, bad id, bad addresses).
    #[error(transparent)]
    Route(#[from] RouteError),
    #[error("cannot dial this runtime's own endpoint")]
    SelfDial,
    /// The route has no address to try (Local LAN has no address lookup).
    #[error("the route has no address")]
    NoAddress,
    /// No answer within [`DIAL_TIMEOUT`]: the device is gone, or the network
    /// does not let the packets through (LAN isolation, a firewall).
    #[error("no answer within the dial timeout")]
    TimedOut,
    /// The remote answered and closed the connection with a TurnNet close
    /// code (protocol.md §5.3), e.g. `1` when it has no session.
    #[error("refused by the remote (close code {code})")]
    Refused { code: u32 },
    /// The TLS handshake failed: the remote is not the endpoint the route
    /// names, or it does not speak `turnnet/2`.
    #[error("handshake failed: wrong identity or protocol")]
    Handshake,
    #[error("this runtime's endpoint is closed")]
    EndpointClosed,
    #[error("peer negotiated an unexpected ALPN")]
    WrongAlpn,
    /// Any other QUIC or transport failure.
    #[error("transport error")]
    Transport,
}

impl DialError {
    fn from_connect(e: &iroh::endpoint::ConnectError) -> Self {
        use iroh::endpoint::{ConnectError, ConnectWithOptsError, ConnectingError};
        match e {
            ConnectError::Connect { source, .. } => match source {
                ConnectWithOptsError::SelfConnect { .. } => Self::SelfDial,
                ConnectWithOptsError::NoAddress { .. } => Self::NoAddress,
                ConnectWithOptsError::EndpointClosed { .. } => Self::EndpointClosed,
                _ => Self::Transport,
            },
            ConnectError::Connecting { source, .. } => match source {
                ConnectingError::ConnectionError { source, .. } => Self::from_connection(source),
                ConnectingError::HandshakeFailure { .. } => Self::Handshake,
                _ => Self::Transport,
            },
            ConnectError::Connection { source, .. } => Self::from_connection(source),
            _ => Self::Transport,
        }
    }

    fn from_connection(e: &iroh::endpoint::ConnectionError) -> Self {
        use iroh::endpoint::ConnectionError as C;
        match e {
            C::ApplicationClosed(c) => Self::Refused {
                code: u32::try_from(c.error_code.into_inner()).unwrap_or(u32::MAX),
            },
            C::TimedOut => Self::TimedOut,
            // The remote's QUIC stack aborted during the handshake: a TLS
            // identity or ALPN mismatch.
            C::ConnectionClosed(_) | C::TransportError(_) => Self::Handshake,
            _ => Self::Transport,
        }
    }
}

/// Why a session could not start.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("this runtime already has an active session")]
    Busy,
    #[error("the runtime is shut down")]
    ShutDown,
    #[error("could not create the session: {0}")]
    Create(#[from] turnnet_core::session::CreateError),
    #[error("invalid options: {0}")]
    Options(#[from] turnnet_core::config::OptionsError),
    #[error("could not restore the session: {0:?}")]
    Restore(turnnet_core::session::RestoreError),
}

/// What the driver of a session shares with the runtime.
#[derive(Debug)]
pub(crate) struct Inner {
    pub(crate) endpoint: Endpoint,
    pub(crate) config: RuntimeConfig,
    pub(crate) incoming: Mutex<mpsc::Receiver<Connection>>,
    /// Where Local LAN discovery comes from (mDNS; an in-memory LAN in tests).
    pub(crate) lan: Lan,
    /// Whether a session holds this runtime (one at a time).
    active: AtomicBool,
}

impl Inner {
    /// Dials a TurnNet route. The returned connection is authenticated to the
    /// route's endpoint id by Iroh's TLS and runs ALPN `turnnet/2`.
    pub(crate) async fn dial(&self, route: &RouteDescriptor) -> Result<Connection, DialError> {
        let r = IrohRoute::from_descriptor(route)?;
        if r.endpoint_id == self.endpoint.id() {
            return Err(DialError::SelfDial);
        }
        let conn = tokio::time::timeout(
            DIAL_TIMEOUT,
            self.endpoint.connect(r.to_endpoint_addr(), ALPN),
        )
        .await
        .map_err(|_| DialError::TimedOut)?
        .map_err(|e| DialError::from_connect(&e))?;
        if conn.alpn() != ALPN {
            conn.close(VarInt::from_u32(close_code::REFUSED), b"alpn");
            return Err(DialError::WrongAlpn);
        }
        Ok(conn)
    }

    pub(crate) fn local_route(&self) -> RouteDescriptor {
        IrohRoute::from_endpoint_addr(&self.endpoint.addr()).to_descriptor()
    }

    /// Frees the session slot; called by the driver when it stops.
    pub(crate) fn release(&self) {
        self.active.store(false, Ordering::SeqCst);
    }
}

/// One TurnNet networking runtime.
#[derive(Debug)]
pub struct TurnNetRuntime {
    inner: Arc<Inner>,
    accept_task: JoinHandle<()>,
}

impl TurnNetRuntime {
    /// Binds the endpoint and starts accepting `turnnet/2` connections.
    /// Returns without waiting for any Internet readiness (Decisions IROH-011).
    pub async fn start(config: RuntimeConfig) -> Result<Self, StartError> {
        Self::start_with_lan(config, Lan::Mdns).await
    }

    pub(crate) async fn start_with_lan(
        config: RuntimeConfig,
        lan: Lan,
    ) -> Result<Self, StartError> {
        let Profile::LocalLan = config.profile;
        // `Minimal`: only the crypto provider; no relays, no address lookup.
        let mut builder = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_address_lookup()
            .alpns(vec![ALPN.to_vec()]);
        if let Some(addr) = config.bind {
            builder = builder
                .clear_ip_transports()
                .bind_addr(addr)
                .map_err(|_| StartError::BadBindAddress)?;
        }
        let endpoint = builder
            .bind()
            .await
            .map_err(|e| StartError::Bind(e.to_string()))?;
        let (tx, rx) = mpsc::channel(INCOMING_QUEUE);
        let inner = Arc::new(Inner {
            endpoint,
            config,
            incoming: Mutex::new(rx),
            lan,
            active: AtomicBool::new(false),
        });
        let accept_task = tokio::spawn(accept_loop(inner.clone(), tx));
        Ok(Self { inner, accept_task })
    }

    pub fn profile(&self) -> Profile {
        self.inner.config.profile
    }

    /// This runtime's transport identity. Not a TurnNet `peer_id` (IROH-004).
    pub fn endpoint_id(&self) -> EndpointId {
        self.inner.endpoint.id()
    }

    /// The canonical route other devices use to dial this runtime. Its
    /// addresses are the endpoint's current direct addresses that another
    /// device could dial (see [`crate::route::is_dialable`]).
    pub fn local_route(&self) -> RouteDescriptor {
        self.inner.local_route()
    }

    /// The sockets the endpoint is bound to.
    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.inner.endpoint.bound_sockets()
    }

    /// Whether a session currently holds this runtime.
    pub fn has_session(&self) -> bool {
        self.inner.active.load(Ordering::SeqCst)
    }

    /// Hosts a new session.
    pub async fn create_session(
        &self,
        opts: CreateSessionOptions,
        mut game: Box<dyn GameAdapter + Send>,
        policy: Box<dyn StateReplicationPolicy + Send>,
    ) -> Result<SessionHandle, SessionError> {
        let slot = self.acquire().await?;
        let clock = Clock::start();
        let (core, outputs) = SessionCore::create(opts, self.env(policy), clock.now(), &mut *game)?;
        Ok(spawn(slot, core, outputs, game, clock))
    }

    /// Joins the session an invite points at. The result arrives as
    /// `SessionJoined` or `JoinRejected` on the handle.
    pub async fn join_invite(
        &self,
        opts: ClientOptions,
        invite: TurnNetInvite,
        game: Box<dyn GameAdapter + Send>,
        policy: Box<dyn StateReplicationPolicy + Send>,
    ) -> Result<SessionHandle, SessionError> {
        self.start_idle(opts, game, policy, Some(Command::JoinInvite(invite)))
            .await
    }

    /// An idle session, for joining or discovery later through commands.
    pub async fn idle_session(
        &self,
        opts: ClientOptions,
        game: Box<dyn GameAdapter + Send>,
        policy: Box<dyn StateReplicationPolicy + Send>,
    ) -> Result<SessionHandle, SessionError> {
        self.start_idle(opts, game, policy, None).await
    }

    /// Restores a session from a recovery blob after a restart (Decisions REC-*).
    pub async fn restore(
        &self,
        blob: &[u8],
        mut game: Box<dyn GameAdapter + Send>,
        policy: Box<dyn StateReplicationPolicy + Send>,
    ) -> Result<SessionHandle, SessionError> {
        let slot = self.acquire().await?;
        let clock = Clock::start();
        let (core, outputs) = SessionCore::restore(blob, self.env(policy), clock.now(), &mut *game)
            .map_err(SessionError::Restore)?;
        Ok(spawn(slot, core, outputs, game, clock))
    }

    /// Closes every connection and the endpoint. Running sessions stop.
    pub async fn shutdown(self) {
        self.accept_task.abort();
        self.inner.endpoint.close().await;
    }

    async fn start_idle(
        &self,
        opts: ClientOptions,
        mut game: Box<dyn GameAdapter + Send>,
        policy: Box<dyn StateReplicationPolicy + Send>,
        first: Option<Command>,
    ) -> Result<SessionHandle, SessionError> {
        let slot = self.acquire().await?;
        let clock = Clock::start();
        let mut core = SessionCore::new_idle(opts, self.env(policy), clock.now())?;
        let outputs = match first {
            Some(c) => core.handle(clock.now(), Input::Command(c), &mut *game),
            None => Vec::new(),
        };
        Ok(spawn(slot, core, outputs, game, clock))
    }

    fn env(&self, policy: Box<dyn StateReplicationPolicy + Send>) -> Env {
        Env {
            // Ids, reconnect secrets and capabilities need a CSPRNG.
            rng: Box::new(rand_core::UnwrapErr(rand_core::OsRng)),
            policy,
            config: self.inner.config.session.clone(),
            local_route: self.inner.local_route(),
        }
    }

    /// Takes the runtime's one session slot and drops connections left over
    /// from an earlier session.
    async fn acquire(&self) -> Result<Slot, SessionError> {
        if self.inner.endpoint.is_closed() {
            return Err(SessionError::ShutDown);
        }
        if self
            .inner
            .active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(SessionError::Busy);
        }
        let slot = Slot(Some(self.inner.clone()));
        let mut rx = self.inner.incoming.lock().await;
        while let Ok(stale) = rx.try_recv() {
            stale.close(VarInt::from_u32(close_code::REFUSED), b"stale");
        }
        Ok(slot)
    }
}

/// Hands the slot to a new driver, which releases it when it stops.
fn spawn(
    mut slot: Slot,
    core: SessionCore,
    outputs: Vec<turnnet_core::session::Output>,
    game: Box<dyn GameAdapter + Send>,
    clock: Clock,
) -> SessionHandle {
    let inner = slot.0.take().expect("slot is held");
    Driver::spawn(inner, core, outputs, game, clock)
}

/// The session slot until a driver takes it over; released if session setup fails.
struct Slot(Option<Arc<Inner>>);

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(i) = self.0.take() {
            i.release();
        }
    }
}

async fn accept_loop(inner: Arc<Inner>, tx: mpsc::Sender<Connection>) {
    while let Some(incoming) = inner.endpoint.accept().await {
        let tx = tx.clone();
        let inner = inner.clone();
        tokio::spawn(async move {
            // Iroh's TLS refuses any ALPN but ours; this check is defensive.
            let Ok(conn) = incoming.await else { return };
            if conn.alpn() != ALPN || !inner.active.load(Ordering::SeqCst) {
                conn.close(VarInt::from_u32(close_code::REFUSED), b"refused");
                return;
            }
            if let Err(e) = tx.try_send(conn) {
                let conn = match e {
                    mpsc::error::TrySendError::Full(c) | mpsc::error::TrySendError::Closed(c) => c,
                };
                conn.close(VarInt::from_u32(close_code::REFUSED), b"busy");
            }
        });
    }
}

#[cfg(test)]
impl TurnNetRuntime {
    /// Holds the session slot without a session, so the accept loop queues.
    pub(crate) fn hold_slot_for_test(&self) {
        self.inner.active.store(true, Ordering::SeqCst);
    }

    pub(crate) async fn dial(&self, route: &RouteDescriptor) -> Result<Connection, DialError> {
        self.inner.dial(route).await
    }

    pub(crate) async fn next_incoming(&self) -> Option<Connection> {
        self.inner.incoming.lock().await.recv().await
    }

    pub(crate) fn endpoint(&self) -> &Endpoint {
        &self.inner.endpoint
    }
}

#[cfg(test)]
mod tests;
