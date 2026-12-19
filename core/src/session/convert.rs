//! Conversions between wire (protobuf) and domain types, with validation.

use thiserror::Error;

use crate::commit::{CommitKind, CommitMeta};
use crate::ids::{
    ActionId, CommitIndex, Hash32, IdLengthError, JoinOrder, MembershipEpoch, PeerId, SessionId,
    StateVersion, Term,
};
use crate::membership::{MemberStatus, PeerMembership, Roster, RosterError};
use crate::protocol::pb;
use crate::state::{RepresentationKind, StateRepresentation};

#[derive(Clone, PartialEq, Eq, Debug, Error)]
pub enum ConvertError {
    #[error(transparent)]
    Length(#[from] IdLengthError),
    #[error("unknown or unspecified enum value in `{0}`")]
    Enum(&'static str),
    #[error(transparent)]
    Roster(#[from] RosterError),
}

pub fn peer(b: &[u8]) -> Result<PeerId, ConvertError> {
    Ok(PeerId::try_from_slice(b)?)
}

pub fn session(b: &[u8]) -> Result<SessionId, ConvertError> {
    Ok(SessionId::try_from_slice(b)?)
}

pub fn hash(b: &[u8]) -> Result<Hash32, ConvertError> {
    Ok(Hash32::try_from_slice(b)?)
}

pub fn meta_to_pb(m: &CommitMeta) -> pb::CommitMeta {
    pb::CommitMeta {
        session_id: m.session_id.as_bytes().to_vec(),
        term: m.term.get(),
        commit_index: m.commit_index.get(),
        previous_commit_hash: m.previous_commit_hash.as_bytes().to_vec(),
        commit_kind: kind_to_pb(m.commit_kind) as i32,
        state_version: m.state_version.get(),
        membership_epoch: m.membership_epoch.get(),
        host_peer_id: m.host_peer_id.as_bytes().to_vec(),
        roster_hash: m.roster_hash.as_bytes().to_vec(),
        logical_state_hash: m.logical_state_hash.as_bytes().to_vec(),
        next_join_order: m.next_join_order.get(),
        policy_id: m.policy_id,
        migration_eligible_peers: m
            .migration_eligible_peers
            .iter()
            .map(|p| p.as_bytes().to_vec())
            .collect(),
        migration_eligibility_digest: m.migration_eligibility_digest.as_bytes().to_vec(),
        policy_metadata_digest: m.policy_metadata_digest.map(|h| h.as_bytes().to_vec()),
        committed_action_id: m.committed_action_id.map(|a| a.as_bytes().to_vec()),
        affected_peer_id: m.affected_peer_id.map(|p| p.as_bytes().to_vec()),
        commit_hash: m.commit_hash.as_bytes().to_vec(),
    }
}

fn kind_to_pb(k: CommitKind) -> pb::CommitKind {
    match k {
        CommitKind::InitialState => pb::CommitKind::InitialState,
        CommitKind::GameAction => pb::CommitKind::GameAction,
        CommitKind::MemberJoin => pb::CommitKind::MemberJoin,
        CommitKind::MemberLeave => pb::CommitKind::MemberLeave,
        CommitKind::MemberRemove => pb::CommitKind::MemberRemove,
        CommitKind::PolicyMetadataChange => pb::CommitKind::PolicyMetadataChange,
    }
}

pub fn meta_from_pb(m: &pb::CommitMeta) -> Result<CommitMeta, ConvertError> {
    Ok(CommitMeta {
        session_id: session(&m.session_id)?,
        term: Term::new(m.term),
        commit_index: CommitIndex::new(m.commit_index),
        previous_commit_hash: hash(&m.previous_commit_hash)?,
        commit_kind: CommitKind::from_code(m.commit_kind)
            .ok_or(ConvertError::Enum("commit_kind"))?,
        state_version: StateVersion::new(m.state_version),
        membership_epoch: MembershipEpoch::new(m.membership_epoch),
        host_peer_id: peer(&m.host_peer_id)?,
        roster_hash: hash(&m.roster_hash)?,
        logical_state_hash: hash(&m.logical_state_hash)?,
        next_join_order: JoinOrder::new(m.next_join_order),
        migration_eligible_peers: m
            .migration_eligible_peers
            .iter()
            .map(|p| peer(p))
            .collect::<Result<_, _>>()?,
        policy_id: m.policy_id,
        migration_eligibility_digest: hash(&m.migration_eligibility_digest)?,
        policy_metadata_digest: m.policy_metadata_digest.as_deref().map(hash).transpose()?,
        committed_action_id: m
            .committed_action_id
            .as_deref()
            .map(ActionId::try_from_slice)
            .transpose()?,
        affected_peer_id: m.affected_peer_id.as_deref().map(peer).transpose()?,
        commit_hash: hash(&m.commit_hash)?,
    })
}

pub fn roster_to_pb(r: &Roster) -> pb::Roster {
    pb::Roster {
        members: r
            .members()
            .iter()
            .map(|m| pb::RosterMember {
                peer_id: m.peer_id.as_bytes().to_vec(),
                join_order: m.join_order.get(),
                status: match m.status {
                    MemberStatus::Active => pb::MemberStatus::Active,
                    MemberStatus::Left => pb::MemberStatus::Left,
                    MemberStatus::Removed => pb::MemberStatus::Removed,
                } as i32,
                admission_commit_index: m.admission_commit_index.get(),
                reconnect_verifier: m.reconnect_verifier.as_bytes().to_vec(),
                display_metadata: m.display_metadata.clone(),
            })
            .collect(),
    }
}

/// `next_join_order` comes from the commit metadata that binds this roster.
pub fn roster_from_pb(r: &pb::Roster, next_join_order: JoinOrder) -> Result<Roster, ConvertError> {
    let members = r
        .members
        .iter()
        .map(|m| {
            Ok(PeerMembership {
                peer_id: peer(&m.peer_id)?,
                join_order: JoinOrder::new(m.join_order),
                status: MemberStatus::from_code(m.status).ok_or(ConvertError::Enum("status"))?,
                admission_commit_index: CommitIndex::new(m.admission_commit_index),
                reconnect_verifier: hash(&m.reconnect_verifier)?,
                display_metadata: m.display_metadata.clone(),
            })
        })
        .collect::<Result<Vec<_>, ConvertError>>()?;
    Ok(Roster::from_members(members, next_join_order)?)
}

pub fn rep_to_pb(r: &StateRepresentation) -> pb::StateRepresentation {
    pb::StateRepresentation {
        kind: match r.kind {
            RepresentationKind::Full => pb::RepresentationKind::Full,
            RepresentationKind::PublicPrivate => pb::RepresentationKind::PublicPrivate,
        } as i32,
        public_state: r.public_state.clone(),
        private_state: r.private_state.clone(),
        recovery_material: r.recovery_material.clone(),
        representation_hash: r.representation_hash.as_bytes().to_vec(),
    }
}

pub fn rep_from_pb(r: &pb::StateRepresentation) -> Result<StateRepresentation, ConvertError> {
    Ok(StateRepresentation {
        kind: RepresentationKind::from_code(r.kind).ok_or(ConvertError::Enum("kind"))?,
        public_state: r.public_state.clone(),
        private_state: r.private_state.clone(),
        recovery_material: r.recovery_material.clone(),
        representation_hash: hash(&r.representation_hash)?,
    })
}

pub fn head_to_pb(term: Term, index: CommitIndex, hash: Hash32) -> pb::CommitHead {
    pb::CommitHead {
        term: term.get(),
        commit_index: index.get(),
        commit_hash: hash.as_bytes().to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commit::testkit::*;

    #[test]
    fn meta_round_trip() {
        let chain = action_chain(peer_id(1), 2);
        for m in chain.metas() {
            assert_eq!(&meta_from_pb(&meta_to_pb(m)).unwrap(), m);
        }
    }

    fn peer_id(b: u8) -> PeerId {
        crate::commit::testkit::peer(b)
    }

    #[test]
    fn meta_rejects_bad_lengths_and_kind() {
        let m = initial(peer_id(1));
        let mut p = meta_to_pb(&m);
        p.commit_hash.pop();
        assert!(matches!(meta_from_pb(&p), Err(ConvertError::Length(_))));
        let mut p = meta_to_pb(&m);
        p.commit_kind = 0;
        assert_eq!(meta_from_pb(&p), Err(ConvertError::Enum("commit_kind")));
    }

    #[test]
    fn roster_and_rep_round_trip() {
        let mut r = Roster::new(
            peer_id(1),
            Hash32::from_bytes([1; 32]),
            b"h".to_vec(),
            CommitIndex::FIRST,
        )
        .unwrap();
        r.admit(
            peer_id(2),
            Hash32::from_bytes([2; 32]),
            vec![],
            CommitIndex::new(2),
        )
        .unwrap();
        r.mark_left(peer_id(2)).unwrap();
        let back = roster_from_pb(&roster_to_pb(&r), r.next_join_order()).unwrap();
        assert_eq!(back, r);
        let rep = StateRepresentation::new(RepresentationKind::Full, b"s".to_vec(), None, None);
        assert_eq!(rep_from_pb(&rep_to_pb(&rep)).unwrap(), rep);
    }
}
