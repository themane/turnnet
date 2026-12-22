//! TurnNet V2 bindings (Phase 5–6 plan P-1, P-2, P-3; Decisions PLAN-P56-001).
//!
//! Exposes the `turnnet-iroh` runtime (API-001) through UniFFI: Kotlin today
//! (the `turnnet-kotlin` module generates its bindings from this library),
//! Swift later from the same definitions. Not the core: games never drive
//! `SessionCore` themselves, the runtime's driver does.
//!
//! One Tokio runtime per process, with two worker threads, runs every
//! TurnNet runtime of the process (P-3). Rust apps use `turnnet-iroh`
//! directly with their own runtime and never load this crate.

use std::sync::Arc;
use std::sync::LazyLock;

mod callbacks;
mod error;
mod platform;
mod session;
mod types;

pub use callbacks::{GameCallbacks, ReplicationPolicy};
pub use error::{CallbackError, TurnNetError};
pub use platform::{
    PlatformAdapter, PlatformEvents, PlatformPresence, SameRoomKind, start_same_room_runtime,
};
pub use session::{
    NativeRuntime, NativeSession, NextItem, Sequenced, SequencedItem, start_runtime,
};
pub use types::*;

uniffi::setup_scaffolding!();

/// Worker threads of the bindings' Tokio runtime (plan P-3).
pub const WORKER_THREADS: usize = 2;

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKER_THREADS)
        .thread_name("turnnet")
        .enable_all()
        .build()
        .expect("the TurnNet Tokio runtime starts")
});

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    &RUNTIME
}

/// The default timers and limits of a play profile (NET-013, NET-014).
#[uniffi::export]
pub fn default_session_settings(profile: PlayProfile) -> SessionSettings {
    (&turnnet_core::config::SessionConfig::for_profile(profile.into())).into()
}

/// The TurnNet version of this native library.
#[uniffi::export]
pub fn turnnet_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// Smallest and largest `maxPlayers` (2 and 8, Decisions SCOPE-001).
#[uniffi::export]
pub fn player_limits() -> Vec<u32> {
    vec![turnnet_core::MIN_PLAYERS, turnnet_core::MAX_PLAYERS]
}

/// Reads what an encoded invite says, without its secret.
#[uniffi::export]
pub fn decode_invite(invite: Vec<u8>) -> Result<InviteInfo, TurnNetError> {
    let i = turnnet_core::invite::TurnNetInvite::decode(&invite).map_err(|e| {
        TurnNetError::InvalidInvite {
            reason: e.to_string(),
        }
    })?;
    Ok(InviteInfo {
        session_id: types::hex(i.session_id.as_bytes()),
        invite_id: types::hex(i.invite_id.as_bytes()),
        app_id: i.app_id,
        play_profile: i.play_profile.into(),
        host_display_metadata: i.host_display_metadata,
        protocol_major: i.protocol_major,
    })
}

/// Decodes a host's resume blob (RES-001) under `policy` (`None`: trusted
/// full replication). `displayMetadata` is the new host's own.
#[uniffi::export]
pub fn decode_resume_blob(
    blob: Vec<u8>,
    policy: Option<Arc<dyn ReplicationPolicy>>,
    display_metadata: Vec<u8>,
) -> Result<ResumedGame, TurnNetError> {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let policy = callbacks::policy_box(policy, &tx);
    let g = turnnet_core::session::ResumedGame::decode(&blob, &*policy).map_err(|e| {
        TurnNetError::InvalidResumeBlob {
            reason: e.to_string(),
        }
    })?;
    let o = g.create_options(display_metadata);
    Ok(ResumedGame {
        previous_session_id: types::hex(g.previous_session_id.as_bytes()),
        previous_host: types::peer_hex(&g.previous_host),
        commit_index: g.commit_index.get(),
        state_version: g.state_version.get(),
        create_options: CreateOptions {
            max_players: o.max_players,
            initial_game_state: o.initial_game_state,
            join_policy: o.join_policy.into(),
            app_id: o.app_id,
            display_metadata: o.display_metadata,
        },
        seats: g
            .seats
            .iter()
            .map(|s| ResumeSeat {
                peer_id: types::peer_hex(&s.peer_id),
                join_order: s.join_order.get(),
                display_metadata: s.display_metadata.clone(),
            })
            .collect(),
    })
}
