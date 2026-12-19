//! Invites and host-local join capabilities (Spec §14, C-16).
//!
//! An invite tells a joiner where the host is and carries a random
//! [`JoinCapability`]. The host keeps only a verifier of each capability, plus
//! its policy: expiry, maximum uses and revocation. Invites are not replicated,
//! so after a host change the new host must issue fresh ones.

use std::collections::BTreeMap;

use prost::Message;
use rand_core::RngCore;
use thiserror::Error;

use crate::config::PlayProfile;
use crate::hash;
use crate::ids::{Hash32, InviteId, JoinCapability, SessionId};
use crate::protocol::{PROTOCOL_MAJOR, PROTOCOL_MINOR, pb};
use crate::routes::RouteDescriptor;
use crate::session::Millis;

/// Current `invite_version`.
pub const INVITE_VERSION: u32 = 1;

/// Largest encoded invite `TurnNetInvite::decode` accepts.
pub const MAX_INVITE_BYTES: usize = 4 * 1024;

/// What the host wants from a new invite.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct InviteOptions {
    /// The invite stops working this long after creation, by the host's clock.
    pub ttl_ms: Option<u64>,
    /// The invite stops working after this many successful joins.
    pub max_uses: Option<u32>,
}

/// A shareable invite. Treat it as a password: it admits whoever holds it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TurnNetInvite {
    pub protocol_major: u32,
    pub protocol_minor_hint: u32,
    pub session_id: SessionId,
    pub app_id: Vec<u8>,
    pub host_route: RouteDescriptor,
    pub invite_id: InviteId,
    pub capability: JoinCapability,
    pub host_display_metadata: Vec<u8>,
    pub play_profile: PlayProfile,
}

#[derive(Clone, PartialEq, Eq, Debug, Error)]
pub enum InviteDecodeError {
    #[error("invite is larger than {MAX_INVITE_BYTES} bytes")]
    TooLarge,
    #[error("invite does not decode")]
    Malformed,
    #[error("unsupported invite version {0}")]
    Version(u32),
    #[error("invite field `{0}` is invalid")]
    Field(&'static str),
}

impl TurnNetInvite {
    /// Bytes for a QR code, link or file.
    pub fn encode(&self) -> Vec<u8> {
        pb::TurnNetInvite {
            invite_version: INVITE_VERSION,
            protocol_major: self.protocol_major,
            protocol_minor_hint: self.protocol_minor_hint,
            session_id: self.session_id.as_bytes().to_vec(),
            app_id: self.app_id.clone(),
            host_route: Some(self.host_route.to_pb()),
            invite_id: self.invite_id.as_bytes().to_vec(),
            join_capability: self.capability.expose().to_vec(),
            host_display_metadata: self.host_display_metadata.clone(),
            play_profile: match self.play_profile {
                PlayProfile::LocalLan => 1,
                PlayProfile::Internet => 2,
            },
        }
        .encode_to_vec()
    }

    /// Parses and validates an encoded invite. The protocol version is checked
    /// when joining, so an incompatible invite still decodes.
    pub fn decode(bytes: &[u8]) -> Result<Self, InviteDecodeError> {
        if bytes.len() > MAX_INVITE_BYTES {
            return Err(InviteDecodeError::TooLarge);
        }
        let p = pb::TurnNetInvite::decode(bytes).map_err(|_| InviteDecodeError::Malformed)?;
        if p.invite_version != INVITE_VERSION {
            return Err(InviteDecodeError::Version(p.invite_version));
        }
        let field = InviteDecodeError::Field;
        Ok(Self {
            protocol_major: p.protocol_major,
            protocol_minor_hint: p.protocol_minor_hint,
            session_id: SessionId::try_from_slice(&p.session_id)
                .map_err(|_| field("session_id"))?,
            app_id: p.app_id,
            host_route: p
                .host_route
                .as_ref()
                .and_then(RouteDescriptor::from_pb)
                .ok_or(field("host_route"))?,
            invite_id: InviteId::try_from_slice(&p.invite_id).map_err(|_| field("invite_id"))?,
            capability: JoinCapability::try_from_slice(&p.join_capability)
                .map_err(|_| field("join_capability"))?,
            host_display_metadata: p.host_display_metadata,
            play_profile: match p.play_profile {
                1 => PlayProfile::LocalLan,
                2 => PlayProfile::Internet,
                _ => return Err(field("play_profile")),
            },
        })
    }
}

/// Why the host refused a presented capability.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Error)]
pub enum CapabilityError {
    /// Unknown, revoked or used up.
    #[error("join capability is invalid")]
    Invalid,
    #[error("join capability expired")]
    Expired,
}

#[derive(Clone, Debug)]
struct InviteRecord {
    verifier: Hash32,
    expires_at: Option<Millis>,
    max_uses: Option<u32>,
    uses: u32,
    revoked: bool,
}

/// The host's invites. Never replicated (C-16).
#[derive(Clone, Debug, Default)]
pub struct InviteStore {
    records: BTreeMap<InviteId, InviteRecord>,
}

impl InviteStore {
    /// Issues a new capability and remembers only its verifier.
    pub fn create<R: RngCore + ?Sized>(
        &mut self,
        rng: &mut R,
        session_id: SessionId,
        now: Millis,
        opts: InviteOptions,
    ) -> (InviteId, JoinCapability) {
        let id = InviteId::random(rng);
        let capability = JoinCapability::random(rng);
        self.records.insert(
            id,
            InviteRecord {
                verifier: hash::join_capability_verifier(session_id, &capability),
                expires_at: opts.ttl_ms.map(|t| now.saturating_add(t)),
                max_uses: opts.max_uses,
                uses: 0,
                revoked: false,
            },
        );
        (id, capability)
    }

    /// Finds the invite `capability` belongs to and checks it may admit one
    /// more peer now. Does not count a use; see [`Self::record_use`].
    pub fn check(
        &self,
        session_id: SessionId,
        capability: &JoinCapability,
        now: Millis,
    ) -> Result<InviteId, CapabilityError> {
        let verifier = hash::join_capability_verifier(session_id, capability);
        // Every record is compared, so timing does not reveal which one matched.
        let mut found = None;
        for (id, r) in &self.records {
            if r.verifier.ct_eq(&verifier) {
                found = Some((*id, r));
            }
        }
        let (id, r) = found.ok_or(CapabilityError::Invalid)?;
        if r.revoked || r.max_uses.is_some_and(|m| r.uses >= m) {
            return Err(CapabilityError::Invalid);
        }
        if r.expires_at.is_some_and(|t| now >= t) {
            return Err(CapabilityError::Expired);
        }
        Ok(id)
    }

    /// Counts one successful join through `id`.
    pub fn record_use(&mut self, id: InviteId) {
        if let Some(r) = self.records.get_mut(&id) {
            r.uses = r.uses.saturating_add(1);
        }
    }

    /// Returns `false` if no such invite exists.
    pub fn revoke(&mut self, id: InviteId) -> bool {
        match self.records.get_mut(&id) {
            Some(r) => {
                r.revoked = true;
                true
            }
            None => false,
        }
    }

    /// Successful joins through `id` so far.
    pub fn uses(&self, id: InviteId) -> Option<u32> {
        self.records.get(&id).map(|r| r.uses)
    }
}

/// Builds the invite the app will share.
pub(crate) fn build_invite(
    session_id: SessionId,
    app_id: Vec<u8>,
    host_route: RouteDescriptor,
    invite_id: InviteId,
    capability: JoinCapability,
    host_display_metadata: Vec<u8>,
    play_profile: PlayProfile,
) -> TurnNetInvite {
    TurnNetInvite {
        protocol_major: PROTOCOL_MAJOR,
        protocol_minor_hint: PROTOCOL_MINOR,
        session_id,
        app_id,
        host_route,
        invite_id,
        capability,
        host_display_metadata,
        play_profile,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::{TransportIdentity, TransportKind};
    use rand_chacha::ChaCha8Rng;
    use rand_core::SeedableRng;

    fn sid() -> SessionId {
        SessionId::from_bytes([7; 16])
    }

    fn store_with(opts: InviteOptions) -> (InviteStore, InviteId, JoinCapability) {
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        let mut s = InviteStore::default();
        let (id, cap) = s.create(&mut rng, sid(), Millis(1_000), opts);
        (s, id, cap)
    }

    #[test]
    fn valid_capability_is_found() {
        let (s, id, cap) = store_with(InviteOptions::default());
        assert_eq!(s.check(sid(), &cap, Millis(10_000_000)), Ok(id));
    }

    #[test]
    fn unknown_or_other_session_capability_is_invalid() {
        let (s, _, cap) = store_with(InviteOptions::default());
        let other = JoinCapability::from_bytes([1; 32]);
        assert_eq!(
            s.check(sid(), &other, Millis(0)),
            Err(CapabilityError::Invalid)
        );
        let elsewhere = SessionId::from_bytes([8; 16]);
        assert_eq!(
            s.check(elsewhere, &cap, Millis(0)),
            Err(CapabilityError::Invalid)
        );
    }

    #[test]
    fn expiry_is_relative_to_creation() {
        let (s, id, cap) = store_with(InviteOptions {
            ttl_ms: Some(500),
            max_uses: None,
        });
        assert_eq!(s.check(sid(), &cap, Millis(1_499)), Ok(id));
        assert_eq!(
            s.check(sid(), &cap, Millis(1_500)),
            Err(CapabilityError::Expired)
        );
    }

    #[test]
    fn max_uses_and_revocation() {
        let (mut s, id, cap) = store_with(InviteOptions {
            ttl_ms: None,
            max_uses: Some(2),
        });
        s.record_use(id);
        assert!(s.check(sid(), &cap, Millis(0)).is_ok());
        s.record_use(id);
        assert_eq!(s.uses(id), Some(2));
        assert_eq!(
            s.check(sid(), &cap, Millis(0)),
            Err(CapabilityError::Invalid)
        );

        let (mut s, id, cap) = store_with(InviteOptions::default());
        assert!(s.revoke(id));
        assert!(!s.revoke(InviteId::from_bytes([0; 16])));
        assert_eq!(
            s.check(sid(), &cap, Millis(0)),
            Err(CapabilityError::Invalid)
        );
    }

    #[test]
    fn invite_round_trips_and_rejects_garbage() {
        let inv = build_invite(
            sid(),
            b"app".to_vec(),
            RouteDescriptor {
                transport_kind: TransportKind::Simulated,
                transport_identity: TransportIdentity(vec![1, 2, 3, 4]),
                address_data: Vec::new(),
            },
            InviteId::from_bytes([3; 16]),
            JoinCapability::from_bytes([4; 32]),
            b"host".to_vec(),
            PlayProfile::Internet,
        );
        assert_eq!(TurnNetInvite::decode(&inv.encode()), Ok(inv.clone()));
        assert!(TurnNetInvite::decode(&[0xff; 8]).is_err());
        assert_eq!(
            TurnNetInvite::decode(&vec![0; MAX_INVITE_BYTES + 1]),
            Err(InviteDecodeError::TooLarge)
        );
        let mut p = pb::TurnNetInvite::decode(inv.encode().as_slice()).unwrap();
        p.join_capability.pop();
        assert_eq!(
            TurnNetInvite::decode(&p.encode_to_vec()),
            Err(InviteDecodeError::Field("join_capability"))
        );
        p.invite_version = 9;
        assert_eq!(
            TurnNetInvite::decode(&p.encode_to_vec()),
            Err(InviteDecodeError::Version(9))
        );
    }
}
