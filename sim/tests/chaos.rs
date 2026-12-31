//! Randomized fault schedules (M8 D18). Each seed builds a session of 2–8
//! players and runs a schedule generated from the seed: moves, host and
//! member kills, restarts from the recovery blob, partitions that cut links,
//! silent splits, background/foreground flips, and noisy periods of frame
//! loss, duplication and reordering. The invariant checker runs after every
//! simulator step.
//!
//! When the schedule ends, every fault is healed and every killed device
//! restarts from its last saved blob. Then:
//!
//! - no submitter sees two outcomes for one action, and no chain holds an
//!   action twice;
//! - every device still in the session follows one host in one term and
//!   holds its head, except devices fenced by a split (a split long enough
//!   for both sides to elect). Fenced devices must have reported the
//!   conflict, and fencing without such a split fails the test;
//! - a device may end only with `NoSurvivors` or `ReconnectFailed`, and only
//!   after it was cut off or restarted;
//! - the host group can still play a move.
//!
//! The normal run covers 48 seeds (every player count); the 1 000-seed soak
//! is `--ignored` (D17). A failing seed is added to `REGRESSIONS`.
//!
//! A second set (M34) mixes in join-only players on Internet timers, as
//! browser players are: some devices cannot host, and a device may be
//! suspended for up to 3 minutes. There a session may also end with
//! `NoEligibleHost`, and a join-only player must never host.

mod common;
use common::*;
use rand_chacha::ChaCha8Rng;
use rand_core::{RngCore, SeedableRng};
use std::collections::BTreeSet;
use turnnet_core::config::{PlayProfile, SessionConfig, StaleActionPolicy};
use turnnet_core::ids::ActionId;
use turnnet_core::session::{Command, Lifecycle, SessionEndReason, SessionState};
use turnnet_sim::{Faults, NodeId, SimWorld};

/// Seeds that once failed; they stay in the normal run.
const REGRESSIONS: &[u64] = &[
    // Two elections that never heard of each other both won term 3 (D21).
    81_213, // A conflict notice lost in a silent split was never sent again (D22).
    81_751,
    // A member returned behind its host on another branch; the host ignored
    // its sync request instead of fencing (D23).
    81_805,
    // Two hosts elected on two sides of one split met inside a later split
    // (checker: earlier splits are remembered).
    81_953,
];

/// One device as the app sees it: it may restart under a new sim node.
#[derive(Debug)]
struct Device {
    node: NodeId,
    /// Whether it may become host.
    capable: bool,
    alive: bool,
    /// Cut off, killed or restarted at some point (may legitimately end).
    disturbed: bool,
    background: bool,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub fenced: usize,
    pub ended: usize,
    pub moves: usize,
    pub kills: usize,
    pub splits: usize,
    pub suspended: usize,
    pub no_host_left: usize,
}

struct Chaos {
    w: SimWorld,
    rng: ChaCha8Rng,
    devices: Vec<Device>,
    moves: Vec<(NodeId, ActionId)>,
    /// A split lasted long enough for both sides to elect a host.
    long_split: bool,
    /// Join-only players and suspended devices (M34).
    mixed: bool,
    out: Outcome,
}

const ELECTION_MS: u64 = 8_000;

impl Chaos {
    fn pick(&mut self, n: usize) -> usize {
        (self.rng.next_u64() % n as u64) as usize
    }

    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.rng.next_u64() % (hi - lo + 1)
    }

    fn live(&self) -> Vec<usize> {
        (0..self.devices.len())
            .filter(|&i| self.devices[i].alive && !self.has_ended(i))
            .collect()
    }

    fn has_ended(&self, i: usize) -> bool {
        state(&self.w, self.devices[i].node) == SessionState::Ended
    }

    fn save_blobs(&mut self) {
        for d in self.devices.iter().filter(|d| d.alive) {
            let _ = self.w.save_blob(d.node);
        }
    }

    fn play(&mut self) {
        let live = self.live();
        if live.is_empty() {
            return;
        }
        let k = self.range(1, 3);
        for _ in 0..k {
            let d = live[self.pick(live.len())];
            let n = self.devices[d].node;
            let before = self.w.node(n).game.events.len();
            self.w.command(
                n,
                Command::SubmitAction {
                    payload: vec![1],
                    action_id: None,
                },
            );
            // A device that is not in a playable state may refuse; that is fine.
            if let Some(id) = self.w.node(n).game.events[before..]
                .iter()
                .find_map(|e| match e {
                    turnnet_core::session::SessionEvent::ActionSubmitted { action_id } => {
                        Some(*action_id)
                    }
                    _ => None,
                })
            {
                self.moves.push((n, id));
                self.out.moves += 1;
            }
        }
    }

    fn kill(&mut self) {
        let live = self.live();
        // Keep at least one device running.
        if live.len() < 2 {
            return;
        }
        let d = live[self.pick(live.len())];
        self.save_blobs();
        if trace() {
            eprintln!("  kill {:?}", self.devices[d].node);
        }
        self.w.kill(self.devices[d].node);
        self.devices[d].alive = false;
        self.devices[d].disturbed = true;
        self.out.kills += 1;
    }

    fn restart(&mut self, d: usize) {
        let old = self.devices[d].node;
        let r = self.w.restart_from_blob(old);
        if trace() {
            eprintln!("  restart {old:?} -> {r:?}");
        }
        if let Ok(new) = r {
            self.devices[d].node = new;
            self.devices[d].alive = true;
            self.devices[d].background = false;
        }
    }

    fn restart_one(&mut self) {
        let dead: Vec<usize> = (0..self.devices.len())
            .filter(|&i| !self.devices[i].alive)
            .collect();
        if !dead.is_empty() {
            let d = dead[self.pick(dead.len())];
            self.restart(d);
        }
    }

    fn split(&mut self, cut_links: bool) {
        let live = self.live();
        if live.len() < 2 {
            return;
        }
        let mut a = Vec::new();
        let mut b = Vec::new();
        for &d in &live {
            if self.rng.next_u64().is_multiple_of(2) {
                a.push(self.devices[d].node);
            } else {
                b.push(self.devices[d].node);
            }
        }
        if a.is_empty() || b.is_empty() {
            let x = live[self.pick(live.len())];
            let n = self.devices[x].node;
            a.retain(|m| *m != n);
            b.retain(|m| *m != n);
            a = vec![n];
            b = live
                .iter()
                .map(|d| self.devices[*d].node)
                .filter(|m| *m != n)
                .collect();
        }
        for &d in &live {
            self.devices[d].disturbed = true;
        }
        let ms = self.range(500, 15_000);
        if ms >= ELECTION_MS - 2_000 {
            self.long_split = true;
        }
        if trace() {
            eprintln!("  split cut={cut_links} {ms}ms a={a:?} b={b:?}");
        }
        if cut_links {
            self.w.partition(&[&a, &b]);
        } else {
            self.w.silent_split(&[&a, &b]);
        }
        self.out.splits += 1;
        self.w.run_for(ms);
        self.w.heal();
    }

    fn lifecycle(&mut self) {
        let live = self.live();
        if live.is_empty() {
            return;
        }
        let d = live[self.pick(live.len())];
        let bg = !self.devices[d].background;
        self.devices[d].background = bg;
        let l = if bg {
            Lifecycle::Background
        } else {
            Lifecycle::Foreground
        };
        self.w
            .command(self.devices[d].node, Command::SetLifecycle(l));
    }

    fn noise(&mut self) {
        let f = Faults {
            drop_per_mille: self.range(0, 50) as u32,
            duplicate_per_mille: self.range(0, 100) as u32,
            reorder_per_mille: self.range(0, 200) as u32,
        };
        // Loss can starve heartbeats; treat a noisy period like a split.
        if f.drop_per_mille > 0 {
            for d in &mut self.devices {
                d.disturbed = true;
            }
            self.long_split = true;
        }
        self.w.set_default_faults(f);
        let ms = self.range(1_000, 10_000);
        self.w.run_for(ms);
        self.w.clear_faults();
    }

    /// Suspends one device, as a phone suspends a hidden page. Its links
    /// break after the QUIC idle timeout.
    fn suspend(&mut self) {
        let live = self.live();
        if live.len() < 2 {
            return;
        }
        let d = live[self.pick(live.len())];
        let n = self.devices[d].node;
        let rest: Vec<NodeId> = live
            .iter()
            .map(|&i| self.devices[i].node)
            .filter(|m| *m != n)
            .collect();
        let ms = self.range(5_000, 180_000);
        if trace() {
            eprintln!("  suspend {n:?} for {ms} ms");
        }
        self.devices[d].disturbed = true;
        if ms > 15_000 {
            // A suspended host is replaced; the rest may also have to end.
            for &i in &live {
                self.devices[i].disturbed = true;
            }
            self.long_split = true;
        }
        self.w.freeze(n);
        self.w.run_for(ms.min(30_000));
        if ms > 30_000 {
            self.w.partition(&[&[n], &rest]);
            self.w.run_for(ms - 30_000);
            self.w.heal();
        }
        self.w.thaw(n);
        self.out.suspended += 1;
    }

    /// Only players who can host ever do (web plan P-3).
    fn no_join_only_host(&self) {
        for d in self.devices.iter().filter(|d| !d.capable) {
            assert!(!self.w.node(d.node).core.is_host(), "{:?} hosts", d.node);
        }
    }

    fn nodes(&self, idx: &[usize]) -> Vec<NodeId> {
        idx.iter().map(|&i| self.devices[i].node).collect()
    }
}

/// `CHAOS_TRACE=1` prints the schedule as it runs.
fn trace() -> bool {
    std::env::var_os("CHAOS_TRACE").is_some()
}

fn run(seed: u64, mixed: bool) -> Outcome {
    let players = 2 + (seed % 7) as u32;
    let advisory = seed % 2 == 1;
    // Mixed: the host alone, or every other player too, can host.
    let capable = |i: usize| !mixed || i == 0 || (seed / 7 % 2 == 1 && i.is_multiple_of(2));
    let (w, nodes) = session_with(seed, players, |i| SessionConfig {
        host_capable: capable(i),
        stale_action_policy: if advisory {
            StaleActionPolicy::Advisory
        } else {
            StaleActionPolicy::Reject
        },
        ..if mixed {
            SessionConfig::for_profile(PlayProfile::Internet)
        } else {
            SessionConfig::default()
        }
    });
    let mut c = Chaos {
        w,
        rng: ChaCha8Rng::seed_from_u64(seed ^ 0xC4A0_5EED),
        devices: nodes
            .iter()
            .enumerate()
            .map(|(i, &node)| Device {
                node,
                capable: capable(i),
                alive: true,
                disturbed: false,
                background: false,
            })
            .collect(),
        moves: Vec::new(),
        long_split: false,
        mixed,
        out: Outcome::default(),
    };
    c.save_blobs();

    let events = c.range(6, 14);
    for _ in 0..events {
        let ev = c.pick(10);
        if trace() {
            eprintln!(
                "t={} event {ev}: {:?}",
                c.w.now().0,
                c.devices
                    .iter()
                    .map(|d| (d.node.0, d.alive, state(&c.w, d.node)))
                    .collect::<Vec<_>>()
            );
        }
        match ev {
            0..=2 => c.play(),
            3 => c.kill(),
            4 => c.restart_one(),
            5 => c.split(true),
            6 => c.split(false),
            7 if c.mixed => c.suspend(),
            7 => c.lifecycle(),
            8 => c.noise(),
            _ => c.save_blobs(),
        }
        let gap = c.range(0, 5_000);
        c.w.run_for(gap);
        c.no_join_only_host();
    }

    // Heal everything and bring every device back.
    c.w.heal();
    c.w.clear_faults();
    for d in 0..c.devices.len() {
        if !c.devices[d].alive {
            c.restart(d);
        }
        if c.devices[d].alive && c.devices[d].background {
            c.devices[d].background = false;
            let n = c.devices[d].node;
            c.w.command(n, Command::SetLifecycle(Lifecycle::Foreground));
        }
    }
    let quiet = |c: &Chaos| {
        let live = c.live();
        let fenced: Vec<usize> = live
            .iter()
            .copied()
            .filter(|&i| state(&c.w, c.devices[i].node) == SessionState::AuthorityConflict)
            .collect();
        let rest: Vec<usize> = live
            .iter()
            .copied()
            .filter(|i| !fenced.contains(i))
            .collect();
        rest.is_empty() || one_host(&c.w, &c.nodes(&rest), None).is_some()
    };
    let mut settled = false;
    for _ in 0..240 {
        if quiet(&c) {
            settled = true;
            break;
        }
        c.w.run_for(1_000);
        c.no_join_only_host();
    }
    c.w.forget_split();
    // Let the checker see every pair again for a while.
    c.w.run_for(5_000);

    let states: Vec<_> = c
        .devices
        .iter()
        .map(|d| {
            let core = &c.w.node(d.node).core;
            (
                d.node.0,
                d.alive,
                core.state(),
                core.term().map(|t| t.get()),
                core.current_host(),
                core.info().map(|i| i.commit_index.get()),
            )
        })
        .collect();
    assert!(settled, "seed {seed}: never settled; devices {states:?}");

    // Exactly-once outcomes.
    let all_nodes: Vec<NodeId> = c.live().iter().map(|&i| c.devices[i].node).collect();
    let mut seen = BTreeSet::new();
    for &(n, id) in &c.moves {
        assert!(results(&c.w, n, id).len() <= 1, "seed {seed}: two outcomes");
        seen.insert(id);
        for &m in &all_nodes {
            assert!(
                times_committed(&c.w, m, id) <= 1,
                "seed {seed}: double commit"
            );
        }
    }

    // Ended and fenced devices.
    for (i, d) in c.devices.iter().enumerate() {
        if !d.alive {
            continue;
        }
        match state(&c.w, d.node) {
            SessionState::Ended => {
                let r = ended(&c.w, d.node);
                let no_host = mixed && r == Some(SessionEndReason::NoEligibleHost);
                assert!(
                    no_host
                        || matches!(
                            r,
                            Some(SessionEndReason::NoSurvivors | SessionEndReason::ReconnectFailed)
                        ),
                    "seed {seed}: device {i} ended with {r:?}"
                );
                c.out.no_host_left += usize::from(no_host);
                // Losing the only player who can host ends it for everyone.
                assert!(
                    d.disturbed || no_host,
                    "seed {seed}: undisturbed device {i} ended"
                );
                c.out.ended += 1;
            }
            SessionState::AuthorityConflict => {
                assert!(
                    c.long_split,
                    "seed {seed}: device {i} fenced without a long split"
                );
                assert!(
                    !conflicts(&c.w, d.node).is_empty(),
                    "seed {seed}: fenced without a report"
                );
                c.out.fenced += 1;
            }
            _ => {}
        }
    }

    // The host group still plays.
    let live = c.live();
    let rest: Vec<NodeId> = live
        .iter()
        .map(|&i| c.devices[i].node)
        .filter(|n| state(&c.w, *n) != SessionState::AuthorityConflict)
        .collect();
    if !rest.is_empty() {
        let host = one_host(&c.w, &rest, None).expect("settled above");
        // Fenced or never-restored members stay in the roster unconnected,
        // so wait for one move rather than a complete mesh.
        assert!(
            play(&mut c.w, host, &[1]).is_ok(),
            "seed {seed}: host cannot play"
        );
        wait_converged(&mut c.w, &rest);
    }
    c.out
}

fn sweep(seeds: impl Iterator<Item = u64>, mixed: bool) {
    let mut total = Outcome::default();
    let mut runs = 0;
    for seed in seeds {
        if trace() {
            eprintln!("chaos seed {seed}");
        }
        let o = run(seed, mixed);
        runs += 1;
        total.fenced += o.fenced;
        total.ended += o.ended;
        total.moves += o.moves;
        total.kills += o.kills;
        total.splits += o.splits;
        total.suspended += o.suspended;
        total.no_host_left += o.no_host_left;
    }
    println!("chaos: {runs} runs, {total:?}");
}

/// Runs one seed: `CHAOS_SEED=81213 CHAOS_TRACE=1 cargo test --test chaos one -- --ignored`.
#[test]
#[ignore = "debug helper"]
fn one() {
    let seed = std::env::var("CHAOS_SEED").map_or(80_000, |s| s.parse().unwrap());
    run(seed, std::env::var_os("CHAOS_MIXED").is_some());
}

#[test]
fn chaos_schedules() {
    sweep((80_000..80_048).chain(REGRESSIONS.iter().copied()), false);
}

/// M34: the same with join-only players and suspended devices.
#[test]
fn chaos_schedules_with_join_only_players() {
    sweep(84_000..84_056, true);
}

#[test]
#[ignore = "soak: 1 000 seeds with join-only players (M34)"]
fn chaos_soak_with_join_only_players() {
    sweep(85_000..86_000, true);
}

#[test]
#[ignore = "soak: 1 000 seeds (D17)"]
fn chaos_soak() {
    sweep(81_000..82_000, false);
}
