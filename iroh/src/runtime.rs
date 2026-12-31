//! The TurnNet runtime: one Iroh endpoint per runtime (Decisions IROH-002) and
//! at most one active session on it (plan P-1).
//!
//! In `LOCAL_LAN` the endpoint has relays disabled and no address lookup, so it
//! never needs or contacts the Internet (LAN-002). mDNS discovery runs beside
//! the endpoint, not as its address lookup (LAN-008, `discovery.rs`).
//!
//! In `INTERNET` the endpoint uses the relays the app configured (NET-009)
//! and still no address lookup service: dials use routes, plus every relay in
//! the app's list (NET-010). No mDNS.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::endpoint::{Connection, VarInt, presets};
use iroh::{Endpoint, EndpointId, RelayMap, RelayMode, RelayUrl};
use tokio::sync::{Mutex, mpsc};
#[cfg(not(target_family = "wasm"))]
use turnnet_core::config::CreateSessionOptions;
use turnnet_core::config::{ClientOptions, PlayProfile, SessionConfig};
use turnnet_core::game::GameAdapter;
use turnnet_core::invite::TurnNetInvite;
use turnnet_core::routes::RouteDescriptor;
use turnnet_core::session::{Command, Env, Input, SessionCore};
use turnnet_core::visibility::StateReplicationPolicy;

use crate::discovery::Lan;
use crate::driver::{Clock, Driver};
use crate::handle::SessionHandle;
use crate::route::{IrohRoute, RouteError};
use crate::rt::{JoinHandle, spawn as spawn_task, timeout};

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

/// Which play profile the runtime serves.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Profile {
    /// Same Wi-Fi/LAN, no relay, no Internet (Decisions MODE-002).
    #[default]
    LocalLan,
    /// Across the Internet: direct paths where possible, relays otherwise
    /// (MODE-003). There is no default relay list (NET-009).
    Internet(InternetConfig),
    /// Same room, phone to phone, over links a platform adapter supplies
    /// (Google Nearby, Wi-Fi Aware; Phase 5–6 plan P-6). The runtime still
    /// binds an Iroh endpoint, on loopback only, so its API is unchanged;
    /// no session traffic uses it.
    SameRoom(crate::platform::PlatformLinks),
}

impl Profile {
    /// The session play profile this runtime runs.
    pub fn play_profile(&self) -> PlayProfile {
        match self {
            Self::LocalLan => PlayProfile::LocalLan,
            Self::Internet(_) => PlayProfile::Internet,
            Self::SameRoom(_) => PlayProfile::SameRoom,
        }
    }
}

/// How long an Internet invite waits for this device's home relay (P-2,
/// Decisions NET-011). Iroh retries an unreachable relay with a backoff that
/// grows to 16-32 s between tries; in tests it reached a relay that came back
/// after a short outage 28 s later. 30 s covers most such cases, not all.
pub const DEFAULT_INVITE_READY_TIMEOUT_MS: u64 = 30_000;
/// Most relays one runtime may be given.
pub const MAX_RELAYS: usize = 8;

/// Settings of the `INTERNET` profile.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InternetConfig {
    pub relays: RelayConfig,
    /// How long `CreateInvite` waits for this device to reach its home relay
    /// before it gives up with `RuntimeDiagnostic::InviteNotReady` (IROH-011, P-2).
    pub invite_ready_timeout_ms: u64,
    /// Extra CA certificates (DER) to trust for relay TLS, on top of the
    /// usual public roots: for relays whose certificate comes from a private
    /// CA (Decisions NET-012). Public relay certificates need none. Each must
    /// parse, or the runtime does not start.
    pub relay_root_certs: Vec<Vec<u8>>,
}

impl InternetConfig {
    pub fn new(relays: RelayConfig) -> Self {
        Self {
            relays,
            invite_ready_timeout_ms: DEFAULT_INVITE_READY_TIMEOUT_MS,
            relay_root_certs: Vec::new(),
        }
    }
}

/// Which relays an `INTERNET` runtime uses (NET-003, NET-005, NET-009). Every
/// player of a game must use the same list: a device that cannot reach a
/// player at the relay it knows tries the others (NET-010).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RelayConfig {
    /// n0's public relays. **For development only:** a free service with no
    /// guarantee. Ship a game with its own relays.
    IrohPublic,
    /// The game's own relays, by URL: `https://...`, or `http://...` for a
    /// local test relay. 1 to [`MAX_RELAYS`] of them.
    Custom(Vec<String>),
}

impl RelayConfig {
    /// The relay map and its URLs, or why the list is unusable.
    fn resolve(&self) -> Result<(RelayMap, Vec<RelayUrl>), StartError> {
        let urls: Vec<RelayUrl> = match self {
            Self::IrohPublic => RelayMode::Default.relay_map().urls::<Vec<RelayUrl>>(),
            Self::Custom(list) => {
                if list.is_empty() || list.len() > MAX_RELAYS {
                    return Err(StartError::BadRelayConfig("1 to 8 relays are needed"));
                }
                let mut urls = Vec::with_capacity(list.len());
                for u in list {
                    if u.len() > crate::route::MAX_RELAY_URL_BYTES {
                        return Err(StartError::BadRelayConfig("relay URL too long"));
                    }
                    let url: RelayUrl = u
                        .parse()
                        .map_err(|_| StartError::BadRelayConfig("relay URL does not parse"))?;
                    if !matches!(url.scheme(), "https" | "http") {
                        return Err(StartError::BadRelayConfig("relay URL is not http(s)"));
                    }
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
                urls
            }
        };
        if urls.is_empty() {
            return Err(StartError::BadRelayConfig("no relays"));
        }
        Ok((RelayMap::from_iter(urls.iter().cloned()), urls))
    }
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
    /// A configuration for `profile` with that profile's default session
    /// timers ([`SessionConfig::for_profile`]): on the Internet a member
    /// suspects a silent host only after 18 s and elects after 20 s
    /// (Decisions NET-013). `bind` is `None`.
    pub fn for_profile(profile: Profile) -> Self {
        let session = SessionConfig::for_profile(profile.play_profile());
        Self {
            profile,
            bind: None,
            session,
        }
    }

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
    /// The browser build cannot do this (web plan P-6).
    #[cfg(target_family = "wasm")]
    #[error("not possible in a browser: {0}")]
    NotInBrowser(&'static str),
    #[error("unusable relay configuration: {0}")]
    BadRelayConfig(&'static str),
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
    /// Same room: the route is not a platform route this runtime can dial
    /// (wrong kind, identity length or address data).
    #[error("not a usable platform route")]
    BadPlatformRoute,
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
    /// The session, invite or recovery blob is for the other play profile
    /// than this runtime serves (plan P-6). Nothing was dialed.
    #[error("the session is for another play profile than this runtime")]
    ProfileMismatch,
}

/// What the driver of a session shares with the runtime.
#[derive(Debug)]
pub(crate) struct Inner {
    pub(crate) endpoint: Endpoint,
    pub(crate) config: RuntimeConfig,
    pub(crate) incoming: Mutex<mpsc::Receiver<Connection>>,
    /// Where Local LAN discovery comes from (mDNS; an in-memory LAN in tests).
    pub(crate) lan: Lan,
    /// The app's relays, in its order; every dial may use them (NET-010).
    /// Empty in Local LAN.
    pub(crate) relays: Vec<RelayUrl>,
    /// Whether a session holds this runtime (one at a time).
    active: AtomicBool,
    /// Same room: the platform adapter's side (plan P-6).
    pub(crate) platform: Option<Arc<crate::platform::PlatformHub>>,
    /// Link numbers, for every session of this runtime and the platform's
    /// inbound links.
    pub(crate) next_link: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    pub(crate) like_browser: LikeBrowser,
}

/// Desktop tests give a device a browser's limits (web plan M34).
#[cfg(test)]
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct LikeBrowser {
    /// No sockets of its own: every path goes through a relay.
    pub(crate) relay_only: bool,
    /// As in a hidden tab, timers fire only on multiples of this.
    pub(crate) timer_step: Option<std::time::Duration>,
}

#[cfg(test)]
impl LikeBrowser {
    /// When a timer due `at` (counted from `start`) really fires.
    pub(crate) fn fires(
        &self,
        start: std::time::Instant,
        at: std::time::Instant,
    ) -> std::time::Instant {
        let Some(step) = self.timer_step else {
            return at;
        };
        let due = at.max(std::time::Instant::now()) - start;
        let steps = due.as_millis().div_ceil(step.as_millis()).max(1);
        start + step * u32::try_from(steps).unwrap_or(u32::MAX)
    }
}

impl Inner {
    /// Dials a TurnNet route. The returned connection is authenticated to the
    /// route's endpoint id by Iroh's TLS and runs ALPN `turnnet/2`.
    pub(crate) async fn dial(&self, route: &RouteDescriptor) -> Result<Connection, DialError> {
        let r = IrohRoute::from_descriptor(route)?;
        if r.endpoint_id == self.endpoint.id() {
            return Err(DialError::SelfDial);
        }
        let conn = timeout(
            DIAL_TIMEOUT,
            self.endpoint
                .connect(r.to_endpoint_addr_with(&self.relays), ALPN),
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
        match &self.platform {
            Some(p) => p.local_route(),
            None => IrohRoute::from_endpoint_addr(&self.endpoint.addr()).to_descriptor(),
        }
    }

    pub(crate) fn is_internet(&self) -> bool {
        matches!(self.config.profile, Profile::Internet(_))
    }

    pub(crate) fn invite_ready_timeout(&self) -> std::time::Duration {
        match &self.config.profile {
            Profile::Internet(i) => std::time::Duration::from_millis(i.invite_ready_timeout_ms),
            Profile::LocalLan | Profile::SameRoom(_) => std::time::Duration::ZERO,
        }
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
        Self::start_with(
            config,
            lan,
            #[cfg(test)]
            LikeBrowser::default(),
        )
        .await
    }

    async fn start_with(
        config: RuntimeConfig,
        lan: Lan,
        #[cfg(test)] like_browser: LikeBrowser,
    ) -> Result<Self, StartError> {
        #[cfg(target_family = "wasm")]
        let config = browser_config(config)?;
        // `Minimal`: only the crypto provider; no address lookup in either
        // profile (LAN-008, NET-010).
        let (relay_mode, relays, roots) = match &config.profile {
            Profile::LocalLan | Profile::SameRoom(_) => {
                (RelayMode::Disabled, Vec::new(), Vec::new())
            }
            Profile::Internet(i) => {
                let (map, urls) = i.relays.resolve()?;
                (RelayMode::Custom(map), urls, i.relay_root_certs.clone())
            }
        };
        let mut builder = Endpoint::builder(presets::Minimal)
            .relay_mode(relay_mode)
            .clear_address_lookup()
            .alpns(vec![ALPN.to_vec()]);
        if !roots.is_empty() {
            // rustls skips roots it cannot parse; refuse them here instead,
            // so a bad certificate does not fail every relay connection later.
            for der in &roots {
                iroh::tls::CaTlsConfig::custom_roots([der.clone().into()])
                    .server_cert_verifier(iroh::tls::default_provider())
                    .map_err(|_| {
                        StartError::BadRelayConfig("a relay root certificate does not parse")
                    })?;
            }
            builder = builder.ca_tls_config(
                iroh::tls::CaTlsConfig::embedded()
                    .with_extra_roots(roots.into_iter().map(Into::into)),
            );
        }
        // Same room: the endpoint carries no traffic; keep it on loopback.
        #[cfg(not(target_family = "wasm"))]
        let bind = match (&config.profile, config.bind) {
            (Profile::SameRoom(_), None) => Some(SocketAddr::from(([127, 0, 0, 1], 0))),
            (_, b) => b,
        };
        #[cfg(not(target_family = "wasm"))]
        if let Some(addr) = bind {
            builder = builder
                .clear_ip_transports()
                .bind_addr(addr)
                .map_err(|_| StartError::BadBindAddress)?;
        }
        #[cfg(test)]
        if like_browser.relay_only {
            builder = builder.clear_ip_transports();
        }
        let endpoint = builder
            .bind()
            .await
            .map_err(|e| StartError::Bind(e.to_string()))?;
        let (tx, rx) = mpsc::channel(INCOMING_QUEUE);
        let next_link = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let platform = match &config.profile {
            Profile::SameRoom(links) => {
                let mut id = [0u8; crate::platform::IDENTITY_LEN];
                rand_core::RngCore::fill_bytes(
                    &mut rand_core::UnwrapErr(rand_core::OsRng),
                    &mut id,
                );
                Some(crate::platform::PlatformHub::start(
                    links.clone(),
                    id,
                    next_link.clone(),
                    config.max_stream_bytes(),
                ))
            }
            _ => None,
        };
        let inner = Arc::new(Inner {
            endpoint,
            config,
            incoming: Mutex::new(rx),
            lan,
            relays,
            active: AtomicBool::new(false),
            platform,
            next_link,
            #[cfg(test)]
            like_browser,
        });
        let accept_task = spawn_task(accept_loop(inner.clone(), tx));
        Ok(Self { inner, accept_task })
    }

    pub fn profile(&self) -> &Profile {
        &self.inner.config.profile
    }

    /// The relays this runtime uses, in the app's order (empty in Local LAN).
    pub fn relays(&self) -> &[RelayUrl] {
        &self.inner.relays
    }

    /// This runtime's transport identity. Not a TurnNet `peer_id` (IROH-004).
    /// In the same-room profile this is the unused loopback endpoint's; see
    /// [`Self::platform_identity`].
    pub fn endpoint_id(&self) -> EndpointId {
        self.inner.endpoint.id()
    }

    /// Same room: the random transport identity the platform adapter
    /// advertises and routes name (plan P-7). `None` in the other profiles.
    pub fn platform_identity(&self) -> Option<[u8; crate::platform::IDENTITY_LEN]> {
        self.inner.platform.as_ref().map(|p| p.identity)
    }

    /// The canonical route other devices use to dial this runtime. Its
    /// addresses are the endpoint's current direct addresses that another
    /// device could dial (see [`crate::route::is_dialable`]).
    pub fn local_route(&self) -> RouteDescriptor {
        self.inner.local_route()
    }

    /// The sockets the endpoint is bound to.
    #[cfg(not(target_family = "wasm"))]
    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.inner.endpoint.bound_sockets()
    }

    /// Tells Iroh that the device's network may have changed (Phase 5–6 plan
    /// P-4, Decisions IROH-010): Android does not let native code watch the
    /// network, so the app's network callback calls this. Iroh then re-reads
    /// its interfaces and addresses at once; a changed address reaches the
    /// session as a route update, as when Iroh notices it itself (REC-012).
    /// Harmless when nothing changed, and on a shut-down runtime.
    pub async fn network_changed(&self) {
        self.inner.endpoint.network_change().await;
    }

    /// Whether the connection to the home relay stands now. A page has no
    /// other way out. Iroh waits up to about 30 s between attempts and does
    /// not hurry when the network returns, so the web SDK has to know (web
    /// plan M36).
    #[cfg(target_family = "wasm")]
    pub fn relay_connected(&self) -> bool {
        use iroh::Watcher as _;
        let mut status = self.inner.endpoint.home_relay_status();
        status.get().iter().any(|s| s.is_connected())
    }

    /// Whether a session currently holds this runtime.
    pub fn has_session(&self) -> bool {
        self.inner.active.load(Ordering::SeqCst)
    }

    /// Hosts a new session. Not in a browser: a page never hosts (web plan P-3).
    #[cfg(not(target_family = "wasm"))]
    pub async fn create_session(
        &self,
        opts: CreateSessionOptions,
        mut game: Box<dyn GameAdapter + Send>,
        policy: Box<dyn StateReplicationPolicy + Send>,
    ) -> Result<SessionHandle, SessionError> {
        self.check_profile(opts.play_profile)?;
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
        self.check_profile(invite.play_profile)?;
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
    /// A browser refuses the blob of a host (web plan P-3).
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
        // Checked after decoding (the profile is inside the blob); the slot
        // is released on return and the core never ran, so nothing was dialed.
        self.check_profile(core.play_profile())?;
        #[cfg(target_family = "wasm")]
        if core.info().map(|i| i.host) == core.my_peer_id() {
            return Err(SessionError::Restore(
                turnnet_core::session::RestoreError::CannotResumeHost,
            ));
        }
        Ok(spawn(slot, core, outputs, game, clock))
    }

    /// Closes every connection and the endpoint. Running sessions stop.
    pub async fn shutdown(self) {
        self.accept_task.abort();
        if let Some(p) = &self.inner.platform {
            p.stop();
        }
        self.inner.endpoint.close().await;
    }

    async fn start_idle(
        &self,
        opts: ClientOptions,
        mut game: Box<dyn GameAdapter + Send>,
        policy: Box<dyn StateReplicationPolicy + Send>,
        first: Option<Command>,
    ) -> Result<SessionHandle, SessionError> {
        self.check_profile(opts.play_profile)?;
        let slot = self.acquire().await?;
        let clock = Clock::start();
        let mut core = SessionCore::new_idle(opts, self.env(policy), clock.now())?;
        let outputs = match first {
            Some(c) => core.handle(clock.now(), Input::Command(c), &mut *game),
            None => Vec::new(),
        };
        Ok(spawn(slot, core, outputs, game, clock))
    }

    fn check_profile(&self, p: PlayProfile) -> Result<(), SessionError> {
        if p == self.inner.config.profile.play_profile() {
            Ok(())
        } else {
            Err(SessionError::ProfileMismatch)
        }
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

/// What a browser can run, or why not (web plan P-3, P-6).
#[cfg(target_family = "wasm")]
fn browser_config(mut c: RuntimeConfig) -> Result<RuntimeConfig, StartError> {
    match &c.profile {
        Profile::LocalLan => return Err(StartError::NotInBrowser("local network play")),
        Profile::SameRoom(_) => return Err(StartError::NotInBrowser("same-room play")),
        Profile::Internet(i) if !i.relay_root_certs.is_empty() => {
            return Err(StartError::NotInBrowser("private relay certificates"));
        }
        Profile::Internet(_) => {}
    }
    if c.bind.is_some() {
        return Err(StartError::NotInBrowser("a bind address"));
    }
    c.session.host_capable = false;
    Ok(c)
}

async fn accept_loop(inner: Arc<Inner>, tx: mpsc::Sender<Connection>) {
    while let Some(incoming) = inner.endpoint.accept().await {
        let tx = tx.clone();
        let inner = inner.clone();
        spawn_task(async move {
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
mod like_browser_tests;
#[cfg(test)]
mod tests;
