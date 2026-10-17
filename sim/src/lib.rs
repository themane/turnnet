//! Deterministic, in-process simulator for TurnNet sessions.
//!
//! One seed drives every random choice (node ids, jitter), so the same seed
//! and the same scripted actions give byte-identical traces. Time is virtual:
//! nothing sleeps.
//!
//! Not shipped; `publish = false`.

mod fixtures;
mod invariants;
mod world;

pub use fixtures::RecordingGame;
pub use world::{NodeId, RAW, SimNode, SimWorld};
