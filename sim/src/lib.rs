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

pub use fixtures::{
    Counter, HiddenCards, MAX_CARD, PUBLIC_PRIVATE_POLICY_ID, PublicPrivatePolicy, RecordingGame,
    Rules, SimPolicy, reason,
};
pub use world::{Delivered, Faults, NodeId, RAW, REORDER_MAX_MS, SimNode, SimWorld, StreamFaults};
