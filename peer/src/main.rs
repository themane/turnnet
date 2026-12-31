//! `turnnet-peer`: one TurnNet device for the Docker harness (plan P-6).
//!
//! Plays the counter fixture game in strict turn order over `turnnet-iroh`
//! (Local LAN, relays off; or Internet with `--relay`, M17) and prints one
//! line per milestone on stdout, which the `docker/` scenario scripts read:
//!
//! ```text
//! INVITE <hex>                       host: the invite, also written to --invite-out
//! INVITE_NOT_READY direct=<b>        host, Internet: no relay in time; exits 1
//! DISCOVERED name=<n> players=<p>/<m>  discover: the session about to be joined
//! FOUND name=<n> app=<a> players=<p>/<m> joinable=<b>  scan: a session seen
//! LAN_ISOLATION seen=<n> timed_out=<m>  endpoints seen on mDNS, no probe answered
//! MDNS_UNAVAILABLE advertising=<b>    mDNS could not start on this device
//! DECOY_UP / DECOY_INCOMING           decoy: published / got a connection
//! JOINED                             a joiner was admitted
//! RESTORED                           restore: the session is back from the blob
//! READY players=<n>                  everyone joined and the mesh is complete
//! MOVE at counter=<v> ...            this device moves (its turn)
//! HOST_CHANGED term=<t>              a new host took over
//! REMOVED_PEER                       this device, as host, removed a member that stayed out of touch
//! RECONNECTED                        this device got back to its host
//! ROUTE_CHANGED generation=<g>       this device's own address changed
//! PEER_ROUTE_CHANGED generation=<g>  another member's address changed
//! PATH_CHANGED from=<kind> to=<kind> the path to a member changed (M18)
//! LINKS direct=<d> relayed=<r>       members on a direct and on a relayed
//!                                    path now, printed on each change (M18)
//! DONE counter=<v> commit=<i> state_version=<s> hash=<hex>
//! GAP max_ms=<n>                     at the end: the longest time the counter
//!                                    stood still during play, think time
//!                                    included (M18)
//! PATHS direct_max=<n> relayed=<k> relayed_max=<r> direct_last=<d> relayed_last=<l>
//!                                    at the end: the most members seen on a
//!                                    direct path at once, how many snapshots
//!                                    showed a relayed path (M15), the most
//!                                    members relayed at once, and the paths
//!                                    of the last snapshot in which every
//!                                    other member was linked (M17)
//! ENDED <reason>                     the session ended; the process exits 0
//! FAIL <why>                         something went wrong; the process exits 1
//! ```
//!
//! Game rules (all app-side, as in a real game): active members move in join
//! order, one move each. When the counter reaches `--moves`, the current host
//! waits until every other member is linked and has acknowledged the head,
//! prints `DONE` and ends the session. The current host removes a member that
//! was not `Connected` for `--remove-after` seconds. A move the core refused
//! because the state moved on (`StaleContext`) or the host is changing is
//! tried again on this device's next turn.
//!
//! Usage:
//!   turnnet-peer host    --players N [--moves M] [--invite-out PATH] [common]
//!   turnnet-peer join    --invite HEX --moves M [common]
//!   turnnet-peer restore --blob PATH --moves M [common]
//!   turnnet-peer discover --moves M [--pick NAME] [common]   join with no invite (M14)
//!   turnnet-peer scan    [--app NAME|any] [--timeout S]       list sessions, then exit
//!   turnnet-peer decoy   --service NAME --alpn ALPN [--timeout S]
//!                        a plain Iroh endpoint (not a TurnNet host) on mDNS
//! common: [--bind ADDR] [--timeout S] [--blob PATH] [--remove-after S] [--move-delay MS]
//!         [--pad BYTES] [--app NAME] [--name NAME]
//!         [--cards true]  hidden cards instead of the counter (M35): each move
//!                         draws `CARD-<peer id, 8 hex>-<move>` into the player's
//!                         own hand; the first two who can host are the backups
//!         [--relay URL]...  Internet profile with these relays (repeatable, M17);
//!                           `--relay n0`: n0's public relays (development only)
//!         [--invite-wait MS] Internet: how long an invite waits for the relay
//! host:   [--invite-only true]  nobody joins without a valid invite
//!         [--invite-ttl MS]  the invite expires this long after it is made
//!         [--invite-revoked true]  the invite is revoked before it is printed
//!
//! `--app` sets the app id (default the counter app); `--name` the host's
//! display metadata, shown to discovering clients. `discover` joins the
//! first joinable session of its app, or the one whose host is `--pick`.

use std::io::Write;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use turnnet_core::config::{ClientOptions, CreateSessionOptions, JoinPolicy, PlayProfile};
use turnnet_core::ids::PeerId;
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::membership::MemberStatus;
use turnnet_core::session::{
    ActionRejectReason, Command, Diagnostic, DiscoveryFilter, PeerConnectivity, PeerView,
    SessionEvent,
};
use turnnet_core::visibility::{StateReplicationPolicy, TrustedFullReplication};
use turnnet_iroh::{
    InternetConfig, PathKind, Profile, RelayConfig, RuntimeConfig, RuntimeDiagnostic,
    SessionHandle, Snapshot, TurnNetRuntime,
};
use turnnet_sim::{Counter, PublicPrivatePolicy, RecordingGame, Rules};

const APP: &[u8] = b"turnnet.peer.counter";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Host,
    Join,
    Restore,
    Discover,
    Scan,
    Decoy,
}

#[derive(Debug)]
struct Args {
    role: Role,
    players: u32,
    moves: u64,
    invite: Option<String>,
    invite_out: Option<String>,
    blob: Option<String>,
    bind: Option<std::net::SocketAddr>,
    timeout: Duration,
    remove_after: Duration,
    /// Thinking time before each move, so a game lasts long enough for a
    /// fault to land in the middle of it.
    move_delay: Duration,
    /// Pad every state to this many bytes (large-state tests, plan P-4).
    /// Above 1 MiB the session limits are raised to the 16 MiB hard cap.
    pad: u32,
    /// Play hidden cards; every player of the game needs it (M35).
    cards: bool,
    app: Vec<u8>,
    name: Vec<u8>,
    pick: Option<Vec<u8>>,
    /// `scan` with `--app any`: report every app.
    any_app: bool,
    service: String,
    alpn: Vec<u8>,
    /// Internet profile with these relays (empty: Local LAN).
    relays: Vec<String>,
    invite_wait_ms: Option<u64>,
    invite_ttl_ms: Option<u64>,
    invite_revoked: bool,
    invite_only: bool,
    /// Extra relay root certificates (DER files).
    relay_certs: Vec<String>,
}

impl Args {
    fn play_profile(&self) -> PlayProfile {
        if self.relays.is_empty() {
            PlayProfile::LocalLan
        } else {
            PlayProfile::Internet
        }
    }

    fn profile(&self) -> Profile {
        if self.relays.is_empty() {
            return Profile::LocalLan;
        }
        // `--relay n0`: n0's public relays, for development only (NET-009;
        // the Android device tests, M23).
        let relays = if self.relays == ["n0"] {
            RelayConfig::IrohPublic
        } else {
            RelayConfig::Custom(self.relays.clone())
        };
        let mut c = InternetConfig::new(relays);
        if let Some(ms) = self.invite_wait_ms {
            c.invite_ready_timeout_ms = ms;
        }
        c.relay_root_certs = self
            .relay_certs
            .iter()
            .filter_map(|p| std::fs::read(p).ok())
            .collect();
        Profile::Internet(c)
    }
}

fn parse() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let role = match it.next().as_deref() {
        Some("host") => Role::Host,
        Some("join") => Role::Join,
        Some("restore") => Role::Restore,
        Some("discover") => Role::Discover,
        Some("scan") => Role::Scan,
        Some("decoy") => Role::Decoy,
        r => {
            return Err(format!(
                "role must be host, join, restore, discover, scan or decoy, got {r:?}"
            ));
        }
    };
    let mut a = Args {
        role,
        players: 0,
        moves: 0,
        invite: None,
        invite_out: None,
        blob: None,
        bind: None,
        timeout: Duration::from_secs(120),
        remove_after: Duration::from_secs(10),
        move_delay: Duration::ZERO,
        pad: 0,
        cards: false,
        app: APP.to_vec(),
        name: b"host".to_vec(),
        pick: None,
        any_app: false,
        service: String::new(),
        alpn: Vec::new(),
        relays: Vec::new(),
        invite_wait_ms: None,
        invite_ttl_ms: None,
        invite_revoked: false,
        invite_only: false,
        relay_certs: Vec::new(),
    };
    while let Some(flag) = it.next() {
        let v = it.next().ok_or(format!("{flag} needs a value"))?;
        let secs = |v: &str| {
            v.parse()
                .map(Duration::from_secs)
                .map_err(|_| format!("bad {flag}"))
        };
        match flag.as_str() {
            "--players" => a.players = v.parse().map_err(|_| "bad --players")?,
            "--moves" => a.moves = v.parse().map_err(|_| "bad --moves")?,
            "--invite" => a.invite = Some(v),
            "--invite-out" => a.invite_out = Some(v),
            "--blob" => a.blob = Some(v),
            "--bind" => a.bind = Some(v.parse().map_err(|_| "bad --bind")?),
            "--timeout" => a.timeout = secs(&v)?,
            "--remove-after" => a.remove_after = secs(&v)?,
            "--pad" => a.pad = v.parse().map_err(|_| "bad --pad")?,
            "--cards" => a.cards = v.parse().map_err(|_| "bad --cards")?,
            "--app" if v == "any" => a.any_app = true,
            "--app" => a.app = v.into_bytes(),
            "--name" => a.name = v.into_bytes(),
            "--pick" => a.pick = Some(v.into_bytes()),
            "--service" => a.service = v,
            "--alpn" => a.alpn = v.into_bytes(),
            "--relay" => a.relays.push(v),
            "--relay-cert" => a.relay_certs.push(v),
            "--invite-wait" => a.invite_wait_ms = Some(v.parse().map_err(|_| "bad --invite-wait")?),
            "--invite-ttl" => a.invite_ttl_ms = Some(v.parse().map_err(|_| "bad --invite-ttl")?),
            "--invite-only" => a.invite_only = v.parse().map_err(|_| "bad --invite-only")?,
            "--invite-revoked" => {
                a.invite_revoked = v.parse().map_err(|_| "bad --invite-revoked")?
            }
            "--move-delay" => {
                a.move_delay = Duration::from_millis(v.parse().map_err(|_| "bad --move-delay")?)
            }
            f => return Err(format!("unknown flag {f}")),
        }
    }
    match a.role {
        Role::Host if !(2..=8).contains(&a.players) => return Err("--players must be 2..8".into()),
        Role::Host if a.moves == 0 => a.moves = u64::from(a.players) * 3,
        Role::Join if a.invite.is_none() => return Err("join needs --invite".into()),
        Role::Restore if a.blob.is_none() => return Err("restore needs --blob".into()),
        Role::Decoy if a.service.is_empty() || a.alpn.is_empty() => {
            return Err("decoy needs --service and --alpn".into());
        }
        Role::Scan | Role::Decoy => return Ok(a),
        _ => {}
    }
    if a.moves == 0 {
        return Err("--moves is required".into());
    }
    Ok(a)
}

/// `TN_PEER_DEBUG=1` also prints every event (`EV`) and diagnostic (`DIAG`).
fn debug() -> bool {
    static D: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *D.get_or_init(|| std::env::var_os("TN_PEER_DEBUG").is_some_and(|v| v == "1"))
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Writes then renames, so a reader (or a restart) never sees half a file.
fn write_atomic(path: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp = format!("{path}.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn counter(s: &Snapshot) -> u64 {
    s.head_state
        .as_ref()
        .map_or(0, |r| Counter::decode(&r.public_state).value)
}

/// The card this player draws now. The public state starts with the number of
/// moves, so `counter` works for both games.
fn card(s: &Snapshot) -> Vec<u8> {
    let me = s.my_peer_id.map(|p| hex(p.as_bytes())).unwrap_or_default();
    format!("CARD-{}-{}", me.get(..8).unwrap_or_default(), counter(s)).into_bytes()
}

fn active(s: &Snapshot) -> Vec<&PeerView> {
    s.peers
        .iter()
        .filter(|p| p.status == MemberStatus::Active)
        .collect()
}

fn others(s: &Snapshot) -> Vec<&PeerView> {
    active(s)
        .into_iter()
        .filter(|p| Some(p.peer_id) != s.my_peer_id)
        .collect()
}

fn mesh_ready(s: &Snapshot, n: u32) -> bool {
    s.info.as_ref().is_some_and(|i| i.active_players == n)
        && others(s)
            .iter()
            .all(|p| p.connectivity == Some(PeerConnectivity::Connected))
}

/// Whose turn it is: active members in join order, one move each in turn.
fn my_turn(s: &Snapshot) -> bool {
    let a = active(s);
    if a.is_empty() {
        return false;
    }
    let k = (counter(s) % a.len() as u64) as usize;
    Some(a[k].peer_id) == s.my_peer_id
}

fn i_am_host(s: &Snapshot) -> bool {
    s.host.is_some() && s.host == s.my_peer_id
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = match parse() {
        Ok(a) => a,
        Err(e) => {
            say(&format!("FAIL usage: {e}"));
            return ExitCode::from(2);
        }
    };
    match tokio::time::timeout(args.timeout, run(&args)).await {
        Ok(Ok(reason)) => {
            say(&format!("ENDED {reason}"));
            ExitCode::SUCCESS
        }
        Ok(Err(e)) => {
            say(&format!("FAIL {e}"));
            ExitCode::FAILURE
        }
        Err(_) => {
            say("FAIL timeout");
            ExitCode::FAILURE
        }
    }
}

async fn run(a: &Args) -> Result<String, String> {
    if a.role == Role::Decoy {
        return decoy(a).await;
    }
    // Internet: slower host suspicion and election (NET-013), heartbeats
    // every 5 s (NET-014).
    let mut session = turnnet_core::config::SessionConfig::for_profile(a.play_profile());
    if a.pad as usize > session.max_state_payload {
        session.max_state_payload = 16 * 1024 * 1024;
        session.max_frame_bytes = 16 * 1024 * 1024 + 64 * 1024;
    }
    let rt = TurnNetRuntime::start(RuntimeConfig {
        profile: a.profile(),
        bind: a.bind,
        session,
    })
    .await
    .map_err(|e| e.to_string())?;
    let rules = if a.cards {
        Rules::HiddenCards
    } else if a.pad > 0 {
        Rules::PaddedCounter(a.pad)
    } else {
        Rules::Counter
    };
    let game = Box::new(RecordingGame::with_rules(rules));
    let policy: Box<dyn StateReplicationPolicy + Send> = if a.cards {
        Box::new(PublicPrivatePolicy::capable_backups(2))
    } else {
        Box::new(TrustedFullReplication)
    };
    let client = ClientOptions {
        app_id: a.app.clone(),
        play_profile: a.play_profile(),
        ..Default::default()
    };
    let mut h = match a.role {
        Role::Host => {
            let opts = CreateSessionOptions {
                join_policy: if a.invite_only {
                    JoinPolicy::RequireCapability
                } else {
                    JoinPolicy::Open
                },
                max_players: a.players,
                initial_game_state: b"init".to_vec(),
                app_id: a.app.clone(),
                display_metadata: a.name.clone(),
                play_profile: a.play_profile(),
            };
            let mut h = rt
                .create_session(opts, game, policy)
                .await
                .map_err(|e| e.to_string())?;
            h.command(Command::CreateInvite(InviteOptions {
                ttl_ms: a.invite_ttl_ms,
                ..InviteOptions::default()
            }))
            .map_err(|e| e.to_string())?;
            let invite = invite_or_not_ready(&mut h).await?;
            if a.invite_revoked {
                h.command(Command::RevokeInvite(invite.invite_id))
                    .map_err(|e| e.to_string())?;
            }
            let text = hex(&invite.encode());
            if let Some(path) = &a.invite_out {
                write_atomic(path, text.as_bytes())?;
            }
            say(&format!("INVITE {text}"));
            if debug() {
                let r = turnnet_iroh::IrohRoute::from_descriptor(&invite.host_route);
                say(&format!("DEBUG invite route {r:?}"));
            }
            h
        }
        Role::Join => {
            let bytes =
                unhex(a.invite.as_deref().unwrap_or_default()).ok_or("invite is not hex")?;
            let invite = TurnNetInvite::decode(&bytes).map_err(|e| format!("bad invite: {e:?}"))?;
            let mut h = rt
                .join_invite(client, invite, game, policy)
                .await
                .map_err(|e| e.to_string())?;
            next(&mut h, |e| match e {
                SessionEvent::SessionJoined { .. } => Some(Ok(())),
                SessionEvent::JoinRejected { reason } => {
                    Some(Err(format!("join rejected: {reason:?}")))
                }
                _ => None,
            })
            .await??;
            say("JOINED");
            h
        }
        Role::Discover => {
            let mut h = rt
                .idle_session(client, game, policy)
                .await
                .map_err(|e| e.to_string())?;
            h.command(Command::StartDiscovery(DiscoveryFilter {
                app_id: Some(a.app.clone()),
            }))
            .map_err(|e| e.to_string())?;
            let d = loop {
                let e = event_or_lan(&mut h).await?;
                if let SessionEvent::SessionDiscovered(d) = e
                    && d.joinable
                    && a.pick
                        .as_ref()
                        .is_none_or(|p| *p == d.host_display_metadata)
                {
                    break d;
                }
            };
            say(&format!(
                "DISCOVERED name={} players={}/{}",
                String::from_utf8_lossy(&d.host_display_metadata),
                d.player_count,
                d.max_players
            ));
            h.command(Command::JoinDiscovered(d))
                .map_err(|e| e.to_string())?;
            loop {
                match event_or_lan(&mut h).await? {
                    SessionEvent::SessionJoined { .. } => break,
                    SessionEvent::JoinRejected { reason } => {
                        return Err(format!("join rejected: {reason:?}"));
                    }
                    _ => {}
                }
            }
            say("JOINED");
            h
        }
        Role::Scan => {
            let mut h = rt
                .idle_session(client, game, policy)
                .await
                .map_err(|e| e.to_string())?;
            let filter = DiscoveryFilter {
                app_id: (!a.any_app).then(|| a.app.clone()),
            };
            h.command(Command::StartDiscovery(filter))
                .map_err(|e| e.to_string())?;
            let mut seen = std::collections::BTreeSet::new();
            // Leave time to shut down before the overall timeout.
            let until = Instant::now() + a.timeout.saturating_sub(Duration::from_secs(8));
            while let Ok(e) = tokio::time::timeout_at(until.into(), event_or_lan(&mut h)).await {
                if let SessionEvent::SessionDiscovered(d) = e?
                    && seen.insert(d.session_id)
                {
                    say(&format!(
                        "FOUND name={} app={} players={}/{} joinable={}",
                        String::from_utf8_lossy(&d.host_display_metadata),
                        String::from_utf8_lossy(&d.app_id),
                        d.player_count,
                        d.max_players,
                        d.joinable
                    ));
                }
            }
            drop(h);
            rt.shutdown().await;
            return Ok("scan".into());
        }
        Role::Decoy => return Err("decoy has no session".into()),
        Role::Restore => {
            let path = a.blob.as_deref().unwrap_or_default();
            let blob = std::fs::read(path).map_err(|e| format!("read blob: {e}"))?;
            let h = rt
                .restore(&blob, game, policy)
                .await
                .map_err(|e| e.to_string())?;
            say("RESTORED");
            h
        }
    };
    let reason = play(&mut h, a).await?;
    h.stopped().await;
    rt.shutdown().await;
    Ok(reason)
}

/// Plays until the session ends; returns the end reason.
async fn play(h: &mut SessionHandle, a: &Args) -> Result<String, String> {
    let players = match a.role {
        Role::Host => a.players,
        Role::Join | Role::Discover => h.info().map_or(0, |i| i.max_players),
        Role::Restore | Role::Scan | Role::Decoy => 0, // a restored device is past the start
    };
    let mut ready = a.role == Role::Restore;
    let mut pending = false;
    let mut end_sent = false;
    let mut unreachable_since: std::collections::BTreeMap<PeerId, Instant> = Default::default();
    let mut last_blob: Option<Instant> = None;
    let mut last_head = None;
    let mut turn_since: Option<(u64, Instant)> = None;
    // Path kinds seen over the game (M15: Local LAN never relays).
    let mut direct_max = 0usize;
    let mut relayed = 0u64;
    // M17: the most members relayed at once, and the paths of the last
    // snapshot in which every other member was linked.
    let mut relayed_max = 0usize;
    let (mut direct_last, mut relayed_last) = (0usize, 0usize);
    // M18: the longest time the counter stood still while the game ran.
    let mut last_move: Option<(u64, Instant)> = None;
    let mut gap_max = Duration::ZERO;
    let mut links_said = None;
    loop {
        let s = h.snapshot();
        if ready && counter(&s) < a.moves {
            match last_move {
                Some((c, t)) if c == counter(&s) => gap_max = gap_max.max(t.elapsed()),
                _ => last_move = Some((counter(&s), Instant::now())),
            }
        }
        let direct = s
            .paths
            .iter()
            .filter(|p| p.path == PathKind::Direct)
            .count();
        direct_max = direct_max.max(direct);
        let relayed_now = s
            .paths
            .iter()
            .filter(|p| p.path == PathKind::Relayed)
            .count();
        if relayed_now > 0 {
            relayed += 1;
        }
        relayed_max = relayed_max.max(relayed_now);
        if links_said != Some((direct, relayed_now)) {
            links_said = Some((direct, relayed_now));
            say(&format!("LINKS direct={direct} relayed={relayed_now}"));
        }
        // Only while every other member is linked: links close one by one
        // when the session ends.
        if !s.paths.is_empty() && s.paths.len() >= others(&s).len() {
            (direct_last, relayed_last) = (direct, relayed_now);
        }
        if !ready && mesh_ready(&s, players) {
            ready = true;
            say(&format!("READY players={players}"));
        }
        // Keep the recovery blob current: on every new commit, and each second.
        let head = s.info.as_ref().map(|i| (i.commit_index, i.term));
        let stale = last_blob.is_none_or(|t| t.elapsed() > Duration::from_secs(1));
        if let Some(path) = &a.blob
            && (head != last_head || stale)
            && let Ok(Some(b)) = h.export_recovery_blob().await
        {
            write_atomic(path, &b)?;
            last_blob = Some(Instant::now());
            last_head = head;
        }
        let finished = counter(&s) >= a.moves;
        // The turn must still be ours after thinking: track when it started.
        let my_turn_now = ready && !finished && !pending && my_turn(&s);
        if my_turn_now && turn_since.is_none() {
            turn_since = Some((counter(&s), Instant::now()));
        }
        if !my_turn_now {
            turn_since = None;
        }
        let thought =
            turn_since.is_some_and(|(c, t)| c == counter(&s) && t.elapsed() >= a.move_delay);
        if my_turn_now && thought {
            turn_since = None;
            let i = s.info.as_ref();
            say(&format!(
                "MOVE at counter={} state_version={} players={}",
                counter(&s),
                i.map_or(0, |i| i.state_version.get()),
                active(&s).len()
            ));
            h.command(Command::SubmitAction {
                payload: if a.cards { card(&s) } else { vec![1] },
                action_id: None,
            })
            .map_err(|e| e.to_string())?;
            pending = true;
        }
        if i_am_host(&s) {
            // App policy: drop members that stay out of touch (unreachable,
            // or linked but silent: a cut network keeps a QUIC connection
            // open until its idle timeout, so the member shows `Degraded`).
            for p in others(&s) {
                if p.connectivity != Some(PeerConnectivity::Connected) {
                    let since = *unreachable_since
                        .entry(p.peer_id)
                        .or_insert_with(Instant::now);
                    if since.elapsed() >= a.remove_after {
                        h.command(Command::RemovePeer(p.peer_id))
                            .map_err(|e| e.to_string())?;
                        unreachable_since.remove(&p.peer_id);
                        say("REMOVED_PEER");
                    }
                } else {
                    unreachable_since.remove(&p.peer_id);
                }
            }
            if finished && !end_sent {
                let head = s.info.as_ref().map(|i| i.commit_index);
                let all_acked = others(&s).iter().all(|p| {
                    p.connectivity == Some(PeerConnectivity::Connected)
                        && p.acked_through.is_some()
                        && p.acked_through == head
                });
                if all_acked {
                    report(&s);
                    h.command(Command::End).map_err(|e| e.to_string())?;
                    end_sent = true;
                }
            }
        }
        while let Some(d) = h.try_next_diagnostic() {
            if debug() {
                say(&format!("DIAG {d:?}"));
            }
            lan_diag(&d);
            match d {
                RuntimeDiagnostic::Core(Diagnostic::LocalRouteChanged { route_generation }) => {
                    say(&format!("ROUTE_CHANGED generation={route_generation}"));
                }
                RuntimeDiagnostic::PathChanged { from, to, .. } => {
                    say(&format!("PATH_CHANGED from={from:?} to={to:?}"));
                }
                _ => {}
            }
        }
        // Events first; otherwise look at the snapshot again shortly.
        let e = match tokio::time::timeout(Duration::from_millis(50), h.next_event()).await {
            Err(_) => continue,
            Ok(e) => e,
        };
        if debug()
            && let Some(e) = &e
        {
            say(&format!("EV {e:?}"));
        }
        match e {
            None => return Err("session stopped without SessionEnded".into()),
            Some(SessionEvent::ActionCommitted { .. }) => pending = false,
            Some(SessionEvent::ActionRejected { reason, .. }) => match reason {
                // The state moved on, or the host was changing: try again on
                // this device's next turn.
                ActionRejectReason::StaleContext
                | ActionRejectReason::NotAuthority
                | ActionRejectReason::SessionPaused => pending = false,
                r => return Err(format!("move rejected: {r:?}")),
            },
            Some(SessionEvent::HostChanged { term, .. }) => {
                say(&format!("HOST_CHANGED term={}", term.get()));
            }
            Some(SessionEvent::ConnectionRestored) => say("RECONNECTED"),
            Some(SessionEvent::PeerRouteChanged {
                route_generation, ..
            }) => say(&format!("PEER_ROUTE_CHANGED generation={route_generation}")),
            Some(SessionEvent::AuthorityConflict(c)) => {
                return Err(format!("authority conflict: {:?}", c.kind));
            }
            Some(SessionEvent::SessionEnded { reason }) => {
                if !i_am_host(&h.snapshot()) {
                    report(&h.snapshot());
                }
                say(&format!("GAP max_ms={}", gap_max.as_millis()));
                say(&format!(
                    "PATHS direct_max={direct_max} relayed={relayed} relayed_max={relayed_max} \
                     direct_last={direct_last} relayed_last={relayed_last}"
                ));
                return Ok(format!("{reason:?}"));
            }
            Some(_) => {}
        }
    }
}

/// Prints the LAN diagnostics the scenarios look for (LAN-005).
fn lan_diag(d: &RuntimeDiagnostic) {
    match d {
        RuntimeDiagnostic::MdnsUnavailable { advertising } => {
            say(&format!("MDNS_UNAVAILABLE advertising={advertising}"))
        }
        RuntimeDiagnostic::LanIsolationSuspected {
            endpoints_seen,
            probes_timed_out,
        } => say(&format!(
            "LAN_ISOLATION seen={endpoints_seen} timed_out={probes_timed_out}"
        )),
        _ => {}
    }
}

/// The next event; LAN diagnostics that arrive meanwhile are printed.
async fn event_or_lan(h: &mut SessionHandle) -> Result<SessionEvent, String> {
    loop {
        while let Some(d) = h.try_next_diagnostic() {
            if debug() {
                say(&format!("DIAG {d:?}"));
            }
            lan_diag(&d);
        }
        if let Ok(e) = tokio::time::timeout(Duration::from_millis(100), h.next_event()).await {
            return e.ok_or_else(|| "session stopped".to_string());
        }
    }
}

/// A plain Iroh endpoint published on mDNS under `--service`, speaking
/// `--alpn`: not a TurnNet host. Prints `DECOY_INCOMING` for every connection
/// attempt that reaches it, so a scenario can check who probed it.
async fn decoy(a: &Args) -> Result<String, String> {
    use iroh::address_lookup::{AddressLookup, EndpointData};
    let bind = a.bind.unwrap_or_else(|| "0.0.0.0:7000".parse().unwrap());
    let ep = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .relay_mode(iroh::RelayMode::Disabled)
        .clear_address_lookup()
        .clear_ip_transports()
        .bind_addr(bind)
        .map_err(|e| e.to_string())?
        .alpns(vec![a.alpn.clone()])
        .bind()
        .await
        .map_err(|e| e.to_string())?;
    let mdns = iroh_mdns_address_lookup::MdnsAddressLookup::builder()
        .advertise(true)
        .service_name(a.service.clone())
        .build(ep.id())
        .map_err(|e| e.to_string())?;
    let until = Instant::now() + a.timeout.saturating_sub(Duration::from_secs(2));
    // Publish once the endpoint knows its interface addresses.
    let mut published = false;
    loop {
        if !published {
            let addr = ep.addr();
            let ips: Vec<_> = addr
                .ip_addrs()
                .copied()
                .filter(|s| !s.ip().is_loopback() && !s.ip().is_unspecified())
                .collect();
            if !ips.is_empty() {
                mdns.publish(&EndpointData::from_iter(
                    ips.into_iter().map(iroh::TransportAddr::Ip),
                ));
                published = true;
                say("DECOY_UP");
            }
        }
        match tokio::time::timeout_at(
            until.into(),
            tokio::time::timeout(Duration::from_millis(200), ep.accept()),
        )
        .await
        {
            Err(_) => break,
            Ok(Err(_)) => continue,
            Ok(Ok(None)) => break,
            Ok(Ok(Some(_incoming))) => say("DECOY_INCOMING"),
        }
    }
    drop(mdns);
    ep.close().await;
    Ok("decoy".into())
}

fn report(s: &Snapshot) {
    let Some(i) = &s.info else { return };
    say(&format!(
        "DONE counter={} commit={} state_version={} hash={}",
        counter(s),
        i.commit_index.get(),
        i.state_version.get(),
        hex(i.commit_hash.as_bytes())
    ));
}

/// The host's invite; in the Internet profile it may instead end with
/// `InviteNotReady` (no relay in time).
async fn invite_or_not_ready(h: &mut SessionHandle) -> Result<TurnNetInvite, String> {
    loop {
        while let Some(d) = h.try_next_diagnostic() {
            if debug() {
                say(&format!("DIAG {d:?}"));
            }
            if let RuntimeDiagnostic::InviteNotReady { has_direct_addrs } = d {
                say(&format!("INVITE_NOT_READY direct={has_direct_addrs}"));
                return Err("invite not ready".into());
            }
        }
        match tokio::time::timeout(Duration::from_millis(100), h.next_event()).await {
            Ok(Some(SessionEvent::InviteCreated(i))) => return Ok(i),
            Ok(Some(_)) | Err(_) => {}
            Ok(None) => return Err("session stopped".into()),
        }
    }
}

async fn next<T>(
    h: &mut SessionHandle,
    mut f: impl FnMut(&SessionEvent) -> Option<T>,
) -> Result<T, String> {
    loop {
        match h.next_event().await {
            Some(e) => {
                if let Some(t) = f(&e) {
                    return Ok(t);
                }
            }
            None => return Err("session stopped".into()),
        }
    }
}
