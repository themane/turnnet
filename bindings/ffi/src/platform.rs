//! The platform link seam for Kotlin (plan P-6, Q-7 (a)): a same-room
//! runtime whose links a Kotlin adapter supplies (Nearby, Wi-Fi Aware). The
//! Rust driver runs the session; Kotlin moves bytes.

use std::sync::Arc;

use turnnet_core::routes::TransportKind;
use turnnet_iroh::platform::IDENTITY_LEN;
use turnnet_iroh::{
    PlatformLinks, PlatformSink, PlatformTransport, Presence, Profile, RuntimeConfig,
};

use crate::error::{CallbackError, TurnNetError};
use crate::session::{NativeRuntime, on_rt};
use crate::types::SessionSettings;

/// Which platform transport the adapter is (the kind routes name).
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum SameRoomKind {
    Nearby,
    WifiAware,
}

/// What the adapter should advertise and scan for (plan P-8).
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Record)]
pub struct PlatformPresence {
    /// This device hosts a session that others may find.
    pub advertise_session: bool,
    /// The app looks for sessions.
    pub discover: bool,
    /// This device is in a session: keep advertising its identity.
    pub in_session: bool,
}

/// A platform adapter written in Kotlin. TurnNet calls it on its own
/// threads: every method must return quickly (queue the work). Throwing is
/// contained: a failed `send` drops the link, other failures are ignored.
#[uniffi::export(with_foreign)]
pub trait PlatformAdapter: Send + Sync {
    /// Once, at start: this runtime's 16-byte identity (put it in
    /// advertisements and connection requests) and where to report.
    fn start(&self, identity: Vec<u8>, events: Arc<PlatformEvents>) -> Result<(), CallbackError>;
    /// This device's dialing hints (at most 256 bytes; may be empty).
    fn local_address(&self) -> Result<Vec<u8>, CallbackError>;
    fn presence(&self, presence: PlatformPresence) -> Result<(), CallbackError>;
    /// Opens link `link` to the device advertising `identity`; report
    /// `linkOpened(link)` or `connectFailed(link)`.
    fn connect(&self, link: u64, identity: Vec<u8>, address: Vec<u8>) -> Result<(), CallbackError>;
    /// Sends bytes on a link, in order. `false`: the link is gone or full.
    fn send(&self, link: u64, bytes: Vec<u8>) -> Result<bool, CallbackError>;
    /// Sends one whole state frame on its own stream (16-byte transfer id).
    fn send_stream(
        &self,
        link: u64,
        transfer_id: Vec<u8>,
        bytes: Vec<u8>,
    ) -> Result<bool, CallbackError>;
    /// Closes a link after what was sent on it went out.
    fn close(&self, link: u64) -> Result<(), CallbackError>;
    /// The runtime shut down: stop everything.
    fn stop(&self) -> Result<(), CallbackError>;
}

/// Where the Kotlin adapter reports. Every call only queues; any thread.
#[derive(Debug, uniffi::Object)]
pub struct PlatformEvents {
    sink: PlatformSink,
}

fn id16(v: &[u8]) -> Option<[u8; IDENTITY_LEN]> {
    v.try_into().ok()
}

#[uniffi::export]
impl PlatformEvents {
    pub fn link_opened(&self, link: u64) {
        self.sink.link_opened(link);
    }

    pub fn connect_failed(&self, link: u64) {
        self.sink.connect_failed(link);
    }

    /// A remote device opened a link; returns the number to use for it.
    pub fn incoming(&self) -> u64 {
        self.sink.incoming()
    }

    pub fn received(&self, link: u64, bytes: Vec<u8>) {
        self.sink.received(link, bytes);
    }

    /// A whole state stream; ignored unless `transfer_id` has 16 bytes.
    pub fn stream_received(&self, link: u64, transfer_id: Vec<u8>, bytes: Vec<u8>) {
        if let Some(id) = id16(&transfer_id) {
            self.sink.stream_received(link, id, bytes);
        }
    }

    /// `failed`: lost, rather than closed by the remote.
    pub fn link_closed(&self, link: u64, failed: bool) {
        self.sink.link_closed(link, failed);
    }

    /// Ignored unless `identity` has 16 bytes.
    pub fn endpoint_found(&self, identity: Vec<u8>, address: Vec<u8>) {
        if let Some(id) = id16(&identity) {
            self.sink.endpoint_found(id, address);
        }
    }

    pub fn endpoint_lost(&self, identity: Vec<u8>, address: Vec<u8>) {
        if let Some(id) = id16(&identity) {
            self.sink.endpoint_lost(id, address);
        }
    }

    pub fn local_address_changed(&self) {
        self.sink.local_address_changed();
    }
}

/// The Rust `PlatformTransport` over the Kotlin adapter.
struct ForeignAdapter(Arc<dyn PlatformAdapter>);

impl PlatformTransport for ForeignAdapter {
    fn start(&self, identity: [u8; IDENTITY_LEN], sink: PlatformSink) {
        let _ = self
            .0
            .start(identity.to_vec(), Arc::new(PlatformEvents { sink }));
    }

    fn local_address(&self) -> Vec<u8> {
        self.0.local_address().unwrap_or_default()
    }

    fn presence(&self, p: Presence) {
        let _ = self.0.presence(PlatformPresence {
            advertise_session: p.advertise_session,
            discover: p.discover,
            in_session: p.in_session,
        });
    }

    fn connect(&self, link: u64, identity: [u8; IDENTITY_LEN], address: Vec<u8>) {
        if self.0.connect(link, identity.to_vec(), address).is_err() {
            // The adapter could not even try: the hub's dial times out.
        }
    }

    fn send(&self, link: u64, bytes: Vec<u8>) -> bool {
        self.0.send(link, bytes).unwrap_or(false)
    }

    fn send_stream(&self, link: u64, transfer_id: [u8; 16], bytes: Vec<u8>) -> bool {
        self.0
            .send_stream(link, transfer_id.to_vec(), bytes)
            .unwrap_or(false)
    }

    fn close(&self, link: u64) {
        let _ = self.0.close(link);
    }

    fn stop(&self) {
        let _ = self.0.stop();
    }
}

/// Starts a same-room runtime (`PlayProfile::SameRoom`) whose links
/// `adapter` supplies. `session`: `None` for the profile's defaults.
/// `connect_timeout_ms`: how long a link may take to open (`None`: 20 s).
#[uniffi::export]
pub async fn start_same_room_runtime(
    kind: SameRoomKind,
    adapter: Arc<dyn PlatformAdapter>,
    session: Option<SessionSettings>,
    connect_timeout_ms: Option<u64>,
) -> Result<Arc<NativeRuntime>, TurnNetError> {
    let kind = match kind {
        SameRoomKind::Nearby => TransportKind::Nearby,
        SameRoomKind::WifiAware => TransportKind::WifiAware,
    };
    let mut links = PlatformLinks::new(Arc::new(ForeignAdapter(adapter)), kind);
    if let Some(ms) = connect_timeout_ms {
        links.connect_timeout = std::time::Duration::from_millis(ms);
    }
    let mut cfg = RuntimeConfig::for_profile(Profile::SameRoom(links));
    if let Some(s) = &session {
        cfg.session = s.into();
    }
    on_rt(async move { NativeRuntime::start_config(cfg).await }).await
}
