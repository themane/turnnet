//! The resume blob: continuing a dropped game in a new session (Decisions
//! RES-001, owner decision 2026-12-21).
//!
//! When a game is dropped (for example every device changed address at once,
//! LAN-009), the host still holds the full authoritative state. The host's
//! app exports it with [`SessionCore::export_resume_blob`], ends the old
//! session and creates a new one from [`ResumedGame::create_options`]. The
//! players join the new session by hand (invite, QR code or discovery): that
//! is the manual acknowledgement. TurnNet never resumes by itself, and nothing
//! here goes on the wire.
//!
//! The new session has a new session id and new peer ids. [`ResumedGame::seats`]
//! lists the old seats (old peer id, join order, display metadata) so the game
//! can match each joiner to a seat, with the host's player confirming. Moving
//! the old seats' data to the new peer ids is game logic: the host does it
//! with ordinary actions once the players are back.
//!
//! The blob holds hidden information (every player's cards) but no reconnect
//! secret. Store it like the recovery blob and never log or share it.

use prost::Message;
use thiserror::Error;

use super::SessionCore;
use super::convert;
use super::types::SessionState;
use crate::config::{CreateSessionOptions, JoinPolicy, MAX_DISPLAY_METADATA, PlayProfile};
use crate::hash;
use crate::ids::{CommitIndex, JoinOrder, PeerId, SessionId, StateVersion};
use crate::protocol::pb;
use crate::visibility::StateReplicationPolicy;
use crate::{MAX_PLAYERS, MIN_PLAYERS};

/// Resume blob format version written by this build.
pub const RESUME_BLOB_VERSION: u32 = 1;

/// Why a resume blob was refused.
#[derive(Clone, PartialEq, Eq, Debug, Error)]
pub enum ResumeError {
    #[error("resume blob does not decode")]
    Malformed,
    #[error("resume blob version {0} is not supported")]
    UnsupportedVersion(u32),
    #[error("resume blob was written under another state replication policy")]
    PolicyMismatch,
    #[error("resume blob state does not match its hash")]
    StateHashMismatch,
    #[error("resume blob is inconsistent: {0}")]
    Inconsistent(&'static str),
}

/// One seat of the dropped game.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ResumeSeat {
    /// The player's peer id in the old session. Peer ids are new after a resume.
    pub peer_id: PeerId,
    pub join_order: JoinOrder,
    /// What the player showed in the old session (name, avatar...), app-owned.
    pub display_metadata: Vec<u8>,
}

/// A decoded resume blob: what a new session needs to continue the game.
#[derive(Clone, PartialEq, Eq)]
pub struct ResumedGame {
    pub previous_session_id: SessionId,
    pub previous_host: PeerId,
    pub app_id: Vec<u8>,
    pub max_players: u32,
    pub join_policy: JoinPolicy,
    pub play_profile: PlayProfile,
    /// The head of the old session when the blob was exported.
    pub commit_index: CommitIndex,
    pub state_version: StateVersion,
    /// The full authoritative state, hidden information included.
    pub game_state: Vec<u8>,
    /// Every active member of the old session, the host included, in join order.
    pub seats: Vec<ResumeSeat>,
}

impl std::fmt::Debug for ResumedGame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("ResumedGame");
        d.field("previous_session_id", &self.previous_session_id)
            .field("previous_host", &self.previous_host)
            .field("max_players", &self.max_players)
            .field("join_policy", &self.join_policy)
            .field("play_profile", &self.play_profile)
            .field("commit_index", &self.commit_index)
            .field("state_version", &self.state_version);
        if cfg!(feature = "unredacted-debug") {
            d.field("game_state", &self.game_state);
        } else {
            d.field(
                "game_state",
                &format_args!("<{} bytes>", self.game_state.len()),
            );
        }
        d.field("seats", &self.seats.len()).finish()
    }
}

fn profile_to_pb(p: PlayProfile) -> u32 {
    match p {
        PlayProfile::LocalLan => 1,
        PlayProfile::Internet => 2,
    }
}

impl SessionCore {
    /// The host's resume blob for continuing this game in a new session
    /// (RES-001), or `None` on a device that is not the current host with
    /// the state. Export it before ending the old session. Holds hidden
    /// information: store it securely.
    pub fn export_resume_blob(&self) -> Option<Vec<u8>> {
        if self.state == SessionState::Ended || !self.is_host() {
            return None;
        }
        let s = self.session.as_ref()?;
        let auth = s.auth_state.as_ref()?;
        let head = s.chain.head();
        let seats = s
            .roster
            .active()
            .map(|m| pb::ResumeSeat {
                peer_id: m.peer_id.as_bytes().to_vec(),
                join_order: m.join_order.get(),
                display_metadata: m.display_metadata.clone(),
            })
            .collect();
        let blob = pb::ResumeBlobV1 {
            version: RESUME_BLOB_VERSION,
            previous_session_id: s.id.as_bytes().to_vec(),
            previous_host_peer_id: s.host.as_bytes().to_vec(),
            app_id: s.app_id.clone(),
            max_players: s.max_players,
            requires_capability: s.join_policy == JoinPolicy::RequireCapability,
            play_profile: profile_to_pb(self.client.play_profile),
            policy_id: self.env.policy.policy_id(),
            commit_index: head.commit_index.get(),
            state_version: head.state_version.get(),
            game_state: auth.clone(),
            logical_state_hash: head.logical_state_hash.as_bytes().to_vec(),
            seats,
        };
        Some(blob.encode_to_vec())
    }
}

impl ResumedGame {
    /// Decodes and checks a resume blob for a game run under `policy`.
    pub fn decode(blob: &[u8], policy: &dyn StateReplicationPolicy) -> Result<Self, ResumeError> {
        let b = pb::ResumeBlobV1::decode(blob).map_err(|_| ResumeError::Malformed)?;
        if b.version != RESUME_BLOB_VERSION {
            return Err(ResumeError::UnsupportedVersion(b.version));
        }
        if b.policy_id != policy.policy_id() {
            return Err(ResumeError::PolicyMismatch);
        }
        let bad = ResumeError::Inconsistent;
        let want = convert::hash(&b.logical_state_hash).map_err(|_| bad("state hash"))?;
        if !hash::logical_state_hash(&b.game_state).ct_eq(&want) {
            return Err(ResumeError::StateHashMismatch);
        }
        if !(MIN_PLAYERS..=MAX_PLAYERS).contains(&b.max_players) {
            return Err(bad("max_players"));
        }
        let play_profile = match b.play_profile {
            1 => PlayProfile::LocalLan,
            2 => PlayProfile::Internet,
            _ => return Err(bad("play profile")),
        };
        let previous_host = convert::peer(&b.previous_host_peer_id).map_err(|_| bad("host id"))?;
        let mut seats = Vec::with_capacity(b.seats.len());
        for seat in &b.seats {
            if seat.display_metadata.len() > MAX_DISPLAY_METADATA {
                return Err(bad("display metadata"));
            }
            let peer_id = convert::peer(&seat.peer_id).map_err(|_| bad("seat peer id"))?;
            if seats.iter().any(|s: &ResumeSeat| s.peer_id == peer_id) {
                return Err(bad("duplicate seat"));
            }
            if seats
                .last()
                .is_some_and(|s: &ResumeSeat| s.join_order.get() >= seat.join_order)
            {
                return Err(bad("seats out of join order"));
            }
            seats.push(ResumeSeat {
                peer_id,
                join_order: JoinOrder::new(seat.join_order),
                display_metadata: seat.display_metadata.clone(),
            });
        }
        if seats.is_empty() || seats.len() > b.max_players as usize {
            return Err(bad("seat count"));
        }
        if !seats.iter().any(|s| s.peer_id == previous_host) {
            return Err(bad("host has no seat"));
        }
        Ok(Self {
            previous_session_id: convert::session(&b.previous_session_id)
                .map_err(|_| bad("session id"))?,
            previous_host,
            app_id: b.app_id,
            max_players: b.max_players,
            join_policy: if b.requires_capability {
                JoinPolicy::RequireCapability
            } else {
                JoinPolicy::Open
            },
            play_profile,
            commit_index: CommitIndex::new(b.commit_index),
            state_version: StateVersion::new(b.state_version),
            game_state: b.game_state,
            seats,
        })
    }

    /// Options for hosting the new session: the same game, limits and state.
    /// `display_metadata` is the new host's own. Change `join_policy` to
    /// [`JoinPolicy::RequireCapability`] to let in only players you invite.
    pub fn create_options(&self, display_metadata: Vec<u8>) -> CreateSessionOptions {
        CreateSessionOptions {
            play_profile: self.play_profile,
            max_players: self.max_players,
            initial_game_state: self.game_state.clone(),
            join_policy: self.join_policy,
            app_id: self.app_id.clone(),
            display_metadata,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_state_unless_unredacted() {
        let r = ResumedGame {
            previous_session_id: SessionId::from_bytes([1; 16]),
            previous_host: PeerId::from_bytes([2; 16]),
            app_id: b"app".to_vec(),
            max_players: 4,
            join_policy: JoinPolicy::Open,
            play_profile: PlayProfile::LocalLan,
            commit_index: CommitIndex::new(3),
            state_version: StateVersion::new(2),
            game_state: b"SECRET-HAND".to_vec(),
            seats: Vec::new(),
        };
        let shown = format!("{r:?}");
        let hidden = !shown.contains("83, 69, 67, 82, 69, 84"); // "SECRET" as bytes
        assert_eq!(hidden, !cfg!(feature = "unredacted-debug"), "{shown}");
        if hidden {
            assert!(shown.contains("<11 bytes>"), "{shown}");
        }
    }
}
