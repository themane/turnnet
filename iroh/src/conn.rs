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
use turnnet_core::session::{CloseReason, ConnectId, LinkDownReason, LinkId, TransferId};

use crate::handle::LinkLoss;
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
        writer: Writer,
    },
    ConnectFailed {
        connect: ConnectId,
        purpose: turnnet_core::session::ConnectPurpose,
        error: crate::runtime::DialError,
    },
    Frame {
        link: LinkId,
        bytes: Bytes,
    },
    /// A whole state frame read from its own uni stream (plan P-4).
    Stream {
        link: LinkId,
        transfer_id: TransferId,
        bytes: Bytes,
    },
    Down {
        link: LinkId,
        reason: LinkDownReason,
        cause: LinkLoss,
    },
    /// Same room: the platform adapter's discovery (plan P-6).
    Discovered(turnnet_core::session::DiscoveryEvent),
    /// Same room: this device's platform route changed.
    LocalRoute(turnnet_core::routes::RouteDescriptor),
}

/// The driver's writer for a link: Iroh QUIC, or a platform link (P-6).
#[derive(Debug)]
pub(crate) enum Writer {
    Iroh(LinkWriter),
    Platform(crate::platform::PlatformWriter),
}

impl Writer {
    pub(crate) fn send(&self, frame: Bytes) -> Result<(), Overflow> {
        match self {
            Self::Iroh(w) => w.send(frame),
            Self::Platform(w) => w.send(frame),
        }
    }

    pub(crate) fn send_stream(&self, id: TransferId, frame: Bytes) -> Result<(), Overflow> {
        match self {
            Self::Iroh(w) => w.send_stream(id, frame),
            Self::Platform(w) => w.send_stream(id, frame),
        }
    }

    /// Flushes and closes; an Iroh link returns its flushing task.
    pub(crate) fn close(self, reason: CloseReason) -> Option<tokio::task::JoinHandle<()>> {
        match self {
            Self::Iroh(w) => w.close(reason),
            Self::Platform(w) => {
                w.close(reason);
                None
            }
        }
    }

    pub(crate) fn abort(self, code: u32) {
        match self {
            Self::Iroh(w) => w.abort(code),
            Self::Platform(w) => w.close(CloseReason::Done),
        }
    }

    pub(crate) fn remote_identity(&self) -> TransportIdentity {
        match self {
            Self::Iroh(w) => w.remote_identity(),
            Self::Platform(w) => w.remote_identity(),
        }
    }

    pub(crate) fn path(&self) -> (crate::handle::PathKind, Option<u32>) {
        match self {
            Self::Iroh(w) => w.path(),
            Self::Platform(w) => w.path(),
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_bytes(&self) -> usize {
        match self {
            Self::Iroh(w) => w.pending_bytes(),
            Self::Platform(_) => 0,
        }
    }
}

enum WriteOp {
    Frame(Bytes),
    Stream(TransferId, Bytes),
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
            Self::Stream(_, b) => write!(f, "Stream({} bytes)", b.len()),
            Self::Close(r) => write!(f, "Close({r:?})"),
        }
    }
}

/// Per-link byte limits.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LinkLimits {
    /// Frames queued but not yet written (plan D-8).
    pub outbound: usize,
    /// Longest state stream accepted (one whole frame, plan P-4).
    pub stream: usize,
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

    /// Queues a whole frame for its own uni stream (plan P-4). Counts
    /// against the same outbound limit as control frames.
    pub(crate) fn send_stream(&self, id: TransferId, frame: Bytes) -> Result<(), Overflow> {
        let len = frame.len();
        let before = self.pending.fetch_add(len, Ordering::SeqCst);
        if before + len > self.limit {
            self.pending.fetch_sub(len, Ordering::SeqCst);
            return Err(Overflow);
        }
        if self.tx.send(WriteOp::Stream(id, frame)).is_err() {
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

    /// The remote's transport identity.
    pub(crate) fn remote_identity(&self) -> TransportIdentity {
        identity_of(self.conn.remote_id())
    }

    /// The connection's selected path and its round trip.
    pub(crate) fn path(&self) -> (crate::handle::PathKind, Option<u32>) {
        use crate::handle::PathKind;
        let paths = self.conn.paths();
        let Some(p) = paths.iter().find(|p| p.is_selected()) else {
            return (PathKind::NoPath, None);
        };
        let kind = if p.is_relay() {
            PathKind::Relayed
        } else {
            PathKind::Direct
        };
        (kind, u32::try_from(p.rtt().as_millis()).ok())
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
    limits: LinkLimits,
) {
    let LinkLimits {
        outbound: limit,
        stream: max_stream_bytes,
    } = limits;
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
        writer: Writer::Iroh(writer),
    };
    if events.send(up).await.is_err() {
        conn.close(VarInt::from_u32(close_code::REFUSED), b"");
        return;
    }
    tokio::spawn(accept_streams(
        conn.clone(),
        link,
        events.clone(),
        max_stream_bytes,
    ));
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
    let mut streams = tokio::task::JoinSet::new();
    while let Some(op) = rx.recv().await {
        match op {
            WriteOp::Stream(id, frame) => {
                // Its own stream, so the control stream keeps moving.
                let conn = conn.clone();
                let pending = pending.clone();
                streams.spawn(async move {
                    let len = frame.len();
                    let _ = write_stream(&conn, id, &frame).await;
                    pending.fetch_sub(len, Ordering::SeqCst);
                });
            }
            WriteOp::Frame(b) => {
                let len = b.len();
                let ok = send.write_all(&b).await.is_ok();
                pending.fetch_sub(len, Ordering::SeqCst);
                if !ok {
                    return;
                }
            }
            WriteOp::Close(reason) => {
                // State streams already handed out finish first.
                let _ = tokio::time::timeout(CLOSE_FLUSH, async {
                    while streams.join_next().await.is_some() {}
                })
                .await;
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

/// One uni stream: the 16-byte transfer id, then the whole frame.
async fn write_stream(conn: &Connection, id: TransferId, frame: &[u8]) -> Result<(), ()> {
    let mut s = conn.open_uni().await.map_err(|_| ())?;
    s.write_all(&id.0).await.map_err(|_| ())?;
    s.write_all(frame).await.map_err(|_| ())?;
    s.finish().map_err(|_| ())?;
    let _ = tokio::time::timeout(CLOSE_FLUSH, s.stopped()).await;
    Ok(())
}

/// Accepts the link's state streams. A stream longer than the frame limit
/// (checked while reading, before it is all buffered) closes the link.
async fn accept_streams(
    conn: Connection,
    link: LinkId,
    events: mpsc::Sender<LinkEvent>,
    max_stream_bytes: usize,
) {
    while let Ok(mut r) = conn.accept_uni().await {
        let conn = conn.clone();
        let events = events.clone();
        tokio::spawn(async move {
            let mut id = [0u8; 16];
            if r.read_exact(&mut id).await.is_err() {
                return;
            }
            match r.read_to_end(max_stream_bytes).await {
                Ok(bytes) => {
                    let _ = events
                        .send(LinkEvent::Stream {
                            link,
                            transfer_id: TransferId(id),
                            bytes: Bytes::from(bytes),
                        })
                        .await;
                }
                Err(iroh::endpoint::ReadToEndError::TooLong) => {
                    conn.close(VarInt::from_u32(close_code::VIOLATION), b"stream too long");
                }
                Err(_) => {}
            }
        });
    }
}

async fn read_loop(mut recv: RecvStream, link: LinkId, events: mpsc::Sender<LinkEvent>) {
    let cause = loop {
        match recv.read_chunk(READ_CHUNK).await {
            Ok(Some(bytes)) => {
                if events.send(LinkEvent::Frame { link, bytes }).await.is_err() {
                    return;
                }
            }
            Ok(None) => break LinkLoss::StreamFinished,
            Err(e) => break loss_cause(&e),
        }
    };
    let reason = match cause {
        LinkLoss::StreamFinished | LinkLoss::ClosedByPeer { code: 0 } => LinkDownReason::Closed,
        _ => LinkDownReason::Failed,
    };
    let _ = events
        .send(LinkEvent::Down {
            link,
            reason,
            cause,
        })
        .await;
}

/// Sorts a read failure into a [`LinkLoss`].
pub(crate) fn loss_cause(e: &ReadError) -> LinkLoss {
    match e {
        ReadError::ConnectionLost(c) => match c {
            ConnectionError::ApplicationClosed(a) => LinkLoss::ClosedByPeer {
                code: u32::try_from(a.error_code.into_inner()).unwrap_or(u32::MAX),
            },
            ConnectionError::TimedOut => LinkLoss::TimedOut,
            ConnectionError::Reset => LinkLoss::Reset,
            ConnectionError::LocallyClosed => LinkLoss::LocallyClosed,
            _ => LinkLoss::Transport,
        },
        ReadError::Reset(_) => LinkLoss::Reset,
        _ => LinkLoss::Transport,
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
        start_link(
            conn,
            s,
            r,
            LinkId(0),
            Some(ConnectId(0)),
            tx,
            LinkLimits {
                outbound: limit,
                stream: limit,
            },
        )
        .await;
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
