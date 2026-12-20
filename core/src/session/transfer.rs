//! State transfer streams (Spec §12.2, Decisions STREAM-001, plan P-4).
//!
//! A state-carrying message (`STATE_COMMIT`, `STATE_SYNC_RESPONSE`,
//! `JOIN_ACCEPT`, `RECONNECT_ACCEPT`) whose frame is larger than
//! `max_control_message_bytes` is not sent on the control stream. The sender
//! puts a small `STATE_TRANSFER_BEGIN` there instead, at the message's place
//! in order, and hands the whole frame to the driver as
//! `Output::SendStream`, which carries it on its own transport stream.
//!
//! The receiver keeps the control stream's order: after a `BEGIN`, later
//! control messages from that link are held until the state arrives
//! (`Input::StreamFrame`), checked against the `BEGIN`, and handled; then the
//! held messages are handled in order. While a transfer is in progress the
//! held messages still count as signs of life, so a large state on a slow
//! network does not make the sender look dead. A `BEGIN` that comes while
//! another transfer is in progress waits in line like any other message.
//! Streams may arrive before their `BEGIN` (different transport streams are
//! not ordered), so up to [`MAX_EARLY`] early stream frames per link are kept
//! until their `BEGIN` comes.

use bytes::Bytes;
use rand_core::RngCore;

use super::core::{Cx, SessionCore};
use super::events::Diagnostic;
use super::types::{CloseReason, LinkId, Millis};
use crate::protocol::{FRAME_HEADER_LEN, decode_envelope, pb, pb::envelope::Body};

/// Names one state transfer on one link. Random, 16 bytes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct TransferId(pub [u8; 16]);

/// Most control messages held behind one transfer before the link is
/// dropped. Turn-based traffic sends a few per second.
const MAX_HELD: usize = 1024;

/// Most stream frames kept per link while their `BEGIN` is still on its way.
/// Several large commits can be in flight at once on a slow network.
pub const MAX_EARLY: usize = 4;

/// A `BEGIN` seen, its state not yet arrived.
#[derive(Debug)]
pub(super) struct Incoming {
    id: TransferId,
    /// The whole frame, length prefix included.
    declared_length: u64,
    commit_index: u64,
    representation_hash: Vec<u8>,
    deadline: Millis,
    /// Control messages that came after the `BEGIN`, in order.
    held: Vec<pb::Envelope>,
}

/// A stream frame that arrived before its `BEGIN`.
#[derive(Debug)]
pub(super) struct Early {
    id: TransferId,
    bytes: Bytes,
    deadline: Millis,
}

/// What a link holds for transfers.
#[derive(Debug, Default)]
pub(super) struct LinkTransfers {
    pub(super) incoming: Option<Incoming>,
    pub(super) early: Vec<Early>,
}

/// `(commit_index, representation_kind, representation_hash)` of the state a
/// message carries. Sender and receiver compute it the same way.
fn state_of(body: &Body) -> Option<(u64, i32, Vec<u8>)> {
    let (commit, rep) = match body {
        Body::StateCommit(c) => (c.meta.as_ref().map(|m| m.commit_index), c.state.as_ref()),
        Body::StateSyncResponse(r) => (
            r.commits.last().map(|m| m.commit_index),
            r.head_state.as_ref(),
        ),
        Body::JoinAccept(a) => (
            a.commits.last().map(|m| m.commit_index),
            a.head_state.as_ref(),
        ),
        Body::ReconnectAccept(a) => (
            a.commits.last().map(|m| m.commit_index),
            a.head_state.as_ref(),
        ),
        _ => return None,
    };
    Some((
        commit.unwrap_or(0),
        rep.map_or(0, |r| r.kind),
        rep.map(|r| r.representation_hash.clone())
            .unwrap_or_default(),
    ))
}

impl SessionCore {
    /// Sends an encoded frame: inline, or as `BEGIN` plus a stream when it is
    /// a large state-carrying message.
    pub(super) fn send_frame(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        env: &pb::Envelope,
        frame: Vec<u8>,
    ) {
        let limit = self.env.config.max_control_message_bytes + FRAME_HEADER_LEN;
        let state = env.body.as_ref().and_then(state_of);
        let Some((commit_index, kind, hash)) = state.filter(|_| frame.len() > limit) else {
            cx.out.push(super::Output::Send {
                link,
                frame: Bytes::from(frame),
            });
            return;
        };
        let mut id = [0u8; 16];
        self.env.rng.fill_bytes(&mut id);
        let begin = pb::StateTransferBegin {
            transfer_id: id.to_vec(),
            commit_index,
            representation_kind: kind,
            declared_length: frame.len() as u64,
            representation_hash: hash,
        };
        let begin = self.new_envelope(Body::StateTransferBegin(begin));
        match crate::protocol::encode_envelope(&begin, &self.env.config.frame_limits()) {
            Ok(b) => cx.out.push(super::Output::Send {
                link,
                frame: Bytes::from(b),
            }),
            Err(e) => {
                return cx.diag(Diagnostic::MalformedFrame {
                    link,
                    detail: format!("outbound begin: {e}"),
                });
            }
        }
        cx.out.push(super::Output::SendStream {
            link,
            transfer_id: TransferId(id),
            frame: Bytes::from(frame),
        });
    }

    /// Every decoded control message of a link passes here, in order.
    pub(super) fn dispatch_decoded(&mut self, cx: &mut Cx<'_>, link: LinkId, env: pb::Envelope) {
        // Before the hello exchange only `process_envelope` decides (it
        // refuses everything but HELLO), so an unauthenticated peer cannot
        // start a transfer.
        let hello_ok = self.links.get(&link).is_some_and(|l| l.hello_ok);
        if !hello_ok {
            return self.process_envelope(cx, link, env);
        }
        let Some(l) = self.links.get_mut(&link) else {
            return;
        };
        if l.transfers.incoming.is_none()
            && let Some(Body::StateTransferBegin(b)) = &env.body
        {
            let b = b.clone();
            return self.on_transfer_begin(cx, link, b);
        }
        // Everything after a BEGIN waits for its state, a later BEGIN too.
        if let Some(inc) = l.transfers.incoming.as_mut() {
            if inc.held.len() >= MAX_HELD {
                cx.diag(Diagnostic::TransferFailed {
                    link,
                    detail: "too many messages behind a transfer",
                });
                return self.fail_link(cx, link, CloseReason::Violation);
            }
            let heartbeat = matches!(env.body, Some(Body::Heartbeat(_)));
            let sender_ok = l.bound.filter(|b| env.sender_peer_id == b.as_bytes());
            inc.held.push(env);
            // Still alive while the state streams in.
            if let Some(b) = sender_ok {
                self.mark_seen(cx, b);
                if heartbeat && self.link_is_host(link) && !self.host_is_returning() {
                    self.host_heard(cx);
                }
            }
            return;
        }
        self.process_envelope(cx, link, env);
    }

    fn on_transfer_begin(&mut self, cx: &mut Cx<'_>, link: LinkId, b: pb::StateTransferBegin) {
        let max = (self.env.config.max_frame_bytes + FRAME_HEADER_LEN) as u64;
        let deadline = self
            .now
            .saturating_add(self.env.config.state_transfer_timeout_ms);
        let Some(l) = self.links.get_mut(&link) else {
            return;
        };
        let bad = if b.transfer_id.len() != 16 {
            Some("transfer id is not 16 bytes")
        } else if b.declared_length <= FRAME_HEADER_LEN as u64 || b.declared_length > max {
            Some("declared length out of range")
        } else {
            None
        };
        if let Some(detail) = bad {
            cx.diag(Diagnostic::TransferFailed { link, detail });
            return self.violation(cx, link, pb::ErrorCode::FrameTooLarge, detail);
        }
        let id = TransferId(b.transfer_id.as_slice().try_into().expect("checked"));
        l.transfers.incoming = Some(Incoming {
            id,
            declared_length: b.declared_length,
            commit_index: b.commit_index,
            representation_hash: b.representation_hash,
            deadline,
            held: Vec::new(),
        });
        if let Some(i) = l.transfers.early.iter().position(|e| e.id == id) {
            let e = l.transfers.early.remove(i);
            self.finish_state_stream(cx, link, e.bytes);
        }
    }

    /// `Input::StreamFrame`.
    pub(super) fn on_stream_frame(
        &mut self,
        cx: &mut Cx<'_>,
        link: LinkId,
        id: TransferId,
        bytes: Bytes,
    ) {
        let deadline = self
            .now
            .saturating_add(self.env.config.state_transfer_timeout_ms);
        let max = self.env.config.max_frame_bytes + FRAME_HEADER_LEN;
        let Some(l) = self.links.get_mut(&link) else {
            return cx.diag(Diagnostic::UnknownLink { link });
        };
        if bytes.len() > max {
            cx.diag(Diagnostic::TransferFailed {
                link,
                detail: "stream frame larger than the frame limit",
            });
            return self.violation(cx, link, pb::ErrorCode::FrameTooLarge, "stream too large");
        }
        if l.transfers.incoming.as_ref().is_some_and(|i| i.id == id) {
            return self.finish_state_stream(cx, link, bytes);
        }
        if l.transfers.early.len() >= MAX_EARLY || l.transfers.early.iter().any(|e| e.id == id) {
            cx.diag(Diagnostic::TransferFailed {
                link,
                detail: "too many stream frames without their BEGIN",
            });
            return self.violation(cx, link, pb::ErrorCode::Malformed, "unexpected stream");
        }
        // Its BEGIN is still on its way on the control stream.
        l.transfers.early.push(Early {
            id,
            bytes,
            deadline,
        });
    }

    fn finish_state_stream(&mut self, cx: &mut Cx<'_>, link: LinkId, bytes: Bytes) {
        let Some(inc) = self
            .links
            .get_mut(&link)
            .and_then(|l| l.transfers.incoming.take())
        else {
            return;
        };
        let limits = self.env.config.frame_limits();
        let checked = (|| {
            if bytes.len() as u64 != inc.declared_length {
                return Err("length differs from BEGIN");
            }
            let declared = u32::from_be_bytes(bytes[..FRAME_HEADER_LEN].try_into().expect("len"));
            if declared as usize != bytes.len() - FRAME_HEADER_LEN {
                return Err("frame header disagrees with its length");
            }
            let env = decode_envelope(&bytes[FRAME_HEADER_LEN..], &limits)
                .map_err(|_| "stream frame does not decode")?;
            let state = env
                .body
                .as_ref()
                .and_then(state_of)
                .ok_or("not a state message")?;
            if state.0 != inc.commit_index || state.2 != inc.representation_hash {
                return Err("state differs from BEGIN");
            }
            Ok(env)
        })();
        let env = match checked {
            Ok(e) => e,
            Err(detail) => {
                cx.diag(Diagnostic::TransferFailed { link, detail });
                return self.violation(cx, link, pb::ErrorCode::Malformed, detail);
            }
        };
        self.process_envelope(cx, link, env);
        // Then what came after it, in order (another BEGIN holds the rest).
        for e in inc.held {
            if !self.links.contains_key(&link) {
                break;
            }
            self.dispatch_decoded(cx, link, e);
        }
    }

    /// Drops links whose transfer took longer than `state_transfer_timeout`.
    pub(super) fn tick_transfers(&mut self, cx: &mut Cx<'_>) {
        let now = self.now;
        let late: Vec<LinkId> = self
            .links
            .iter()
            .filter(|(_, l)| {
                l.transfers
                    .incoming
                    .as_ref()
                    .is_some_and(|i| i.deadline <= now)
                    || l.transfers.early.iter().any(|e| e.deadline <= now)
            })
            .map(|(id, _)| *id)
            .collect();
        for link in late {
            cx.diag(Diagnostic::TransferFailed {
                link,
                detail: "transfer timed out",
            });
            self.fail_link(cx, link, CloseReason::Timeout);
        }
    }

    pub(super) fn transfer_deadlines(&self) -> impl Iterator<Item = Millis> + '_ {
        self.links.values().flat_map(|l| {
            l.transfers
                .incoming
                .as_ref()
                .map(|i| i.deadline)
                .into_iter()
                .chain(l.transfers.early.iter().map(|e| e.deadline))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_of_reads_the_same_fields_for_every_state_message() {
        let rep = pb::StateRepresentation {
            kind: 1,
            representation_hash: vec![7; 32],
            ..Default::default()
        };
        let meta = |i| pb::CommitMeta {
            commit_index: i,
            ..Default::default()
        };
        let commit = Body::StateCommit(pb::StateCommit {
            meta: Some(meta(5)),
            roster: None,
            state: Some(rep.clone()),
        });
        assert_eq!(state_of(&commit), Some((5, 1, vec![7; 32])));
        let sync = Body::StateSyncResponse(pb::StateSyncResponse {
            commits: vec![meta(3), meta(4)],
            roster: None,
            head_state: Some(rep.clone()),
        });
        assert_eq!(state_of(&sync), Some((4, 1, vec![7; 32])));
        let accept = Body::ReconnectAccept(pb::ReconnectAccept::default());
        assert_eq!(state_of(&accept), Some((0, 0, vec![])));
        assert_eq!(state_of(&Body::Heartbeat(pb::Heartbeat::default())), None);
    }
}
