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
///
/// `Debug` shows only the lengths of the states, unless `unredacted-debug` is
/// enabled: raw game state, hidden cards and recovery material stay out of
/// logs (Spec §53).
#[derive(Clone, PartialEq, Eq)]
pub struct StateRepresentation {
    pub kind: RepresentationKind,
    pub public_state: Vec<u8>,
    pub private_state: Option<Vec<u8>>,
    pub recovery_material: Option<Vec<u8>>,
    pub representation_hash: Hash32,
}

impl std::fmt::Debug for StateRepresentation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("StateRepresentation");
        d.field("kind", &self.kind);
        if cfg!(feature = "unredacted-debug") {
            d.field("public_state", &self.public_state)
                .field("private_state", &self.private_state)
                .field("recovery_material", &self.recovery_material);
        } else {
            let len = |v: &Option<Vec<u8>>| v.as_ref().map(Vec::len);
            d.field(
                "public_state",
                &format_args!("<{} bytes>", self.public_state.len()),
            )
            .field(
                "private_state",
                &format_args!("{:?} bytes", len(&self.private_state)),
            )
            .field(
                "recovery_material",
                &format_args!("{:?} bytes", len(&self.recovery_material)),
            );
        }
        d.field("representation_hash", &self.representation_hash)
            .finish()
    }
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

#[cfg(test)]
#[cfg(not(feature = "unredacted-debug"))]
mod debug_tests {
    use super::*;

    #[test]
    fn debug_hides_state_bytes() {
        let r = StateRepresentation::new(
            RepresentationKind::PublicPrivate,
            b"public-board".to_vec(),
            Some(b"secret-hand".to_vec()),
            Some(b"recovery-key".to_vec()),
        );
        let s = format!("{r:?}");
        for word in ["public-board", "secret-hand", "recovery-key"] {
            let bytes = format!("{:?}", word.as_bytes());
            assert!(!s.contains(&bytes), "{s}");
        }
        assert!(s.contains("<12 bytes>"), "{s}");
        assert!(s.contains("Some(11) bytes"), "{s}");
    }
}
