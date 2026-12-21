use super::*;
use iroh::SecretKey;

fn id(seed: u8) -> EndpointId {
    SecretKey::from_bytes(&[seed; 32]).public()
}

fn sa(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn route_with(addrs: Vec<pb::SocketAddress>, relay: Option<String>) -> RouteDescriptor {
    RouteDescriptor {
        transport_kind: TransportKind::Iroh,
        transport_identity: identity_of(id(1)),
        address_data: pb::IrohAddress {
            direct_addrs: addrs,
            relay_url: relay,
        }
        .encode_to_vec(),
    }
}

fn pb_addr(ip: &[u8], port: u32) -> pb::SocketAddress {
    pb::SocketAddress {
        ip: ip.to_vec(),
        port,
    }
}

// Golden vectors, derived by hand from the protobuf encoding (protocol.md §5).
// If one fails, the wire encoding of routes changed.
#[test]
fn golden_ipv4_only() {
    let r = IrohRoute {
        endpoint_id: id(1),
        direct_addrs: vec![sa("192.168.1.20:49152")],
        relay_url: None,
    };
    // 0a 0a { 0a 04 c0a80114 | 10 808003 }
    assert_eq!(hex(&r.encode_address()), "0a0a0a04c0a8011410808003");
}

#[test]
fn golden_ipv4_ipv6_relay() {
    let r = IrohRoute {
        endpoint_id: id(1),
        direct_addrs: vec![sa("10.0.0.2:7"), sa("[2001:db8::1]:7")],
        relay_url: Some("https://r.example/".into()),
    };
    let expected = concat!(
        "0a08",
        "0a040a000002",
        "1007",
        "0a14",
        "0a1020010db8000000000000000000000001",
        "1007",
        "1212",
        "68747470733a2f2f722e6578616d706c652f",
    );
    assert_eq!(hex(&r.encode_address()), expected);
}

#[test]
fn golden_empty() {
    let r = IrohRoute {
        endpoint_id: id(1),
        direct_addrs: vec![],
        relay_url: None,
    };
    assert_eq!(r.encode_address(), Vec::<u8>::new());
    assert_eq!(IrohRoute::from_descriptor(&r.to_descriptor()), Ok(r));
}

#[test]
fn descriptor_round_trip() {
    let r = IrohRoute {
        endpoint_id: id(3),
        direct_addrs: vec![
            sa("10.0.0.2:7"),
            sa("192.168.1.20:5"),
            sa("[2001:db8::1]:7"),
        ],
        relay_url: None,
    };
    let d = r.to_descriptor();
    assert_eq!(d.transport_kind, TransportKind::Iroh);
    assert_eq!(d.transport_identity.0, id(3).as_bytes().to_vec());
    assert_eq!(IrohRoute::from_descriptor(&d), Ok(r.clone()));
    // Also through the core's own protobuf form, as routes travel on the wire.
    let back = RouteDescriptor::from_pb(&d.to_pb()).unwrap();
    assert_eq!(IrohRoute::from_descriptor(&back), Ok(r.clone()));
    assert_eq!(r.to_endpoint_addr().id, id(3));
    assert_eq!(r.to_endpoint_addr().ip_addrs().count(), 3);
}

#[test]
fn from_endpoint_addr_is_canonical() {
    let addr = EndpointAddr::from_parts(
        id(2),
        [
            sa("[2001:db8::1]:9"),
            sa("192.168.1.20:5"),
            sa("10.0.0.2:7"),
            sa("[fe80::1]:7"),         // link-local v6: needs a scope id, dropped
            sa("0.0.0.0:7"),           // unspecified, dropped
            sa("10.0.0.3:0"),          // port 0, dropped
            sa("[::ffff:10.0.0.9]:7"), // mapped: becomes 10.0.0.9
            sa("224.0.0.251:5353"),    // multicast, dropped
        ]
        .into_iter()
        .map(TransportAddr::Ip),
    );
    let r = IrohRoute::from_endpoint_addr(&addr);
    assert_eq!(
        r.direct_addrs,
        vec![
            sa("10.0.0.2:7"),
            sa("10.0.0.9:7"),
            sa("192.168.1.20:5"),
            sa("[2001:db8::1]:9")
        ]
    );
    assert_eq!(r.relay_url, None);
    // Same input in another order gives the same bytes.
    let addr2 = EndpointAddr::from_parts(
        id(2),
        [
            sa("[2001:db8::1]:9"),
            sa("10.0.0.2:7"),
            sa("[::ffff:10.0.0.9]:7"),
            sa("192.168.1.20:5"),
        ]
        .into_iter()
        .map(TransportAddr::Ip),
    );
    assert_eq!(
        IrohRoute::from_endpoint_addr(&addr2).encode_address(),
        r.encode_address()
    );
    assert_eq!(IrohRoute::from_descriptor(&r.to_descriptor()), Ok(r));
}

#[test]
fn from_endpoint_addr_keeps_at_most_sixteen() {
    let addr = EndpointAddr::from_parts(
        id(2),
        (1..=20u16).map(|p| TransportAddr::Ip(sa(&format!("10.0.0.1:{p}")))),
    );
    let r = IrohRoute::from_endpoint_addr(&addr);
    assert_eq!(r.direct_addrs.len(), MAX_DIRECT_ADDRS);
    assert_eq!(r.direct_addrs[0], sa("10.0.0.1:1"));
    assert!(IrohRoute::from_descriptor(&r.to_descriptor()).is_ok());
}

#[test]
fn rejects_non_iroh_route() {
    let mut d = route_with(vec![], None);
    d.transport_kind = TransportKind::Simulated;
    assert_eq!(IrohRoute::from_descriptor(&d), Err(RouteError::NotIroh));
}

#[test]
fn rejects_bad_endpoint_id() {
    let mut d = route_with(vec![], None);
    d.transport_identity = TransportIdentity(vec![1; 31]);
    assert_eq!(
        IrohRoute::from_descriptor(&d),
        Err(RouteError::BadEndpointId)
    );
    d.transport_identity = TransportIdentity(vec![1; 33]);
    assert_eq!(
        IrohRoute::from_descriptor(&d),
        Err(RouteError::BadEndpointId)
    );
    d.transport_identity = TransportIdentity(vec![]);
    assert_eq!(
        IrohRoute::from_descriptor(&d),
        Err(RouteError::BadEndpointId)
    );
    // 32 bytes that are not a valid ed25519 point.
    let bad = (0..=255u8)
        .map(|b| vec![b; 32])
        .find(|v| EndpointId::from_bytes(v.as_slice().try_into().unwrap()).is_err())
        .expect("some 32-byte pattern is not a curve point");
    d.transport_identity = TransportIdentity(bad);
    assert_eq!(
        IrohRoute::from_descriptor(&d),
        Err(RouteError::BadEndpointId)
    );
}

#[test]
fn rejects_garbage_address_data() {
    let mut d = route_with(vec![], None);
    d.address_data = vec![0xff, 0xff, 0xff];
    assert_eq!(IrohRoute::from_descriptor(&d), Err(RouteError::Malformed));
    d.address_data = vec![0x0a, 0x05, 0x01]; // length past the end
    assert_eq!(IrohRoute::from_descriptor(&d), Err(RouteError::Malformed));
}

#[test]
fn rejects_bad_addresses() {
    for (ip, port) in [
        (&[10, 0, 0, 1, 2][..], 7u32), // 5-byte IP
        (&[][..], 7),                  // empty IP
        (&[10, 0, 0, 1][..], 0),       // port 0
        (&[10, 0, 0, 1][..], 65_536),  // port too big
        (&[0, 0, 0, 0][..], 7),        // unspecified
        (&[224, 0, 0, 251][..], 7),    // multicast
        (&[255, 255, 255, 255][..], 7),
        (
            &[0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1][..],
            7,
        ), // link-local v6
        (
            &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 10, 0, 0, 1][..],
            7,
        ), // mapped v4
    ] {
        let d = route_with(vec![pb_addr(ip, port)], None);
        assert_eq!(
            IrohRoute::from_descriptor(&d),
            Err(RouteError::BadAddress),
            "{ip:?}:{port}"
        );
    }
}

#[test]
fn rejects_unsorted_and_duplicate_addresses() {
    let a = pb_addr(&[10, 0, 0, 1], 7);
    let b = pb_addr(&[10, 0, 0, 2], 7);
    let v6 = pb_addr(&unhex("20010db8000000000000000000000001"), 7);
    let ok = route_with(vec![a.clone(), b.clone(), v6.clone()], None);
    assert!(IrohRoute::from_descriptor(&ok).is_ok());
    for addrs in [
        vec![b.clone(), a.clone()],
        vec![a.clone(), a.clone()],
        vec![v6.clone(), a.clone()],
        vec![pb_addr(&[10, 0, 0, 1], 8), a.clone()],
    ] {
        assert_eq!(
            IrohRoute::from_descriptor(&route_with(addrs, None)),
            Err(RouteError::NotCanonical)
        );
    }
}

#[test]
fn rejects_too_many_addresses() {
    let addrs: Vec<_> = (1..=17u32).map(|p| pb_addr(&[10, 0, 0, 1], p)).collect();
    assert_eq!(
        IrohRoute::from_descriptor(&route_with(addrs, None)),
        Err(RouteError::TooManyAddresses)
    );
    let addrs: Vec<_> = (1..=16u32).map(|p| pb_addr(&[10, 0, 0, 1], p)).collect();
    assert!(IrohRoute::from_descriptor(&route_with(addrs, None)).is_ok());
}

#[test]
fn checks_relay_url() {
    assert_eq!(
        IrohRoute::from_descriptor(&route_with(vec![], Some(String::new()))),
        Err(RouteError::BadRelayUrl)
    );
    assert_eq!(
        IrohRoute::from_descriptor(&route_with(vec![], Some("x".repeat(1025)))),
        Err(RouteError::BadRelayUrl)
    );
    let r = IrohRoute::from_descriptor(&route_with(vec![], Some("x".repeat(1024)))).unwrap();
    assert_eq!(r.relay_url.as_deref().map(str::len), Some(1024));
    // A relay URL is kept in the route but never dialed (relays are off).
    assert_eq!(r.to_endpoint_addr().relay_urls().count(), 0);
}

#[test]
fn ignores_unknown_fields() {
    let mut d = route_with(vec![pb_addr(&[10, 0, 0, 1], 7)], None);
    d.address_data.extend_from_slice(&[0x98, 0x06, 0x01]); // field 99, varint 1
    let r = IrohRoute::from_descriptor(&d).unwrap();
    assert_eq!(r.direct_addrs, vec![sa("10.0.0.1:7")]);
}

/// NET-010: an Internet dial tries the route's relay first, then every other
/// relay of the game, each once; direct addresses stay first. Local LAN
/// (no relays) dials direct addresses only, even if the route names a relay.
#[test]
fn dial_address_adds_the_game_relays() {
    let r1: RelayUrl = "https://r1.example/".parse().unwrap();
    let r2: RelayUrl = "https://r2.example/".parse().unwrap();
    let r3: RelayUrl = "http://127.0.0.1:3340/".parse().unwrap();
    let route = IrohRoute {
        endpoint_id: id(9),
        direct_addrs: vec![sa("10.0.0.1:7")],
        relay_url: Some(r2.to_string()),
    };
    let a = route.to_endpoint_addr_with(&[r1.clone(), r2.clone(), r3.clone()]);
    assert_eq!(a.id, id(9));
    assert_eq!(a.ip_addrs().count(), 1);
    let relays: Vec<RelayUrl> = a.relay_urls().cloned().collect();
    assert_eq!(relays.len(), 3, "{relays:?}");
    assert!(relays.contains(&r1) && relays.contains(&r2) && relays.contains(&r3));
    // Local LAN.
    assert_eq!(route.to_endpoint_addr_with(&[]).relay_urls().count(), 0);
    assert_eq!(route.to_endpoint_addr().ip_addrs().count(), 1);
    // A relay-only route, and a relay URL that does not parse (skipped).
    let only = IrohRoute {
        endpoint_id: id(9),
        direct_addrs: vec![],
        relay_url: Some("not a url".into()),
    };
    let a = only.to_endpoint_addr_with(std::slice::from_ref(&r1));
    assert_eq!(a.relay_urls().cloned().collect::<Vec<_>>(), vec![r1]);
}
