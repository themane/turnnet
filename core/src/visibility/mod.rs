//! State visibility and recovery policy (plan §4.4).
//!
//! A policy decides what each peer receives for a commit, who may take over as
//! host, and how the authoritative state is rebuilt after migration.

use thiserror::Error;

use crate::ids::{CommitIndex, MembershipEpoch, PeerId, SessionId, StateVersion, Term};
use crate::state::{RepresentationKind, StateRepresentation};

/// Policy id of [`TrustedFullReplication`].
pub const TRUSTED_FULL_REPLICATION_ID: u32 = 1;

/// Commit being built or verified, as seen by a policy.
#[derive(Clone, Debug)]
pub struct CommitContext {
    pub session_id: SessionId,
    pub term: Term,
    pub commit_index: CommitIndex,
    pub state_version: StateVersion,
    pub membership_epoch: MembershipEpoch,
    /// Active members, ascending `join_order`.
    pub active_peers: Vec<PeerId>,
    /// The active members who can host, ascending `join_order`: never a
    /// browser player (Decisions PRIV-009, PRIV-010). Pick backups from this
    /// list. Reliable while the host builds a commit; when a device rebuilds
    /// a state it is only what that device has heard, so decide there by what
    /// the representation holds.
    pub host_capable_peers: Vec<PeerId>,
}

#[derive(Clone, PartialEq, Eq, Debug, Error)]
pub enum ReconstructError {
    #[error("not enough material to reconstruct the authoritative state")]
    Insufficient,
    #[error("representation kind does not match this policy")]
    WrongKind,
}

pub trait StateReplicationPolicy {
    fn policy_id(&self) -> u32;
    /// Shape of the representations this policy produces.
    fn representation_kind(&self) -> RepresentationKind;
    fn build_public_state(&self, auth: &[u8], ctx: &CommitContext) -> Vec<u8>;
    fn build_private_state_for(
        &self,
        peer: PeerId,
        auth: &[u8],
        ctx: &CommitContext,
    ) -> Option<Vec<u8>>;
    fn build_recovery_material_for(
        &self,
        peer: PeerId,
        auth: &[u8],
        ctx: &CommitContext,
    ) -> Option<Vec<u8>>;
    /// Whether `peer` holds enough to become host.
    fn migration_capability_for(&self, peer: PeerId, ctx: &CommitContext) -> bool;
    fn reconstruct_authoritative_state(
        &self,
        rep: &StateRepresentation,
        ctx: &CommitContext,
    ) -> Result<Vec<u8>, ReconstructError>;

    /// The representation `peer` receives for `auth`.
    fn build_representation(
        &self,
        peer: PeerId,
        auth: &[u8],
        ctx: &CommitContext,
    ) -> StateRepresentation {
        StateRepresentation::new(
            self.representation_kind(),
            self.build_public_state(auth, ctx),
            self.build_private_state_for(peer, auth, ctx),
            self.build_recovery_material_for(peer, auth, ctx),
        )
    }
}

/// The policy's output for one commit cannot be committed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Error)]
pub enum PolicyError {
    #[error("representation kind does not match the policy")]
    WrongKind,
    /// The commit lists `0` as migration-eligible, but its representation
    /// does not rebuild the authoritative state (PRIV-004, Spec §24.2).
    #[error("peer {0:?} is migration-eligible but cannot rebuild the state")]
    EligibleCannotReconstruct(PeerId),
}

/// The representation `peer` receives, without recovery material when it can
/// never host (PRIV-009): the policy may not know that, and the material would
/// show that player everything.
pub(crate) fn representation_for(
    policy: &dyn StateReplicationPolicy,
    peer: PeerId,
    auth: &[u8],
    ctx: &CommitContext,
) -> StateRepresentation {
    let rep = policy.build_representation(peer, auth, ctx);
    if rep.recovery_material.is_none() || ctx.host_capable_peers.contains(&peer) {
        return rep;
    }
    StateRepresentation::new(rep.kind, rep.public_state, rep.private_state, None)
}

/// Builds the representation of every active peer in `ctx` for `auth`, in
/// `ctx.active_peers` order, and checks the policy against itself: each
/// representation has the policy's kind, and every peer in `eligible` can
/// rebuild exactly `auth` from what it receives.
///
/// The host runs this before it commits, so a policy whose eligibility and
/// recovery material disagree fails the commit instead of producing one that
/// eligible followers would reject.
pub fn build_checked(
    policy: &dyn StateReplicationPolicy,
    auth: &[u8],
    ctx: &CommitContext,
    eligible: &[PeerId],
) -> Result<Vec<(PeerId, StateRepresentation)>, PolicyError> {
    ctx.active_peers
        .iter()
        .map(|&peer| {
            let rep = representation_for(policy, peer, auth, ctx);
            if rep.kind != policy.representation_kind() {
                return Err(PolicyError::WrongKind);
            }
            if eligible.binary_search(&peer).is_ok()
                && policy
                    .reconstruct_authoritative_state(&rep, ctx)
                    .ok()
                    .as_deref()
                    != Some(auth)
            {
                return Err(PolicyError::EligibleCannotReconstruct(peer));
            }
            Ok((peer, rep))
        })
        .collect()
}

/// Every peer receives the full state and may become host.
#[derive(Clone, Copy, Debug, Default)]
pub struct TrustedFullReplication;

impl StateReplicationPolicy for TrustedFullReplication {
    fn policy_id(&self) -> u32 {
        TRUSTED_FULL_REPLICATION_ID
    }

    fn representation_kind(&self) -> RepresentationKind {
        RepresentationKind::Full
    }

    fn build_public_state(&self, auth: &[u8], _ctx: &CommitContext) -> Vec<u8> {
        auth.to_vec()
    }

    fn build_private_state_for(&self, _: PeerId, _: &[u8], _: &CommitContext) -> Option<Vec<u8>> {
        None
    }

    fn build_recovery_material_for(
        &self,
        _: PeerId,
        _: &[u8],
        _: &CommitContext,
    ) -> Option<Vec<u8>> {
        None
    }

    fn migration_capability_for(&self, _: PeerId, _: &CommitContext) -> bool {
        true
    }

    fn reconstruct_authoritative_state(
        &self,
        rep: &StateRepresentation,
        _ctx: &CommitContext,
    ) -> Result<Vec<u8>, ReconstructError> {
        if rep.kind != RepresentationKind::Full {
            return Err(ReconstructError::WrongKind);
        }
        Ok(rep.public_state.clone())
    }
}

/// The policy of a device that never hosts, such as a browser player (web plan
/// P-2): it only names the game's policy, so that the host admits it, and
/// builds nothing. The host never makes such a device a backup (PRIV-009).
/// Use it only with `SessionConfig::host_capable = false`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct JoinOnlyPolicy {
    /// The game's `policy_id`, as on every other device.
    pub policy_id: u32,
    /// The game's `representation_kind`.
    pub kind: RepresentationKind,
}

impl StateReplicationPolicy for JoinOnlyPolicy {
    fn policy_id(&self) -> u32 {
        self.policy_id
    }

    fn representation_kind(&self) -> RepresentationKind {
        self.kind
    }

    fn build_public_state(&self, _: &[u8], _: &CommitContext) -> Vec<u8> {
        Vec::new()
    }

    fn build_private_state_for(&self, _: PeerId, _: &[u8], _: &CommitContext) -> Option<Vec<u8>> {
        None
    }

    fn build_recovery_material_for(
        &self,
        _: PeerId,
        _: &[u8],
        _: &CommitContext,
    ) -> Option<Vec<u8>> {
        None
    }

    fn migration_capability_for(&self, _: PeerId, _: &CommitContext) -> bool {
        false
    }

    /// A full state is checked against the commit; a player's own view cannot be.
    fn reconstruct_authoritative_state(
        &self,
        rep: &StateRepresentation,
        _: &CommitContext,
    ) -> Result<Vec<u8>, ReconstructError> {
        match (self.kind, rep.kind) {
            (RepresentationKind::Full, RepresentationKind::Full) => Ok(rep.public_state.clone()),
            (a, b) if a == b => Err(ReconstructError::Insufficient),
            _ => Err(ReconstructError::WrongKind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> CommitContext {
        CommitContext {
            session_id: SessionId::from_bytes([1; 16]),
            term: Term::INITIAL,
            commit_index: CommitIndex::FIRST,
            state_version: StateVersion::INITIAL,
            membership_epoch: MembershipEpoch::INITIAL,
            active_peers: vec![PeerId::from_bytes([2; 16])],
            host_capable_peers: vec![PeerId::from_bytes([2; 16])],
        }
    }

    #[test]
    fn trusted_full_round_trips() {
        let p = TrustedFullReplication;
        let peer = PeerId::from_bytes([2; 16]);
        let rep = p.build_representation(peer, b"state", &ctx());
        assert_eq!(rep.kind, RepresentationKind::Full);
        assert!(rep.hash_is_valid());
        assert_eq!(
            p.reconstruct_authoritative_state(&rep, &ctx()).unwrap(),
            b"state"
        );
        assert!(p.migration_capability_for(peer, &ctx()));
    }

    /// Claims everyone is eligible but gives recovery material to nobody.
    struct Overclaims;

    impl StateReplicationPolicy for Overclaims {
        fn policy_id(&self) -> u32 {
            99
        }
        fn representation_kind(&self) -> RepresentationKind {
            RepresentationKind::PublicPrivate
        }
        fn build_public_state(&self, _: &[u8], _: &CommitContext) -> Vec<u8> {
            Vec::new()
        }
        fn build_private_state_for(
            &self,
            _: PeerId,
            _: &[u8],
            _: &CommitContext,
        ) -> Option<Vec<u8>> {
            None
        }
        fn build_recovery_material_for(
            &self,
            _: PeerId,
            _: &[u8],
            _: &CommitContext,
        ) -> Option<Vec<u8>> {
            None
        }
        fn migration_capability_for(&self, _: PeerId, _: &CommitContext) -> bool {
            true
        }
        fn reconstruct_authoritative_state(
            &self,
            _: &StateRepresentation,
            _: &CommitContext,
        ) -> Result<Vec<u8>, ReconstructError> {
            Err(ReconstructError::Insufficient)
        }
    }

    #[test]
    fn build_checked_accepts_trusted_full() {
        let c = ctx();
        let reps = build_checked(&TrustedFullReplication, b"s", &c, &c.active_peers).unwrap();
        assert_eq!(reps.len(), 1);
        assert_eq!(reps[0].1.public_state, b"s");
    }

    #[test]
    fn build_checked_refuses_an_eligible_peer_without_material() {
        let c = ctx();
        let peer = c.active_peers[0];
        assert_eq!(
            build_checked(&Overclaims, b"s", &c, &[peer]),
            Err(PolicyError::EligibleCannotReconstruct(peer))
        );
        // Not listed as eligible: no material is fine.
        assert!(build_checked(&Overclaims, b"s", &c, &[]).is_ok());
    }

    #[test]
    fn rejects_wrong_kind() {
        let rep = StateRepresentation::new(RepresentationKind::PublicPrivate, vec![], None, None);
        assert_eq!(
            TrustedFullReplication.reconstruct_authoritative_state(&rep, &ctx()),
            Err(ReconstructError::WrongKind)
        );
    }
}
