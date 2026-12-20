//! `turnnet-peer`: one TurnNet device for the Docker harness (plan P-6).
//!
//! Plays the counter fixture game in strict turn order over `turnnet-iroh`
//! (Local LAN, relays off) and prints one line per milestone on stdout, which
//! the `docker/` scenario scripts read:
//!
//! ```text
//! INVITE <hex>                       host: the invite, also written to --invite-out
//! JOINED                             a joiner was admitted
//! READY players=<n>                  everyone joined and the mesh is complete
//! MOVE at counter=<v> ...            this device moves (its turn)
//! DONE counter=<v> commit=<i> state_version=<s> hash=<hex>
//! ENDED <reason>                     the session ended; the process exits 0
//! FAIL <why>                         something went wrong; the process exits 1
//! ```
//!
//! Usage:
//!   turnnet-peer host --players N [--moves M] [--invite-out PATH] [--bind ADDR] [--timeout S]
//!   turnnet-peer join --invite HEX [--bind ADDR] [--timeout S]

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use turnnet_core::config::{ClientOptions, CreateSessionOptions};
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::membership::MemberStatus;
use turnnet_core::session::{Command, PeerConnectivity, SessionEvent};
use turnnet_core::visibility::TrustedFullReplication;
use turnnet_iroh::{RuntimeConfig, SessionHandle, Snapshot, TurnNetRuntime};
use turnnet_sim::{Counter, RecordingGame, Rules};

const APP: &[u8] = b"turnnet.peer.counter";

#[derive(Debug)]
struct Args {
    host: bool,
    players: u32,
    moves: u64,
    invite: Option<String>,
    invite_out: Option<String>,
    bind: Option<std::net::SocketAddr>,
    timeout: Duration,
}

fn parse() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let role = it.next().ok_or("missing role: host or join")?;
    let mut a = Args {
        host: match role.as_str() {
            "host" => true,
            "join" => false,
            r => return Err(format!("unknown role {r}")),
        },
        players: 0,
        moves: 0,
        invite: None,
        invite_out: None,
        bind: None,
        timeout: Duration::from_secs(120),
    };
    while let Some(flag) = it.next() {
        let v = it.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--players" => a.players = v.parse().map_err(|_| "bad --players")?,
            "--moves" => a.moves = v.parse().map_err(|_| "bad --moves")?,
            "--invite" => a.invite = Some(v),
            "--invite-out" => a.invite_out = Some(v),
            "--bind" => a.bind = Some(v.parse().map_err(|_| "bad --bind")?),
            "--timeout" => a.timeout = Duration::from_secs(v.parse().map_err(|_| "bad --timeout")?),
            f => return Err(format!("unknown flag {f}")),
        }
    }
    if a.host && !(2..=8).contains(&a.players) {
        return Err("--players must be 2..8".into());
    }
    if a.host && a.moves == 0 {
        a.moves = u64::from(a.players) * 3;
    }
    if !a.host && a.invite.is_none() {
        return Err("join needs --invite".into());
    }
    Ok(a)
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

fn counter(s: &Snapshot) -> u64 {
    s.head_state
        .as_ref()
        .map_or(0, |r| Counter::decode(&r.public_state).value)
}

fn active(s: &Snapshot) -> Vec<&turnnet_core::session::PeerView> {
    s.peers
        .iter()
        .filter(|p| p.status == MemberStatus::Active)
        .collect()
}

fn mesh_ready(s: &Snapshot, n: u32) -> bool {
    s.info.as_ref().is_some_and(|i| i.active_players == n)
        && active(s)
            .iter()
            .filter(|p| Some(p.peer_id) != s.my_peer_id)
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
    let rt = TurnNetRuntime::start(RuntimeConfig {
        bind: a.bind,
        ..Default::default()
    })
    .await
    .map_err(|e| e.to_string())?;
    let game = Box::new(RecordingGame::with_rules(Rules::Counter));
    let policy = Box::new(TrustedFullReplication);
    let mut h = if a.host {
        let mut h = rt
            .create_session(
                CreateSessionOptions {
                    max_players: a.players,
                    initial_game_state: b"init".to_vec(),
                    app_id: APP.to_vec(),
                    ..Default::default()
                },
                game,
                policy,
            )
            .await
            .map_err(|e| e.to_string())?;
        h.command(Command::CreateInvite(InviteOptions::default()))
            .map_err(|e| e.to_string())?;
        let invite = next(&mut h, |e| match e {
            SessionEvent::InviteCreated(i) => Some(i.clone()),
            _ => None,
        })
        .await?;
        let text = hex(&invite.encode());
        if let Some(path) = &a.invite_out {
            // Write then rename, so a reader never sees half an invite.
            let tmp = format!("{path}.tmp");
            std::fs::write(&tmp, &text).map_err(|e| e.to_string())?;
            std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        }
        say(&format!("INVITE {text}"));
        h
    } else {
        let bytes = unhex(a.invite.as_deref().unwrap_or_default()).ok_or("invite is not hex")?;
        let invite = TurnNetInvite::decode(&bytes).map_err(|e| format!("bad invite: {e:?}"))?;
        let mut h = rt
            .join_invite(
                ClientOptions {
                    app_id: APP.to_vec(),
                    ..Default::default()
                },
                invite,
                game,
                policy,
            )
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
    };
    let reason = play(&mut h, a).await?;
    h.stopped().await;
    rt.shutdown().await;
    Ok(reason)
}

/// Plays until the session ends; returns the end reason.
///
/// Every active member moves in join order. The host stops after `--moves`
/// moves, waits until every member has acknowledged the head, prints `DONE`
/// and ends the session for everyone. Joiners print `DONE` when it ends.
async fn play(h: &mut SessionHandle, a: &Args) -> Result<String, String> {
    // The host knows the size; a joiner reads it from the session.
    let players = if a.host {
        a.players
    } else {
        h.info().map_or(0, |i| i.max_players)
    };
    let mut ready = false;
    let mut pending = false;
    let mut end_sent = false;
    loop {
        let s = h.snapshot();
        if !ready && mesh_ready(&s, players) {
            ready = true;
            say(&format!("READY players={players}"));
        }
        let finished = a.host && counter(&s) >= a.moves;
        if ready && !finished && !pending && my_turn(&s) {
            let i = s.info.as_ref();
            say(&format!(
                "MOVE at counter={} state_version={} players={}",
                counter(&s),
                i.map_or(0, |i| i.state_version.get()),
                active(&s).len()
            ));
            h.command(Command::SubmitAction {
                payload: vec![1],
                action_id: None,
            })
            .map_err(|e| e.to_string())?;
            pending = true;
        }
        if finished && !end_sent {
            let head = s.info.as_ref().map(|i| i.commit_index);
            let all_acked = active(&s)
                .iter()
                .filter(|p| Some(p.peer_id) != s.my_peer_id)
                .all(|p| p.acked_through.is_some() && p.acked_through == head);
            if all_acked {
                report(&s);
                h.command(Command::End).map_err(|e| e.to_string())?;
                end_sent = true;
            }
        }
        // Events first; otherwise look at the snapshot again shortly.
        let e = match tokio::time::timeout(Duration::from_millis(50), h.next_event()).await {
            Err(_) => continue,
            Ok(e) => e,
        };
        match e {
            None => return Err("session stopped without SessionEnded".into()),
            Some(SessionEvent::ActionCommitted { .. }) => pending = false,
            Some(SessionEvent::ActionRejected { reason, .. }) => {
                return Err(format!("move rejected: {reason:?}"));
            }
            Some(SessionEvent::SessionEnded { reason }) => {
                if !a.host {
                    report(&h.snapshot());
                }
                return Ok(format!("{reason:?}"));
            }
            Some(_) => {}
        }
    }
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
