//! The driver loop (Decisions API-001): feeds `SessionCore` its inputs and
//! executes its outputs, on one task per session.
//!
//! The core is single-threaded and sans-IO; everything it touches happens
//! here, in order. Link tasks only produce events (Decisions ARCH-008), and
//! the game adapter is called only from inside `SessionCore::handle`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use iroh::endpoint::Connection;
use tokio::sync::{mpsc, watch};
use turnnet_core::game::GameAdapter;
use turnnet_core::session::{
    ConnectId, ConnectPurpose, ConnectRequest, Input, LinkDownReason, LinkId, Millis, Output,
    SessionCore, SessionState,
};

use crate::conn::{LinkEvent, LinkLimits, Writer, accept_control, open_control, start_link};
use crate::discovery::{LanDiscovery, LanEvent};
use crate::handle::{PathKind, PeerPath, Request, RuntimeDiagnostic, SessionHandle, Snapshot};
use crate::platform::Presence;
use crate::route::IrohRoute;
use crate::rt::{Duration, Instant, JoinHandle, sleep_until as sleep_until_at, spawn};
use crate::runtime::{Inner, close_code};
use iroh::Watcher;
use turnnet_core::ids::PeerId;
use turnnet_core::routes::RouteDescriptor;

/// How many link events may wait for the driver. Readers block beyond this,
/// so QUIC flow control slows the sender instead of memory growing.
const LINK_EVENT_QUEUE: usize = 256;

/// Real time for the core: milliseconds since the session's driver started.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Clock {
    start: Instant,
}

impl Clock {
    pub(crate) fn start() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    pub(crate) fn now(&self) -> Millis {
        Millis(u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX))
    }

    fn instant_at(&self, m: Millis) -> Instant {
        self.start + Duration::from_millis(m.0)
    }
}

pub(crate) struct Driver {
    inner: Arc<Inner>,
    core: SessionCore,
    game: Box<dyn GameAdapter + Send>,
    clock: Clock,
    links: BTreeMap<LinkId, Writer>,
    link_tx: mpsc::Sender<LinkEvent>,
    link_rx: mpsc::Receiver<LinkEvent>,
    events: mpsc::UnboundedSender<turnnet_core::session::SessionEvent>,
    diagnostics: mpsc::UnboundedSender<RuntimeDiagnostic>,
    snapshot: watch::Sender<Snapshot>,
    stopped: watch::Sender<bool>,
    /// Inputs the driver itself produced while executing outputs.
    queued: VecDeque<Input>,
    last_head: Option<u64>,
    /// Writer tasks of links being closed gracefully.
    closing: Vec<JoinHandle<()>>,
    /// Events and diagnostics of the current step, sent after the snapshot.
    out_events: Vec<turnnet_core::session::SessionEvent>,
    out_diagnostics: Vec<RuntimeDiagnostic>,
    /// The last path seen per linked member, to report changes.
    last_paths: BTreeMap<PeerId, PathKind>,
    /// mDNS publishing and scanning (plan P-5).
    lan: LanDiscovery,
    /// Probe dials still in progress, to tell discovery how they ended.
    probe_connects: std::collections::BTreeSet<ConnectId>,
    /// Internet profile: the route last given to the core has a relay URL.
    relay_ready: bool,
    /// Internet invites waiting for the home relay (P-2), and until when.
    held_invites: Vec<turnnet_core::invite::InviteOptions>,
    invite_deadline: Option<Instant>,
    /// Same room: what the platform adapter should advertise and scan for,
    /// and what it was last told (plan P-6).
    presence: Presence,
    presence_sent: Option<Presence>,
}

impl Driver {
    pub(crate) fn spawn(
        inner: Arc<Inner>,
        core: SessionCore,
        initial: Vec<Output>,
        game: Box<dyn GameAdapter + Send>,
        clock: Clock,
    ) -> SessionHandle {
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let (diag_tx, diag_rx) = mpsc::unbounded_channel();
        let (link_tx, link_rx) = mpsc::channel(LINK_EVENT_QUEUE);
        let (snap_tx, snap_rx) = watch::channel(snapshot_of(&core));
        let (stop_tx, stop_rx) = watch::channel(false);
        let (route_tx, route_rx) = mpsc::channel(4);
        match &inner.platform {
            // Same room: the adapter reports route changes as link events.
            Some(hub) => hub.attach(link_tx.clone()),
            None => {
                spawn(watch_local_route(inner.clone(), route_tx));
            }
        }
        let last_head = core.info().map(|i| i.commit_index.get());
        let lan = LanDiscovery::new(inner.lan.clone(), inner.endpoint.id());
        // The core got its route when the session was set up; give it the
        // current one (it ignores an equal route), so an invite made now
        // carries the relay if the endpoint has one already.
        let current = IrohRoute::from_endpoint_addr(&inner.endpoint.addr());
        let relay_ready = current.relay_url.is_some();
        let mut queued = VecDeque::new();
        if inner.is_internet() && (relay_ready || !current.direct_addrs.is_empty()) {
            queued.push_back(Input::LocalRouteChanged(current.to_descriptor()));
        }
        let driver = Self {
            inner,
            core,
            game,
            clock,
            links: BTreeMap::new(),
            link_tx,
            link_rx,
            events: ev_tx,
            diagnostics: diag_tx,
            snapshot: snap_tx,
            stopped: stop_tx,
            queued,
            last_head,
            closing: Vec::new(),
            out_events: Vec::new(),
            out_diagnostics: Vec::new(),
            last_paths: BTreeMap::new(),
            lan,
            probe_connects: Default::default(),
            relay_ready,
            held_invites: Vec::new(),
            invite_deadline: None,
            presence: Presence::default(),
            presence_sent: None,
        };
        spawn(driver.run(initial, req_rx, route_rx));
        SessionHandle {
            requests: req_tx,
            events: ev_rx,
            diagnostics: diag_rx,
            snapshot: snap_rx,
            stopped: stop_rx,
        }
    }

    async fn run(
        mut self,
        initial: Vec<Output>,
        mut requests: mpsc::UnboundedReceiver<Request>,
        mut routes: mpsc::Receiver<RouteDescriptor>,
    ) {
        self.execute(initial);
        self.drain();
        let graceful = loop {
            if self.core.state() == SessionState::Ended {
                break true;
            }
            // A hidden browser tab gets its timers late, but messages on time:
            // whatever woke this loop, run a tick that is already due (web
            // plan P-5).
            if self
                .core
                .next_deadline()
                .is_some_and(|m| m <= self.clock.now())
            {
                self.input(Input::Tick);
                if self.core.state() == SessionState::Ended {
                    break true;
                }
            }
            let deadline = self.core.next_deadline().map(|m| self.clock.instant_at(m));
            #[cfg(test)]
            let deadline = deadline.map(|t| {
                self.inner
                    .like_browser
                    .fires(self.clock.instant_at(Millis(0)), t)
            });
            let refresh = self.lan.next_refresh();
            let invite_deadline = self.invite_deadline;
            let inner = self.inner.clone();
            tokio::select! {
                req = requests.recv() => match req {
                    None | Some(Request::Abort) => break false,
                    Some(Request::Command(c)) => self.command(c),
                    Some(Request::ExportBlob(tx)) => {
                        let _ = tx.send(self.core.export_recovery_blob());
                    }
                    Some(Request::ExportResume(tx)) => {
                        let _ = tx.send(self.core.export_resume_blob());
                    }
                },
                Some(ev) = self.link_rx.recv() => self.on_link_event(ev),
                // The core ignores a route equal to its current one.
                Some(route) = routes.recv() => self.local_route_changed(route),
                () = sleep_until(invite_deadline), if invite_deadline.is_some() => {
                    self.invites_not_ready();
                }
                ev = self.lan.next_event() => self.on_lan_event(ev),
                () = sleep_until(refresh), if refresh.is_some() => {
                    let inputs = self.lan.on_refresh(Instant::now(), &mut self.out_diagnostics);
                    self.queued.extend(inputs);
                    self.drain();
                }
                conn = async { inner.incoming.lock().await.recv().await } => match conn {
                    Some(c) => self.on_incoming(c),
                    // The runtime shut down.
                    None => break false,
                },
                () = sleep_until(deadline), if deadline.is_some() => self.input(Input::Tick),
            }
        };
        // Close the request channel before reporting "stopped": a command or
        // blob request sent after `is_stopped()` must fail with
        // `SessionClosed`, not sit unread in the queue. Pending blob requests
        // are dropped here, so their callers get `SessionClosed` too.
        drop(requests);
        let links = std::mem::take(&mut self.links);
        for (_, w) in links {
            if graceful {
                // Frames queued before the end (such as SESSION_END) still go out.
                if let Some(t) = w.close(turnnet_core::session::CloseReason::Done) {
                    self.closing.push(t);
                }
            } else {
                w.abort(close_code::ABORTED);
            }
        }
        // Report "stopped" only once the goodbyes are flushed, so an app that
        // shuts the runtime down right after does not cut them off.
        if graceful {
            for t in self.closing.drain(..) {
                let _ = t.await;
            }
        }
        if let Some(hub) = &self.inner.platform {
            hub.presence(Presence::default());
            hub.detach();
        }
        self.inner.release();
        let _ = self.stopped.send(true);
    }

    /// A command from the app. In the Internet profile an invite waits until
    /// this device has reached its home relay, so the invite carries the
    /// relay (IROH-011, P-2); Local LAN never waits.
    fn command(&mut self, c: turnnet_core::session::Command) {
        use turnnet_core::session::Command;
        match c {
            Command::CreateInvite(opts) if self.inner.is_internet() && !self.relay_ready => {
                self.held_invites.push(opts);
                if self.invite_deadline.is_none() {
                    let wait = self.inner.invite_ready_timeout();
                    self.invite_deadline = Some(Instant::now() + wait);
                }
            }
            c => self.input(Input::Command(c)),
        }
    }

    fn local_route_changed(&mut self, route: RouteDescriptor) {
        if !self.inner.is_internet() {
            self.lan
                .local_route_changed(&route, &mut self.out_diagnostics);
        }
        self.relay_ready = IrohRoute::from_descriptor(&route).is_ok_and(|r| r.relay_url.is_some());
        self.queued.push_back(Input::LocalRouteChanged(route));
        if self.relay_ready {
            self.invite_deadline = None;
            for opts in std::mem::take(&mut self.held_invites) {
                self.queued.push_back(Input::Command(
                    turnnet_core::session::Command::CreateInvite(opts),
                ));
            }
        }
        self.drain();
    }

    /// The home relay did not come in time: no invite, and the app is told why.
    fn invites_not_ready(&mut self) {
        self.invite_deadline = None;
        let has_direct_addrs = !IrohRoute::from_endpoint_addr(&self.inner.endpoint.addr())
            .direct_addrs
            .is_empty();
        for _ in std::mem::take(&mut self.held_invites) {
            self.out_diagnostics
                .push(RuntimeDiagnostic::InviteNotReady { has_direct_addrs });
        }
        self.drain();
    }

    /// One core step, then everything it caused.
    fn input(&mut self, input: Input) {
        self.queued.push_back(input);
        self.drain();
    }

    /// Runs the queued inputs, then publishes the snapshot, then hands out
    /// the events: an app that sees an event finds it in the snapshot already.
    fn drain(&mut self) {
        while let Some(i) = self.queued.pop_front() {
            let outputs = self.core.handle(self.clock.now(), i, &mut *self.game);
            self.execute(outputs);
        }
        self.publish();
        for e in self.out_events.drain(..) {
            let _ = self.events.send(e);
        }
        for d in self.out_diagnostics.drain(..) {
            let _ = self.diagnostics.send(d);
        }
    }

    /// Executes outputs in order (Session API §4): a `Close` follows the
    /// `Send`s before it on the same link's writer queue.
    fn execute(&mut self, outputs: Vec<Output>) {
        for o in outputs {
            match o {
                Output::Send { link, frame } => {
                    let Some(w) = self.links.get(&link) else {
                        continue; // link already gone: drop silently
                    };
                    if w.send(frame).is_err() {
                        if let Some(w) = self.links.remove(&link) {
                            w.abort(close_code::OVERFLOW);
                        }
                        self.out_diagnostics
                            .push(RuntimeDiagnostic::LinkOverflow { link });
                        self.queued.push_back(Input::LinkDown {
                            link,
                            reason: LinkDownReason::Failed,
                        });
                    }
                }
                Output::SendStream {
                    link,
                    transfer_id,
                    frame,
                } => {
                    let Some(w) = self.links.get(&link) else {
                        continue;
                    };
                    if w.send_stream(transfer_id, frame).is_err() {
                        if let Some(w) = self.links.remove(&link) {
                            w.abort(close_code::OVERFLOW);
                        }
                        self.out_diagnostics
                            .push(RuntimeDiagnostic::LinkOverflow { link });
                        self.queued.push_back(Input::LinkDown {
                            link,
                            reason: LinkDownReason::Failed,
                        });
                    }
                }
                Output::Connect(req) => self.connect(req),
                Output::Close { link, reason } => {
                    if let Some(w) = self.links.remove(&link)
                        && let Some(t) = w.close(reason)
                    {
                        self.closing.retain(|t| !t.is_finished());
                        self.closing.push(t);
                    }
                }
                // No mDNS in the Internet profile: sessions are joined by
                // invite. A discovery request is answered with a diagnostic.
                // Same room: the platform adapter advertises and scans.
                Output::Advertise(ad) if self.inner.platform.is_some() => {
                    self.presence.advertise_session = ad.is_some();
                }
                Output::Discover(f) if self.inner.platform.is_some() => {
                    self.presence.discover = f.is_some();
                }
                Output::Advertise(_) if self.inner.is_internet() => {}
                Output::Discover(f) if self.inner.is_internet() => {
                    if f.is_some() {
                        self.out_diagnostics
                            .push(RuntimeDiagnostic::MdnsUnavailable { advertising: false });
                    }
                }
                Output::Advertise(ad) => self.lan.advertise(ad.as_ref(), &mut self.out_diagnostics),
                Output::Discover(f) => {
                    self.lan.discover(f.is_some(), &mut self.out_diagnostics);
                    if f.is_none() {
                        self.probe_connects.clear();
                    }
                }
                Output::Event(e) => self.out_events.push(e),
                Output::Diagnostic(d) => self.out_diagnostics.push(RuntimeDiagnostic::Core(d)),
            }
        }
    }

    fn link_limits(&self) -> LinkLimits {
        LinkLimits {
            outbound: self.inner.config.max_pending_outbound_bytes(),
            stream: self.inner.config.max_stream_bytes(),
        }
    }

    fn alloc_link(&mut self) -> LinkId {
        LinkId(
            self.inner
                .next_link
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst),
        )
    }

    fn connect(&mut self, req: ConnectRequest) {
        if let Some(hub) = self.inner.platform.clone() {
            let link = self.alloc_link();
            if let Err(error) = hub.dial(link.0, req.id, req.purpose, &req.route) {
                self.out_diagnostics.push(RuntimeDiagnostic::DialFailed {
                    purpose: req.purpose,
                    error,
                });
                self.queued
                    .push_back(Input::ConnectFailed { connect: req.id });
            }
            return;
        }
        if req.purpose == ConnectPurpose::Probe {
            self.probe_connects.insert(req.id);
        }
        let link = self.alloc_link();
        let inner = self.inner.clone();
        let tx = self.link_tx.clone();
        let limits = self.link_limits();
        spawn(async move {
            let res = match inner.dial(&req.route).await {
                Ok(conn) => open_control(conn)
                    .await
                    .map_err(|_| crate::runtime::DialError::Transport),
                Err(e) => Err(e),
            };
            match res {
                Ok((c, s, r)) => start_link(c, s, r, link, Some(req.id), tx, limits).await,
                Err(error) => {
                    let _ = tx
                        .send(LinkEvent::ConnectFailed {
                            connect: req.id,
                            purpose: req.purpose,
                            error,
                        })
                        .await;
                }
            }
        });
    }

    fn on_incoming(&mut self, conn: Connection) {
        let link = self.alloc_link();
        let tx = self.link_tx.clone();
        let limits = self.link_limits();
        spawn(async move {
            // An accepted connection that never opens its control stream is
            // closed by `accept_control`; the core never hears of it.
            if let Some((c, s, r)) = accept_control(conn).await {
                start_link(c, s, r, link, None, tx, limits).await;
            }
        });
    }

    fn on_link_event(&mut self, ev: LinkEvent) {
        match ev {
            LinkEvent::Up {
                link,
                connect,
                identity,
                inbound,
                writer,
            } => {
                if connect.is_some_and(|c| self.probe_connects.remove(&c)) {
                    self.lan.probe_result(None);
                }
                self.links.insert(link, writer);
                self.input(Input::LinkUp {
                    link,
                    connect,
                    observed_identity: identity,
                    inbound,
                });
            }
            LinkEvent::ConnectFailed {
                connect,
                purpose,
                error,
            } => {
                if self.probe_connects.remove(&connect) {
                    self.lan.probe_result(Some(error));
                }
                self.out_diagnostics
                    .push(RuntimeDiagnostic::DialFailed { purpose, error });
                self.input(Input::ConnectFailed { connect });
            }
            LinkEvent::Frame { link, bytes } => {
                // Frames of a link the core closed are dropped.
                if self.links.contains_key(&link) {
                    self.input(Input::Frame { link, bytes });
                }
            }
            LinkEvent::Stream {
                link,
                transfer_id,
                bytes,
            } => {
                if self.links.contains_key(&link) {
                    self.input(Input::StreamFrame {
                        link,
                        transfer_id,
                        bytes,
                    });
                }
            }
            LinkEvent::Down {
                link,
                reason,
                cause,
            } => {
                if let Some(w) = self.links.remove(&link) {
                    let peer = self.peer_of(&w.remote_identity());
                    self.out_diagnostics
                        .push(RuntimeDiagnostic::LinkLost { link, peer, cause });
                    self.input(Input::LinkDown { link, reason });
                }
            }
            LinkEvent::Discovered(ev) => self.input(Input::Discovery(ev)),
            // The core ignores a route equal to its current one.
            LinkEvent::LocalRoute(route) => self.input(Input::LocalRouteChanged(route)),
        }
    }

    fn on_lan_event(&mut self, ev: LanEvent) {
        let inputs = self.lan.on_event(ev, Instant::now());
        if !inputs.is_empty() {
            self.queued.extend(inputs);
            self.drain();
        }
    }

    /// The active member this transport identity belongs to, if any.
    fn peer_of(&self, identity: &turnnet_core::routes::TransportIdentity) -> Option<PeerId> {
        let me = self.core.my_peer_id();
        self.core
            .peers()
            .iter()
            .map(|p| p.peer_id)
            .filter(|p| Some(*p) != me)
            .find(|p| {
                self.core
                    .known_route(*p)
                    .is_some_and(|(r, _)| r.transport_identity == *identity)
            })
    }

    /// The path to each linked member, and a diagnostic for each change.
    fn paths(&mut self) -> Vec<PeerPath> {
        let mut out: Vec<PeerPath> = Vec::new();
        for w in self.links.values() {
            let Some(peer_id) = self.peer_of(&w.remote_identity()) else {
                continue;
            };
            let (path, rtt_ms) = w.path();
            let new = PeerPath {
                peer_id,
                path,
                rtt_ms,
            };
            match out.iter_mut().find(|p| p.peer_id == peer_id) {
                // Two links to one member (a simultaneous dial): keep a
                // working path over none.
                Some(existing) if existing.path == PathKind::NoPath => *existing = new,
                Some(_) => {}
                None => out.push(new),
            }
        }
        let order: Vec<PeerId> = self.core.peers().iter().map(|p| p.peer_id).collect();
        out.sort_by_key(|p| order.iter().position(|q| *q == p.peer_id));
        for p in &out {
            let before = self.last_paths.insert(p.peer_id, p.path);
            if let Some(from) = before
                && from != p.path
            {
                self.out_diagnostics.push(RuntimeDiagnostic::PathChanged {
                    peer_id: p.peer_id,
                    from,
                    to: p.path,
                });
            }
        }
        self.last_paths
            .retain(|peer, _| out.iter().any(|p| p.peer_id == *peer));
        out
    }

    fn publish(&mut self) {
        if let Some(hub) = &self.inner.platform {
            self.presence.in_session =
                self.core.my_peer_id().is_some() && self.core.state() != SessionState::Ended;
            if self.presence_sent != Some(self.presence) {
                self.presence_sent = Some(self.presence);
                hub.presence(self.presence);
            }
        }
        let paths = self.paths();
        let head = self.core.info().map(|i| i.commit_index.get());
        let head_changed = head != self.last_head;
        self.last_head = head;
        let core = &self.core;
        self.snapshot.send_modify(|s| {
            s.state = core.state();
            s.info = core.info();
            s.peers = core.peers();
            s.host = core.current_host();
            s.my_peer_id = core.my_peer_id();
            if head_changed {
                s.head_state = core.head_state().cloned();
            }
            s.paths = paths;
        });
    }
}

fn snapshot_of(core: &SessionCore) -> Snapshot {
    Snapshot {
        state: core.state(),
        info: core.info(),
        peers: core.peers(),
        host: core.current_host(),
        my_peer_id: core.my_peer_id(),
        head_state: core.head_state().cloned(),
        paths: Vec::new(),
    }
}

/// Watches the endpoint's own addresses and sends the canonical route each
/// time it changes (plan P-3). A route with no dialable address (all
/// interfaces down) is not sent: the next real address is. Ends when the
/// driver stops or the endpoint closes.
async fn watch_local_route(inner: Arc<Inner>, tx: mpsc::Sender<RouteDescriptor>) {
    let mut w = inner.endpoint.watch_addr();
    let mut last: Option<RouteDescriptor> = None;
    loop {
        let Ok(addr) = w.updated().await else { return };
        let r = IrohRoute::from_endpoint_addr(&addr);
        // Nothing to dial at all (every interface down, no relay yet).
        if r.direct_addrs.is_empty() && r.relay_url.is_none() {
            continue;
        }
        let route = r.to_descriptor();
        if last.as_ref() == Some(&route) {
            continue;
        }
        last = Some(route.clone());
        if tx.send(route).await.is_err() {
            return;
        }
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        // In a browser both sides are the same clock type.
        #[cfg_attr(target_family = "wasm", allow(clippy::useless_conversion))]
        Some(t) => sleep_until_at(t.into()).await,
        None => std::future::pending().await,
    }
}
