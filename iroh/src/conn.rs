//! Peer links over Iroh: one QUIC connection and one long-lived bidirectional
//! control stream per link (Spec §11, §12.1).
//!
//! Each link has a reader task (stream bytes → [`LinkEvent::Frame`], in any
//! chunking; the core reassembles frames) and a writer task (frames from the
//! driver, in order, then a graceful close). Nothing here looks inside frames.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use iroh::endpoint::{Connection, ConnectionError, ReadError, RecvStream, SendStream, VarInt};
use tokio::sync::mpsc;
use turnnet_core::routes::TransportIdentity;
use turnnet_core::session::{CloseReason, ConnectId, LinkDownReason, LinkId};

use crate::route::identity_of;
use crate::runtime::close_code;

/// Largest chunk handed to the core in one `Input::Frame`.
const READ_CHUNK: usize = 64 * 1024;
/// How long a graceful close waits for the peer to acknowledge queued frames.
const CLOSE_FLUSH: Duration = Duration::from_secs(2);
/// How long an accepted connection may take to open its control stream.
pub(crate) const ACCEPT_STREAM_TIMEOUT: Duration = Duration::from_secs(10);

/// What link tasks tell the driver.
#[derive(Debug)]
pub(crate) enum LinkEvent {
    Up {
        link: LinkId,
        connect: Option<ConnectId>,
        identity: TransportIdentity,
        inbound: bool,
        writer: LinkWriter,
    },
    ConnectFailed {
        connect: ConnectId,
        reason: String,
    },
    Frame {
        link: LinkId,
        bytes: Bytes,
    },
    Down {
        link: LinkId,
        reason: LinkDownReason,
    },
}

enum WriteOp {
    Frame(Bytes),
    Close(CloseReason),
}

/// The driver's handle for writing to one link.
#[derive(Debug)]
pub(crate) struct LinkWriter {
    tx: mpsc::UnboundedSender<WriteOp>,
    pending: Arc<AtomicUsize>,
    limit: usize,
    conn: Connection,
    /// The writer task; finishes after a close has flushed.
    task: Option<tokio::task::JoinHandle<()>>,
}

impl std::fmt::Debug for WriteOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Frame(b) => write!(f, "Frame({} bytes)", b.len()),
            Self::Close(r) => write!(f, "Close({r:?})"),
        }
    }
}

/// The link's outbound queue is over its byte limit (plan D-8).
#[derive(Debug)]
pub(crate) struct Overflow;

impl LinkWriter {
    /// Queues a frame. Fails, without queueing, when the frames not yet
    /// written would exceed the link's limit; the driver then drops the link.
    pub(crate) fn send(&self, frame: Bytes) -> Result<(), Overflow> {
        let len = frame.len();
        let before = self.pending.fetch_add(len, Ordering::SeqCst);
        if before + len > self.limit {
            self.pending.fetch_sub(len, Ordering::SeqCst);
            return Err(Overflow);
        }
        // A closed channel means the writer already stopped (the link is going
        // down; the reader reports it).
        if self.tx.send(WriteOp::Frame(frame)).is_err() {
            self.pending.fetch_sub(len, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Writes everything queued so far, then closes the link. The returned
    /// task finishes once that is done (at most [`CLOSE_FLUSH`] after the
    /// last frame is written).
    pub(crate) fn close(mut self, reason: CloseReason) -> Option<tokio::task::JoinHandle<()>> {
        let _ = self.tx.send(WriteOp::Close(reason));
        self.task.take()
    }

    /// Drops the link at once, without flushing.
    pub(crate) fn abort(self, code: u32) {
        self.conn.close(VarInt::from_u32(code), b"");
    }

    #[cfg(test)]
    pub(crate) fn pending_bytes(&self) -> usize {
        self.pending.load(Ordering::SeqCst)
    }
}

/// Starts the reader and writer of an established link and reports it up.
/// The `Up` event is sent before the reader starts, so the driver always sees
/// `Up` before any `Frame` of the link.
pub(crate) async fn start_link(
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
    link: LinkId,
    connect: Option<ConnectId>,
    events: mpsc::Sender<LinkEvent>,
    limit: usize,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let pending = Arc::new(AtomicUsize::new(0));
    let task = tokio::spawn(write_loop(conn.clone(), send, rx, pending.clone()));
    let writer = LinkWriter {
        tx,
        pending,
        limit,
        conn: conn.clone(),
        task: Some(task),
    };
    let up = LinkEvent::Up {
        link,
        connect,
        identity: identity_of(conn.remote_id()),
        inbound: connect.is_none(),
        writer,
    };
    if events.send(up).await.is_err() {
        conn.close(VarInt::from_u32(close_code::REFUSED), b"");
        return;
    }
    tokio::spawn(read_loop(recv, link, events));
}

/// Opens the control stream of a dialed connection (the dialer opens it).
pub(crate) async fn open_control(
    conn: Connection,
) -> Result<(Connection, SendStream, RecvStream), ConnectionError> {
    let (s, r) = conn.open_bi().await?;
    Ok((conn, s, r))
}

/// Accepts the control stream of an inbound connection. QUIC only announces a
/// stream once data is sent on it, and the dialer sends `HELLO` first.
pub(crate) async fn accept_control(
    conn: Connection,
) -> Option<(Connection, SendStream, RecvStream)> {
    match tokio::time::timeout(ACCEPT_STREAM_TIMEOUT, conn.accept_bi()).await {
        Ok(Ok((s, r))) => Some((conn, s, r)),
        _ => {
            conn.close(VarInt::from_u32(close_code::REFUSED), b"no stream");
            None
        }
    }
}

async fn write_loop(
    conn: Connection,
    mut send: SendStream,
    mut rx: mpsc::UnboundedReceiver<WriteOp>,
    pending: Arc<AtomicUsize>,
) {
    while let Some(op) = rx.recv().await {
        match op {
            WriteOp::Frame(b) => {
                let len = b.len();
                let ok = send.write_all(&b).await.is_ok();
                pending.fetch_sub(len, Ordering::SeqCst);
                if !ok {
                    return;
                }
            }
            WriteOp::Close(reason) => {
                if send.finish().is_ok() {
                    let _ = tokio::time::timeout(CLOSE_FLUSH, send.stopped()).await;
                }
                let code = match reason {
                    CloseReason::Done | CloseReason::Replaced => close_code::NORMAL,
                    CloseReason::Violation => close_code::VIOLATION,
                    CloseReason::Timeout => close_code::TIMEOUT,
                };
                conn.close(VarInt::from_u32(code), b"");
                return;
            }
        }
    }
    // The driver dropped the writer without closing: drop the link.
    conn.close(VarInt::from_u32(close_code::NORMAL), b"");
}

async fn read_loop(mut recv: RecvStream, link: LinkId, events: mpsc::Sender<LinkEvent>) {
    let reason = loop {
        match recv.read_chunk(READ_CHUNK).await {
            Ok(Some(bytes)) => {
                if events.send(LinkEvent::Frame { link, bytes }).await.is_err() {
                    return;
                }
            }
            Ok(None) => break LinkDownReason::Closed,
            Err(e) => break down_reason(&e),
        }
    };
    let _ = events.send(LinkEvent::Down { link, reason }).await;
}

/// A clean close by the peer is `Closed`; anything else is `Failed`.
fn down_reason(e: &ReadError) -> LinkDownReason {
    match e {
        ReadError::ConnectionLost(ConnectionError::ApplicationClosed(c))
            if c.error_code == VarInt::from_u32(close_code::NORMAL) =>
        {
            LinkDownReason::Closed
        }
        _ => LinkDownReason::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{RuntimeConfig, TurnNetRuntime};

    #[tokio::test(flavor = "multi_thread")]
    async fn a_peer_that_stops_reading_overflows_the_queue_instead_of_growing_it() {
        let cfg = RuntimeConfig {
            bind: Some("127.0.0.1:0".parse().unwrap()),
            ..Default::default()
        };
        let a = TurnNetRuntime::start(cfg.clone()).await.unwrap();
        let b = TurnNetRuntime::start(cfg).await.unwrap();
        b.hold_slot_for_test();
        let conn = a.dial(&b.local_route()).await.unwrap();
        let (_, s, r) = open_control(conn.clone()).await.unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let limit = 1024 * 1024;
        start_link(conn, s, r, LinkId(0), Some(ConnectId(0)), tx, limit).await;
        let Some(LinkEvent::Up { writer, .. }) = rx.recv().await else {
            panic!("no Up event");
        };
        // b's runtime holds the connection in its accept queue and nobody
        // reads the stream, so QUIC flow control stops the writer and frames
        // pile up in the queue.
        let frame = Bytes::from(vec![7u8; 64 * 1024]);
        let mut sent = 0usize;
        let overflowed = loop {
            if writer.send(frame.clone()).is_err() {
                break true;
            }
            sent += frame.len();
            assert!(writer.pending_bytes() <= limit);
            if sent > 256 * 1024 * 1024 {
                break false;
            }
            tokio::task::yield_now().await;
        };
        assert!(overflowed, "queue never hit its limit after {sent} bytes");
        assert!(writer.pending_bytes() <= limit);
        writer.abort(close_code::OVERFLOW);
        a.shutdown().await;
        b.shutdown().await;
    }
}
