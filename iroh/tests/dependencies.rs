//! M19, Spec §65 "no WebRTC/ICE/STUN/TURN in TurnNet" and §69 "No
//! WebRTC/ICE/STUN/TURN dependency remains" (Decisions MODE-003, NET-001).
//!
//! Reads the workspace `Cargo.lock`, which lists every crate any TurnNet
//! crate builds with, and fails on a crate of the WebRTC family. Iroh does
//! its own hole punching over QUIC and needs none of them.

use std::path::Path;

/// Crate families that would mean WebRTC, ICE, STUN or TURN: a crate named
/// exactly this, or this followed by `-` or `_` (so `turnnet-core` is fine).
const FORBIDDEN: &[&str] = &[
    "webrtc",
    "str0m",
    "rtc",
    "ice",
    "stun",
    "turn",
    "datachannel",
    "libdatachannel",
    "libnice",
    "rustun",
];

fn forbidden(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("webrtc")
        || FORBIDDEN
            .iter()
            .any(|f| n == *f || n.starts_with(&format!("{f}-")) || n.starts_with(&format!("{f}_")))
}

fn locked_crates() -> Vec<String> {
    let lock = Path::new(env!("CARGO_MANIFEST_DIR")).join("../Cargo.lock");
    let text = std::fs::read_to_string(&lock).expect("the workspace Cargo.lock");
    text.lines()
        .filter_map(|l| l.strip_prefix("name = \""))
        .filter_map(|l| l.strip_suffix('"'))
        .map(str::to_string)
        .collect()
}

#[test]
fn no_webrtc_ice_stun_or_turn_crate_is_built() {
    let crates = locked_crates();
    assert!(
        crates.len() > 100,
        "read {} crates: not the real lock",
        crates.len()
    );
    assert!(crates.iter().any(|c| c == "iroh"), "Iroh is in the lock");
    let bad: Vec<_> = crates.iter().filter(|c| forbidden(c)).collect();
    assert!(
        bad.is_empty(),
        "WebRTC-family crates in Cargo.lock: {bad:?}"
    );
}

/// The check itself: it catches the real crate names and spares ours.
#[test]
fn the_check_knows_the_webrtc_family() {
    for name in [
        "webrtc",
        "webrtc-ice",
        "webrtc-dtls",
        "async-webrtc",
        "str0m",
        "stun",
        "stun-rs",
        "stun_codec",
        "turn",
        "turn-server",
        "ice",
        "rtc",
        "datachannel",
        "libnice",
    ] {
        assert!(forbidden(name), "{name} should be refused");
    }
    for name in [
        "turnnet-core",
        "turnnet-iroh",
        "iroh",
        "iroh-relay",
        "noq",
        "rustls",
        "icu_normalizer",
        "stunnel-like",
        "tokio",
    ] {
        assert!(!forbidden(name), "{name} should pass");
    }
}
