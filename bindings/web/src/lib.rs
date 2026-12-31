//! TurnNet V2 for browser players (Decisions PLAT-002; web plan M34).
//!
//! The raw surface the TypeScript SDK wraps in M35: this crate runs the
//! `turnnet-iroh` runtime in a page and exposes what a joining player needs.
//! A page never hosts, so there is no `create_session` and no game-rule
//! callback (P-2, P-3). Events and diagnostics are still plain text here;
//! M35 gives them types.
//!
//! On every target but the browser this crate is empty.
#![cfg(target_family = "wasm")]

mod error;
mod session;

use js_sys::Uint8Array;
use turnnet_core::config::{ClientOptions, PlayProfile};
use turnnet_core::invite::TurnNetInvite;
use turnnet_core::visibility::TrustedFullReplication;
use turnnet_iroh::{
    InternetConfig, IrohRoute, Profile, RelayConfig, RuntimeConfig, TurnNetRuntime,
};
use wasm_bindgen::prelude::*;

pub use session::Session;

use error::{refuse, session_error, start_error};

/// The TurnNet version of this build.
#[wasm_bindgen(js_name = turnnetVersion)]
pub fn turnnet_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// One TurnNet device in this page.
#[wasm_bindgen]
#[derive(Debug)]
pub struct Runtime(TurnNetRuntime);

#[wasm_bindgen]
impl Runtime {
    /// Starts TurnNet. `relays` are the game's relay URLs, or only `"n0"`
    /// for Iroh's free public relays (development only, NET-009).
    ///
    /// `profile`, `bind` and `relay_root_certs` exist so that a page asking
    /// for what a browser cannot do is told so (P-6): any profile but
    /// `INTERNET`, a bind address and private certificates are refused with
    /// `NotInBrowser`.
    pub async fn start(
        relays: Vec<String>,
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
        TurnNetRuntime::start(config)
            .await
            .map(Runtime)
            .map_err(start_error)
    }

    /// Joins by invite. The outcome comes as a `SessionJoined` or
    /// `JoinRejected` event.
    #[wasm_bindgen(js_name = joinInvite)]
    pub async fn join_invite(&self, app_id: Vec<u8>, invite: Vec<u8>) -> Result<Session, JsValue> {
        let invite = TurnNetInvite::decode(&invite)
            .map_err(|e| refuse("InvalidInvite", &format!("invalid invite: {e}")))?;
        let opts = ClientOptions {
            app_id,
            play_profile: PlayProfile::Internet,
            ..Default::default()
        };
        self.0
            .join_invite(
                opts,
                invite,
                Box::new(session::MemberGame),
                Box::new(TrustedFullReplication),
            )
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

    /// Stops TurnNet in this page. A session still running stops too,
    /// without leaving the game: the others see this player drop out.
    pub async fn shutdown(self) {
        self.0.shutdown().await;
    }
}
