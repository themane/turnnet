//! TurnNet V2 for browser players (Decisions PLAT-002; web plan M34, M35).
//!
//! The raw surface under the TypeScript SDK (`js/`), which is what pages use:
//! this crate runs the `turnnet-iroh` runtime in a page and exposes what a
//! joining player needs. A page never hosts, so there is no `create_session`
//! and no game-rule callback (P-2, P-3).
//!
//! On every target but the browser this crate is empty, except for the tests
//! that hold the SDK's types to `json.rs` and `names.rs`, and its version to
//! the apps'.

#[cfg(any(target_family = "wasm", test))]
mod json;
#[cfg(any(target_family = "wasm", test))]
mod names;
#[cfg(test)]
mod versions;

#[cfg(target_family = "wasm")]
mod error;
#[cfg(target_family = "wasm")]
mod runtime;
#[cfg(target_family = "wasm")]
mod session;

#[cfg(target_family = "wasm")]
pub use {
    runtime::{Runtime, decode_invite, turnnet_version},
    session::Session,
};
