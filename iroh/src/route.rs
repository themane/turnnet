//! Iroh dialing data inside a TurnNet `RouteDescriptor` (plan P-2, protocol.md §5).
//!
//! `transport_identity` is the 32-byte Iroh `EndpointId`. `address_data` is an
//! encoded `IrohAddress` in canonical form, so one route has exactly one byte
//! string: the core compares routes byte for byte.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
use prost::Message;
use turnnet_core::protocol::pb;
use turnnet_core::routes::{RouteDescriptor, TransportIdentity, TransportKind};

/// Most direct addresses one route may carry.
pub const MAX_DIRECT_ADDRS: usize = 16;
/// Longest relay URL accepted (Phase 4; unset in `LOCAL_LAN`).
pub const MAX_RELAY_URL_BYTES: usize = 1024;

/// Why a route could not be decoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
pub enum RouteError {
    #[error("route is not an Iroh route")]
    NotIroh,
    #[error("transport identity is not a valid 32-byte Iroh endpoint id")]
    BadEndpointId,
    #[error("address data is not a valid IrohAddress")]
    Malformed,
    #[error("an address has a bad IP length, port, or kind")]
    BadAddress,
    #[error("addresses are not sorted and unique")]
    NotCanonical,
    #[error("more than {MAX_DIRECT_ADDRS} direct addresses")]
    TooManyAddresses,
    #[error("relay URL is empty or too long")]
    BadRelayUrl,
}

/// A decoded Iroh route.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IrohRoute {
    pub endpoint_id: EndpointId,
    /// Sorted, unique, dialable addresses (see [`is_dialable`]).
    pub direct_addrs: Vec<SocketAddr>,
    pub relay_url: Option<String>,
}

impl IrohRoute {
    /// Builds the canonical route for an Iroh address. Addresses that cannot be
    /// dialed from another device without extra context (unspecified, multicast,
    /// port 0, IPv6 link-local, which needs a scope id) are dropped; IPv4-mapped
    /// IPv6 becomes IPv4. Keeps at most [`MAX_DIRECT_ADDRS`] (the lowest in order).
    pub fn from_endpoint_addr(addr: &EndpointAddr) -> Self {
        let mut direct: Vec<SocketAddr> = addr
            .ip_addrs()
            .map(|a| SocketAddr::new(a.ip().to_canonical(), a.port()))
            .filter(is_dialable)
            .collect();
        direct.sort_by(canonical_cmp);
        direct.dedup();
        direct.truncate(MAX_DIRECT_ADDRS);
        let relay_url = addr
            .addrs
            .iter()
            .find_map(|t| match t {
                TransportAddr::Relay(u) => Some(u.to_string()),
                _ => None,
            })
            .filter(|u| !u.is_empty() && u.len() <= MAX_RELAY_URL_BYTES);
        Self {
            endpoint_id: addr.id,
            direct_addrs: direct,
            relay_url,
        }
    }

    /// The Iroh address to dial with no relay: the direct addresses only
    /// (Local LAN, Decisions LAN-002).
    pub fn to_endpoint_addr(&self) -> EndpointAddr {
        self.to_endpoint_addr_with(&[])
    }

    /// The Iroh address to dial: the direct addresses, then the route's relay,
    /// then every other relay in `relays` (NET-010). Iroh tries all of them, so
    /// a device whose home relay changed is still found at its new one when
    /// that is in the list. With `relays` empty (Local LAN) the route's relay
    /// is ignored too: the endpoint has relays disabled.
    pub fn to_endpoint_addr_with(&self, relays: &[RelayUrl]) -> EndpointAddr {
        let direct = self.direct_addrs.iter().copied().map(TransportAddr::Ip);
        let mut via: Vec<RelayUrl> = Vec::new();
        if !relays.is_empty() {
            let own = self
                .relay_url
                .as_deref()
                .and_then(|u| u.parse::<RelayUrl>().ok());
            for u in own.into_iter().chain(relays.iter().cloned()) {
                if !via.contains(&u) {
                    via.push(u);
                }
            }
        }
        EndpointAddr::from_parts(
            self.endpoint_id,
            direct.chain(via.into_iter().map(TransportAddr::Relay)),
        )
    }

    pub fn to_descriptor(&self) -> RouteDescriptor {
        RouteDescriptor {
            transport_kind: TransportKind::Iroh,
            transport_identity: identity_of(self.endpoint_id),
            address_data: self.encode_address(),
        }
    }

    /// The canonical `IrohAddress` bytes.
    pub fn encode_address(&self) -> Vec<u8> {
        pb::IrohAddress {
            direct_addrs: self
                .direct_addrs
                .iter()
                .map(|a| pb::SocketAddress {
                    ip: ip_bytes(a.ip()),
                    port: u32::from(a.port()),
                })
                .collect(),
            relay_url: self.relay_url.clone(),
        }
        .encode_to_vec()
    }

    /// Decodes and checks a route. Unknown protobuf fields are ignored
    /// (protocol.md §1); everything else must be canonical.
    pub fn from_descriptor(route: &RouteDescriptor) -> Result<Self, RouteError> {
        if route.transport_kind != TransportKind::Iroh {
            return Err(RouteError::NotIroh);
        }
        let endpoint_id = endpoint_id_of(&route.transport_identity)?;
        let msg = pb::IrohAddress::decode(route.address_data.as_slice())
            .map_err(|_| RouteError::Malformed)?;
        if msg.direct_addrs.len() > MAX_DIRECT_ADDRS {
            return Err(RouteError::TooManyAddresses);
        }
        let mut direct = Vec::with_capacity(msg.direct_addrs.len());
        for a in &msg.direct_addrs {
            direct.push(decode_socket_addr(a)?);
        }
        if direct
            .windows(2)
            .any(|w| canonical_cmp(&w[0], &w[1]) != std::cmp::Ordering::Less)
        {
            return Err(RouteError::NotCanonical);
        }
        if let Some(u) = &msg.relay_url
            && (u.is_empty() || u.len() > MAX_RELAY_URL_BYTES)
        {
            return Err(RouteError::BadRelayUrl);
        }
        Ok(Self {
            endpoint_id,
            direct_addrs: direct,
            relay_url: msg.relay_url,
        })
    }
}

/// The core's transport identity for an Iroh endpoint: its 32 key bytes.
pub fn identity_of(id: EndpointId) -> TransportIdentity {
    TransportIdentity(id.as_bytes().to_vec())
}

/// Parses a transport identity back into an Iroh endpoint id.
pub fn endpoint_id_of(identity: &TransportIdentity) -> Result<EndpointId, RouteError> {
    let bytes: &[u8; 32] = identity
        .0
        .as_slice()
        .try_into()
        .map_err(|_| RouteError::BadEndpointId)?;
    EndpointId::from_bytes(bytes).map_err(|_| RouteError::BadEndpointId)
}

/// Whether another device on the network could dial this address as is.
pub fn is_dialable(a: &SocketAddr) -> bool {
    if a.port() == 0 {
        return false;
    }
    match a.ip() {
        IpAddr::V4(ip) => !(ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast()),
        IpAddr::V6(ip) => {
            !(ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unicast_link_local()
                || ip.to_ipv4_mapped().is_some())
        }
    }
}

/// Canonical order: IPv4 before IPv6, then address bytes, then port.
fn canonical_cmp(a: &SocketAddr, b: &SocketAddr) -> std::cmp::Ordering {
    let key = |s: &SocketAddr| (s.is_ipv6(), ip_bytes(s.ip()), s.port());
    key(a).cmp(&key(b))
}

fn ip_bytes(ip: IpAddr) -> Vec<u8> {
    match ip {
        IpAddr::V4(v) => v.octets().to_vec(),
        IpAddr::V6(v) => v.octets().to_vec(),
    }
}

fn decode_socket_addr(a: &pb::SocketAddress) -> Result<SocketAddr, RouteError> {
    let ip = match a.ip.len() {
        4 => IpAddr::V4(Ipv4Addr::from(
            <[u8; 4]>::try_from(a.ip.as_slice()).expect("len 4"),
        )),
        16 => IpAddr::V6(Ipv6Addr::from(
            <[u8; 16]>::try_from(a.ip.as_slice()).expect("len 16"),
        )),
        _ => return Err(RouteError::BadAddress),
    };
    let port = u16::try_from(a.port).map_err(|_| RouteError::BadAddress)?;
    let s = SocketAddr::new(ip, port);
    if !is_dialable(&s) {
        return Err(RouteError::BadAddress);
    }
    Ok(s)
}

#[cfg(test)]
mod tests;
