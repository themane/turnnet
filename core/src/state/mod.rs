//! Authoritative state and per-peer representations (Implementation Spec §22).

/// Shape of a state representation delivered to one peer. Discriminants are
/// the wire and hash codes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum RepresentationKind {
    /// Full authoritative state (trusted full replication).
    Full = 1,
    /// Public state plus optional recipient-specific private/recovery material.
    PublicPrivate = 2,
}

impl RepresentationKind {
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub const fn from_code(code: i32) -> Option<Self> {
        Some(match code {
            1 => Self::Full,
            2 => Self::PublicPrivate,
            _ => return None,
        })
    }
}

use crate::hash;
use crate::ids::Hash32;

/// The state a peer holds for the head commit, in the shape the policy
/// delivered it (plan §4.4). Under trusted full replication `public_state` is
/// the whole authoritative state.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StateRepresentation {
    pub kind: RepresentationKind,
    pub public_state: Vec<u8>,
    pub private_state: Option<Vec<u8>>,
    pub recovery_material: Option<Vec<u8>>,
    pub representation_hash: Hash32,
}

impl StateRepresentation {
    /// Builds a representation and computes its hash.
    pub fn new(
        kind: RepresentationKind,
        public_state: Vec<u8>,
        private_state: Option<Vec<u8>>,
        recovery_material: Option<Vec<u8>>,
    ) -> Self {
        let representation_hash = hash::representation_hash(
            kind,
            &public_state,
            private_state.as_deref(),
            recovery_material.as_deref(),
        );
        Self {
            kind,
            public_state,
            private_state,
            recovery_material,
            representation_hash,
        }
    }

    /// Bytes of state this representation carries: public, private and recovery.
    pub fn payload_len(&self) -> usize {
        self.public_state.len()
            + self.private_state.as_ref().map_or(0, Vec::len)
            + self.recovery_material.as_ref().map_or(0, Vec::len)
    }

    /// Whether `representation_hash` matches the contents.
    pub fn hash_is_valid(&self) -> bool {
        let expected = hash::representation_hash(
            self.kind,
            &self.public_state,
            self.private_state.as_deref(),
            self.recovery_material.as_deref(),
        );
        expected.ct_eq(&self.representation_hash)
    }
}
