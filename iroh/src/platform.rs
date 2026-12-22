//! Same-room links supplied by the platform (Phase 5–6 plan P-6, P-7;
//! Decisions IROH-008, ARCH-008, API-001).
//!
//! Google Nearby and Wi-Fi Aware exist only in the phone's OS, so a native
//! adapter (Kotlin on Android) supplies the links: it implements
//! [`PlatformTransport`] and reports what happens through a
//! [`PlatformSink`]. Everything else (the session core, its timers, the
//! driver, state streams, migration and reconnects) is the same driver that
//! runs Iroh links.
//!
//! Links: the adapter moves bytes in order on each link and delivers whole
//! state streams. Before a link reaches the core, both ends exchange a short
//! preamble with their **transport identity**: 16 random bytes each runtime
//! picks at start, which the adapter also carries in its advertisement and
//! which routes name (`RouteDescriptor.transport_identity`, plan P-7). Unlike
//! an Iroh endpoint id it proves nothing: admission rests on the join rules
//! and reconnect secrets (Spec §43).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use prost::Message;
use tokio::sync::mpsc;
use turnnet_core::protocol::pb;
use turnnet_core::routes::{RouteDescriptor, TransportIdentity, TransportKind};
use turnnet_core::session::{
    CloseReason, ConnectId, ConnectPurpose, DiscoveryEvent, LinkDownReason, LinkId, TransferId,
};

use crate::conn::{LinkEvent, Overflow};

pub mod fake;
use crate::handle::{LinkLoss, PathKind};
use crate::runtime::DialError;

/// Length of a platform transport identity.
pub const IDENTITY_LEN: usize = 16;
/// Longest adapter dialing hint (`PlatformAddress.adapter_data`).
pub const MAX_ADAPTER_DATA: usize = 256;
/// Default for how long a new platform link may take, from the dial (or
/// the inbound link) until both preambles are through. Longer than an Iroh
/// dial: a Nearby connection over Bluetooth often takes seconds to set up.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// `"TNPL"`, version 1, then the 16-byte identity.
const PREAMBLE_MAGIC: &[u8; 4] = b"TNPL";
const PREAMBLE_VERSION: u8 = 1;
const PREAMBLE_LEN: usize = 4 + 1 + IDENTITY_LEN;

/// What a platform adapter does for TurnNet. Called on TurnNet's threads,
/// inside the session's step: every method must return quickly (queue the
/// work) and must not call back into the runtime synchronously except
/// through the [`PlatformSink`] (which only queues).
pub trait PlatformTransport: Send + Sync + 'static {
    /// Called once, when the runtime starts: this runtime's identity (to put
    /// in advertisements and connection requests) and where to report.
    fn start(&self, identity: [u8; IDENTITY_LEN], sink: PlatformSink);

    /// This device's dialing hints for other devices
    /// (`PlatformAddress.adapter_data`, at most [`MAX_ADAPTER_DATA`] bytes;
    /// may be empty). When they change, call [`PlatformSink::local_address_changed`].
    fn local_address(&self) -> Vec<u8>;

    /// What to advertise and scan for now. Called whenever it changes.
    fn presence(&self, presence: Presence);

    /// Opens link `link` to the device that advertises `identity` (with the
    /// hints `address` from its route). Report [`PlatformSink::link_opened`]
    /// or [`PlatformSink::connect_failed`] with the same number.
    fn connect(&self, link: u64, identity: [u8; IDENTITY_LEN], address: Vec<u8>);

    /// Sends bytes on a link, after everything sent before on it. `false`
    /// when the link is gone or its queue is over the adapter's limit (at
    /// least 4 MiB): TurnNet then drops the link.
    fn send(&self, link: u64, bytes: Vec<u8>) -> bool;

    /// Sends one whole state frame on its own stream of the link (plan P-4),
    /// to arrive as [`PlatformSink::stream_received`] with the same
    /// `transfer_id`. `false` as for [`Self::send`].
    fn send_stream(&self, link: u64, transfer_id: [u8; 16], bytes: Vec<u8>) -> bool;

    /// Closes a link once the bytes already given to it went out. No
    /// [`PlatformSink::link_closed`] is needed for a link TurnNet closed.
    fn close(&self, link: u64);

    /// The runtime shut down: stop advertising and scanning, drop every link.
    fn stop(&self);
}

/// What the adapter should advertise and scan for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Presence {
    /// This device hosts a session that others may find (the core's `Advertise`).
    pub advertise_session: bool,
    /// The app looks for sessions (the core's `Discover`).
    pub discover: bool,
    /// This device is in a session: keep advertising its identity, so
    /// members can link to it, reconnect and find a new host (plan P-8).
    pub in_session: bool,
}

/// Where the adapter reports. Cheap to clone; every call only queues, so it
/// may be called from any thread, also from inside a [`PlatformTransport`]
/// method. Calls after the runtime shut down are ignored.
#[derive(Clone, Debug)]
pub struct PlatformSink {
    tx: mpsc::UnboundedSender<HubEvent>,
    next_link: Arc<AtomicU64>,
}

impl PlatformSink {
    /// An outbound link from [`PlatformTransport::connect`] is open.
    pub fn link_opened(&self, link: u64) {
        let _ = self.tx.send(HubEvent::Opened(link));
    }

    /// An outbound link could not be opened.
    pub fn connect_failed(&self, link: u64) {
        let _ = self.tx.send(HubEvent::ConnectFailed(link));
    }

    /// A remote device opened a link to this one. Returns the link's number,
    /// which the adapter uses for it from now on.
    pub fn incoming(&self) -> u64 {
        let link = self.next_link.fetch_add(1, Ordering::SeqCst);
        let _ = self.tx.send(HubEvent::Incoming(link));
        link
    }

    /// Bytes read from a link, in order, in any chunking.
    pub fn received(&self, link: u64, bytes: Vec<u8>) {
        let _ = self.tx.send(HubEvent::Received(link, bytes));
    }

    /// A whole state stream read from a link.
    pub fn stream_received(&self, link: u64, transfer_id: [u8; 16], bytes: Vec<u8>) {
        let _ = self.tx.send(HubEvent::Stream(link, transfer_id, bytes));
    }

    /// The link went down. `failed`: lost, rather than closed by the remote.
    pub fn link_closed(&self, link: u64, failed: bool) {
        let _ = self.tx.send(HubEvent::Closed(link, failed));
    }

    /// Discovery saw a device advertising `identity`, with its dialing hints.
    pub fn endpoint_found(&self, identity: [u8; IDENTITY_LEN], address: Vec<u8>) {
        let _ = self.tx.send(HubEvent::Found(identity, address, true));
    }

    /// A device stopped advertising, or is out of range.
    pub fn endpoint_lost(&self, identity: [u8; IDENTITY_LEN], address: Vec<u8>) {
        let _ = self.tx.send(HubEvent::Found(identity, address, false));
    }

    /// [`PlatformTransport::local_address`] changed.
    pub fn local_address_changed(&self) {
        let _ = self.tx.send(HubEvent::AddressChanged);
    }
}

/// The platform transport of a same-room runtime, as `Profile::SameRoom` holds it.
#[derive(Clone)]
pub struct PlatformLinks {
    pub transport: Arc<dyn PlatformTransport>,
    /// `Nearby` or `WifiAware`: the kind routes name.
    pub kind: TransportKind,
    /// How long a link may take to open and exchange preambles
    /// ([`DEFAULT_CONNECT_TIMEOUT`]). The core redials on its own schedule.
    pub connect_timeout: Duration,
}

impl PlatformLinks {
    pub fn new(transport: Arc<dyn PlatformTransport>, kind: TransportKind) -> Self {
        Self {
            transport,
            kind,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }
}

impl std::fmt::Debug for PlatformLinks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformLinks")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Two configurations are equal when they use the same adapter object.
impl PartialEq for PlatformLinks {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.transport, &other.transport)
            && self.kind == other.kind
            && self.connect_timeout == other.connect_timeout
    }
}

impl Eq for PlatformLinks {}

/// A platform route's parts, or why it is not one.
pub fn decode_route(r: &RouteDescriptor) -> Result<([u8; IDENTITY_LEN], Vec<u8>), DialError> {
    if !matches!(
        r.transport_kind,
        TransportKind::Nearby | TransportKind::WifiAware
    ) {
        return Err(DialError::BadPlatformRoute);
    }
    let id: [u8; IDENTITY_LEN] = r
        .transport_identity
        .0
        .as_slice()
        .try_into()
        .map_err(|_| DialError::BadPlatformRoute)?;
    let a = pb::PlatformAddress::decode(r.address_data.as_slice())
        .map_err(|_| DialError::BadPlatformRoute)?;
    if a.adapter_data.len() > MAX_ADAPTER_DATA {
        return Err(DialError::BadPlatformRoute);
    }
    Ok((id, a.adapter_data))
}

/// The route of a device with this identity and these hints.
pub fn encode_route(
    kind: TransportKind,
    id: [u8; IDENTITY_LEN],
    adapter_data: Vec<u8>,
) -> RouteDescriptor {
    RouteDescriptor {
        transport_kind: kind,
        transport_identity: TransportIdentity(id.to_vec()),
        address_data: pb::PlatformAddress { adapter_data }.encode_to_vec(),
    }
}

fn preamble(id: &[u8; IDENTITY_LEN]) -> Vec<u8> {
    let mut p = Vec::with_capacity(PREAMBLE_LEN);
    p.extend_from_slice(PREAMBLE_MAGIC);
    p.push(PREAMBLE_VERSION);
    p.extend_from_slice(id);
    p
}

pub(crate) enum HubEvent {
    Opened(u64),
    ConnectFailed(u64),
    Incoming(u64),
    Received(u64, Vec<u8>),
    Stream(u64, [u8; 16], Vec<u8>),
    Closed(u64, bool),
    Found([u8; IDENTITY_LEN], Vec<u8>, bool),
    AddressChanged,
    /// From the driver, before it calls the adapter's `connect`.
    Dial {
        link: u64,
        connect: ConnectId,
        purpose: ConnectPurpose,
        expected: [u8; IDENTITY_LEN],
    },
}

/// The driver's writer for one platform link.
pub(crate) struct PlatformWriter {
    link: u64,
    transport: Arc<dyn PlatformTransport>,
    remote: TransportIdentity,
}

impl std::fmt::Debug for PlatformWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformWriter")
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

impl PlatformWriter {
    pub(crate) fn send(&self, frame: Bytes) -> Result<(), Overflow> {
        self.transport
            .send(self.link, frame.to_vec())
            .then_some(())
            .ok_or(Overflow)
    }

    pub(crate) fn send_stream(&self, id: TransferId, frame: Bytes) -> Result<(), Overflow> {
        self.transport
            .send_stream(self.link, id.0, frame.to_vec())
            .then_some(())
            .ok_or(Overflow)
    }

    pub(crate) fn close(self, _reason: CloseReason) {
        self.transport.close(self.link);
    }

    pub(crate) fn remote_identity(&self) -> TransportIdentity {
        self.remote.clone()
    }

    /// Same-room links are direct by nature; the adapter does not report a round trip.
    pub(crate) fn path(&self) -> (PathKind, Option<u32>) {
        (PathKind::Direct, None)
    }
}

enum Link {
    /// Dialed; waiting for the adapter to open it. `early`: bytes the
    /// remote sent before the adapter reported the link open.
    Dialing {
        connect: ConnectId,
        purpose: ConnectPurpose,
        expected: [u8; IDENTITY_LEN],
        since: Instant,
        early: Vec<u8>,
    },
    /// Open; preambles being exchanged.
    Handshake {
        dial: Option<(ConnectId, ConnectPurpose, [u8; IDENTITY_LEN])>,
        buf: Vec<u8>,
        since: Instant,
    },
    Up,
}

/// One runtime's platform side: owns the adapter and the link handshakes,
/// and hands finished links to the session's driver.
pub(crate) struct PlatformHub {
    pub(crate) links: PlatformLinks,
    pub(crate) identity: [u8; IDENTITY_LEN],
    tx: mpsc::UnboundedSender<HubEvent>,
    /// The running session's link channel, if any (set by its driver).
    attached: Mutex<Option<mpsc::Sender<LinkEvent>>>,
    /// Longest state stream accepted.
    max_stream: usize,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl std::fmt::Debug for PlatformHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformHub")
            .field("kind", &self.links.kind)
            .finish_non_exhaustive()
    }
}

impl PlatformHub {
    /// Starts the hub's task and the adapter. `next_link` is the runtime's
    /// link counter, shared with the driver.
    pub(crate) fn start(
        links: PlatformLinks,
        identity: [u8; IDENTITY_LEN],
        next_link: Arc<AtomicU64>,
        max_stream: usize,
    ) -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        let hub = Arc::new(Self {
            links,
            identity,
            tx: tx.clone(),
            attached: Mutex::new(None),
            max_stream,
            task: Mutex::new(None),
        });
        let task = tokio::spawn(run(Arc::downgrade(&hub), rx));
        *hub.task.lock().unwrap_or_else(|p| p.into_inner()) = Some(task);
        hub.links
            .transport
            .start(identity, PlatformSink { tx, next_link });
        hub
    }

    pub(crate) fn local_route(&self) -> RouteDescriptor {
        let mut data = self.links.transport.local_address();
        data.truncate(MAX_ADAPTER_DATA);
        encode_route(self.links.kind, self.identity, data)
    }

    /// The driver of a new session takes the links.
    pub(crate) fn attach(&self, tx: mpsc::Sender<LinkEvent>) {
        *self.attached.lock().unwrap_or_else(|p| p.into_inner()) = Some(tx);
    }

    pub(crate) fn detach(&self) {
        *self.attached.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn sender(&self) -> Option<mpsc::Sender<LinkEvent>> {
        self.attached
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Dials a route for the driver: registers the dial, then asks the adapter.
    pub(crate) fn dial(
        &self,
        link: u64,
        connect: ConnectId,
        purpose: ConnectPurpose,
        route: &RouteDescriptor,
    ) -> Result<(), DialError> {
        let (expected, address) = decode_route(route)?;
        if expected == self.identity {
            return Err(DialError::SelfDial);
        }
        let _ = self.tx.send(HubEvent::Dial {
            link,
            connect,
            purpose,
            expected,
        });
        self.links.transport.connect(link, expected, address);
        Ok(())
    }

    pub(crate) fn presence(&self, p: Presence) {
        self.links.transport.presence(p);
    }

    pub(crate) fn stop(&self) {
        if let Some(t) = self.task.lock().unwrap_or_else(|p| p.into_inner()).take() {
            t.abort();
        }
        self.links.transport.stop();
    }
}

/// The hub's task: link handshakes, then forwarding to the attached driver.
async fn run(hub: std::sync::Weak<PlatformHub>, mut rx: mpsc::UnboundedReceiver<HubEvent>) {
    let mut links: HashMap<u64, Link> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        let ev = tokio::select! {
            ev = rx.recv() => match ev { Some(e) => Some(e), None => return },
            _ = tick.tick() => None,
        };
        let Some(hub) = hub.upgrade() else { return };
        match ev {
            Some(ev) => on_event(&hub, &mut links, ev).await,
            None => expire(&hub, &mut links).await,
        }
    }
}

async fn to_driver(hub: &PlatformHub, ev: LinkEvent) -> bool {
    match hub.sender() {
        Some(tx) => tx.send(ev).await.is_ok(),
        None => false,
    }
}

async fn fail_dial(
    hub: &PlatformHub,
    connect: ConnectId,
    purpose: ConnectPurpose,
    error: DialError,
) {
    to_driver(
        hub,
        LinkEvent::ConnectFailed {
            connect,
            purpose,
            error,
        },
    )
    .await;
}

async fn on_event(hub: &PlatformHub, links: &mut HashMap<u64, Link>, ev: HubEvent) {
    let t = &hub.links.transport;
    match ev {
        HubEvent::Dial {
            link,
            connect,
            purpose,
            expected,
        } => {
            links.insert(
                link,
                Link::Dialing {
                    connect,
                    purpose,
                    expected,
                    since: Instant::now(),
                    early: Vec::new(),
                },
            );
        }
        HubEvent::Opened(link) => match links.remove(&link) {
            Some(Link::Dialing {
                connect,
                purpose,
                expected,
                early,
                ..
            }) => {
                if !t.send(link, preamble(&hub.identity)) {
                    t.close(link);
                    return fail_dial(hub, connect, purpose, DialError::Transport).await;
                }
                let dial = Some((connect, purpose, expected));
                if early.len() >= PREAMBLE_LEN {
                    return handshake_done(hub, links, link, dial, early).await;
                }
                links.insert(
                    link,
                    Link::Handshake {
                        dial,
                        buf: early,
                        since: Instant::now(),
                    },
                );
            }
            // Not a dial of ours (or it timed out meanwhile).
            _ => t.close(link),
        },
        HubEvent::ConnectFailed(link) => {
            if let Some(Link::Dialing {
                connect, purpose, ..
            }) = links.remove(&link)
            {
                fail_dial(hub, connect, purpose, DialError::Transport).await;
            }
        }
        HubEvent::Incoming(link) => {
            // Without a session there is nobody to take the link.
            if hub.sender().is_none() || !t.send(link, preamble(&hub.identity)) {
                t.close(link);
                return;
            }
            links.insert(
                link,
                Link::Handshake {
                    dial: None,
                    buf: Vec::new(),
                    since: Instant::now(),
                },
            );
        }
        HubEvent::Received(link, bytes) => match links.get_mut(&link) {
            Some(Link::Up) => {
                to_driver(
                    hub,
                    LinkEvent::Frame {
                        link: LinkId(link),
                        bytes: Bytes::from(bytes),
                    },
                )
                .await;
            }
            Some(Link::Dialing { early, .. }) => early.extend_from_slice(&bytes),
            Some(Link::Handshake { buf, .. }) => {
                buf.extend_from_slice(&bytes);
                if buf.len() >= PREAMBLE_LEN {
                    let Some(Link::Handshake { dial, buf, .. }) = links.remove(&link) else {
                        return;
                    };
                    handshake_done(hub, links, link, dial, buf).await;
                }
            }
            _ => {}
        },
        HubEvent::Stream(link, id, bytes) => {
            if !matches!(links.get(&link), Some(Link::Up)) {
                return;
            }
            if bytes.len() > hub.max_stream {
                links.remove(&link);
                t.close(link);
                to_driver(
                    hub,
                    LinkEvent::Down {
                        link: LinkId(link),
                        reason: LinkDownReason::Failed,
                        cause: LinkLoss::LocallyClosed,
                    },
                )
                .await;
                return;
            }
            to_driver(
                hub,
                LinkEvent::Stream {
                    link: LinkId(link),
                    transfer_id: TransferId(id),
                    bytes: Bytes::from(bytes),
                },
            )
            .await;
        }
        HubEvent::Closed(link, failed) => match links.remove(&link) {
            Some(Link::Up) => {
                let (reason, cause) = if failed {
                    (LinkDownReason::Failed, LinkLoss::Transport)
                } else {
                    (LinkDownReason::Closed, LinkLoss::ClosedByPeer { code: 0 })
                };
                to_driver(
                    hub,
                    LinkEvent::Down {
                        link: LinkId(link),
                        reason,
                        cause,
                    },
                )
                .await;
            }
            Some(Link::Dialing {
                connect, purpose, ..
            })
            | Some(Link::Handshake {
                dial: Some((connect, purpose, _)),
                ..
            }) => fail_dial(hub, connect, purpose, DialError::Transport).await,
            _ => {}
        },
        HubEvent::Found(id, address, found) => {
            if id == hub.identity || address.len() > MAX_ADAPTER_DATA {
                return;
            }
            let route = encode_route(hub.links.kind, id, address);
            let ev = if found {
                DiscoveryEvent::EndpointFound(route)
            } else {
                DiscoveryEvent::EndpointLost(route)
            };
            to_driver(hub, LinkEvent::Discovered(ev)).await;
        }
        HubEvent::AddressChanged => {
            to_driver(hub, LinkEvent::LocalRoute(hub.local_route())).await;
        }
    }
}

async fn handshake_done(
    hub: &PlatformHub,
    links: &mut HashMap<u64, Link>,
    link: u64,
    dial: Option<(ConnectId, ConnectPurpose, [u8; IDENTITY_LEN])>,
    buf: Vec<u8>,
) {
    let t = &hub.links.transport;
    let ok = &buf[..4] == PREAMBLE_MAGIC && buf[4] == PREAMBLE_VERSION;
    let remote: [u8; IDENTITY_LEN] = buf[5..PREAMBLE_LEN].try_into().unwrap_or([0; IDENTITY_LEN]);
    let wrong = match &dial {
        Some((_, _, expected)) => *expected != remote,
        None => remote == hub.identity,
    };
    if !ok || wrong {
        t.close(link);
        if let Some((connect, purpose, _)) = dial {
            fail_dial(hub, connect, purpose, DialError::Handshake).await;
        }
        return;
    }
    let writer = crate::conn::Writer::Platform(PlatformWriter {
        link,
        transport: t.clone(),
        remote: TransportIdentity(remote.to_vec()),
    });
    let up = LinkEvent::Up {
        link: LinkId(link),
        connect: dial.map(|d| d.0),
        identity: TransportIdentity(remote.to_vec()),
        inbound: dial.is_none(),
        writer,
    };
    if !to_driver(hub, up).await {
        t.close(link);
        return;
    }
    links.insert(link, Link::Up);
    if buf.len() > PREAMBLE_LEN {
        to_driver(
            hub,
            LinkEvent::Frame {
                link: LinkId(link),
                bytes: Bytes::copy_from_slice(&buf[PREAMBLE_LEN..]),
            },
        )
        .await;
    }
}

/// Dials and handshakes that took too long.
async fn expire(hub: &PlatformHub, links: &mut HashMap<u64, Link>) {
    let late: Vec<u64> = links
        .iter()
        .filter(|(_, l)| match l {
            Link::Dialing { since, .. } | Link::Handshake { since, .. } => {
                since.elapsed() > hub.links.connect_timeout
            }
            Link::Up => false,
        })
        .map(|(k, _)| *k)
        .collect();
    for link in late {
        hub.links.transport.close(link);
        match links.remove(&link) {
            Some(Link::Dialing {
                connect, purpose, ..
            })
            | Some(Link::Handshake {
                dial: Some((connect, purpose, _)),
                ..
            }) => fail_dial(hub, connect, purpose, DialError::TimedOut).await,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_round_trip_and_bad_ones_are_refused() {
        let id = [7u8; IDENTITY_LEN];
        for kind in [TransportKind::Nearby, TransportKind::WifiAware] {
            let r = encode_route(kind, id, b"hint".to_vec());
            assert_eq!(decode_route(&r), Ok((id, b"hint".to_vec())));
            let back = RouteDescriptor::from_pb(&r.to_pb()).unwrap();
            assert_eq!(back, r, "the route survives the wire");
        }
        let ok = encode_route(TransportKind::Nearby, id, Vec::new());
        let bad = |f: &dyn Fn(&mut RouteDescriptor)| {
            let mut r = ok.clone();
            f(&mut r);
            decode_route(&r)
        };
        assert_eq!(
            bad(&|r| r.transport_kind = TransportKind::Iroh),
            Err(DialError::BadPlatformRoute)
        );
        assert_eq!(
            bad(&|r| r.transport_identity.0.pop().map(drop).unwrap_or(())),
            Err(DialError::BadPlatformRoute)
        );
        assert_eq!(
            bad(&|r| r.address_data = vec![0xff, 0xff]),
            Err(DialError::BadPlatformRoute)
        );
        assert_eq!(
            bad(&|r| r.address_data = pb::PlatformAddress {
                adapter_data: vec![0; MAX_ADAPTER_DATA + 1]
            }
            .encode_to_vec()),
            Err(DialError::BadPlatformRoute)
        );
    }

    #[test]
    fn preamble_layout() {
        let p = preamble(&[9; IDENTITY_LEN]);
        assert_eq!(p.len(), PREAMBLE_LEN);
        assert_eq!(&p[..4], b"TNPL");
        assert_eq!(p[4], 1);
        assert_eq!(&p[5..], &[9; IDENTITY_LEN]);
    }
}
