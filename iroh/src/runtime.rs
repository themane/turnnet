//! The TurnNet runtime: one Iroh endpoint per runtime (Decisions IROH-002).
//!
//! M9 builds the endpoint only: ALPN `turnnet/2`, relays disabled, no address
//! lookup services, so it never needs or contacts the Internet (LAN-002). The
//! session driver (`create_session`, `join_invite`, ...) arrives in M10.

use std::net::SocketAddr;
use std::sync::Arc;

use iroh::endpoint::{Connection, VarInt, presets};
use iroh::{Endpoint, EndpointId, RelayMode};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use turnnet_core::routes::RouteDescriptor;

use crate::route::{IrohRoute, RouteError};

/// The only ALPN a TurnNet endpoint offers or accepts (Spec §8, Decisions IROH-003).
pub const ALPN: &[u8] = b"turnnet/2";

/// QUIC application close codes used by TurnNet (protocol.md §5.3).
pub mod close_code {
    /// Normal close.
    pub const NORMAL: u32 = 0;
    /// The runtime could not take the connection (queue full or shutting down).
    pub const REFUSED: u32 = 1;
}

/// How many accepted connections may wait for the session driver.
const INCOMING_QUEUE: usize = 16;

/// Longest a dial may take. A LAN handshake takes milliseconds; without this a
/// dial to a device that has gone away waits for the 30 s QUIC idle timeout.
/// The core retries dials on its own schedule (REC-009).
pub const DIAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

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
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("invalid bind address")]
    BadBindAddress,
    #[error("could not bind the Iroh endpoint: {0}")]
    Bind(String),
}

#[derive(Debug, thiserror::Error)]
pub enum DialError {
    #[error(transparent)]
    Route(#[from] RouteError),
    #[error("cannot dial this runtime's own endpoint")]
    SelfDial,
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("no answer within the dial timeout")]
    TimedOut,
    #[error("peer negotiated an unexpected ALPN")]
    WrongAlpn,
}

/// One TurnNet networking runtime.
#[derive(Debug)]
pub struct TurnNetRuntime {
    endpoint: Endpoint,
    profile: Profile,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by the M10 session driver")
    )]
    incoming: Mutex<mpsc::Receiver<Connection>>,
    accept_task: JoinHandle<()>,
}

impl TurnNetRuntime {
    /// Binds the endpoint and starts accepting `turnnet/2` connections.
    /// Returns without waiting for any Internet readiness (Decisions IROH-011).
    pub async fn start(config: RuntimeConfig) -> Result<Self, StartError> {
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
        let accept_task = tokio::spawn(accept_loop(endpoint.clone(), Arc::new(tx)));
        Ok(Self {
            endpoint,
            profile: config.profile,
            incoming: Mutex::new(rx),
            accept_task,
        })
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// This runtime's transport identity. Not a TurnNet `peer_id` (IROH-004).
    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// The canonical route other devices use to dial this runtime. Its
    /// addresses are the endpoint's current direct addresses that another
    /// device could dial (see [`crate::route::is_dialable`]).
    pub fn local_route(&self) -> RouteDescriptor {
        IrohRoute::from_endpoint_addr(&self.endpoint.addr()).to_descriptor()
    }

    /// The sockets the endpoint is bound to.
    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.endpoint.bound_sockets()
    }

    /// Dials a TurnNet route. The returned connection is authenticated to the
    /// route's endpoint id by Iroh's TLS and runs ALPN `turnnet/2`.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "called by the M10 session driver")
    )]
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
        .map_err(|e| DialError::Connect(e.to_string()))?;
        if conn.alpn() != ALPN {
            conn.close(VarInt::from_u32(close_code::REFUSED), b"alpn");
            return Err(DialError::WrongAlpn);
        }
        Ok(conn)
    }

    /// The next accepted `turnnet/2` connection, or `None` after shutdown.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "called by the M10 session driver")
    )]
    pub(crate) async fn next_incoming(&self) -> Option<Connection> {
        self.incoming.lock().await.recv().await
    }

    /// Closes every connection and the endpoint.
    pub async fn shutdown(self) {
        self.accept_task.abort();
        self.endpoint.close().await;
    }
}

async fn accept_loop(endpoint: Endpoint, tx: Arc<mpsc::Sender<Connection>>) {
    while let Some(incoming) = endpoint.accept().await {
        let tx = tx.clone();
        tokio::spawn(async move {
            // Iroh's TLS refuses any ALPN but ours; this check is defensive.
            let Ok(conn) = incoming.await else { return };
            if conn.alpn() != ALPN {
                conn.close(VarInt::from_u32(close_code::REFUSED), b"alpn");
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
mod tests;
