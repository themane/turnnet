//! Timers and tasks for every target (web plan P-1).
//!
//! On desktop and Android these *are* Tokio's (`n0-future` re-exports them)
//! and `std::time::Instant`. In a browser there is no Tokio runtime and
//! `std::time::Instant::now()` panics, so they come from the page instead.

pub(crate) use n0_future::task::{JoinHandle, JoinSet, spawn};
pub(crate) use n0_future::time::{Duration, interval, sleep_until, timeout};

#[cfg(target_family = "wasm")]
pub(crate) use n0_future::time::Instant;
#[cfg(not(target_family = "wasm"))]
pub(crate) use std::time::Instant;
