//! TurnNet V2 runtime over Iroh QUIC (Phase 2-3 plan, Decisions API-001).
//!
//! Owns one Iroh endpoint per runtime with ALPN `turnnet/2` and, in Local LAN,
//! relays disabled. `turnnet-core` stays sans-IO; this crate is where the async
//! code lives (Decisions ARCH-010). See `docs/Phase2_3_Implementation_Plan.md`.

pub mod route;
pub mod runtime;

pub use route::{IrohRoute, RouteError};
pub use runtime::{ALPN, DialError, Profile, RuntimeConfig, StartError, TurnNetRuntime};
