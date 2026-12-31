//! Starting TurnNet in a page and joining a game.

use js_sys::{Array, Uint8Array};
use turnnet_core::config::{ClientOptions, PlayProfile};
use turnnet_core::invite::TurnNetInvite;
use turnnet_core::state::RepresentationKind;
use turnnet_core::visibility::{JoinOnlyPolicy, StateReplicationPolicy, TrustedFullReplication};
use turnnet_iroh::{
    InternetConfig, IrohRoute, Profile, RelayConfig, RuntimeConfig, TurnNetRuntime,
};
use wasm_bindgen::prelude::*;

use crate::error::{refuse, session_error, start_error};
use crate::json::hex;
use crate::names;
use crate::session::{MemberGame, Session};

/// Largest state a session may be set to carry (SCOPE-010).
const MAX_STATE_BYTES: usize = 16 * 1024 * 1024;
/// Largest action a member can send: a 64 KiB control message less its envelope.
const MAX_ACTION_BYTES: usize = 64 * 1024 - 512;
/// What a frame needs on top of the state it carries, as in the defaults.
const FRAME_OVERHEAD: usize = 64 * 1024;

/// The TurnNet version of this build.
#[wasm_bindgen(js_name = turnnetVersion)]
pub fn turnnet_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

fn parse_invite(bytes: &[u8]) -> Result<TurnNetInvite, JsValue> {
    TurnNetInvite::decode(bytes)
        .map_err(|e| refuse("InvalidInvite", &format!("invalid invite: {e}")))
}

/// What an invite says, without its secret: `[sessionId, inviteId, appId,
/// playProfile, hostDisplayMetadata, protocolMajor]`.
#[wasm_bindgen(js_name = decodeInvite)]
pub fn decode_invite(invite: &[u8]) -> Result<Array, JsValue> {
    let i = parse_invite(invite)?;
    Ok([
        JsValue::from(hex(i.session_id.as_bytes())),
        hex(i.invite_id.as_bytes()).into(),
        Uint8Array::from(&i.app_id[..]).into(),
        names::play_profile(i.play_profile).into(),
        Uint8Array::from(&i.host_display_metadata[..]).into(),
        i.protocol_major.into(),
    ]
    .into_iter()
    .collect())
}

/// One TurnNet device in this page.
#[wasm_bindgen]
#[derive(Debug)]
pub struct Runtime(TurnNetRuntime);

#[wasm_bindgen]
impl Runtime {
    /// Starts TurnNet. `relays` are the game's relay URLs, or only `"n0"`
    /// for Iroh's free public relays (development only, NET-009). The limits
    /// default to 1 MiB and 65,024 bytes.
    ///
    /// `profile`, `bind` and `relay_root_certs` exist so that a page asking
    /// for what a browser cannot do is told so (P-6): any profile but
    /// `INTERNET`, a bind address and private certificates are refused with
    /// `NotInBrowser`.
    pub async fn start(
        relays: Vec<String>,
        max_state_bytes: Option<f64>,
        max_action_bytes: Option<f64>,
        profile: Option<String>,
        bind: Option<String>,
        relay_root_certs: Option<Vec<Uint8Array>>,
    ) -> Result<Runtime, JsValue> {
        let relays = if relays == ["n0"] {
            RelayConfig::IrohPublic
        } else {
            RelayConfig::Custom(relays)
        };
        let mut internet = InternetConfig::new(relays);
        internet.relay_root_certs = relay_root_certs
            .unwrap_or_default()
            .iter()
            .map(Uint8Array::to_vec)
            .collect();
        let profile = match profile.as_deref() {
            None | Some("INTERNET") => Profile::Internet(internet),
            Some("LOCAL_LAN") => Profile::LocalLan,
            Some("SAME_ROOM_AUTO") => {
                return Err(refuse(
                    "NotInBrowser",
                    "not possible in a browser: same-room play",
                ));
            }
            Some(_) => return Err(refuse("InvalidOptions", "unknown play profile")),
        };
        let mut config = RuntimeConfig::for_profile(profile);
        config.bind = bind
            .map(|b| b.parse())
            .transpose()
            .map_err(|_| refuse("BadBindAddress", "invalid bind address"))?;
        if let Some(n) = max_state_bytes {
            let n = limit(n, MAX_STATE_BYTES, "maxStateBytes")?;
            config.session.max_state_payload = n;
            config.session.max_frame_bytes = config.session.max_frame_bytes.max(n + FRAME_OVERHEAD);
        }
        if let Some(n) = max_action_bytes {
            config.session.max_action_payload = limit(n, MAX_ACTION_BYTES, "maxActionBytes")?;
        }
        TurnNetRuntime::start(config)
            .await
            .map(Runtime)
            .map_err(start_error)
    }

    /// Joins by invite. The outcome comes as a `SessionJoined` or
    /// `JoinRejected` event. `policy_id` and `private_views` name the game's
    /// replication policy; no id means trusted full replication.
    #[wasm_bindgen(js_name = joinInvite)]
    pub async fn join_invite(
        &self,
        app_id: Vec<u8>,
        display_metadata: Vec<u8>,
        invite: Vec<u8>,
        policy_id: Option<u32>,
        private_views: bool,
    ) -> Result<Session, JsValue> {
        let invite = parse_invite(&invite)?;
        let opts = ClientOptions {
            app_id,
            display_metadata,
            play_profile: PlayProfile::Internet,
        };
        self.0
            .join_invite(
                opts,
                invite,
                Box::new(MemberGame),
                policy(policy_id, private_views),
            )
            .await
            .map(Session::new)
            .map_err(session_error)
    }

    /// Comes back to a game from a saved seat (a recovery blob), with the
    /// policy it was joined with. The session starts out `Reconnecting`.
    pub async fn restore(
        &self,
        blob: &[u8],
        policy_id: Option<u32>,
        private_views: bool,
    ) -> Result<Session, JsValue> {
        self.0
            .restore(blob, Box::new(MemberGame), policy(policy_id, private_views))
            .await
            .map(Session::new)
            .map_err(session_error)
    }

    /// Whether this device has reached a relay yet. While it stays false the
    /// player is offline for TurnNet.
    #[wasm_bindgen(js_name = relayReady)]
    pub fn relay_ready(&self) -> bool {
        IrohRoute::from_descriptor(&self.0.local_route()).is_ok_and(|r| r.relay_url.is_some())
    }

    /// Whether the connection to a relay stands at this moment.
    #[wasm_bindgen(js_name = relayConnected)]
    pub fn relay_connected(&self) -> bool {
        self.0.relay_connected()
    }

    /// The page's network may have changed.
    #[wasm_bindgen(js_name = networkChanged)]
    pub async fn network_changed(&self) {
        self.0.network_changed().await;
    }

    /// Stops TurnNet in this page. A session still running stops too,
    /// without leaving the game: the others see this player drop out.
    pub async fn shutdown(self) {
        self.0.shutdown().await;
    }
}

/// The game's policy as a member needs it: only its id and kind (P-2).
fn policy(id: Option<u32>, private_views: bool) -> Box<dyn StateReplicationPolicy + Send> {
    match id {
        None => Box::new(TrustedFullReplication),
        Some(policy_id) => Box::new(JoinOnlyPolicy {
            policy_id,
            kind: if private_views {
                RepresentationKind::PublicPrivate
            } else {
                RepresentationKind::Full
            },
        }),
    }
}

/// A whole number of bytes from 1 to `max`.
fn limit(n: f64, max: usize, what: &str) -> Result<usize, JsValue> {
    if n.fract() == 0.0 && n >= 1.0 && n <= max as f64 {
        return Ok(n as usize);
    }
    Err(refuse(
        "InvalidOptions",
        &format!("{what} must be a whole number from 1 to {max}"),
    ))
}
