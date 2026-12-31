//! TurnNet V2 runtime over Iroh QUIC (Phase 2-3 plan, Decisions API-001).
//!
//! Owns one Iroh endpoint per runtime with ALPN `turnnet/2` (relays disabled
//! in Local LAN, the app's relays on the Internet) and runs the driver loop of
//! one session at a time. `turnnet-core` stays sans-IO; this crate is where
//! the async code lives (Decisions ARCH-010). See
//! `docs/Phase2_3_Implementation_Plan.md` and `docs/Phase4_Implementation_Plan.md`.

mod conn;
#[cfg_attr(target_family = "wasm", path = "discovery_web.rs")]
pub mod discovery;
mod driver;
pub mod handle;
pub mod platform;
pub mod route;
mod rt;
pub mod runtime;

pub use handle::{
    LinkLoss, PathKind, PeerPath, RuntimeDiagnostic, SessionClosed, SessionControl,
    SessionDiagnostics, SessionEvents, SessionHandle, Snapshot,
};
pub use platform::{PlatformLinks, PlatformSink, PlatformTransport, Presence};
pub use route::{IrohRoute, RouteError};
pub use runtime::{
    ALPN, DialError, InternetConfig, Profile, RelayConfig, RuntimeConfig, SessionError, StartError,
    TurnNetRuntime,
};
