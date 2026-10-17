//! Transport-neutral dialing information (plan §3 `routes/`).

use crate::protocol::pb;

/// Opaque identity the transport authenticates for the remote end of a link
/// (an Iroh node id, a simulated node id, ...). Never used as a `PeerId`.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub struct TransportIdentity(pub Vec<u8>);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TransportKind {
    Simulated,
    Iroh,
    Nearby,
    WifiAware,
}

impl TransportKind {
    pub fn to_pb(self) -> pb::TransportKind {
        match self {
            Self::Simulated => pb::TransportKind::Simulated,
            Self::Iroh => pb::TransportKind::Iroh,
            Self::Nearby => pb::TransportKind::Nearby,
            Self::WifiAware => pb::TransportKind::WifiAware,
        }
    }

    pub fn from_pb(v: i32) -> Option<Self> {
        Some(match pb::TransportKind::try_from(v).ok()? {
            pb::TransportKind::Simulated => Self::Simulated,
            pb::TransportKind::Iroh => Self::Iroh,
            pb::TransportKind::Nearby => Self::Nearby,
            pb::TransportKind::WifiAware => Self::WifiAware,
            pb::TransportKind::Unspecified => return None,
        })
    }
}

/// How to reach a peer. `address_data` is opaque to the core.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct RouteDescriptor {
    pub transport_kind: TransportKind,
    pub transport_identity: TransportIdentity,
    pub address_data: Vec<u8>,
}

impl RouteDescriptor {
    pub fn to_pb(&self) -> pb::RouteDescriptor {
        pb::RouteDescriptor {
            transport_kind: self.transport_kind.to_pb() as i32,
            transport_identity: self.transport_identity.0.clone(),
            address_data: self.address_data.clone(),
        }
    }

    pub fn from_pb(r: &pb::RouteDescriptor) -> Option<Self> {
        Some(Self {
            transport_kind: TransportKind::from_pb(r.transport_kind)?,
            transport_identity: TransportIdentity(r.transport_identity.clone()),
            address_data: r.address_data.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pb_round_trip() {
        let r = RouteDescriptor {
            transport_kind: TransportKind::Simulated,
            transport_identity: TransportIdentity(vec![1, 2]),
            address_data: vec![3],
        };
        assert_eq!(RouteDescriptor::from_pb(&r.to_pb()), Some(r));
        assert_eq!(
            RouteDescriptor::from_pb(&pb::RouteDescriptor::default()),
            None
        );
    }
}
