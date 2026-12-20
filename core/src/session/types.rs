//! Small shared types of the session API.

use std::fmt;

use crate::routes::RouteDescriptor;

/// Virtual or real time in milliseconds. Supplied by the driver; non-decreasing.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Millis(pub u64);

impl Millis {
    pub const fn saturating_add(self, ms: u64) -> Self {
        Self(self.0.saturating_add(ms))
    }

    pub const fn since(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }
}

impl fmt::Display for Millis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ms", self.0)
    }
}

/// Driver-allocated link handle, unique for the life of the process.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LinkId(pub u64);

/// Correlates an `Output::Connect` with its `LinkUp` or `ConnectFailed`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ConnectId(pub u64);

/// Canonical session states (Implementation Spec §45).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SessionState {
    Idle,
    Discovering,
    Hosting,
    Joining,
    ConnectedClient,
    ConnectedHost,
    HostSuspected,
    Migrating,
    Reconnecting,
    Interrupted,
    AuthorityConflict,
    Leaving,
    Ended,
}

/// Why the core asked for a connection.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ConnectPurpose {
    /// Ask a discovered endpoint to describe its session.
    Probe,
    /// Send a `JOIN_REQUEST`.
    Join,
    /// Complete the member mesh by linking to `peer`.
    Mesh { peer: crate::ids::PeerId },
    /// Reconnect to `peer`, which this device believes is the host (or, after
    /// restoring a former host's blob, to any member). Plan §7.9.
    Reconnect { peer: crate::ids::PeerId },
}

/// What the platform wrapper reports about the app (Spec §48).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Lifecycle {
    #[default]
    Foreground,
    /// The OS may suspend networking. The device stops being `host_capable`
    /// (D12); a host keeps its role until the others elect a new one.
    Background,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConnectRequest {
    pub id: ConnectId,
    pub route: RouteDescriptor,
    pub purpose: ConnectPurpose,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkDownReason {
    /// The remote closed the link cleanly.
    Closed,
    /// The link failed.
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CloseReason {
    /// The link did its job (for example a finished discovery probe).
    Done,
    /// The remote broke the protocol or failed authentication.
    Violation,
    Timeout,
    Replaced,
}
