//! State transfer streams (Decisions STREAM-001, plan P-4) in the simulator.
//!
//! States larger than `max_control_message_bytes` travel on their own
//! stream, announced by `STATE_TRANSFER_BEGIN`. Streams are a separate
//! channel: they may arrive before their BEGIN, late, slowly, or not at all.
//! Every test runs at 2, 4 and 8 players over several seeds with the
//! invariant checker on, unless it says otherwise.

mod common;

use bytes::Bytes;
use common::*;
use prost::Message;
use turnnet_core::config::SessionConfig;
use turnnet_core::protocol::{MessageType, encode_envelope, pb, pb::envelope::Body};
use turnnet_core::session::{Diagnostic, Input, SessionEvent, TransferId};
use turnnet_sim::{NodeId, Rules, SimWorld, StreamFaults};

const KIB: u32 = 1024;

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

fn big_config() -> SessionConfig {
    SessionConfig::default()
}

/// A session whose every state after the first move is `pad` bytes.
fn big_session(seed: u64, players: u32, pad: u32, cfg: SessionConfig) -> (SimWorld, Vec<NodeId>) {
    let mut w = SimWorld::new(seed);
    w.set_default_rules(Rules::PaddedCounter(pad));
    let host = w.add_host_with(host_opts(8), cfg.clone());
    let mut all = vec![host];
    for _ in 1..players {
        let c = w.add_client_with(client_opts(), cfg.clone());
        join(&mut w, c);
        all.push(c);
    }
    settle(&mut w, &all);
    (w, all)
}

/// Every player moves once, in turn: each waits until it holds the
/// previous move, as a turn-based game does.
fn round(w: &mut SimWorld, nodes: &[NodeId], seed: u64) {
    for &n in nodes {
        wait_converged(w, nodes);
        let r = play(w, n, &[1]);
        assert!(r.is_ok(), "seed {seed}: {r:?}");
    }
    wait_converged(w, nodes);
}

fn transfer_failures(w: &SimWorld, n: NodeId) -> Vec<&'static str> {
    w.node(n)
        .diagnostics
        .iter()
        .filter_map(|d| match d {
            Diagnostic::TransferFailed { detail, .. } => Some(*detail),
            _ => None,
        })
        .collect()
}

fn suspicions(w: &SimWorld, n: NodeId) -> usize {
    w.node(n)
        .game
        .events
        .iter()
        .filter(|e| matches!(e, SessionEvent::HostSuspected { .. }))
        .count()
}

/// Large states commit everywhere through streams; a late joiner gets the
/// large head in its `JOIN_ACCEPT` through a stream too.
#[test]
fn large_states_go_on_streams() {
    for players in [2, 4, 8] {
        for seed in seeds(80_000, players) {
            let (mut w, mut nodes) = big_session(seed, players, 512 * KIB, big_config());
            round(&mut w, &nodes, seed);
            assert_eq!(counter(&w, nodes[0]), u64::from(players));
            assert_eq!(
                w.node(nodes[1])
                    .core
                    .head_state()
                    .unwrap()
                    .public_state
                    .len(),
                512 * KIB as usize
            );
            let (sent, _) = w.stream_counts();
            assert!(
                sent >= u64::from(players - 1),
                "seed {seed}: {sent} streams"
            );
            // No large state was ever sent inline on a control stream.
            let limit = SessionConfig::default().max_control_message_bytes + 4;
            for n in &nodes {
                for d in w.delivered(*n) {
                    if d.frame.len() > limit {
                        assert!(d.kind.carries_state());
                    }
                }
                assert!(transfer_failures(&w, *n).is_empty(), "seed {seed}");
            }
            if players < 8 {
                let late = w.add_client_with(client_opts(), big_config());
                join(&mut w, late);
                nodes.push(late);
                settle(&mut w, &nodes);
                wait_converged(&mut w, &nodes);
                assert_eq!(counter(&w, late), u64::from(players));
            }
        }
    }
}

/// Small states stay inline: no stream is ever opened.
#[test]
fn small_states_stay_inline() {
    for players in [2, 4, 8] {
        let (mut w, nodes) = session_of(81_000 + u64::from(players), players);
        round(&mut w, &nodes, 81_000);
        assert_eq!(w.stream_counts().0, 0);
    }
}

/// A slow stream (10 s, past the host-suspicion and election timeouts) does
/// not make the sender look dead: heartbeats held behind the transfer still
/// count. Two large commits in a row arrive in order.
#[test]
fn a_slow_stream_keeps_the_sender_alive_and_order() {
    for players in [2, 4, 8] {
        for seed in seeds(82_000, players) {
            let (mut w, nodes) = big_session(seed, players, 256 * KIB, big_config());
            let term_before = term(&w, nodes[0]);
            w.set_stream_faults(StreamFaults {
                extra_delay_ms: 10_000,
                ..StreamFaults::default()
            });
            // The host moves three times: three large commits, each on a slow
            // stream, the later BEGINs waiting in line behind the first.
            assert!(play(&mut w, nodes[0], &[1]).is_ok());
            assert!(play(&mut w, nodes[0], &[1]).is_ok());
            assert!(play(&mut w, nodes[0], &[1]).is_ok());
            assert!(
                w.run_until_pred(40_000, |w| converged(w, &nodes)),
                "seed {seed}"
            );
            for n in &nodes {
                assert_eq!(counter(&w, *n), 3, "seed {seed}");
                assert_eq!(suspicions(&w, *n), 0, "seed {seed}: host suspected");
                assert_eq!(term(&w, *n), term_before);
                assert!(transfer_failures(&w, *n).is_empty());
            }
            // Every member saw both commits, in order (no sync skipped one).
            for n in &nodes[1..] {
                let commits: Vec<u64> = w
                    .node(*n)
                    .game
                    .events
                    .iter()
                    .filter_map(|e| match e {
                        SessionEvent::StateCommitted { state_version, .. } => {
                            Some(state_version.get())
                        }
                        _ => None,
                    })
                    .filter(|v| *v > 0)
                    .collect();
                assert_eq!(commits, vec![1, 2, 3], "seed {seed}");
            }
        }
    }
}

/// Streams that overtake their BEGIN (different transport streams are not
/// ordered) are kept until it arrives.
#[test]
fn streams_ahead_of_their_begin() {
    for players in [2, 4, 8] {
        for seed in seeds(83_000, players) {
            let (mut w, nodes) = big_session(seed, players, 128 * KIB, big_config());
            w.set_latency(50, 20);
            w.set_stream_faults(StreamFaults {
                ahead_of_control: true,
                ..StreamFaults::default()
            });
            round(&mut w, &nodes, seed);
            for n in &nodes {
                assert!(transfer_failures(&w, *n).is_empty(), "seed {seed}");
            }
        }
    }
}

/// Lost streams time out (`state_transfer_timeout`), the link is dropped,
/// and the normal reconnect and sync bring everyone back once streams flow.
#[test]
fn lost_streams_time_out_and_recover() {
    for players in [2, 4, 8] {
        for seed in seeds(84_000, players) {
            let cfg = SessionConfig {
                state_transfer_timeout_ms: 2_000,
                ..big_config()
            };
            let (mut w, nodes) = big_session(seed, players, 128 * KIB, cfg);
            w.set_stream_faults(StreamFaults {
                drop_per_mille: 1000,
                ..StreamFaults::default()
            });
            let id = submit(&mut w, nodes[0], &[1]);
            w.run_for(5_000);
            assert!(result(&w, nodes[0], id).is_some_and(|r| r.is_ok()));
            let timed_out = nodes[1..]
                .iter()
                .any(|n| transfer_failures(&w, *n).contains(&"transfer timed out"));
            assert!(timed_out, "seed {seed}");
            w.set_stream_faults(StreamFaults::default());
            assert!(
                w.run_until_pred(60_000, |w| converged(w, &nodes)
                    && fully_connected(w, &nodes)),
                "seed {seed}"
            );
            assert_eq!(counter(&w, *nodes.last().unwrap()), 1);
        }
    }
}

/// The largest allowed state: 16 MiB, two players, plus a late joiner.
#[test]
fn a_sixteen_mib_state() {
    let cfg = SessionConfig {
        max_state_payload: 16 * 1024 * 1024,
        max_frame_bytes: 16 * 1024 * 1024 + 64 * 1024,
        ..SessionConfig::default()
    };
    let (mut w, mut nodes) = big_session(85_000, 2, 16 * 1024 * KIB - 1024, cfg.clone());
    assert!(play(&mut w, nodes[1], &[1]).is_ok());
    wait_converged(&mut w, &nodes);
    let late = w.add_client_with(client_opts(), cfg);
    join(&mut w, late);
    nodes.push(late);
    settle(&mut w, &nodes);
    wait_converged(&mut w, &nodes);
    assert_eq!(
        w.node(late).core.head_state().unwrap().public_state.len(),
        16 * 1024 * 1024 - 1024
    );
}

// ---- hostile and broken transfers on a real link ----

fn envelope(body: Body) -> Vec<u8> {
    let env = pb::Envelope {
        protocol_major: 2,
        message_id: vec![9; 16],
        body: Some(body),
        ..Default::default()
    };
    encode_envelope(&env, &SessionConfig::default().frame_limits()).unwrap()
}

fn begin(id: [u8; 16], len: u64) -> Vec<u8> {
    envelope(Body::StateTransferBegin(pb::StateTransferBegin {
        transfer_id: id.to_vec(),
        commit_index: 0,
        representation_kind: 0,
        declared_length: len,
        representation_hash: vec![],
    }))
}

/// A member's link to the host, from the member's side.
fn member_link(w: &SimWorld, nodes: &[NodeId]) -> (NodeId, turnnet_core::session::LinkId) {
    let m = nodes[1];
    (m, w.link_between(m, nodes[0]).unwrap())
}

fn link_closed(w: &SimWorld, n: NodeId, l: turnnet_core::session::LinkId) -> bool {
    !w.links_of(n).contains(&l)
}

#[test]
fn broken_transfers_close_only_that_link() {
    type Case = (
        &'static str,
        fn(&mut SimWorld, NodeId, turnnet_core::session::LinkId),
    );
    let cases: Vec<Case> = vec![
        ("declared length out of range", |w, n, l| {
            w.inject(n, l, begin([1; 16], 17 * 1024 * 1024));
        }),
        ("declared length out of range", |w, n, l| {
            w.inject(n, l, begin([1; 16], 4));
        }),
        ("transfer id is not 16 bytes", |w, n, l| {
            let b = envelope(Body::StateTransferBegin(pb::StateTransferBegin {
                transfer_id: vec![1; 15],
                declared_length: 100,
                ..Default::default()
            }));
            w.inject(n, l, b);
        }),
        ("too many stream frames without their BEGIN", |w, n, l| {
            // A repeat of an id already waiting.
            stream(w, n, l, [1; 16], Bytes::from(vec![0u8; 10]));
            stream(w, n, l, [1; 16], Bytes::from(vec![0u8; 10]));
        }),
        ("length differs from BEGIN", |w, n, l| {
            w.inject(n, l, begin([3; 16], 100));
            stream(w, n, l, [3; 16], Bytes::from(vec![0u8; 50]));
        }),
        ("stream frame does not decode", |w, n, l| {
            let mut junk = 96u32.to_be_bytes().to_vec();
            junk.extend_from_slice(&[0xff; 96]);
            w.inject(n, l, begin([4; 16], 100));
            stream(w, n, l, [4; 16], Bytes::from(junk));
        }),
        ("not a state message", |w, n, l| {
            let hb = envelope(Body::Heartbeat(pb::Heartbeat::default()));
            w.inject(n, l, begin([5; 16], hb.len() as u64));
            stream(w, n, l, [5; 16], Bytes::from(hb));
        }),
        ("state differs from BEGIN", |w, n, l| {
            let sc = envelope(Body::StateCommit(pb::StateCommit {
                meta: Some(pb::CommitMeta {
                    commit_index: 7,
                    ..Default::default()
                }),
                ..Default::default()
            }));
            w.inject(n, l, begin([6; 16], sc.len() as u64));
            stream(w, n, l, [6; 16], Bytes::from(sc));
        }),
        ("too many stream frames without their BEGIN", |w, n, l| {
            for i in 0..=turnnet_core::session::MAX_EARLY_STREAMS as u8 {
                stream(w, n, l, [i + 20; 16], Bytes::from(vec![0u8; 10]));
            }
        }),
        ("stream frame larger than the frame limit", |w, n, l| {
            let max = SessionConfig::default().max_frame_bytes + 5;
            stream(w, n, l, [9; 16], Bytes::from(vec![0u8; max]));
        }),
    ];
    for players in [2, 4, 8] {
        for (want, case) in &cases {
            let (mut w, nodes) = session_of(86_000 + u64::from(players), players);
            let (m, l) = member_link(&w, &nodes);
            case(&mut w, m, l);
            w.run_for(200); // injected frames arrive after the link latency
            assert!(
                transfer_failures(&w, m).contains(want),
                "{want}: got {:?}",
                transfer_failures(&w, m)
            );
            assert!(link_closed(&w, m, l), "{want}: link still open");
            // The session recovers: the member reconnects and plays.
            settle(&mut w, &nodes);
            assert!(play(&mut w, m, &[1]).is_ok(), "{want}");
            wait_converged(&mut w, &nodes);
        }
    }
}

fn stream(
    w: &mut SimWorld,
    n: NodeId,
    l: turnnet_core::session::LinkId,
    id: [u8; 16],
    bytes: Bytes,
) {
    w.input(
        n,
        Input::StreamFrame {
            link: l,
            transfer_id: TransferId(id),
            bytes,
        },
    );
}

/// A BEGIN whose state never comes holds the link's messages only until the
/// timeout; then the link is dropped and the session recovers. A stream
/// frame whose BEGIN never comes is dropped the same way.
#[test]
fn transfers_that_never_complete_time_out() {
    for players in [2, 4, 8] {
        let cfg = SessionConfig {
            state_transfer_timeout_ms: 3_000,
            ..SessionConfig::default()
        };
        let (mut w, nodes) = session_with(87_000 + u64::from(players), players, |_| cfg.clone());
        let (m, l) = member_link(&w, &nodes);
        w.inject(m, l, begin([1; 16], 1000));
        w.run_for(1_000);
        assert!(
            !link_closed(&w, m, l),
            "held, not dropped, before the timeout"
        );
        w.run_for(3_000);
        assert!(link_closed(&w, m, l));
        assert!(transfer_failures(&w, m).contains(&"transfer timed out"));
        settle(&mut w, &nodes);

        let (m, l) = member_link(&w, &nodes);
        stream(&mut w, m, l, [2; 16], Bytes::from(vec![0u8; 10]));
        w.run_for(4_000);
        assert!(link_closed(&w, m, l));
        settle(&mut w, &nodes);
        assert!(play(&mut w, m, &[1]).is_ok());
    }
}

/// An unauthenticated link cannot start a transfer: BEGIN before HELLO is
/// refused like any other message.
#[test]
fn begin_before_hello_is_refused() {
    let (mut w, nodes) = session_of(88_000, 2);
    let raw = w.raw_connect(nodes[0]);
    w.raw_send(raw, begin([1; 16], 100));
    w.run_for(500);
    assert!(w.raw_is_closed(raw));
    assert!(transfer_failures(&w, nodes[0]).is_empty());
    let _ = MessageType::StateTransferBegin;
    let _ = pb::Envelope::default().encode_to_vec();
}

/// Soak (TEST-007): 200 seeds × {2, 4, 8}. Large states under random stream
/// faults (delay, overtaking the BEGIN, slow bandwidth, some lost streams)
/// with a short transfer timeout, a full round of moves and a late joiner.
/// Run with `cargo test --release -- --ignored`.
#[test]
#[ignore]
fn state_stream_soak() {
    for players in [2u32, 4, 8] {
        for s in 0..200u64 {
            let seed = 88_000_000 + u64::from(players) * 1_000 + s;
            let cfg = SessionConfig {
                state_transfer_timeout_ms: 4_000,
                ..SessionConfig::default()
            };
            let pad = [70, 128, 300, 900][(s % 4) as usize] * KIB;
            let (mut w, mut nodes) = big_session(seed, players, pad, cfg.clone());
            w.set_stream_faults(StreamFaults {
                extra_delay_ms: s % 7 * 300,
                bytes_per_ms: [0, 2_000, 500][(s % 3) as usize],
                drop_per_mille: (s % 5 * 20) as u32,
                ahead_of_control: s % 2 == 0,
            });
            for &n in &nodes {
                assert!(
                    w.run_until_pred(120_000, |w| converged(w, &nodes)
                        && fully_connected(w, &nodes)),
                    "seed {seed}"
                );
                let id = submit(&mut w, n, &[1]);
                assert!(
                    w.run_until_pred(120_000, |w| result(w, n, id).is_some()),
                    "seed {seed}"
                );
            }
            w.set_stream_faults(StreamFaults::default());
            assert!(
                w.run_until_pred(120_000, |w| converged(w, &nodes)
                    && fully_connected(w, &nodes)),
                "seed {seed}"
            );
            if players < 8 {
                let late = w.add_client_with(client_opts(), cfg);
                join(&mut w, late);
                nodes.push(late);
                assert!(
                    w.run_until_pred(120_000, |w| converged(w, &nodes)
                        && fully_connected(w, &nodes)),
                    "seed {seed}: late joiner"
                );
            }
        }
    }
}
