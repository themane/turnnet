//! Safety checks run after every simulator step (plan §8).

use std::collections::{BTreeMap, BTreeSet};

use turnnet_core::session::{Diagnostic, SessionState};

use turnnet_core::session::Millis;

use crate::world::{NodeId, SimNode};

/// How long two followers of one host in one term may disagree on a commit
/// before the session must have fenced (M8). A device that returns behind
/// its host follows it at once and learns that its own branch differs only
/// when its first sync is refused, within a heartbeat or a sync retry. It
/// never adopts the other branch's commits meanwhile.
pub const DIVERGENCE_GRACE_MS: u64 = 20_000;

/// Highest values a node has shown; they must never go down, except through
/// an orphan-tail discard the node reported (C-13).
#[derive(Debug, Default, Clone, Copy)]
pub struct Watermark {
    pub commit_index: u64,
    pub state_version: u64,
    pub membership_epoch: u64,
    pub term: u64,
    /// `OrphanTailDiscarded` diagnostics seen so far.
    pub discards: usize,
}

/// What the checker may relax: nodes on different sides of a split may
/// disagree until the split is forgotten.
#[derive(Debug, Default, Clone)]
pub struct Scope {
    pub sides: BTreeMap<NodeId, u32>,
    /// Sides of earlier splits since the last `forget_split`. Two hosts
    /// elected on different sides of an earlier split may end up on the
    /// same side of a later one before they have met and fenced.
    pub earlier: Vec<BTreeMap<NodeId, u32>>,
    /// Pairs whose chains differ, and since when.
    pub diverged_since: BTreeMap<(NodeId, NodeId), Millis>,
    /// Pairs hosting the same term, and since when.
    pub dual_since: BTreeMap<(NodeId, NodeId), Millis>,
}

impl Scope {
    fn apart(&self, a: NodeId, b: NodeId) -> bool {
        self.sides.get(&a) != self.sides.get(&b)
    }

    fn were_apart(&self, a: NodeId, b: NodeId) -> bool {
        self.earlier.iter().any(|s| s.get(&a) != s.get(&b))
    }
}

/// States in which a node claims a consistent view of its host's chain.
fn settled(n: &SimNode) -> bool {
    n.alive
        && matches!(
            n.core.state(),
            SessionState::Hosting
                | SessionState::ConnectedHost
                | SessionState::ConnectedClient
                | SessionState::Leaving
        )
}

pub fn check(nodes: &mut [SimNode], scope: &mut Scope, now: Millis) -> Result<(), String> {
    // Monotonic counters, per node.
    for n in nodes.iter_mut() {
        let discards = n
            .diagnostics
            .iter()
            .filter(|d| matches!(d, Diagnostic::OrphanTailDiscarded { .. }))
            .count();
        let Some(chain) = n.core.commit_chain() else {
            continue;
        };
        let h = chain.head();
        let w = &mut n.watermark;
        let now = Watermark {
            commit_index: h.commit_index.get(),
            state_version: h.state_version.get(),
            membership_epoch: h.membership_epoch.get(),
            term: n.core.term().map_or(0, |t| t.get()),
            discards,
        };
        let regressed = now.commit_index < w.commit_index
            || now.state_version < w.state_version
            || now.membership_epoch < w.membership_epoch;
        if now.term < w.term || (regressed && discards == w.discards) {
            return Err(format!("node {} went backwards: {w:?} -> {now:?}", n.id.0));
        }
        if n.core.term().is_some_and(|t| chain.term() > t) {
            return Err(format!(
                "node {}: head commit above the session term",
                n.id.0
            ));
        }
        *w = now;

        // The roster always matches the head commit that binds it.
        let roster = n.core.roster().ok_or("session without roster")?;
        if !roster.hash().ct_eq(&h.roster_hash) {
            return Err(format!(
                "node {}: roster does not match head commit",
                n.id.0
            ));
        }
        // No action commits twice (ACT-002), whatever the chain type allows.
        let mut actions = BTreeSet::new();
        for m in chain.metas() {
            if let Some(a) = m.committed_action_id
                && !actions.insert(a)
            {
                return Err(format!("node {}: action committed twice", n.id.0));
            }
        }

        let mut orders = BTreeSet::new();
        for m in roster.members() {
            if !orders.insert(m.join_order) {
                return Err(format!("node {}: duplicate join_order", n.id.0));
            }
        }
        if let Some(info) = n.core.info()
            && info.active_players > info.max_players
        {
            return Err(format!("node {}: roster exceeds max_players", n.id.0));
        }
    }

    // Followers of one host in one term agree with it and each other on
    // their common prefix; at most one host per term. Nodes that are
    // electing, fenced, dead, or on different sides of a split are exempt.
    let live: Vec<&SimNode> = nodes
        .iter()
        .filter(|n| n.core.commit_chain().is_some() && settled(n))
        .collect();
    let mut diverged = BTreeMap::new();
    for (i, a) in live.iter().enumerate() {
        for b in &live[i + 1..] {
            let (ca, cb) = (
                a.core.commit_chain().ok_or("")?,
                b.core.commit_chain().ok_or("")?,
            );
            let same_authority =
                a.core.term() == b.core.term() && a.core.current_host() == b.core.current_host();
            if ca.session_id() != cb.session_id() || !same_authority || scope.apart(a.id, b.id) {
                continue;
            }
            let common = ca.head_index().min(cb.head_index());
            if ca.get(common).map(|m| m.commit_hash) != cb.get(common).map(|m| m.commit_hash) {
                let key = (a.id, b.id);
                let since = scope.diverged_since.get(&key).copied().unwrap_or(now);
                if now.since(since) > DIVERGENCE_GRACE_MS {
                    return Err(format!(
                        "nodes {} and {} diverged at commit {} for {} ms without fencing",
                        a.id.0,
                        b.id.0,
                        common,
                        now.since(since)
                    ));
                }
                diverged.insert(key, since);
            }
        }
    }
    scope.diverged_since = diverged;
    let mut dual = BTreeMap::new();
    for (i, a) in live.iter().enumerate() {
        for b in &live[i + 1..] {
            let both_host = a.core.is_host() && b.core.is_host();
            let same = a.core.commit_chain().map(|c| c.session_id())
                == b.core.commit_chain().map(|c| c.session_id())
                && a.core.term() == b.core.term();
            if !both_host || !same || scope.apart(a.id, b.id) {
                continue;
            }
            // Elected on two sides of an earlier split: they must fence
            // once they meet. Otherwise one term never has two hosts.
            let key = (a.id, b.id);
            let since = scope.dual_since.get(&key).copied().unwrap_or(now);
            if !scope.were_apart(a.id, b.id) || now.since(since) > DIVERGENCE_GRACE_MS {
                return Err(format!(
                    "nodes {} and {} both host term {:?}",
                    a.id.0,
                    b.id.0,
                    a.core.term()
                ));
            }
            dual.insert(key, since);
        }
    }
    scope.dual_since = dual;
    Ok(())
}
