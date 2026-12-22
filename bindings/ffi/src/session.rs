//! The runtime and session objects Kotlin holds (plan P-2).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex as StdMutex};

use tokio::sync::{Mutex, RwLock, mpsc, watch};
use turnnet_core::config::{
    ClientOptions as CoreClient, CreateSessionOptions, PlayProfile as CorePlayProfile,
};
use turnnet_core::ids::{ActionId, InviteId, PeerId};
use turnnet_core::invite::{InviteOptions, TurnNetInvite};
use turnnet_core::session::{self as cs, Command, DiscoveryFilter};
use turnnet_iroh::{
    InternetConfig, Profile, RelayConfig, RuntimeConfig, SessionControl, SessionDiagnostics,
    SessionEvents, SessionHandle,
};

use crate::callbacks::{FailureSink, ForeignGame, GameCallbacks, ReplicationPolicy, policy_box};
use crate::error::TurnNetError;
use crate::types::{
    ClientOptions, CreateOptions, Diagnostic, InviteSettings, Lifecycle, NetworkProfile,
    PlayProfile, Relays, RuntimeSettings, SessionEvent, Snapshot, hex, parse_id16,
};

/// Runs `f` on the bindings' Tokio runtime (plan P-3) and waits for it from
/// whatever executor polls this future (Kotlin's coroutines).
pub(crate) async fn on_rt<F, T>(f: F) -> T
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    match crate::runtime().spawn(f).await {
        Ok(t) => t,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

fn runtime_config(s: RuntimeSettings) -> Result<RuntimeConfig, TurnNetError> {
    let profile = match s.profile {
        NetworkProfile::LocalLan => Profile::LocalLan,
        NetworkProfile::Internet {
            relays,
            invite_ready_timeout_ms,
            relay_root_certs,
        } => Profile::Internet(InternetConfig {
            relays: match relays {
                Relays::IrohPublic => RelayConfig::IrohPublic,
                Relays::Custom { urls } => RelayConfig::Custom(urls),
            },
            invite_ready_timeout_ms,
            relay_root_certs,
        }),
    };
    let mut cfg = RuntimeConfig::for_profile(profile);
    if let Some(b) = s.bind {
        cfg.bind = Some(b.parse().map_err(|_| TurnNetError::BadBindAddress)?);
    }
    if let Some(sess) = &s.session {
        cfg.session = sess.into();
    }
    Ok(cfg)
}

/// Starts a runtime: binds its endpoint and returns without waiting for any
/// Internet readiness (IROH-011).
#[uniffi::export]
pub async fn start_runtime(settings: RuntimeSettings) -> Result<Arc<NativeRuntime>, TurnNetError> {
    let cfg = runtime_config(settings)?;
    on_rt(async move { NativeRuntime::start_config(cfg).await }).await
}

/// One TurnNet runtime: one endpoint, at most one session at a time.
#[derive(Debug, uniffi::Object)]
pub struct NativeRuntime {
    inner: Arc<RwLock<Option<turnnet_iroh::TurnNetRuntime>>>,
    profile: CorePlayProfile,
    endpoint_id: String,
    platform_identity: Option<String>,
}

impl NativeRuntime {
    /// Starts a runtime from a full configuration. Runs on the bindings' runtime.
    pub(crate) async fn start_config(cfg: RuntimeConfig) -> Result<Arc<Self>, TurnNetError> {
        let rt = turnnet_iroh::TurnNetRuntime::start(cfg).await?;
        let profile = rt.profile().play_profile();
        let endpoint_id = rt.endpoint_id().to_string();
        let platform_identity = rt.platform_identity().map(|i| hex(&i));
        Ok(Arc::new(NativeRuntime {
            inner: Arc::new(RwLock::new(Some(rt))),
            profile,
            endpoint_id,
            platform_identity,
        }))
    }
}

type Game = Arc<dyn GameCallbacks>;
type Policy = Option<Arc<dyn ReplicationPolicy>>;

impl NativeRuntime {
    /// Runs a session start on the runtime with the session's failure sink.
    async fn start_with<F, Fut>(&self, f: F) -> Result<Arc<NativeSession>, TurnNetError>
    where
        F: FnOnce(
                tokio::sync::OwnedRwLockReadGuard<Option<turnnet_iroh::TurnNetRuntime>>,
                FailureSink,
            ) -> Fut
            + Send
            + 'static,
        Fut: Future<Output = Result<SessionHandle, TurnNetError>> + Send,
    {
        let inner = self.inner.clone();
        on_rt(async move {
            let guard = inner.read_owned().await;
            if guard.is_none() {
                return Err(TurnNetError::ShutDown);
            }
            let (tx, rx) = mpsc::unbounded_channel();
            let handle = f(guard, tx).await?;
            Ok(Arc::new(NativeSession::new(handle, rx)))
        })
        .await
    }
}

fn game_box(game: Game, failures: &FailureSink) -> Box<ForeignGame> {
    Box::new(ForeignGame {
        inner: game,
        failures: failures.clone(),
    })
}

fn client(profile: CorePlayProfile, o: ClientOptions) -> CoreClient {
    CoreClient {
        play_profile: profile,
        app_id: o.app_id,
        display_metadata: o.display_metadata,
    }
}

#[uniffi::export]
impl NativeRuntime {
    /// This runtime's transport identity (the Iroh endpoint id), not a peer id.
    pub fn endpoint_id(&self) -> String {
        self.endpoint_id.clone()
    }

    pub fn play_profile(&self) -> PlayProfile {
        self.profile.into()
    }

    /// Same room: the 16-byte identity the platform adapter advertises, as
    /// hex. `None` in the other profiles.
    pub fn platform_identity(&self) -> Option<String> {
        self.platform_identity.clone()
    }

    /// Whether a session holds this runtime.
    pub async fn has_session(&self) -> bool {
        self.inner
            .read()
            .await
            .as_ref()
            .is_some_and(|r| r.has_session())
    }

    /// Hosts a new session. `policy`: `None` for trusted full replication.
    pub async fn create_session(
        &self,
        options: CreateOptions,
        game: Game,
        policy: Policy,
    ) -> Result<Arc<NativeSession>, TurnNetError> {
        let profile = self.profile;
        self.start_with(move |rt, failures| async move {
            let rt = rt.as_ref().ok_or(TurnNetError::ShutDown)?;
            let opts = CreateSessionOptions {
                play_profile: profile,
                max_players: options.max_players,
                initial_game_state: options.initial_game_state,
                join_policy: options.join_policy.into(),
                app_id: options.app_id,
                display_metadata: options.display_metadata,
            };
            let policy = policy_box(policy, &failures);
            Ok(rt
                .create_session(opts, game_box(game, &failures), policy)
                .await?)
        })
        .await
    }

    /// Joins the session an encoded invite points at. The result arrives as
    /// `SessionJoined` or `JoinRejected`.
    pub async fn join_invite(
        &self,
        options: ClientOptions,
        invite: Vec<u8>,
        game: Game,
        policy: Policy,
    ) -> Result<Arc<NativeSession>, TurnNetError> {
        let invite = TurnNetInvite::decode(&invite).map_err(|e| TurnNetError::InvalidInvite {
            reason: e.to_string(),
        })?;
        let profile = self.profile;
        self.start_with(move |rt, failures| async move {
            let rt = rt.as_ref().ok_or(TurnNetError::ShutDown)?;
            let policy = policy_box(policy, &failures);
            Ok(rt
                .join_invite(
                    client(profile, options),
                    invite,
                    game_box(game, &failures),
                    policy,
                )
                .await?)
        })
        .await
    }

    /// An idle session, for discovery (`startDiscovery`) and `joinDiscovered`.
    pub async fn idle_session(
        &self,
        options: ClientOptions,
        game: Game,
        policy: Policy,
    ) -> Result<Arc<NativeSession>, TurnNetError> {
        let profile = self.profile;
        self.start_with(move |rt, failures| async move {
            let rt = rt.as_ref().ok_or(TurnNetError::ShutDown)?;
            let policy = policy_box(policy, &failures);
            Ok(rt
                .idle_session(client(profile, options), game_box(game, &failures), policy)
                .await?)
        })
        .await
    }

    /// Restores a session from a recovery blob after a restart.
    pub async fn restore(
        &self,
        blob: Vec<u8>,
        game: Game,
        policy: Policy,
    ) -> Result<Arc<NativeSession>, TurnNetError> {
        self.start_with(move |rt, failures| async move {
            let rt = rt.as_ref().ok_or(TurnNetError::ShutDown)?;
            let policy = policy_box(policy, &failures);
            Ok(rt.restore(&blob, game_box(game, &failures), policy).await?)
        })
        .await
    }

    /// Tells the runtime the device's network may have changed (plan P-4):
    /// call it from the platform's network callback. Harmless when nothing
    /// changed or after `shutdown`.
    pub async fn network_changed(&self) {
        let inner = self.inner.clone();
        on_rt(async move {
            if let Some(rt) = inner.read().await.as_ref() {
                rt.network_changed().await;
            }
        })
        .await;
    }

    /// Closes every connection and the endpoint; running sessions stop.
    /// Later calls fail with `ShutDown`. Idempotent.
    pub async fn shutdown(&self) {
        let inner = self.inner.clone();
        on_rt(async move {
            let rt = inner.write().await.take();
            if let Some(rt) = rt {
                rt.shutdown().await;
            }
        })
        .await;
    }
}

/// An event or a diagnostic with its number in its stream (1, 2, ...).
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Record)]
pub struct Sequenced {
    pub seq: u64,
    pub item: SequencedItem,
}

#[derive(Clone, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum SequencedItem {
    Event(SessionEvent),
    Diagnostic(Diagnostic),
}

/// The result of waiting for the next event or diagnostic.
#[derive(Clone, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum NextItem {
    Item {
        value: Sequenced,
    },
    /// Nothing came within the timeout.
    TimedOut,
    /// The session has stopped and every item was read.
    Stopped,
}

/// `f`, or `None` after `timeout_ms`. Runs on the bindings' runtime.
async fn wait<T>(timeout_ms: Option<u64>, f: impl Future<Output = T>) -> Option<T> {
    match timeout_ms {
        None => Some(f.await),
        Some(ms) => tokio::time::timeout(std::time::Duration::from_millis(ms), f)
            .await
            .ok(),
    }
}

/// A stream whose last item is kept until the reader has seen it, so a
/// cancelled read across the FFI can be repeated without loss.
#[derive(Debug)]
struct Redeliver<S, T> {
    source: S,
    last: Option<Sequenced>,
    seq: u64,
    _item: std::marker::PhantomData<T>,
}

impl<S, T> Redeliver<S, T> {
    fn new(source: S) -> Self {
        Self {
            source,
            last: None,
            seq: 0,
            _item: std::marker::PhantomData,
        }
    }

    /// The last item again, if the reader has not seen it (`after` is older).
    fn again(&self, after: u64) -> Option<Sequenced> {
        self.last.as_ref().filter(|l| l.seq > after).cloned()
    }

    fn deliver(&mut self, item: SequencedItem) -> Sequenced {
        self.seq += 1;
        let s = Sequenced {
            seq: self.seq,
            item,
        };
        self.last = Some(s.clone());
        s
    }
}

/// A running session. Commands return at once; results arrive as events.
#[derive(Debug, uniffi::Object)]
pub struct NativeSession {
    control: SessionControl,
    events: Mutex<Redeliver<SessionEvents, SessionEvent>>,
    diagnostics:
        Mutex<Redeliver<(SessionDiagnostics, mpsc::UnboundedReceiver<Diagnostic>), Diagnostic>>,
    snapshots: Mutex<watch::Receiver<turnnet_iroh::Snapshot>>,
    /// The latest `SessionDiscovered` of each session, for `joinDiscovered`.
    discovered: StdMutex<HashMap<String, cs::DiscoveredSession>>,
}

impl NativeSession {
    fn new(handle: SessionHandle, failures: mpsc::UnboundedReceiver<Diagnostic>) -> Self {
        let (control, events, diags) = handle.into_parts();
        let mut snapshots = control.watch_snapshot();
        snapshots.mark_changed();
        Self {
            control,
            events: Mutex::new(Redeliver::new(events)),
            diagnostics: Mutex::new(Redeliver::new((diags, failures))),
            snapshots: Mutex::new(snapshots),
            discovered: StdMutex::new(HashMap::new()),
        }
    }

    fn command(&self, c: Command) -> Result<(), TurnNetError> {
        Ok(self.control.command(c)?)
    }

    fn convert_event(&self, e: &cs::SessionEvent) -> SessionEvent {
        let mut d = self.discovered.lock().unwrap_or_else(|p| p.into_inner());
        match e {
            cs::SessionEvent::SessionDiscovered(s) => {
                d.insert(hex(s.session_id.as_bytes()), s.clone());
            }
            cs::SessionEvent::SessionLost { session_id } => {
                d.remove(&hex(session_id.as_bytes()));
            }
            _ => {}
        }
        e.into()
    }
}

#[uniffi::export]
impl NativeSession {
    /// The session as of the driver's last step.
    pub fn snapshot(&self) -> Snapshot {
        (&self.control.snapshot()).into()
    }

    /// The next changed snapshot: the current one on the first call, then
    /// each change (changes in between collapse into the latest). `None`
    /// once the session has stopped. For one collector at a time.
    pub async fn next_snapshot(&self) -> Option<Snapshot> {
        let mut rx = self.snapshots.lock().await;
        rx.changed().await.ok()?;
        let s = rx.borrow_and_update();
        Some((&*s).into())
    }

    /// The event after number `after` (0 for the first), in order, with its
    /// number; waits at most `timeout_ms` (`None`: until one comes).
    /// `Stopped` once the session has stopped and every event was read.
    ///
    /// Safe to cancel: an event goes out again until a later call names it
    /// in `after`, so a read cancelled on its way across the FFI loses
    /// nothing (M22 finding). Use the timeout here rather than a Kotlin
    /// `withTimeout`, which may drop a value that arrives as it fires.
    pub async fn next_event(self: Arc<Self>, after: u64, timeout_ms: Option<u64>) -> NextItem {
        on_rt(async move {
            let mut g = self.events.lock().await;
            if let Some(e) = g.again(after) {
                return NextItem::Item { value: e };
            }
            match wait(timeout_ms, g.source.next()).await {
                None => NextItem::TimedOut,
                Some(None) => NextItem::Stopped,
                Some(Some(e)) => {
                    let e = self.convert_event(&e);
                    NextItem::Item {
                        value: g.deliver(SequencedItem::Event(e)),
                    }
                }
            }
        })
        .await
    }

    /// The diagnostic after number `after` (the runtime's, or a contained
    /// callback failure), as `nextEvent`.
    pub async fn next_diagnostic(self: Arc<Self>, after: u64, timeout_ms: Option<u64>) -> NextItem {
        on_rt(async move {
            let mut g = self.diagnostics.lock().await;
            if let Some(d) = g.again(after) {
                return NextItem::Item { value: d };
            }
            let (runtime, failures) = &mut g.source;
            let next = async {
                tokio::select! {
                    biased;
                    Some(f) = failures.recv() => Some(f),
                    d = runtime.next() => match d {
                        Some(d) => Some((&d).into()),
                        None => failures.try_recv().ok(),
                    },
                }
            };
            match wait(timeout_ms, next).await {
                None => NextItem::TimedOut,
                Some(None) => NextItem::Stopped,
                Some(Some(d)) => NextItem::Item {
                    value: g.deliver(SequencedItem::Diagnostic(d)),
                },
            }
        })
        .await
    }

    pub fn start_discovery(&self, app_id: Option<Vec<u8>>) -> Result<(), TurnNetError> {
        self.command(Command::StartDiscovery(DiscoveryFilter { app_id }))
    }

    pub fn stop_discovery(&self) -> Result<(), TurnNetError> {
        self.command(Command::StopDiscovery)
    }

    /// Joins a session a `SessionDiscovered` event reported.
    pub fn join_discovered(&self, session_id: String) -> Result<(), TurnNetError> {
        let s = self
            .discovered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&session_id.to_ascii_lowercase())
            .cloned()
            .ok_or(TurnNetError::UnknownSession)?;
        self.command(Command::JoinDiscovered(s))
    }

    /// Host only: allow or refuse new players.
    pub fn set_joinable(&self, joinable: bool) -> Result<(), TurnNetError> {
        self.command(Command::SetJoinable(joinable))
    }

    /// Host only: the invite arrives as `InviteCreated`.
    pub fn create_invite(&self, settings: InviteSettings) -> Result<(), TurnNetError> {
        self.command(Command::CreateInvite(InviteOptions {
            ttl_ms: settings.ttl_ms,
            max_uses: settings.max_uses,
        }))
    }

    pub fn revoke_invite(&self, invite_id: String) -> Result<(), TurnNetError> {
        let id = InviteId::from_bytes(parse_id16(&invite_id)?);
        self.command(Command::RevokeInvite(id))
    }

    /// Sends a game action to the host. `action_id`: `None` lets TurnNet pick
    /// one (reported in `ActionSubmitted`); give one to retry the same action.
    pub fn submit_action(
        &self,
        payload: Vec<u8>,
        action_id: Option<String>,
    ) -> Result<(), TurnNetError> {
        let action_id = match action_id {
            Some(a) => Some(ActionId::from_bytes(parse_id16(&a)?)),
            None => None,
        };
        self.command(Command::SubmitAction { payload, action_id })
    }

    /// Host only: remove a member.
    pub fn remove_peer(&self, peer_id: String) -> Result<(), TurnNetError> {
        let id = PeerId::from_bytes(parse_id16(&peer_id)?);
        self.command(Command::RemovePeer(id))
    }

    /// Leaves gracefully; a host first hands authority to the next member.
    pub fn leave(&self) -> Result<(), TurnNetError> {
        self.command(Command::Leave)
    }

    /// Host only: ends the session for everyone.
    pub fn end(&self) -> Result<(), TurnNetError> {
        self.command(Command::End)
    }

    pub fn set_lifecycle(&self, lifecycle: Lifecycle) -> Result<(), TurnNetError> {
        self.command(Command::SetLifecycle(lifecycle.into()))
    }

    /// The recovery blob to store for a restart; `None` before joining.
    pub async fn export_recovery_blob(&self) -> Result<Option<Vec<u8>>, TurnNetError> {
        Ok(self.control.export_recovery_blob().await?)
    }

    /// The host's resume blob (RES-001); `None` unless this device is host.
    pub async fn export_resume_blob(&self) -> Result<Option<Vec<u8>>, TurnNetError> {
        Ok(self.control.export_resume_blob().await?)
    }

    pub fn is_stopped(&self) -> bool {
        self.control.is_stopped()
    }

    /// Waits until the session's driver stops.
    pub async fn wait_stopped(&self) {
        self.control.stopped().await;
    }

    /// Stops like a process death (no goodbye) and waits for the driver.
    pub async fn abort(&self) {
        self.control.abort().await;
    }
}
