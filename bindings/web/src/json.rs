//! Events, diagnostics and snapshots as JSON for the TypeScript SDK. Field
//! names and meanings follow the Kotlin SDK. Ids are hex, counters numbers;
//! game state never goes through here. Text is escaped, though only
//! diagnostics carry any.

use std::fmt::Write;

use turnnet_core::ids::PeerId;
use turnnet_core::session::{ActionRejectReason, ConnectPurpose, SessionEvent};
use turnnet_iroh::{RuntimeDiagnostic, Snapshot};

use crate::names as n;

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter()
        .fold(String::with_capacity(b.len() * 2), |mut s, x| {
            let _ = write!(s, "{x:02x}");
            s
        })
}

/// A JSON object under construction.
struct Obj(String);

impl Obj {
    fn new() -> Self {
        Self("{".into())
    }

    fn of(kind: &str) -> Self {
        Self::new().text("type", kind)
    }

    /// `v` is JSON already: a number, `true`, `null`, an object, a list.
    fn raw(mut self, k: &str, v: impl std::fmt::Display) -> Self {
        let comma = if self.0.len() > 1 { "," } else { "" };
        let _ = write!(self.0, "{comma}\"{k}\":{v}");
        self
    }

    fn text(self, k: &str, v: &str) -> Self {
        let mut s = String::with_capacity(v.len() + 2);
        s.push('"');
        for c in v.chars() {
            match c {
                '"' => s.push_str("\\\""),
                '\\' => s.push_str("\\\\"),
                c if c < ' ' => {
                    let _ = write!(s, "\\u{:04x}", c as u32);
                }
                c => s.push(c),
            }
        }
        s.push('"');
        self.raw(k, s)
    }

    fn peer(self, k: &str, p: &PeerId) -> Self {
        self.text(k, &hex(p.as_bytes()))
    }

    fn opt_peer(self, k: &str, p: Option<&PeerId>) -> Self {
        match p {
            Some(p) => self.peer(k, p),
            None => self.raw(k, "null"),
        }
    }

    fn end(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

fn list(items: impl Iterator<Item = String>) -> String {
    format!("[{}]", items.collect::<Vec<_>>().join(","))
}

/// `None` for the events only a host or a discovering device gets: a page is
/// neither.
pub(crate) fn event(e: &SessionEvent) -> Option<String> {
    use SessionEvent as E;
    Some(
        match e {
            E::SessionDiscovered(_)
            | E::SessionLost { .. }
            | E::InviteCreated(_)
            | E::PeerReconnectGraceExpired { .. } => return None,
            E::SessionJoined {
                session_id,
                peer_id,
                join_order,
                host,
            } => Obj::of("SessionJoined")
                .text("sessionId", &hex(session_id.as_bytes()))
                .peer("peerId", peer_id)
                .raw("joinOrder", join_order.get())
                .peer("host", host),
            E::JoinRejected { reason } => {
                Obj::of("JoinRejected").text("reason", n::join_reject(*reason))
            }
            E::PeerJoined {
                peer_id,
                join_order,
            } => Obj::of("PeerJoined")
                .peer("peerId", peer_id)
                .raw("joinOrder", join_order.get()),
            E::PeerConnectionChanged {
                peer_id,
                connectivity,
            } => Obj::of("PeerConnectionChanged")
                .peer("peerId", peer_id)
                .text("connectivity", n::connectivity(*connectivity)),
            E::PeerLeft { peer_id, reason } => Obj::of("PeerLeft")
                .peer("peerId", peer_id)
                .text("reason", n::leave_reason(*reason)),
            E::StateCommitted {
                commit_index,
                state_version,
                membership_epoch,
                kind,
            } => Obj::of("StateCommitted")
                .raw("commitIndex", commit_index.get())
                .raw("stateVersion", state_version.get())
                .raw("membershipEpoch", membership_epoch.get())
                .text("kind", n::commit_kind(*kind)),
            E::ActionSubmitted { action_id } => {
                Obj::of("ActionSubmitted").text("actionId", &hex(action_id.as_bytes()))
            }
            E::ActionCommitted {
                action_id,
                commit_index,
            } => Obj::of("ActionCommitted")
                .text("actionId", &hex(action_id.as_bytes()))
                .raw("commitIndex", commit_index.get()),
            E::ActionRejected { action_id, reason } => {
                let o = Obj::of("ActionRejected")
                    .text("actionId", &hex(action_id.as_bytes()))
                    .text("reason", n::action_reject(*reason));
                match reason {
                    ActionRejectReason::GameRules { code } => o.raw("code", code),
                    _ => o,
                }
            }
            E::HostSuspected { host } => Obj::of("HostSuspected").peer("host", host),
            E::HostChanged { host, term } => Obj::of("HostChanged")
                .peer("host", host)
                .raw("term", term.get()),
            E::HostMigrationFailed { round, reason } => Obj::of("HostMigrationFailed")
                .raw("round", round)
                .text("reason", n::migration_failure(*reason)),
            E::AuthorityConflict(r) => Obj::of("AuthorityConflict")
                .text("kind", n::conflict_kind(r.kind))
                .peer("localHost", &r.local_host)
                .opt_peer("remoteHost", r.remote_host.as_ref()),
            E::PeerRouteChanged {
                peer_id,
                route_generation,
            } => Obj::of("PeerRouteChanged")
                .peer("peerId", peer_id)
                .raw("routeGeneration", route_generation),
            E::ConnectionRestored => Obj::of("ConnectionRestored"),
            E::SessionInterrupted => Obj::of("SessionInterrupted"),
            E::SessionEnded { reason } => {
                Obj::of("SessionEnded").text("reason", n::end_reason(*reason))
            }
        }
        .end(),
    )
}

fn purpose(p: ConnectPurpose) -> String {
    match p {
        ConnectPurpose::Probe => Obj::of("Probe"),
        ConnectPurpose::Join => Obj::of("Join"),
        ConnectPurpose::Mesh { peer } => Obj::of("Mesh").peer("peerId", &peer),
        ConnectPurpose::Reconnect { peer } => Obj::of("Reconnect").peer("peerId", &peer),
    }
    .end()
}

/// `None` for what only a host or a LAN device can report.
pub(crate) fn diagnostic(d: &RuntimeDiagnostic) -> Option<String> {
    use RuntimeDiagnostic as D;
    Some(
        match d {
            D::MdnsUnavailable { .. }
            | D::InviteNotReady { .. }
            | D::LanIsolationSuspected { .. } => return None,
            D::Core(c) => {
                let detail = format!("{c:?}");
                let name = detail.split(['(', ' ', '{']).next().unwrap_or_default();
                Obj::of("Core").text("name", name).text("detail", &detail)
            }
            D::DialFailed { purpose: p, error } => Obj::of("DialFailed")
                .raw("purpose", purpose(*p))
                .text("error", &error.to_string()),
            D::LinkLost { link, peer, cause } => Obj::of("LinkLost")
                .raw("link", link.0)
                .opt_peer("peerId", peer.as_ref())
                .text("cause", &format!("{cause:?}")),
            D::LinkOverflow { link } => Obj::of("LinkOverflow").raw("link", link.0),
            D::PathChanged { peer_id, from, to } => Obj::of("PathChanged")
                .peer("peerId", peer_id)
                .text("from", n::path_kind(*from))
                .text("to", n::path_kind(*to)),
        }
        .end(),
    )
}

/// Everything but the game state.
pub(crate) fn snapshot(s: &Snapshot) -> String {
    let info = s.info.as_ref().map_or_else(
        || "null".to_owned(),
        |i| {
            Obj::new()
                .text("sessionId", &hex(i.session_id.as_bytes()))
                .raw("maxPlayers", i.max_players)
                .raw("activePlayers", i.active_players)
                .raw("joinable", i.joinable)
                .raw("myJoinOrder", i.my_join_order.get())
                .raw("term", i.term.get())
                .raw("commitIndex", i.commit_index.get())
                .text("commitHash", &hex(i.commit_hash.as_bytes()))
                .raw("stateVersion", i.state_version.get())
                .raw("membershipEpoch", i.membership_epoch.get())
                .end()
        },
    );
    let peers = s.peers.iter().map(|p| {
        let o = Obj::new()
            .peer("peerId", &p.peer_id)
            .raw("joinOrder", p.join_order.get())
            .text("status", n::member_status(p.status))
            .raw("isHost", p.is_host)
            .raw("isMe", Some(p.peer_id) == s.my_peer_id);
        match p.connectivity {
            Some(c) => o.text("connectivity", n::connectivity(c)),
            None => o.raw("connectivity", "null"),
        }
        .end()
    });
    let paths = s.paths.iter().map(|p| {
        let o = Obj::new()
            .peer("peerId", &p.peer_id)
            .text("path", n::path_kind(p.path));
        match p.rtt_ms {
            Some(ms) => o.raw("rttMs", ms),
            None => o.raw("rttMs", "null"),
        }
        .end()
    });
    Obj::new()
        .text("state", n::session_state(s.state))
        .opt_peer("host", s.host.as_ref())
        .opt_peer("myPeerId", s.my_peer_id.as_ref())
        .raw("info", info)
        .raw("peers", list(peers))
        .raw("paths", list(paths))
        .end()
}

#[cfg(test)]
mod tests;
