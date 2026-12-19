//! Bounded per-sender message-id memory (C-17).

use std::collections::{BTreeSet, VecDeque};

use crate::ids::MessageId;

/// Remembers the most recent `cap` message ids. Correctness-critical
/// idempotency lives in `action_id` / `commit_index`, not here.
#[derive(Clone, Debug)]
pub struct Dedupe {
    order: VecDeque<MessageId>,
    set: BTreeSet<MessageId>,
    cap: usize,
}

impl Dedupe {
    pub fn new(cap: usize) -> Self {
        Self {
            order: VecDeque::new(),
            set: BTreeSet::new(),
            cap: cap.max(1),
        }
    }

    /// Records `id`. Returns `false` if it was already remembered.
    pub fn insert(&mut self, id: MessageId) -> bool {
        if !self.set.insert(id) {
            return false;
        }
        self.order.push_back(id);
        if self.order.len() > self.cap
            && let Some(old) = self.order.pop_front()
        {
            self.set.remove(&old);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(b: u8) -> MessageId {
        MessageId::from_bytes([b; 16])
    }

    #[test]
    fn detects_duplicates() {
        let mut d = Dedupe::new(4);
        assert!(d.insert(id(1)));
        assert!(!d.insert(id(1)));
        assert!(d.insert(id(2)));
    }

    #[test]
    fn evicts_oldest() {
        let mut d = Dedupe::new(2);
        d.insert(id(1));
        d.insert(id(2));
        d.insert(id(3));
        assert!(d.insert(id(1)), "oldest was evicted, so it is new again");
        assert!(!d.insert(id(3)));
    }
}
