//! Safety checks run after every simulator step (plan §8).

use std::collections::BTreeSet;

use crate::world::SimNode;

/// Highest values a node has shown; they must never go down.
#[derive(Debug, Default, Clone, Copy)]
pub struct Watermark {
    pub commit_index: u64,
    pub state_version: u64,
    pub membership_epoch: u64,
}

pub fn check(nodes: &mut [SimNode]) -> Result<(), String> {
    // Monotonic counters, per node.
    for n in nodes.iter_mut() {
        let Some(chain) = n.core.commit_chain() else {
            continue;
        };
        let h = chain.head();
        let w = &mut n.watermark;
        let now = Watermark {
            commit_index: h.commit_index.get(),
            state_version: h.state_version.get(),
            membership_epoch: h.membership_epoch.get(),
        };
        if now.commit_index < w.commit_index
            || now.state_version < w.state_version
            || now.membership_epoch < w.membership_epoch
        {
            return Err(format!("node {} went backwards: {w:?} -> {now:?}", n.id.0));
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

    // Chains agree on their common prefix; at most one host per session.
    let live: Vec<&SimNode> = nodes
        .iter()
        .filter(|n| n.core.commit_chain().is_some())
        .collect();
    for (i, a) in live.iter().enumerate() {
        for b in &live[i + 1..] {
            let (ca, cb) = (
                a.core.commit_chain().ok_or("")?,
                b.core.commit_chain().ok_or("")?,
            );
            if ca.session_id() != cb.session_id() {
                continue;
            }
            let common = ca.head_index().min(cb.head_index());
            if ca.get(common).map(|m| m.commit_hash) != cb.get(common).map(|m| m.commit_hash) {
                return Err(format!(
                    "nodes {} and {} diverged at commit {}",
                    a.id.0, b.id.0, common
                ));
            }
        }
    }
    let mut hosts = BTreeSet::new();
    for n in &live {
        if n.core.is_host() && !hosts.insert(n.core.commit_chain().map(|c| c.session_id())) {
            return Err("two hosts in one session".into());
        }
    }
    Ok(())
}
