//! Test 8: messages from an older term are refused (plan §5.3 step 4).
//!
//! After a migration to term 2, envelopes stamped with term 1 are injected
//! on real, authenticated links, as if a member that missed the migration
//! sent them. A control envelope with the current term goes through.

mod common;

use common::*;
use turnnet_core::config::SessionConfig;
use turnnet_core::ids::ActionId;
use turnnet_core::protocol::{
    PROTOCOL_MAJOR, PROTOCOL_MINOR, encode_envelope,
    pb::{self, envelope::Body},
};
use turnnet_core::session::{Diagnostic, LinkId, SessionState};
use turnnet_sim::{NodeId, SimWorld};

fn seeds(base: u64, players: u32) -> impl Iterator<Item = u64> {
    (0..4).map(move |s| base + u64::from(players) * 100 + s)
}

fn forged(w: &SimWorld, from: NodeId, term: u64, n: u8, body: Body) -> (Vec<u8>, Option<ActionId>) {
    let info = w.node(from).core.info().unwrap();
    let action = matches!(body, Body::ActionSubmit(_)).then(|| ActionId::from_bytes([n; 16]));
    let mut message_id = vec![0xEE; 16];
    message_id[0] = n;
    let env = pb::Envelope {
        protocol_major: PROTOCOL_MAJOR,
        protocol_minor: PROTOCOL_MINOR,
        session_id: info.session_id.as_bytes().to_vec(),
        term,
        message_id,
        sender_peer_id: info.my_peer_id.as_bytes().to_vec(),
        commit_index: Some(info.commit_index.get()),
        state_version: Some(info.state_version.get()),
        membership_epoch: Some(info.membership_epoch.get()),
        action_id: action.map(|a| a.as_bytes().to_vec()),
        body: Some(body),
    };
    let frame = encode_envelope(&env, &SessionConfig::default().frame_limits()).unwrap();
    (frame, action)
}

fn stale_seen(w: &SimWorld, n: NodeId, link: LinkId) -> bool {
    w.node(n).diagnostics.iter().any(|d| {
        matches!(d, Diagnostic::StaleTerm { link: l, remote_term: 1, local_term: 2 } if *l == link)
    })
}

fn submit_body(w: &SimWorld, n: NodeId) -> Body {
    let i = w.node(n).core.info().unwrap();
    Body::ActionSubmit(pb::ActionSubmit {
        action_payload: vec![1],
        expected_term: 1,
        expected_commit_index: i.commit_index.get(),
        expected_state_version: i.state_version.get(),
    })
}

#[test]
fn old_term_action_and_control_messages_are_refused() {
    for players in [3, 4, 8] {
        for seed in seeds(14_000, players) {
            let (mut w, nodes) = session_of(seed, players);
            let survivors = without(&nodes, &[nodes[0]]);
            w.kill(nodes[0]);
            let host = wait_new_host(&mut w, &survivors, nodes[0]);
            assert_eq!(term(&w, host), 2);
            let others = without(&survivors, &[host]);
            let (m, f) = (others[0], *others.last().unwrap());

            // An action stamped with term 1 reaches the new host: refused.
            let link = w.link_between(host, m).unwrap();
            let (frame, stale_id) = forged(&w, m, 1, 1, submit_body(&w, m));
            let before = counters(&w, host);
            w.inject(host, link, frame);
            w.run_for(2_000);
            assert!(stale_seen(&w, host, link), "seed {seed}");
            assert_eq!(times_committed(&w, host, stale_id.unwrap()), 0);
            assert_eq!(counters(&w, host), before);

            // The same action in the current term goes through (control).
            let (frame, ok_id) = forged(&w, m, 2, 2, submit_body(&w, m));
            w.inject(host, link, frame);
            w.run_for(2_000);
            assert_eq!(times_committed(&w, host, ok_id.unwrap()), 1);

            // A term-1 commit from the host's peer id reaches a follower:
            // refused before it is even decoded.
            let link = w.link_between(f, host).unwrap();
            let head = w.node(f).core.info().unwrap().commit_hash;
            let (frame, _) = forged(
                &w,
                host,
                1,
                3,
                Body::StateCommit(pb::StateCommit::default()),
            );
            w.inject(f, link, frame);
            w.run_for(500);
            assert!(stale_seen(&w, f, link));
            assert_eq!(w.node(f).core.info().unwrap().commit_hash, head);

            // A control message for term 1 (an old announcement) is refused
            // too; the follower keeps its host and term.
            if m != f {
                let link = w.link_between(f, m).unwrap();
                let info = w.node(m).core.info().unwrap();
                let base = pb::MigrationBase {
                    new_term: 1,
                    candidate_peer_id: info.my_peer_id.as_bytes().to_vec(),
                    base_commit_index: info.commit_index.get(),
                    base_commit_hash: info.commit_hash.as_bytes().to_vec(),
                    base_state_version: info.state_version.get(),
                    membership_epoch: info.membership_epoch.get(),
                };
                let (frame, _) = forged(
                    &w,
                    m,
                    1,
                    4,
                    Body::HostAnnounce(pb::HostAnnounce { base: Some(base) }),
                );
                w.inject(f, link, frame);
                w.run_for(500);
                assert!(stale_seen(&w, f, link));
                assert_eq!(w.node(f).core.current_host(), Some(pid(&w, host)));
                assert_eq!(term(&w, f), 2);
                assert_eq!(state(&w, f), SessionState::ConnectedClient);
            }
            wait_converged(&mut w, &survivors);
        }
    }
}
