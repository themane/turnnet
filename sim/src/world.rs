//! The simulated world: virtual clock, links, discovery and faults.

use std::collections::{BTreeMap, BTreeSet};

use crate::fixtures::{RecordingGame, Rules, SimPolicy};
use crate::invariants::{self, Watermark};
use bytes::Bytes;
use rand_chacha::ChaCha8Rng;
use rand_core::{RngCore, SeedableRng};
use turnnet_core::config::{ClientOptions, CreateSessionOptions, SessionConfig};
use turnnet_core::ids::Hash32;
use turnnet_core::protocol::pb::{self, envelope::Body};
use turnnet_core::protocol::{FRAME_HEADER_LEN, FrameLimits, MessageType, decode_envelope};
use turnnet_core::routes::{RouteDescriptor, TransportIdentity, TransportKind};
use turnnet_core::session::{
    Command, ConnectRequest, DiscoveryEvent, Env, Input, LinkDownReason, LinkId, Millis, Output,
    RestoreError, SessionAdvertisement, SessionCore,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NodeId(pub u32);

/// Stand-in for a hostile endpoint with no session core behind it.
pub const RAW: NodeId = NodeId(u32::MAX);

#[derive(Debug)]
pub struct SimNode {
    pub id: NodeId,
    pub core: SessionCore,
    pub game: RecordingGame,
    pub diagnostics: Vec<turnnet_core::session::Diagnostic>,
    pub alive: bool,
    /// The recovery blob the app last saved (`SimWorld::save_blob`).
    pub saved_blob: Option<Vec<u8>>,
    /// The node this one was restored from, if any.
    pub restored_from: Option<NodeId>,
    pub(crate) watermark: Watermark,
    wake: Option<Millis>,
    /// Wakes at one instant, to catch a core that never lets time advance.
    last_wake: (Millis, u32),
    config: SessionConfig,
    policy: SimPolicy,
}

/// Adversarial frame faults on one direction (plan §8). Probabilities are per
/// mille. They apply to frames only; links still come up and go down cleanly.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Faults {
    /// Frames that silently vanish.
    pub drop_per_mille: u32,
    /// Frames delivered twice, back to back.
    pub duplicate_per_mille: u32,
    /// Frames held back by an extra 1..=`REORDER_MAX_MS` and delivered out of
    /// order: later frames on the same link may overtake them (M8 D20). This
    /// breaks the `PeerLink` in-order contract on purpose. A held frame that
    /// arrives after its link went down vanishes.
    pub reorder_per_mille: u32,
}

/// How state transfer streams (plan P-4) behave. A stream is a separate
/// channel: it is not ordered with its link's control frames, so it may
/// arrive before or after its `STATE_TRANSFER_BEGIN`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StreamFaults {
    /// Added to the link latency for every stream.
    pub extra_delay_ms: u64,
    /// Stream bandwidth; a stream of `n` bytes takes `n / bytes_per_ms`
    /// longer. `0` means unlimited.
    pub bytes_per_ms: u64,
    /// Streams that never arrive (the transport lost or reset them).
    pub drop_per_mille: u32,
    /// Deliver streams at once, without the link latency, so they arrive
    /// before their `STATE_TRANSFER_BEGIN`.
    pub ahead_of_control: bool,
}

/// Longest extra delay of a reordered frame.
pub const REORDER_MAX_MS: u64 = 400;

impl Faults {
    pub const fn is_none(&self) -> bool {
        self.drop_per_mille == 0 && self.duplicate_per_mille == 0 && self.reorder_per_mille == 0
    }
}

/// One envelope a node received, recorded by the trace recorder (plan §8).
#[derive(Clone, PartialEq, Debug)]
pub struct Delivered {
    pub from: NodeId,
    pub at: Millis,
    pub kind: MessageType,
    pub message_id: Vec<u8>,
    pub action_id: Option<Vec<u8>>,
    /// The decoded message, for delivery-boundary checks.
    pub body: Body,
    /// The whole frame as it arrived, header included.
    pub frame: Vec<u8>,
}

impl Delivered {
    /// The state representation this message carries, if any.
    pub fn state(&self) -> Option<&pb::StateRepresentation> {
        match &self.body {
            Body::StateCommit(c) => c.state.as_ref(),
            Body::JoinAccept(a) => a.head_state.as_ref(),
            Body::StateSyncResponse(r) => r.head_state.as_ref(),
            Body::ReconnectAccept(r) => r.head_state.as_ref(),
            _ => None,
        }
    }
}

/// One end of a simulated connection.
#[derive(Clone, Copy, Debug)]
struct End {
    remote: (NodeId, LinkId),
}

#[derive(Debug)]
enum Ev {
    Deliver { node: NodeId, input: Input },
    Wake { node: NodeId },
}

#[derive(Debug)]
pub struct SimWorld {
    seed: u64,
    now: Millis,
    rng: ChaCha8Rng,
    seq: u64,
    queue: BTreeMap<(Millis, u64), Ev>,
    nodes: Vec<SimNode>,
    next_link: u64,
    ends: BTreeMap<(NodeId, LinkId), End>,
    /// Latest scheduled delivery per directed link, to keep links in order.
    last_delivery: BTreeMap<(NodeId, LinkId), Millis>,
    ads: BTreeMap<NodeId, SessionAdvertisement>,
    scanning: BTreeSet<NodeId>,
    group: BTreeMap<NodeId, u32>,
    /// Sides of the latest split, kept after `heal` until `forget_split`.
    /// The invariant checker lets nodes on different sides disagree.
    sides: BTreeMap<NodeId, u32>,
    /// Directed pairs whose frames vanish silently.
    blackholed: BTreeSet<(NodeId, NodeId)>,
    dials_blocked: BTreeSet<(NodeId, NodeId)>,
    /// Frame faults per directed pair, then for every pair.
    faults: BTreeMap<(NodeId, NodeId), Faults>,
    default_faults: Faults,
    /// Rules new nodes play.
    default_rules: Rules,
    /// Replication policy new nodes run.
    default_policy: SimPolicy,
    frames_dropped: u64,
    frames_duplicated: u64,
    frames_reordered: u64,
    /// Envelopes each node received, in delivery order.
    delivered: BTreeMap<NodeId, Vec<Delivered>>,
    base_latency_ms: u64,
    jitter_ms: u64,
    trace: blake3::Hasher,
    steps: u64,
    /// Bytes the core sent to raw endpoints, by raw link id.
    raw_inbox: BTreeMap<LinkId, Vec<u8>>,
    raw_closed: BTreeSet<LinkId>,
    invariants: invariants::Scope,
    /// One-shot drops of a message type on a directed pair.
    drop_once: Vec<(NodeId, NodeId, MessageType)>,
    /// Each node's current address (`RouteDescriptor::address_data`). A dial
    /// succeeds only with the current one, as on a real network.
    addresses: BTreeMap<NodeId, Vec<u8>>,
    stream_faults: StreamFaults,
    streams_sent: u64,
    streams_dropped: u64,
    /// Suspended nodes, with what arrived for them meanwhile, in order.
    frozen: BTreeMap<NodeId, Vec<Input>>,
}

fn identity(id: NodeId) -> TransportIdentity {
    TransportIdentity(id.0.to_be_bytes().to_vec())
}

fn route_of(id: NodeId) -> RouteDescriptor {
    RouteDescriptor {
        transport_kind: TransportKind::Simulated,
        transport_identity: identity(id),
        address_data: Vec::new(),
    }
}

fn frame_kind(frame: &[u8]) -> Option<MessageType> {
    let env = decode_envelope(frame.get(FRAME_HEADER_LEN..)?, &FrameLimits::default()).ok()?;
    env.body.as_ref().map(MessageType::of)
}

fn node_of(route: &RouteDescriptor) -> Option<NodeId> {
    let b: [u8; 4] = route.transport_identity.0.as_slice().try_into().ok()?;
    Some(NodeId(u32::from_be_bytes(b)))
}

impl SimWorld {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            now: Millis(0),
            rng: ChaCha8Rng::seed_from_u64(seed),
            seq: 0,
            queue: BTreeMap::new(),
            nodes: Vec::new(),
            next_link: 1,
            ends: BTreeMap::new(),
            last_delivery: BTreeMap::new(),
            ads: BTreeMap::new(),
            scanning: BTreeSet::new(),
            group: BTreeMap::new(),
            sides: BTreeMap::new(),
            blackholed: BTreeSet::new(),
            dials_blocked: BTreeSet::new(),
            faults: BTreeMap::new(),
            default_faults: Faults::default(),
            default_rules: Rules::default(),
            default_policy: SimPolicy::default(),
            frames_dropped: 0,
            frames_duplicated: 0,
            frames_reordered: 0,
            delivered: BTreeMap::new(),
            base_latency_ms: 20,
            jitter_ms: 10,
            trace: blake3::Hasher::new(),
            steps: 0,
            raw_inbox: BTreeMap::new(),
            raw_closed: BTreeSet::new(),
            invariants: invariants::Scope::default(),
            drop_once: Vec::new(),
            addresses: BTreeMap::new(),
            stream_faults: StreamFaults::default(),
            streams_sent: 0,
            streams_dropped: 0,
            frozen: BTreeMap::new(),
        }
    }

    /// One-way delay is `base + uniform(0..=jitter)`; links stay in order.
    pub fn set_latency(&mut self, base_ms: u64, jitter_ms: u64) {
        self.base_latency_ms = base_ms;
        self.jitter_ms = jitter_ms;
    }

    pub fn now(&self) -> Millis {
        self.now
    }

    pub fn node(&self, id: NodeId) -> &SimNode {
        &self.nodes[id.0 as usize]
    }

    pub fn nodes(&self) -> &[SimNode] {
        &self.nodes
    }

    /// Digest of everything delivered and sent so far. Equal seeds and scripts give equal digests.
    pub fn trace_digest(&self) -> Hash32 {
        Hash32::from_bytes(*self.trace.clone().finalize().as_bytes())
    }

    fn make_env(&self, id: NodeId, config: SessionConfig) -> Env {
        self.make_env_with(id, config, self.default_policy)
    }

    fn make_env_with(&self, id: NodeId, config: SessionConfig, policy: SimPolicy) -> Env {
        let node_seed = self.seed ^ (u64::from(id.0) + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        Env {
            rng: Box::new(ChaCha8Rng::seed_from_u64(node_seed)),
            policy: policy.boxed(),
            config,
            local_route: route_of(id),
        }
    }

    pub fn add_host(&mut self, opts: CreateSessionOptions) -> NodeId {
        self.add_host_with(opts, SessionConfig::default())
    }

    pub fn add_host_with(&mut self, opts: CreateSessionOptions, config: SessionConfig) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        let config_copy = config.clone();
        let env = self.make_env(id, config);
        let mut game = RecordingGame::with_rules(self.default_rules);
        let (core, outputs) =
            SessionCore::create(opts, env, self.now, &mut game).expect("valid session options");
        self.nodes.push(SimNode {
            id,
            core,
            game,
            diagnostics: Vec::new(),
            alive: true,
            saved_blob: None,
            restored_from: None,
            watermark: Watermark::default(),
            wake: None,
            last_wake: (Millis(0), 0),
            config: config_copy,
            policy: self.default_policy,
        });
        self.execute(id, outputs);
        id
    }

    pub fn add_client(&mut self, opts: ClientOptions) -> NodeId {
        self.add_client_with(opts, SessionConfig::default())
    }

    pub fn add_client_with(&mut self, opts: ClientOptions, config: SessionConfig) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        let config_copy = config.clone();
        let env = self.make_env(id, config);
        let core = SessionCore::new_idle(opts, env, self.now).expect("valid client options");
        self.nodes.push(SimNode {
            id,
            core,
            game: RecordingGame::with_rules(self.default_rules),
            diagnostics: Vec::new(),
            alive: true,
            saved_blob: None,
            restored_from: None,
            watermark: Watermark::default(),
            wake: None,
            last_wake: (Millis(0), 0),
            config: config_copy,
            policy: self.default_policy,
        });
        id
    }

    /// Rules that nodes added from now on play.
    pub fn set_default_rules(&mut self, rules: Rules) {
        self.default_rules = rules;
    }

    /// Replication policy that nodes added from now on run.
    pub fn set_default_policy(&mut self, policy: SimPolicy) {
        self.default_policy = policy;
    }

    pub fn set_rules(&mut self, node: NodeId, rules: Rules) {
        self.nodes[node.0 as usize].game.rules = rules;
    }

    /// Issues an app command to a node now.
    pub fn command(&mut self, node: NodeId, command: Command) {
        self.deliver(node, Input::Command(command));
    }

    pub fn set_stream_faults(&mut self, f: StreamFaults) {
        self.stream_faults = f;
    }

    /// `(sent, dropped)` state transfer streams so far.
    pub fn stream_counts(&self) -> (u64, u64) {
        (self.streams_sent, self.streams_dropped)
    }

    /// Hands a node any input now, as its driver would.
    pub fn input(&mut self, node: NodeId, input: Input) {
        self.deliver(node, input);
    }

    /// The app persists the node's recovery blob now (D15). Returns whether
    /// there was one.
    pub fn save_blob(&mut self, node: NodeId) -> bool {
        let n = &mut self.nodes[node.0 as usize];
        n.saved_blob = n.core.export_recovery_blob();
        n.saved_blob.is_some()
    }

    /// Replaces the blob the app saved for `node` (tests of bad blobs).
    pub fn set_saved_blob(&mut self, node: NodeId, blob: Vec<u8>) {
        self.nodes[node.0 as usize].saved_blob = Some(blob);
    }

    /// Process death and restart (plan §8): kills `node` if it is alive and
    /// starts a new node, with a **new** transport identity, from its last
    /// saved blob. Returns the new node.
    pub fn restart_from_blob(&mut self, node: NodeId) -> Result<NodeId, RestoreError> {
        if self.nodes[node.0 as usize].alive {
            self.kill(node);
        }
        let old = &self.nodes[node.0 as usize];
        let blob = old.saved_blob.clone().ok_or(RestoreError::Malformed)?;
        let (config, policy, rules) = (old.config.clone(), old.policy, old.game.rules);
        let id = NodeId(self.nodes.len() as u32);
        let env = self.make_env_with(id, config.clone(), policy);
        let mut game = RecordingGame::with_rules(rules);
        let (core, outputs) = SessionCore::restore(&blob, env, self.now, &mut game)?;
        self.nodes.push(SimNode {
            id,
            core,
            game,
            diagnostics: Vec::new(),
            alive: true,
            saved_blob: None,
            restored_from: Some(node),
            watermark: Watermark::default(),
            wake: None,
            last_wake: (Millis(0), 0),
            config,
            policy,
        });
        self.execute(id, outputs);
        Ok(id)
    }

    /// Drops the next frame of type `kind` sent from `from` to `to`; once.
    pub fn drop_next(&mut self, from: NodeId, to: NodeId, kind: MessageType) {
        self.drop_once.push((from, to, kind));
    }

    // ---- scheduling ----

    fn latency(&mut self) -> u64 {
        let j = if self.jitter_ms == 0 {
            0
        } else {
            self.rng.next_u64() % (self.jitter_ms + 1)
        };
        self.base_latency_ms + j
    }

    fn schedule(&mut self, at: Millis, ev: Ev) {
        self.seq += 1;
        self.queue.insert((at, self.seq), ev);
    }

    /// Schedules `input` for `to`'s link, never earlier than anything already
    /// queued for that link.
    fn schedule_on_link(&mut self, node: NodeId, link: LinkId, input: Input) {
        let l = self.latency();
        let earliest = self.now.saturating_add(l);
        let at = self
            .last_delivery
            .get(&(node, link))
            .map_or(earliest, |last| earliest.max(*last));
        self.last_delivery.insert((node, link), at);
        self.schedule(at, Ev::Deliver { node, input });
    }

    fn schedule_free(&mut self, node: NodeId, input: Input) {
        let l = self.latency();
        let at = self.now.saturating_add(l);
        self.schedule(at, Ev::Deliver { node, input });
    }

    fn reachable(&self, a: NodeId, b: NodeId) -> bool {
        self.group.get(&a) == self.group.get(&b)
    }

    // ---- faults ----

    /// Splits the network. Nodes in different groups cannot talk; existing
    /// links across groups are severed.
    pub fn partition(&mut self, groups: &[&[NodeId]]) {
        self.set_groups(groups);
        let crossing: Vec<((NodeId, LinkId), End)> = self
            .ends
            .iter()
            .filter(|((a, _), e)| !self.reachable(*a, e.remote.0))
            .map(|(k, e)| (*k, *e))
            .collect();
        for ((node, link), end) in crossing {
            self.ends.remove(&(node, link));
            self.schedule_on_link(
                node,
                link,
                Input::LinkDown {
                    link,
                    reason: LinkDownReason::Failed,
                },
            );
            let _ = end;
        }
    }

    fn set_groups(&mut self, groups: &[&[NodeId]]) {
        self.group.clear();
        for (i, g) in groups.iter().enumerate() {
            for n in *g {
                self.group.insert(*n, i as u32 + 1);
            }
        }
        if !self.sides.is_empty() {
            let old = std::mem::take(&mut self.sides);
            self.invariants.earlier.push(old);
        }
        self.sides = self.group.clone();
        self.invariants.sides = self.sides.clone();
    }

    /// Splits the network without cutting links (M6 D6): frames between
    /// groups silently vanish and new connections across groups fail, but
    /// every link stays up. `heal` restores delivery on the same links.
    pub fn silent_split(&mut self, groups: &[&[NodeId]]) {
        self.set_groups(groups);
    }

    /// Ends a partition or silent split. The invariant checker keeps
    /// tolerating cross-side disagreement until `forget_split`.
    pub fn heal(&mut self) {
        self.group.clear();
    }

    /// After a split was resolved (fenced or reconciled), check every pair again.
    pub fn forget_split(&mut self) {
        self.sides.clear();
        self.invariants.sides.clear();
        self.invariants.earlier.clear();
    }

    /// Silently drops frames from `from` to `to` (one direction). Links stay up.
    pub fn blackhole(&mut self, from: NodeId, to: NodeId) {
        self.blackholed.insert((from, to));
    }

    pub fn unblackhole(&mut self, from: NodeId, to: NodeId) {
        self.blackholed.remove(&(from, to));
    }

    /// New connections from `from` to `to` fail; `to` can still dial
    /// `from`, and links already up stay up (M18). As when `from` can reach
    /// none of the relays `to` uses, while `to` reaches `from`'s.
    pub fn block_dials(&mut self, from: NodeId, to: NodeId) {
        self.dials_blocked.insert((from, to));
    }

    pub fn unblock_dials(&mut self, from: NodeId, to: NodeId) {
        self.dials_blocked.remove(&(from, to));
    }

    /// Frame faults from `from` to `to`, overriding the default.
    pub fn set_faults(&mut self, from: NodeId, to: NodeId, faults: Faults) {
        self.faults.insert((from, to), faults);
    }

    /// Frame faults for every directed pair without its own setting.
    pub fn set_default_faults(&mut self, faults: Faults) {
        self.default_faults = faults;
    }

    pub fn clear_faults(&mut self) {
        self.faults.clear();
        self.default_faults = Faults::default();
    }

    /// Frames dropped and duplicated by faults so far.
    pub fn fault_counts(&self) -> (u64, u64) {
        (self.frames_dropped, self.frames_duplicated)
    }

    /// Frames delivered out of order by `Faults::reorder_per_mille` so far.
    pub fn frames_reordered(&self) -> u64 {
        self.frames_reordered
    }

    /// Every envelope `node` received so far, duplicates included.
    pub fn delivered(&self, node: NodeId) -> &[Delivered] {
        self.delivered.get(&node).map_or(&[], Vec::as_slice)
    }

    /// Rolls `per_mille` against the world RNG.
    fn roll(&mut self, per_mille: u32) -> bool {
        per_mille > 0 && self.rng.next_u64() % 1000 < u64::from(per_mille)
    }

    /// Open links of `node`, by that node's link id.
    pub fn links_of(&self, node: NodeId) -> Vec<LinkId> {
        self.ends
            .keys()
            .filter(|(n, _)| *n == node)
            .map(|(_, l)| *l)
            .collect()
    }

    /// `node`'s end of an open link to `remote`, if there is one.
    pub fn link_between(&self, node: NodeId, remote: NodeId) -> Option<LinkId> {
        self.ends
            .iter()
            .find(|((n, _), e)| *n == node && e.remote.0 == remote)
            .map(|((_, l), _)| *l)
    }

    /// Delivers raw bytes to `node` as if they arrived on `link` (for malformed-input tests).
    pub fn inject(&mut self, node: NodeId, link: LinkId, bytes: Vec<u8>) {
        self.schedule_on_link(
            node,
            link,
            Input::Frame {
                link,
                bytes: Bytes::from(bytes),
            },
        );
    }

    fn address(&self, node: NodeId) -> &[u8] {
        self.addresses.get(&node).map_or(&[], Vec::as_slice)
    }

    /// The route other nodes must dial to reach `node` now.
    pub fn current_route(&self, node: NodeId) -> RouteDescriptor {
        RouteDescriptor {
            address_data: self.address(node).to_vec(),
            ..route_of(node)
        }
    }

    /// `node` gets a new address (same transport identity), like a phone that
    /// gets a new Wi-Fi address, and is told so with
    /// `Input::LocalRouteChanged` (plan P-3). Dials to the old address fail
    /// from now on. With `drop_links` its existing links break too; without,
    /// they survive, as QUIC connections do when their path migrates.
    pub fn change_route(&mut self, node: NodeId, drop_links: bool) -> RouteDescriptor {
        let next = self
            .address(node)
            .first()
            .map_or(1, |b| b.wrapping_add(1).max(1));
        self.addresses.insert(node, vec![next]);
        if drop_links {
            let mine: Vec<(NodeId, LinkId)> = self
                .ends
                .keys()
                .filter(|(n, _)| *n == node)
                .copied()
                .collect();
            for key in mine {
                if let Some(end) = self.ends.remove(&key) {
                    self.schedule_on_link(
                        key.0,
                        key.1,
                        Input::LinkDown {
                            link: key.1,
                            reason: LinkDownReason::Failed,
                        },
                    );
                    let (rn, rl) = end.remote;
                    if self.ends.remove(&(rn, rl)).is_some() {
                        self.schedule_on_link(
                            rn,
                            rl,
                            Input::LinkDown {
                                link: rl,
                                reason: LinkDownReason::Failed,
                            },
                        );
                    }
                }
            }
        }
        let route = self.current_route(node);
        self.schedule_free(node, Input::LocalRouteChanged(route.clone()));
        route
    }

    /// Stops a node. Its links drop and it never runs again.
    pub fn kill(&mut self, node: NodeId) {
        self.nodes[node.0 as usize].alive = false;
        let mine: Vec<(NodeId, LinkId)> = self
            .ends
            .keys()
            .filter(|(n, _)| *n == node)
            .copied()
            .collect();
        for key in mine {
            if let Some(end) = self.ends.remove(&key) {
                let (rn, rl) = end.remote;
                if self.ends.remove(&(rn, rl)).is_some() {
                    self.schedule_on_link(
                        rn,
                        rl,
                        Input::LinkDown {
                            link: rl,
                            reason: LinkDownReason::Closed,
                        },
                    );
                }
            }
        }
        self.drop_advertisement(node);
        self.scanning.remove(&node);
    }

    /// Process death as a peer on a real network sees it (M15): `node`
    /// stops, but nobody is told. The other ends of its links stay up and
    /// frames sent on them vanish, as on a QUIC connection to a killed process
    /// until its idle timeout; only the remote core's own liveness checks
    /// notice. [`kill`](Self::kill) instead closes the links at once.
    pub fn kill_silently(&mut self, node: NodeId) {
        self.nodes[node.0 as usize].alive = false;
        let mine: Vec<(NodeId, LinkId)> = self
            .ends
            .keys()
            .filter(|(n, _)| *n == node)
            .copied()
            .collect();
        for key in mine {
            self.ends.remove(&key);
        }
        self.drop_advertisement(node);
        self.scanning.remove(&node);
    }

    /// Suspends `node` as a phone suspends a hidden browser page: its timers
    /// do not run and it handles nothing, but its links stay up and what
    /// arrives waits. The others notice only its silence.
    pub fn freeze(&mut self, node: NodeId) {
        self.frozen.entry(node).or_default();
    }

    /// Resumes a frozen node: first the timers that are overdue, then
    /// everything that arrived meanwhile, as the Iroh driver does (web plan
    /// P-5).
    pub fn thaw(&mut self, node: NodeId) {
        let Some(held) = self.frozen.remove(&node) else {
            return;
        };
        self.schedule(self.now, Ev::Wake { node });
        for input in held {
            self.schedule(self.now, Ev::Deliver { node, input });
        }
    }

    // ---- running ----

    /// Processes the next event. Returns `false` when the queue is empty.
    pub fn step(&mut self) -> bool {
        let Some((&(at, seq), _)) = self.queue.iter().next() else {
            return false;
        };
        let ev = self.queue.remove(&(at, seq)).expect("just seen");
        self.now = self.now.max(at);
        self.steps += 1;
        match ev {
            Ev::Deliver { node, input } => match self.frozen.get_mut(&node) {
                Some(held) => held.push(input),
                None => self.deliver(node, input),
            },
            // A frozen node's timers do not run; `thaw` runs what is due.
            Ev::Wake { node } if self.frozen.contains_key(&node) => {}
            Ev::Wake { node } => self.wake(node),
        }
        if let Err(e) = invariants::check(&mut self.nodes, &mut self.invariants, self.now) {
            panic!(
                "invariant violated at {} (seed {}): {e}",
                self.now, self.seed
            );
        }
        true
    }

    /// Runs until virtual time `t`, or until the queue empties (then the clock jumps to `t`).
    pub fn run_until(&mut self, t: Millis) {
        while let Some((&(at, _), _)) = self.queue.iter().next() {
            if at > t {
                break;
            }
            self.step();
        }
        self.now = self.now.max(t);
    }

    pub fn run_for(&mut self, ms: u64) {
        self.run_until(self.now.saturating_add(ms));
    }

    /// Runs until `pred` holds, checking after every event. Returns whether it held in time.
    pub fn run_until_pred(&mut self, max_ms: u64, mut pred: impl FnMut(&SimWorld) -> bool) -> bool {
        let limit = self.now.saturating_add(max_ms);
        loop {
            if pred(self) {
                return true;
            }
            match self.queue.iter().next() {
                Some((&(at, _), _)) if at <= limit => {
                    self.step();
                }
                _ => {
                    self.now = self.now.max(limit);
                    return pred(self);
                }
            }
        }
    }

    // ---- hostile endpoints ----

    /// Opens a connection from a raw endpoint to `to`. The core sees an inbound
    /// link. Returns the raw side's link id.
    pub fn raw_connect(&mut self, to: NodeId) -> LinkId {
        let a = LinkId(self.next_link);
        let b = LinkId(self.next_link + 1);
        self.next_link += 2;
        self.ends.insert((RAW, a), End { remote: (to, b) });
        self.ends.insert((to, b), End { remote: (RAW, a) });
        self.schedule_on_link(
            to,
            b,
            Input::LinkUp {
                link: b,
                connect: None,
                observed_identity: identity(RAW),
                inbound: true,
            },
        );
        a
    }

    /// Sends raw bytes from the raw endpoint.
    pub fn raw_send(&mut self, link: LinkId, bytes: Vec<u8>) {
        if let Some(end) = self.ends.get(&(RAW, link)).copied() {
            let (to, rl) = end.remote;
            self.schedule_on_link(
                to,
                rl,
                Input::Frame {
                    link: rl,
                    bytes: Bytes::from(bytes),
                },
            );
        }
    }

    /// Everything the core has sent to this raw link so far.
    pub fn raw_received(&self, link: LinkId) -> &[u8] {
        self.raw_inbox.get(&link).map_or(&[], Vec::as_slice)
    }

    pub fn raw_is_closed(&self, link: LinkId) -> bool {
        self.raw_closed.contains(&link)
    }

    // ---- driver ----

    fn deliver(&mut self, node: NodeId, input: Input) {
        if node == RAW {
            match input {
                Input::Frame { link, bytes } => {
                    self.raw_inbox
                        .entry(link)
                        .or_default()
                        .extend_from_slice(&bytes);
                }
                Input::LinkDown { link, .. } => {
                    self.ends.remove(&(RAW, link));
                    self.raw_closed.insert(link);
                }
                _ => {}
            }
            return;
        }
        let n = &mut self.nodes[node.0 as usize];
        if !n.alive {
            return;
        }
        // A link that no longer exists on this side swallows late deliveries.
        let link = match &input {
            Input::Frame { link, .. }
            | Input::LinkDown { link, .. }
            | Input::StreamFrame { link, .. } => Some(*link),
            _ => None,
        };
        if let Some(l) = link
            && !self.ends.contains_key(&(node, l))
            && !matches!(input, Input::LinkDown { .. })
        {
            return;
        }
        if let Input::LinkDown { link, .. } = &input {
            self.ends.remove(&(node, *link));
        }
        if let Input::Frame { link, bytes } | Input::StreamFrame { link, bytes, .. } = &input
            && let Some(from) = self.ends.get(&(node, *link)).map(|e| e.remote.0)
        {
            self.record(node, from, bytes);
        }
        self.trace.update(&self.now.0.to_be_bytes());
        self.trace.update(&node.0.to_be_bytes());
        match &input {
            // Debug-printing a large state would be slow; hash its bytes.
            Input::StreamFrame {
                link,
                transfer_id,
                bytes,
            } => {
                self.trace.update(&link.0.to_be_bytes());
                self.trace.update(&transfer_id.0);
                self.trace.update(bytes);
            }
            _ => {
                self.trace.update(format!("{input:?}").as_bytes());
            }
        }
        let now = self.now;
        let n = &mut self.nodes[node.0 as usize];
        let outputs = n.core.handle(now, input, &mut n.game);
        self.execute(node, outputs);
    }

    /// Each `Output::Send` is exactly one frame, so one delivery is one envelope.
    fn record(&mut self, node: NodeId, from: NodeId, frame: &[u8]) {
        let Some(body) = frame.get(FRAME_HEADER_LEN..) else {
            return;
        };
        // The hard caps, so no delivered state is too large to be recorded.
        let limits = FrameLimits::new(
            FrameLimits::HARD_MAX_FRAME_BYTES,
            FrameLimits::HARD_MAX_CONTROL_MESSAGE_BYTES,
        );
        let Ok(env) = decode_envelope(body, &limits) else {
            return;
        };
        let Some(b) = env.body.as_ref() else { return };
        self.delivered.entry(node).or_default().push(Delivered {
            from,
            at: self.now,
            kind: MessageType::of(b),
            message_id: env.message_id.clone(),
            action_id: env.action_id.clone(),
            body: b.clone(),
            frame: frame.to_vec(),
        });
    }

    fn wake(&mut self, node: NodeId) {
        // A core whose deadline never moves past `now` would spin forever
        // without virtual time advancing.
        let n = &mut self.nodes[node.0 as usize];
        if n.last_wake.0 == self.now {
            n.last_wake.1 += 1;
            assert!(
                n.last_wake.1 < 1_000,
                "node {} busy-loops at {} (seed {}): next_deadline never passes now",
                node.0,
                self.now,
                self.seed
            );
        } else {
            n.last_wake = (self.now, 0);
        }
        self.nodes[node.0 as usize].wake = None;
        let due = self.nodes[node.0 as usize]
            .core
            .next_deadline()
            .is_some_and(|d| d <= self.now);
        if due {
            self.deliver(node, Input::Tick);
        } else {
            self.reschedule(node);
        }
    }

    fn reschedule(&mut self, node: NodeId) {
        let n = &mut self.nodes[node.0 as usize];
        if !n.alive {
            return;
        }
        let Some(d) = n.core.next_deadline() else {
            return;
        };
        let at = d.max(self.now);
        if n.wake.is_none_or(|w| w <= self.now || at < w) {
            n.wake = Some(at);
            self.schedule(at, Ev::Wake { node });
        }
    }

    fn drop_advertisement(&mut self, node: NodeId) {
        if let Some(ad) = self.ads.remove(&node) {
            let scanners: Vec<NodeId> = self.scanning.iter().copied().collect();
            for s in scanners {
                self.schedule_free(
                    s,
                    Input::Discovery(DiscoveryEvent::EndpointLost(ad.route.clone())),
                );
            }
        }
    }

    fn execute(&mut self, node: NodeId, outputs: Vec<Output>) {
        for out in outputs {
            match out {
                Output::Send { link, frame } => self.send(node, link, frame),
                Output::SendStream {
                    link,
                    transfer_id,
                    frame,
                } => self.send_stream(node, link, transfer_id, frame),
                Output::Connect(req) => self.connect(node, req),
                Output::Close { link, .. } => self.close(node, link),
                Output::Advertise(Some(ad)) => {
                    self.ads.insert(node, ad.clone());
                    let scanners: Vec<NodeId> = self
                        .scanning
                        .iter()
                        .copied()
                        .filter(|s| *s != node)
                        .collect();
                    for s in scanners {
                        if self.reachable(s, node) {
                            self.schedule_free(
                                s,
                                Input::Discovery(DiscoveryEvent::EndpointFound(ad.route.clone())),
                            );
                        }
                    }
                }
                Output::Advertise(None) => self.drop_advertisement(node),
                Output::Discover(Some(_)) => {
                    self.scanning.insert(node);
                    let found: Vec<RouteDescriptor> = self
                        .ads
                        .iter()
                        .filter(|(h, _)| **h != node && self.reachable(node, **h))
                        .map(|(_, ad)| ad.route.clone())
                        .collect();
                    for r in found {
                        self.schedule_free(
                            node,
                            Input::Discovery(DiscoveryEvent::EndpointFound(r)),
                        );
                    }
                }
                Output::Discover(None) => {
                    self.scanning.remove(&node);
                }
                Output::Event(_) => {}
                Output::Diagnostic(d) => self.nodes[node.0 as usize].diagnostics.push(d),
            }
        }
        self.reschedule(node);
    }

    fn send(&mut self, node: NodeId, link: LinkId, frame: Bytes) {
        self.trace.update(&frame);
        let Some(end) = self.ends.get(&(node, link)).copied() else {
            return;
        };
        let (rn, rl) = end.remote;
        if !self.ends.contains_key(&(rn, rl))
            || self.blackholed.contains(&(node, rn))
            || (rn != RAW && !self.reachable(node, rn))
        {
            return;
        }
        if !self.drop_once.is_empty()
            && let Some(kind) = frame_kind(&frame)
            && let Some(i) = self.drop_once.iter().position(|d| *d == (node, rn, kind))
        {
            self.drop_once.remove(i);
            self.frames_dropped += 1;
            return;
        }
        let faults = self
            .faults
            .get(&(node, rn))
            .copied()
            .unwrap_or(self.default_faults);
        let copies = if faults.is_none() || rn == RAW {
            1
        } else if self.roll(faults.drop_per_mille) {
            self.frames_dropped += 1;
            0
        } else if self.roll(faults.duplicate_per_mille) {
            self.frames_duplicated += 1;
            2
        } else {
            1
        };
        for _ in 0..copies {
            let input = Input::Frame {
                link: rl,
                bytes: frame.clone(),
            };
            if rn != RAW && self.roll(faults.reorder_per_mille) {
                // Not recorded in `last_delivery`: later frames may overtake it.
                self.frames_reordered += 1;
                let extra = 1 + self.rng.next_u64() % REORDER_MAX_MS;
                let at = self.now.saturating_add(self.latency() + extra);
                self.schedule(at, Ev::Deliver { node: rn, input });
            } else {
                self.schedule_on_link(rn, rl, input);
            }
        }
    }

    fn send_stream(
        &mut self,
        node: NodeId,
        link: LinkId,
        transfer_id: turnnet_core::session::TransferId,
        frame: Bytes,
    ) {
        self.trace.update(&frame);
        let Some(end) = self.ends.get(&(node, link)).copied() else {
            return;
        };
        let (rn, rl) = end.remote;
        if rn == RAW
            || !self.ends.contains_key(&(rn, rl))
            || self.blackholed.contains(&(node, rn))
            || !self.reachable(node, rn)
        {
            return;
        }
        self.streams_sent += 1;
        let f = self.stream_faults;
        if self.roll(f.drop_per_mille) {
            self.streams_dropped += 1;
            return;
        }
        let transfer = (frame.len() as u64)
            .checked_div(f.bytes_per_ms)
            .unwrap_or(0);
        let latency = if f.ahead_of_control {
            0
        } else {
            self.latency()
        };
        let at = self
            .now
            .saturating_add(latency + f.extra_delay_ms + transfer);
        self.schedule(
            at,
            Ev::Deliver {
                node: rn,
                input: Input::StreamFrame {
                    link: rl,
                    transfer_id,
                    bytes: frame,
                },
            },
        );
    }

    fn close(&mut self, node: NodeId, link: LinkId) {
        let Some(end) = self.ends.remove(&(node, link)) else {
            return;
        };
        let (rn, rl) = end.remote;
        if self.ends.contains_key(&(rn, rl)) {
            // Queued behind any frames already in flight on the same direction.
            self.schedule_on_link(
                rn,
                rl,
                Input::LinkDown {
                    link: rl,
                    reason: LinkDownReason::Closed,
                },
            );
        }
    }

    fn connect(&mut self, node: NodeId, req: ConnectRequest) {
        let target = node_of(&req.route).filter(|t| {
            (t.0 as usize) < self.nodes.len()
                && self.nodes[t.0 as usize].alive
                && self.reachable(node, *t)
                && !self.dials_blocked.contains(&(node, *t))
                && self.address(*t) == req.route.address_data.as_slice()
        });
        let Some(target) = target else {
            return self.schedule_free(node, Input::ConnectFailed { connect: req.id });
        };
        let a = LinkId(self.next_link);
        let b = LinkId(self.next_link + 1);
        self.next_link += 2;
        self.ends.insert(
            (node, a),
            End {
                remote: (target, b),
            },
        );
        self.ends.insert((target, b), End { remote: (node, a) });
        self.schedule_on_link(
            target,
            b,
            Input::LinkUp {
                link: b,
                connect: None,
                observed_identity: identity(node),
                inbound: true,
            },
        );
        self.schedule_on_link(
            node,
            a,
            Input::LinkUp {
                link: a,
                connect: Some(req.id),
                observed_identity: identity(target),
                inbound: false,
            },
        );
    }
}
