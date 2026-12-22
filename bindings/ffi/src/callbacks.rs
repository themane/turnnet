//! The game adapter and replication policy, implemented in Kotlin (plan P-2).
//!
//! The Rust driver calls them on its own thread, inside the core's step, so
//! they must be quick and must not block or call back into TurnNet. An
//! exception thrown in one never crashes the process: it is contained here
//! and reported as `Diagnostic::CallbackFailed`.

use std::sync::Arc;

use tokio::sync::mpsc;
use turnnet_core::game::{ActionOutcome, GameAdapter};
use turnnet_core::ids::{CommitIndex, PeerId, StateVersion};
use turnnet_core::session::SessionEvent as CoreEvent;
use turnnet_core::state::{RepresentationKind as CoreKind, StateRepresentation as CoreRep};
use turnnet_core::visibility::{
    CommitContext as CoreCtx, ReconstructError, StateReplicationPolicy, TrustedFullReplication,
};

use crate::error::CallbackError;
use crate::types::{
    ActionResult, CallbackName, CommitContext, Diagnostic, PeerRepresentation, RepresentationKind,
    StateRepresentation, peer_hex,
};

/// The game's rules, written by the app (GameAdapter, plan §4.4).
#[uniffi::export(with_foreign)]
pub trait GameCallbacks: Send + Sync {
    /// Runs only on the current host. Must be a pure function of its inputs.
    /// `actor` is the acting peer's id.
    fn validate_and_apply(
        &self,
        actor: String,
        action: Vec<u8>,
        state: Vec<u8>,
    ) -> Result<ActionResult, CallbackError>;

    /// Runs on every device after each commit becomes the head, with the
    /// representation this device holds.
    fn on_state_committed(
        &self,
        visible: StateRepresentation,
        state_version: u64,
        commit_index: u64,
    ) -> Result<(), CallbackError>;
}

/// A state replication policy written by the app (hidden information,
/// Spec §22–24). Its id and kind are fixed when the session starts.
#[uniffi::export(with_foreign)]
pub trait ReplicationPolicy: Send + Sync {
    /// The policy id every member must share. Not `1` (trusted full replication).
    fn policy_id(&self) -> u32;
    fn representation_kind(&self) -> RepresentationKind;
    /// What `peer` receives for the authoritative state `auth`.
    fn build_representation(
        &self,
        peer: String,
        auth: Vec<u8>,
        ctx: CommitContext,
    ) -> Result<PeerRepresentation, CallbackError>;
    /// Whether `peer` holds enough to become host.
    fn migration_capable(&self, peer: String, ctx: CommitContext) -> Result<bool, CallbackError>;
    /// The authoritative state rebuilt from `rep`, or `None` when it is not enough.
    fn reconstruct(
        &self,
        rep: StateRepresentation,
        ctx: CommitContext,
    ) -> Result<Option<Vec<u8>>, CallbackError>;
}

/// Where contained callback failures go (the session's diagnostics).
pub(crate) type FailureSink = mpsc::UnboundedSender<Diagnostic>;

fn report(sink: &FailureSink, callback: CallbackName, e: CallbackError) {
    let CallbackError::Failed { reason: message } = e;
    let _ = sink.send(Diagnostic::CallbackFailed { callback, message });
}

/// The Rust `GameAdapter` over the app's callbacks.
pub(crate) struct ForeignGame {
    pub(crate) inner: Arc<dyn GameCallbacks>,
    pub(crate) failures: FailureSink,
}

impl GameAdapter for ForeignGame {
    fn validate_and_apply(&mut self, actor: PeerId, action: &[u8], state: &[u8]) -> ActionOutcome {
        match self
            .inner
            .validate_and_apply(peer_hex(&actor), action.to_vec(), state.to_vec())
        {
            Ok(ActionResult::Accepted { new_state }) => ActionOutcome::Accepted {
                new_state,
                event: None,
            },
            Ok(ActionResult::Rejected { reason_code }) => ActionOutcome::Rejected { reason_code },
            Err(e) => {
                report(&self.failures, CallbackName::ValidateAndApply, e);
                ActionOutcome::Rejected { reason_code: 0 }
            }
        }
    }

    fn on_state_committed(&mut self, visible: &CoreRep, v: StateVersion, c: CommitIndex) {
        if let Err(e) = self
            .inner
            .on_state_committed(visible.into(), v.get(), c.get())
        {
            report(&self.failures, CallbackName::OnStateCommitted, e);
        }
    }

    /// Events reach the app through the session's event stream instead.
    fn on_session_event(&mut self, _: &CoreEvent) {}
}

/// The Rust policy over the app's callbacks. `policy_id` and the kind are
/// read once, when the session starts.
pub(crate) struct ForeignPolicy {
    inner: Arc<dyn ReplicationPolicy>,
    id: u32,
    kind: CoreKind,
    failures: FailureSink,
}

impl ForeignPolicy {
    pub(crate) fn new(inner: Arc<dyn ReplicationPolicy>, failures: FailureSink) -> Self {
        let id = inner.policy_id();
        let kind = inner.representation_kind().into();
        Self {
            inner,
            id,
            kind,
            failures,
        }
    }

    fn build(&self, peer: PeerId, auth: &[u8], ctx: &CoreCtx) -> Option<PeerRepresentation> {
        match self
            .inner
            .build_representation(peer_hex(&peer), auth.to_vec(), ctx.into())
        {
            Ok(r) => Some(r),
            Err(e) => {
                report(&self.failures, CallbackName::BuildRepresentation, e);
                None
            }
        }
    }
}

/// Boxes the app's policy, or trusted full replication when it gave none.
pub(crate) fn policy_box(
    p: Option<Arc<dyn ReplicationPolicy>>,
    failures: &FailureSink,
) -> Box<dyn StateReplicationPolicy + Send> {
    match p {
        Some(p) => Box::new(ForeignPolicy::new(p, failures.clone())),
        None => Box::new(TrustedFullReplication),
    }
}

impl StateReplicationPolicy for ForeignPolicy {
    fn policy_id(&self) -> u32 {
        self.id
    }

    fn representation_kind(&self) -> CoreKind {
        self.kind
    }

    fn build_public_state(&self, auth: &[u8], ctx: &CoreCtx) -> Vec<u8> {
        // The core uses `build_representation`; this is for completeness.
        let peer = ctx
            .active_peers
            .first()
            .copied()
            .unwrap_or(PeerId::from_bytes([0; 16]));
        self.build(peer, auth, ctx)
            .map(|r| r.public_state)
            .unwrap_or_default()
    }

    fn build_private_state_for(&self, peer: PeerId, auth: &[u8], ctx: &CoreCtx) -> Option<Vec<u8>> {
        self.build(peer, auth, ctx)?.private_state
    }

    fn build_recovery_material_for(
        &self,
        peer: PeerId,
        auth: &[u8],
        ctx: &CoreCtx,
    ) -> Option<Vec<u8>> {
        self.build(peer, auth, ctx)?.recovery_material
    }

    fn migration_capability_for(&self, peer: PeerId, ctx: &CoreCtx) -> bool {
        match self.inner.migration_capable(peer_hex(&peer), ctx.into()) {
            Ok(b) => b,
            Err(e) => {
                report(&self.failures, CallbackName::MigrationCapable, e);
                false
            }
        }
    }

    fn reconstruct_authoritative_state(
        &self,
        rep: &CoreRep,
        ctx: &CoreCtx,
    ) -> Result<Vec<u8>, ReconstructError> {
        if rep.kind != self.kind {
            return Err(ReconstructError::WrongKind);
        }
        match self.inner.reconstruct(rep.into(), ctx.into()) {
            Ok(Some(s)) => Ok(s),
            Ok(None) => Err(ReconstructError::Insufficient),
            Err(e) => {
                report(&self.failures, CallbackName::Reconstruct, e);
                Err(ReconstructError::Insufficient)
            }
        }
    }

    /// One callback per peer. When it throws, the representation gets the
    /// other kind on purpose: the host's commit check refuses it
    /// (`PolicyError::WrongKind`), so the commit fails instead of carrying a
    /// made-up state; a receiver refuses such a state sync too.
    fn build_representation(&self, peer: PeerId, auth: &[u8], ctx: &CoreCtx) -> CoreRep {
        match self.build(peer, auth, ctx) {
            Some(r) => CoreRep::new(
                self.kind,
                r.public_state,
                r.private_state,
                r.recovery_material,
            ),
            None => {
                let wrong = match self.kind {
                    CoreKind::Full => CoreKind::PublicPrivate,
                    CoreKind::PublicPrivate => CoreKind::Full,
                };
                CoreRep::new(wrong, Vec::new(), None, None)
            }
        }
    }
}
