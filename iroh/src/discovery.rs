//! Local LAN discovery (plan P-5; Decisions LAN-003 to LAN-008).
//!
//! - **Hosts** that the core asks to advertise publish their endpoint on mDNS
//!   under TurnNet's own service name [`MDNS_SERVICE`] (LAN-007). The record
//!   holds the endpoint id and its addresses, nothing about the session
//!   (INV-006): session data comes only from the TurnNet probe (LAN-004).
//! - **Clients** that discover listen on the same service and turn each
//!   endpoint they see into `Input::Discovery(EndpointFound)`. The core probes
//!   it over `turnnet/2` (one probe per endpoint at a time) and reports the
//!   session it finds. Known endpoints are reported again every [`REFRESH`],
//!   so a changed advertisement (player count, joinable) reaches the client.
//! - mDNS only finds endpoints. It is not the Iroh endpoint's address
//!   resolver: every dial uses the route the core gives (LAN-008).
//! - LAN problems are diagnostics, never protocol failures (LAN-005).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::{Duration, Instant};

use iroh::address_lookup::{AddressLookup, EndpointData};
use iroh::{EndpointAddr, EndpointId, TransportAddr};
use iroh_mdns_address_lookup::{DiscoveryEvent as MdnsEvent, MdnsAddressLookup};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use turnnet_core::routes::RouteDescriptor;
use turnnet_core::session::{DiscoveryEvent, Input, SessionAdvertisement};

use crate::handle::RuntimeDiagnostic;
use crate::route::IrohRoute;
use crate::runtime::DialError;

/// The DNS-SD service TurnNet endpoints publish under (Decisions LAN-007):
/// records are named `<endpoint-id>._turnnet-v2._udp.local`.
pub const MDNS_SERVICE: &str = "turnnet-v2";

/// Most endpoints one client tracks at once. More are ignored until one
/// expires, so a busy or hostile network cannot make a client probe without
/// bound. 2–8 players means a handful of hosts on a normal LAN.
pub const MAX_TRACKED_ENDPOINTS: usize = 32;

/// How often a client reports every known endpoint again (a re-probe).
pub const REFRESH: Duration = Duration::from_secs(3);

/// How long after the first endpoint is seen a client waits, with every probe
/// timing out, before it reports [`RuntimeDiagnostic::LanIsolationSuspected`].
pub const ISOLATION_WINDOW: Duration = Duration::from_secs(10);

/// How many mDNS events may wait for the driver before the oldest are lost
/// (mDNS repeats itself, so losing a report is harmless).
const EVENT_QUEUE: usize = 64;

/// What the local network reported about one endpoint.
#[derive(Clone, Debug)]
pub(crate) enum LanEvent {
    Found { id: EndpointId, addr: EndpointAddr },
    Expired { id: EndpointId },
}

/// Where discovery comes from: real mDNS, or (tests) an in-memory network.
#[derive(Clone, Debug, Default)]
pub(crate) enum Lan {
    #[default]
    Mdns,
    #[cfg(test)]
    Fake(std::sync::Arc<fake::FakeLan>),
}

impl Lan {
    fn publish(&self, me: EndpointId, addr: EndpointAddr) -> Result<Publisher, ()> {
        match self {
            Self::Mdns => {
                let p = Publisher::Mdns {
                    me,
                    lookup: std::sync::Mutex::new(None),
                };
                p.update(addr)?;
                Ok(p)
            }
            #[cfg(test)]
            Self::Fake(lan) => {
                lan.publish(me, addr);
                Ok(Publisher::Fake(lan.clone(), me))
            }
        }
    }

    fn scan(&self, me: EndpointId, tx: mpsc::Sender<LanEvent>) -> Result<JoinHandle<()>, ()> {
        match self {
            Self::Mdns => {
                let lookup = MdnsAddressLookup::builder()
                    .advertise(false)
                    .service_name(MDNS_SERVICE)
                    .build(me)
                    .map_err(|_| ())?;
                Ok(tokio::spawn(read_mdns(lookup, me, tx)))
            }
            #[cfg(test)]
            Self::Fake(lan) => Ok(lan.subscribe(me, tx)),
        }
    }
}

/// Reads the mDNS event stream until the scan stops. The lookup lives in this
/// task; aborting the task drops it, which stops its mDNS socket.
async fn read_mdns(lookup: MdnsAddressLookup, me: EndpointId, tx: mpsc::Sender<LanEvent>) {
    use futures_core::Stream;
    let mut events = lookup.subscribe().await;
    loop {
        let next = std::future::poll_fn(|cx| Pin::new(&mut events).poll_next(cx)).await;
        let ev = match next {
            None => return,
            Some(MdnsEvent::Discovered { endpoint_info, .. }) => {
                if endpoint_info.endpoint_id == me {
                    continue;
                }
                LanEvent::Found {
                    id: endpoint_info.endpoint_id,
                    addr: endpoint_info.to_endpoint_addr(),
                }
            }
            Some(MdnsEvent::Expired { endpoint_id }) => LanEvent::Expired { id: endpoint_id },
            Some(_) => continue,
        };
        // A full queue drops the report; mDNS repeats it.
        if let Err(mpsc::error::TrySendError::Closed(_)) = tx.try_send(ev) {
            return;
        }
    }
}

/// A running publication; dropping it stops publishing.
#[derive(Debug)]
enum Publisher {
    /// Started on the first update with an address another device can use.
    Mdns {
        me: EndpointId,
        lookup: std::sync::Mutex<Option<MdnsAddressLookup>>,
    },
    #[cfg(test)]
    Fake(std::sync::Arc<fake::FakeLan>, EndpointId),
}

impl Publisher {
    fn update(&self, addr: EndpointAddr) -> Result<(), ()> {
        match self {
            Self::Mdns { me, lookup } => {
                // Loopback addresses are no use to another device, and a
                // runtime bound to loopback (the in-process tests) must not
                // announce itself on the real network.
                let ips: Vec<SocketAddr> = addr
                    .ip_addrs()
                    .copied()
                    .filter(|a| !a.ip().is_loopback())
                    .collect();
                if ips.is_empty() {
                    return Ok(());
                }
                let mut l = lookup.lock().unwrap_or_else(|e| e.into_inner());
                if l.is_none() {
                    *l = Some(
                        MdnsAddressLookup::builder()
                            .advertise(true)
                            .service_name(MDNS_SERVICE)
                            .build(*me)
                            .map_err(|_| ())?,
                    );
                }
                if let Some(l) = l.as_ref() {
                    l.publish(&EndpointData::from_iter(
                        ips.into_iter().map(TransportAddr::Ip),
                    ));
                }
                Ok(())
            }
            #[cfg(test)]
            Self::Fake(lan, me) => {
                lan.publish(*me, addr);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
impl Drop for Publisher {
    fn drop(&mut self) {
        if let Self::Fake(lan, me) = self {
            lan.unpublish(*me);
        }
    }
}

/// A client's scan in progress.
struct Scan {
    task: JoinHandle<()>,
    rx: mpsc::Receiver<LanEvent>,
    /// The last route reported for each endpoint, in the order seen.
    known: BTreeMap<EndpointId, RouteDescriptor>,
    next_refresh: Instant,
    first_seen: Option<Instant>,
    /// Probes that reached a device (a link, or a refusal from it).
    probes_reached: u32,
    /// Probes that got no answer at all within the dial timeout.
    probes_timed_out: u32,
    isolation_reported: bool,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The discovery side of one session's driver.
pub(crate) struct LanDiscovery {
    lan: Lan,
    me: EndpointId,
    publisher: Option<(Publisher, RouteDescriptor)>,
    scan: Option<Scan>,
}

impl LanDiscovery {
    pub(crate) fn new(lan: Lan, me: EndpointId) -> Self {
        Self {
            lan,
            me,
            publisher: None,
            scan: None,
        }
    }

    /// `Output::Advertise`: start, update or stop publishing.
    pub(crate) fn advertise(
        &mut self,
        ad: Option<&SessionAdvertisement>,
        diags: &mut Vec<RuntimeDiagnostic>,
    ) {
        match ad {
            None => self.publisher = None,
            Some(ad) => self.publish_route(&ad.route, diags),
        }
    }

    /// The endpoint's own route changed (P-3): publish the new addresses.
    pub(crate) fn local_route_changed(
        &mut self,
        route: &RouteDescriptor,
        diags: &mut Vec<RuntimeDiagnostic>,
    ) {
        if self.publisher.is_some() {
            self.publish_route(route, diags);
        }
    }

    fn publish_route(&mut self, route: &RouteDescriptor, diags: &mut Vec<RuntimeDiagnostic>) {
        if self.publisher.as_ref().is_some_and(|(_, r)| r == route) {
            return;
        }
        let Ok(r) = IrohRoute::from_descriptor(route) else {
            return;
        };
        if r.direct_addrs.is_empty() {
            // No address to publish yet; the next route change brings one.
            return;
        }
        let addr = r.to_endpoint_addr();
        match &mut self.publisher {
            Some((p, last)) => {
                if p.update(addr).is_err() {
                    diags.push(RuntimeDiagnostic::MdnsUnavailable { advertising: true });
                }
                *last = route.clone();
            }
            None => match self.lan.publish(self.me, addr) {
                Ok(p) => self.publisher = Some((p, route.clone())),
                Err(()) => diags.push(RuntimeDiagnostic::MdnsUnavailable { advertising: true }),
            },
        }
    }

    /// `Output::Discover`: start or stop scanning.
    pub(crate) fn discover(&mut self, on: bool, diags: &mut Vec<RuntimeDiagnostic>) {
        if !on {
            self.scan = None;
            return;
        }
        if self.scan.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel(EVENT_QUEUE);
        match self.lan.scan(self.me, tx) {
            Ok(task) => {
                self.scan = Some(Scan {
                    task,
                    rx,
                    known: BTreeMap::new(),
                    next_refresh: Instant::now() + REFRESH,
                    first_seen: None,
                    probes_reached: 0,
                    probes_timed_out: 0,
                    isolation_reported: false,
                })
            }
            Err(()) => diags.push(RuntimeDiagnostic::MdnsUnavailable { advertising: false }),
        }
    }

    /// The next network report, or never when not scanning.
    pub(crate) async fn next_event(&mut self) -> LanEvent {
        match self.scan.as_mut() {
            Some(s) => match s.rx.recv().await {
                Some(ev) => ev,
                None => std::future::pending().await,
            },
            None => std::future::pending().await,
        }
    }

    /// When the next refresh is due, when scanning.
    pub(crate) fn next_refresh(&self) -> Option<Instant> {
        self.scan.as_ref().map(|s| s.next_refresh)
    }

    /// Turns a network report into core inputs.
    pub(crate) fn on_event(&mut self, ev: LanEvent, now: Instant) -> Vec<Input> {
        let me = self.me;
        let Some(s) = self.scan.as_mut() else {
            return Vec::new();
        };
        match ev {
            LanEvent::Found { id, addr } => {
                if id == me || addr.id != id {
                    return Vec::new();
                }
                // The same rules as every route (D-11): only addresses
                // another device can dial, in canonical form.
                let r = IrohRoute::from_endpoint_addr(&addr);
                if r.direct_addrs.is_empty() {
                    return Vec::new();
                }
                let route = r.to_descriptor();
                if s.known.get(&id) == Some(&route) {
                    return Vec::new(); // the refresh re-probes it
                }
                if !s.known.contains_key(&id) && s.known.len() >= MAX_TRACKED_ENDPOINTS {
                    return Vec::new();
                }
                s.known.insert(id, route.clone());
                s.first_seen.get_or_insert(now);
                vec![Input::Discovery(DiscoveryEvent::EndpointFound(route))]
            }
            LanEvent::Expired { id } => match s.known.remove(&id) {
                Some(route) => vec![Input::Discovery(DiscoveryEvent::EndpointLost(route))],
                None => Vec::new(),
            },
        }
    }

    /// The refresh is due: report every known endpoint again, and check for
    /// signs of LAN isolation.
    pub(crate) fn on_refresh(
        &mut self,
        now: Instant,
        diags: &mut Vec<RuntimeDiagnostic>,
    ) -> Vec<Input> {
        let Some(s) = self.scan.as_mut() else {
            return Vec::new();
        };
        s.next_refresh = now + REFRESH;
        if !s.isolation_reported
            && s.probes_reached == 0
            && s.probes_timed_out > 0
            && s.first_seen
                .is_some_and(|t| now.duration_since(t) >= ISOLATION_WINDOW)
        {
            s.isolation_reported = true;
            diags.push(RuntimeDiagnostic::LanIsolationSuspected {
                endpoints_seen: s.known.len(),
                probes_timed_out: s.probes_timed_out,
            });
        }
        s.known
            .values()
            .map(|r| Input::Discovery(DiscoveryEvent::EndpointFound(r.clone())))
            .collect()
    }

    /// A probe dial ended: a link came up (`None`) or the dial failed.
    pub(crate) fn probe_result(&mut self, error: Option<DialError>) {
        let Some(s) = self.scan.as_mut() else { return };
        match error {
            Some(DialError::TimedOut) => s.probes_timed_out += 1,
            // A refusal or a handshake answer still means packets got through.
            Some(DialError::Refused { .. } | DialError::Handshake | DialError::WrongAlpn)
            | None => s.probes_reached += 1,
            Some(_) => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! An in-memory local network for tests: mDNS on loopback is not
    //! reliable (plan §9), so in-process tests use this instead.

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use iroh::{EndpointAddr, EndpointId};
    use tokio::sync::mpsc;
    use tokio::task::JoinHandle;

    use super::LanEvent;

    #[derive(Debug, Default)]
    pub(crate) struct FakeLan {
        inner: Mutex<State>,
    }

    #[derive(Debug, Default)]
    struct State {
        published: BTreeMap<EndpointId, EndpointAddr>,
        subscribers: Vec<(EndpointId, mpsc::Sender<LanEvent>)>,
        /// While set, nothing is delivered (a network that blocks multicast).
        blocked: bool,
    }

    impl FakeLan {
        pub(crate) fn new() -> Arc<Self> {
            Arc::default()
        }

        /// Publishes any endpoint, as a foreign or hostile device could.
        pub(crate) fn publish(&self, id: EndpointId, addr: EndpointAddr) {
            let mut s = self.inner.lock().unwrap();
            s.published.insert(id, addr.clone());
            s.send_all(id, LanEvent::Found { id, addr });
        }

        pub(crate) fn unpublish(&self, id: EndpointId) {
            let mut s = self.inner.lock().unwrap();
            if s.published.remove(&id).is_some() {
                s.send_all(id, LanEvent::Expired { id });
            }
        }

        pub(crate) fn set_blocked(&self, blocked: bool) {
            self.inner.lock().unwrap().blocked = blocked;
        }

        pub(crate) fn is_published(&self, id: EndpointId) -> bool {
            self.inner.lock().unwrap().published.contains_key(&id)
        }

        pub(crate) fn subscribe(
            &self,
            me: EndpointId,
            tx: mpsc::Sender<LanEvent>,
        ) -> JoinHandle<()> {
            let mut s = self.inner.lock().unwrap();
            if !s.blocked {
                for (id, addr) in &s.published {
                    if *id != me {
                        let _ = tx.try_send(LanEvent::Found {
                            id: *id,
                            addr: addr.clone(),
                        });
                    }
                }
            }
            s.subscribers.retain(|(_, t)| !t.is_closed());
            s.subscribers.push((me, tx));
            tokio::spawn(std::future::pending())
        }
    }

    impl State {
        fn send_all(&mut self, from: EndpointId, ev: LanEvent) {
            self.subscribers.retain(|(_, t)| !t.is_closed());
            if self.blocked {
                return;
            }
            for (me, tx) in &self.subscribers {
                if *me != from {
                    let _ = tx.try_send(ev.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
