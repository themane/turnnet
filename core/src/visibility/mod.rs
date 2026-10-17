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

    #[test]
    fn rejects_wrong_kind() {
        let rep = StateRepresentation::new(RepresentationKind::PublicPrivate, vec![], None, None);
        assert_eq!(
            TrustedFullReplication.reconstruct_authoritative_state(&rep, &ctx()),
            Err(ReconstructError::WrongKind)
        );
    }
}
