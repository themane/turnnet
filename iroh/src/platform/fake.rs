//! An in-memory platform transport with faults, for tests (plan P-6):
//! several same-room runtimes in one process, linked through a [`FakeRoom`]
//! as Nearby or Wi-Fi Aware would link phones.
//!
//! Links are reliable and ordered, like Nearby's and Wi-Fi Aware's: faults
//! are delay and jitter (order kept), random chunking of what is sent,
//! duplicated whole frames (the core must drop the copy), cut links,
//! partitions, refused connects and device death. Byte loss inside a link is
//! not a fault such transports have; a lost connection is (a cut).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;

use super::{IDENTITY_LEN, PlatformSink, PlatformTransport, Presence};

/// Faults of a room. The default has none.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Faults {
    /// Each delivery waits this long, plus up to `jitter_ms` more (order kept).
    pub delay_ms: u64,
    pub jitter_ms: u64,
    /// Split what is sent into random chunks of at least one byte.
    pub chunking: bool,
    /// Probability that a frame sent after the preamble arrives twice.
    pub duplicate: f64,
}

type DeviceId = usize;

/// A small seeded generator (xorshift64*): enough for fault schedules, and
/// no new dependency.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

struct Device {
    identity: Option<[u8; IDENTITY_LEN]>,
    sink: Option<PlatformSink>,
    presence: Presence,
    alive: bool,
    /// Devices this one already reported as found (while discovering).
    seen: BTreeSet<DeviceId>,
}

/// One end of a link: the device and its link number there.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct End {
    dev: DeviceId,
    link: u64,
}

struct Pipe {
    /// Where this end's sends go, in order.
    tx: mpsc::UnboundedSender<Delivery>,
    peer: End,
    /// Frames sent so far (the first is the preamble, never duplicated).
    sent: u64,
}

enum Delivery {
    Bytes(Vec<u8>),
    Stream([u8; 16], Vec<u8>),
    Close { failed: bool },
}

struct Room {
    devices: Vec<Device>,
    pipes: BTreeMap<End, Pipe>,
    faults: Faults,
    rng: Rng,
    /// Pairs that cannot reach each other.
    cut: BTreeSet<(DeviceId, DeviceId)>,
    /// Connects refused for good (a device out of range).
    refuse: BTreeSet<DeviceId>,
}

/// A room of fake devices. Clones share the room.
#[derive(Clone)]
pub struct FakeRoom {
    room: Arc<Mutex<Room>>,
}

impl std::fmt::Debug for FakeRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FakeRoom")
    }
}

impl FakeRoom {
    pub fn new(seed: u64) -> Self {
        Self {
            room: Arc::new(Mutex::new(Room {
                devices: Vec::new(),
                pipes: BTreeMap::new(),
                faults: Faults::default(),
                rng: Rng::new(seed),
                cut: BTreeSet::new(),
                refuse: BTreeSet::new(),
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Room> {
        self.room.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A new device in the room, for one runtime (`Profile::SameRoom`).
    /// Its index is the order of creation.
    pub fn device(&self) -> (usize, Arc<FakeDevice>) {
        let mut r = self.lock();
        r.devices.push(Device {
            identity: None,
            sink: None,
            presence: Presence::default(),
            alive: true,
            seen: BTreeSet::new(),
        });
        let dev = r.devices.len() - 1;
        (
            dev,
            Arc::new(FakeDevice {
                room: self.clone(),
                dev,
            }),
        )
    }

    pub fn set_faults(&self, f: Faults) {
        self.lock().faults = f;
    }

    /// Cuts every link between the two groups and refuses new ones.
    pub fn partition(&self, a: &[usize], b: &[usize]) {
        let mut r = self.lock();
        for &x in a {
            for &y in b {
                r.cut.insert((x.min(y), x.max(y)));
            }
        }
        let doomed: Vec<End> = r
            .pipes
            .iter()
            .filter(|(e, p)| {
                r.cut
                    .contains(&(e.dev.min(p.peer.dev), e.dev.max(p.peer.dev)))
            })
            .map(|(e, _)| *e)
            .collect();
        for e in doomed {
            drop_pipe(&mut r, e, true);
        }
    }

    /// Ends every partition.
    pub fn heal(&self) {
        let mut r = self.lock();
        r.cut.clear();
        r.refuse.clear();
        for d in &mut r.devices {
            d.seen.clear();
        }
        rediscover(&mut r);
    }

    /// Drops every link of a device (both ends see it fail).
    pub fn cut_links(&self, dev: usize) {
        let mut r = self.lock();
        let doomed: Vec<End> = r.pipes.keys().filter(|e| e.dev == dev).copied().collect();
        for e in doomed {
            drop_pipe(&mut r, e, true);
        }
    }

    /// The device dies, like its process: its links fail at the other ends,
    /// it stops advertising and everything it sends is lost.
    pub fn kill(&self, dev: usize) {
        let mut r = self.lock();
        r.devices[dev].alive = false;
        r.devices[dev].sink = None;
        let doomed: Vec<End> = r.pipes.keys().filter(|e| e.dev == dev).copied().collect();
        for e in doomed {
            drop_pipe(&mut r, e, true);
        }
    }

    /// Links currently open, counted once per pair.
    pub fn open_links(&self) -> usize {
        self.lock().pipes.len() / 2
    }

    /// Links of one device.
    pub fn links_of(&self, dev: usize) -> usize {
        self.lock().pipes.keys().filter(|e| e.dev == dev).count()
    }
}

fn reachable(r: &Room, a: DeviceId, b: DeviceId) -> bool {
    a != b
        && r.devices[a].alive
        && r.devices[b].alive
        && !r.cut.contains(&(a.min(b), a.max(b)))
        && !r.refuse.contains(&b)
}

fn advertises(d: &Device) -> bool {
    d.alive && d.identity.is_some() && (d.presence.advertise_session || d.presence.in_session)
}

/// Tells every discovering device about every advertising one it can reach.
fn rediscover(r: &mut Room) {
    let n = r.devices.len();
    for a in 0..n {
        if !r.devices[a].alive || !r.devices[a].presence.discover {
            continue;
        }
        for b in 0..n {
            if !reachable(r, a, b) || !advertises(&r.devices[b]) || r.devices[a].seen.contains(&b) {
                continue;
            }
            let id = r.devices[b].identity.unwrap_or_default();
            if let Some(s) = r.devices[a].sink.clone() {
                s.endpoint_found(id, Vec::new());
                r.devices[a].seen.insert(b);
            }
        }
    }
}

/// Closes both ends of a link; `failed` as the far end sees it.
fn drop_pipe(r: &mut Room, e: End, failed: bool) {
    if let Some(p) = r.pipes.remove(&e) {
        let _ = r
            .pipes
            .remove(&p.peer)
            .map(|q| q.tx.send(Delivery::Close { failed }));
        let _ = p.tx.send(Delivery::Close { failed });
        // Each end hears that its link is gone, through the other end's queue.
    }
}

/// Delivers what one end sends, in order, to the other end's sink.
fn spawn_pipe(room: FakeRoom, to: End) -> mpsc::UnboundedSender<Delivery> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Delivery>();
    tokio::spawn(async move {
        while let Some(d) = rx.recv().await {
            let (delay, sink) = {
                let mut r = room.lock();
                let f = r.faults;
                let j = if f.jitter_ms > 0 {
                    r.rng.next_u64() % (f.jitter_ms + 1)
                } else {
                    0
                };
                (
                    f.delay_ms + j,
                    r.devices.get(to.dev).and_then(|d| d.sink.clone()),
                )
            };
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let Some(sink) = sink else { continue };
            match d {
                Delivery::Bytes(b) => sink.received(to.link, b),
                Delivery::Stream(id, b) => sink.stream_received(to.link, id, b),
                Delivery::Close { failed } => {
                    sink.link_closed(to.link, failed);
                    return;
                }
            }
        }
    });
    tx
}

/// One fake device: the [`PlatformTransport`] of one runtime.
pub struct FakeDevice {
    room: FakeRoom,
    dev: DeviceId,
}

impl std::fmt::Debug for FakeDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FakeDevice({})", self.dev)
    }
}

impl PlatformTransport for FakeDevice {
    fn start(&self, identity: [u8; IDENTITY_LEN], sink: PlatformSink) {
        let mut r = self.room.lock();
        let d = &mut r.devices[self.dev];
        d.identity = Some(identity);
        d.sink = Some(sink);
    }

    fn local_address(&self) -> Vec<u8> {
        Vec::new()
    }

    fn presence(&self, p: Presence) {
        let mut r = self.room.lock();
        if !r.devices[self.dev].alive {
            return;
        }
        if !p.discover {
            r.devices[self.dev].seen.clear();
        }
        r.devices[self.dev].presence = p;
        rediscover(&mut r);
    }

    fn connect(&self, link: u64, identity: [u8; IDENTITY_LEN], _address: Vec<u8>) {
        let room = self.room.clone();
        let me = self.dev;
        let mut r = room.lock();
        let Some(my_sink) = r.devices[me].sink.clone() else {
            return;
        };
        let target = (0..r.devices.len())
            .find(|&b| r.devices[b].identity == Some(identity) && advertises(&r.devices[b]));
        let Some(b) = target.filter(|&b| reachable(&r, me, b)) else {
            drop(r);
            my_sink.connect_failed(link);
            return;
        };
        let Some(their_sink) = r.devices[b].sink.clone() else {
            drop(r);
            my_sink.connect_failed(link);
            return;
        };
        let their_link = their_sink.incoming();
        let mine = End { dev: me, link };
        let theirs = End {
            dev: b,
            link: their_link,
        };
        let to_them = spawn_pipe(room.clone(), theirs);
        let to_me = spawn_pipe(room.clone(), mine);
        r.pipes.insert(
            mine,
            Pipe {
                tx: to_them,
                peer: theirs,
                sent: 0,
            },
        );
        r.pipes.insert(
            theirs,
            Pipe {
                tx: to_me,
                peer: mine,
                sent: 0,
            },
        );
        drop(r);
        my_sink.link_opened(link);
    }

    fn send(&self, link: u64, bytes: Vec<u8>) -> bool {
        let mut r = self.room.lock();
        let faults = r.faults;
        let dup = faults.duplicate > 0.0
            && (r.rng.next_u64() as f64 / u64::MAX as f64) < faults.duplicate;
        let mut chunks = Vec::new();
        if faults.chunking && bytes.len() > 1 {
            let mut rest = &bytes[..];
            while !rest.is_empty() {
                let n = 1 + (r.rng.next_u64() as usize % rest.len());
                chunks.push(rest[..n].to_vec());
                rest = &rest[n..];
            }
        }
        let Some(p) = r.pipes.get_mut(&End {
            dev: self.dev,
            link,
        }) else {
            return false;
        };
        p.sent += 1;
        let first = p.sent == 1;
        let copies = if dup && !first { 2 } else { 1 };
        for _ in 0..copies {
            if chunks.is_empty() {
                let _ = p.tx.send(Delivery::Bytes(bytes.clone()));
            } else {
                for c in &chunks {
                    let _ = p.tx.send(Delivery::Bytes(c.clone()));
                }
            }
        }
        true
    }

    fn send_stream(&self, link: u64, transfer_id: [u8; 16], bytes: Vec<u8>) -> bool {
        let r = self.room.lock();
        match r.pipes.get(&End {
            dev: self.dev,
            link,
        }) {
            Some(p) => p.tx.send(Delivery::Stream(transfer_id, bytes)).is_ok(),
            None => false,
        }
    }

    fn close(&self, link: u64) {
        let mut r = self.room.lock();
        let e = End {
            dev: self.dev,
            link,
        };
        // The far end hears a normal close after what was sent; this end
        // needs no report (TurnNet closed it).
        if let Some(p) = r.pipes.remove(&e) {
            let _ = p.tx.send(Delivery::Close { failed: false });
            if let Some(q) = r.pipes.remove(&p.peer) {
                drop(q.tx);
            }
        }
    }

    fn stop(&self) {
        self.room.kill(self.dev);
    }
}
