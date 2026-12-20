//! Session options and tunable policy values (plan §4.6).
//!
//! Timers and limits are local policy; none of them is part of the wire protocol.

use crate::protocol::FrameLimits;
use crate::{MAX_PLAYERS, MIN_PLAYERS};

/// Bound on app-owned `display_metadata`.
pub use crate::membership::MAX_DISPLAY_METADATA;

/// Upper bound on `app_id` length.
pub const MAX_APP_ID_LEN: usize = 128;

/// Which network family a session is played on. Game code is identical for both.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PlayProfile {
    #[default]
    LocalLan,
    Internet,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum JoinPolicy {
    /// Anyone who can reach the host and passes the joinable/capacity checks.
    #[default]
    Open,
    /// A host-issued join capability is also required.
    RequireCapability,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum StaleActionPolicy {
    /// A mismatched `expected_state_version` is rejected with `STALE_CONTEXT` (C-8).
    #[default]
    Reject,
    Advisory,
}

/// Timers and limits. Durations are milliseconds.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionConfig {
    pub heartbeat_interval_ms: u64,
    pub peer_suspect_after_ms: u64,
    pub host_election_after_ms: u64,
    pub election_round_timeout_ms: u64,
    pub reconnect_grace_period_ms: u64,
    pub action_response_timeout_ms: u64,
    pub join_timeout_ms: u64,
    pub max_join_retries: u32,
    /// How long a discovery probe may take before its link is dropped.
    pub probe_timeout_ms: u64,
    pub stale_action_policy: StaleActionPolicy,
    pub max_frame_bytes: usize,
    pub max_control_message_bytes: usize,
    pub max_state_payload: usize,
    pub max_action_payload: usize,
    pub message_dedupe_window: usize,
    /// Whether this device may become host after a migration. Lifecycle may flip it.
    pub host_capable: bool,
    /// Longest a large state may take on its own stream after its
    /// `STATE_TRANSFER_BEGIN` before the link is dropped (plan P-4).
    pub state_transfer_timeout_ms: u64,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            heartbeat_interval_ms: 2_000,
            peer_suspect_after_ms: 6_000,
            host_election_after_ms: 8_000,
            election_round_timeout_ms: 4_000,
            reconnect_grace_period_ms: 60_000,
            action_response_timeout_ms: 10_000,
            join_timeout_ms: 20_000,
            max_join_retries: 3,
            probe_timeout_ms: 5_000,
            stale_action_policy: StaleActionPolicy::Reject,
            max_frame_bytes: 1024 * 1024 + 64 * 1024,
            max_control_message_bytes: 64 * 1024,
            max_state_payload: 1024 * 1024,
            max_action_payload: 64 * 1024,
            message_dedupe_window: 4096,
            host_capable: true,
            state_transfer_timeout_ms: 30_000,
        }
    }
}

impl SessionConfig {
    pub fn frame_limits(&self) -> FrameLimits {
        FrameLimits::new(self.max_frame_bytes, self.max_control_message_bytes)
    }
}

/// Options for hosting a new session.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CreateSessionOptions {
    pub play_profile: PlayProfile,
    pub max_players: u32,
    pub initial_game_state: Vec<u8>,
    pub join_policy: JoinPolicy,
    /// Version gate: peers with a different `app_id` are refused.
    pub app_id: Vec<u8>,
    pub display_metadata: Vec<u8>,
}

impl Default for CreateSessionOptions {
    fn default() -> Self {
        Self {
            play_profile: PlayProfile::LocalLan,
            max_players: MAX_PLAYERS,
            initial_game_state: Vec::new(),
            join_policy: JoinPolicy::Open,
            app_id: b"turnnet.app".to_vec(),
            display_metadata: Vec::new(),
        }
    }
}

/// Options for a device that will discover and join sessions.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClientOptions {
    pub play_profile: PlayProfile,
    pub app_id: Vec<u8>,
    pub display_metadata: Vec<u8>,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            play_profile: PlayProfile::LocalLan,
            app_id: b"turnnet.app".to_vec(),
            display_metadata: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
pub enum OptionsError {
    #[error("max_players must be between {MIN_PLAYERS} and {MAX_PLAYERS}")]
    MaxPlayers,
    #[error("app_id must be 1..={MAX_APP_ID_LEN} bytes")]
    AppId,
    #[error("display_metadata exceeds {MAX_DISPLAY_METADATA} bytes")]
    DisplayMetadata,
    #[error("initial game state exceeds max_state_payload")]
    StateTooLarge,
}

fn check_app_and_meta(app_id: &[u8], meta: &[u8]) -> Result<(), OptionsError> {
    if app_id.is_empty() || app_id.len() > MAX_APP_ID_LEN {
        return Err(OptionsError::AppId);
    }
    if meta.len() > MAX_DISPLAY_METADATA {
        return Err(OptionsError::DisplayMetadata);
    }
    Ok(())
}

impl CreateSessionOptions {
    pub fn validate(&self, config: &SessionConfig) -> Result<(), OptionsError> {
        if !(MIN_PLAYERS..=MAX_PLAYERS).contains(&self.max_players) {
            return Err(OptionsError::MaxPlayers);
        }
        check_app_and_meta(&self.app_id, &self.display_metadata)?;
        if self.initial_game_state.len() > config.max_state_payload {
            return Err(OptionsError::StateTooLarge);
        }
        Ok(())
    }
}

impl ClientOptions {
    pub fn validate(&self) -> Result<(), OptionsError> {
        check_app_and_meta(&self.app_id, &self.display_metadata)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_plan() {
        let c = SessionConfig::default();
        assert_eq!(c.heartbeat_interval_ms, 2_000);
        assert_eq!(c.peer_suspect_after_ms, 6_000);
        assert_eq!(c.reconnect_grace_period_ms, 60_000);
        assert_eq!(c.frame_limits(), FrameLimits::default());
        assert!(CreateSessionOptions::default().validate(&c).is_ok());
    }

    #[test]
    fn validation() {
        let c = SessionConfig::default();
        let ok = CreateSessionOptions::default();
        for n in [0, 1, 9] {
            let o = CreateSessionOptions {
                max_players: n,
                ..ok.clone()
            };
            assert_eq!(o.validate(&c), Err(OptionsError::MaxPlayers));
        }
        let o = CreateSessionOptions {
            app_id: vec![],
            ..ok.clone()
        };
        assert_eq!(o.validate(&c), Err(OptionsError::AppId));
        let o = CreateSessionOptions {
            display_metadata: vec![0; 257],
            ..ok.clone()
        };
        assert_eq!(o.validate(&c), Err(OptionsError::DisplayMetadata));
        let o = CreateSessionOptions {
            initial_game_state: vec![0; c.max_state_payload + 1],
            ..ok
        };
        assert_eq!(o.validate(&c), Err(OptionsError::StateTooLarge));
    }
}
