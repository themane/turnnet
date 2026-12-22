//! Typed errors that reach Kotlin as exceptions (`TurnNetException.*`).

use turnnet_iroh::{SessionError, StartError};

/// Everything a TurnNet call can refuse. Texts carry no addresses, ids or
/// secrets, so they are safe to log.
#[derive(Clone, PartialEq, Eq, Debug, thiserror::Error, uniffi::Error)]
pub enum TurnNetError {
    #[error("invalid bind address")]
    BadBindAddress,
    #[error("could not bind the endpoint: {reason}")]
    BindFailed { reason: String },
    #[error("unusable relay configuration: {reason}")]
    BadRelayConfig { reason: String },
    /// The runtime already has a session (one at a time).
    #[error("this runtime already has an active session")]
    Busy,
    #[error("the runtime is shut down")]
    ShutDown,
    /// Options failed validation (players outside 2..8, app id, metadata,
    /// an initial state above `maxStatePayload`).
    #[error("invalid options: {reason}")]
    InvalidOptions { reason: String },
    /// The session could not be created (the policy's output for the initial
    /// state is inconsistent, or it threw).
    #[error("could not create the session: {reason}")]
    CreateFailed { reason: String },
    #[error("could not restore the session: {reason}")]
    RestoreFailed { reason: String },
    /// The invite or blob is for another play profile than this runtime.
    #[error("the session is for another play profile than this runtime")]
    ProfileMismatch,
    #[error("invalid invite: {reason}")]
    InvalidInvite { reason: String },
    #[error("invalid resume blob: {reason}")]
    InvalidResumeBlob { reason: String },
    /// An id string is not 32 hex characters.
    #[error("invalid id")]
    InvalidId,
    /// `joinDiscovered` named a session no `SessionDiscovered` reported.
    #[error("no discovered session with that id")]
    UnknownSession,
    /// The session has stopped; commands go nowhere.
    #[error("the session has stopped")]
    SessionClosed,
}

impl From<StartError> for TurnNetError {
    fn from(e: StartError) -> Self {
        match e {
            StartError::BadBindAddress => Self::BadBindAddress,
            StartError::Bind(reason) => Self::BindFailed { reason },
            StartError::BadRelayConfig(r) => Self::BadRelayConfig {
                reason: r.to_owned(),
            },
        }
    }
}

impl From<SessionError> for TurnNetError {
    fn from(e: SessionError) -> Self {
        match e {
            SessionError::Busy => Self::Busy,
            SessionError::ShutDown => Self::ShutDown,
            SessionError::Options(o) => Self::InvalidOptions {
                reason: o.to_string(),
            },
            SessionError::Create(turnnet_core::session::CreateError::Options(o)) => {
                Self::InvalidOptions {
                    reason: o.to_string(),
                }
            }
            SessionError::Create(c) => Self::CreateFailed {
                reason: c.to_string(),
            },
            SessionError::Restore(r) => Self::RestoreFailed {
                reason: format!("{r:?}"),
            },
            SessionError::ProfileMismatch => Self::ProfileMismatch,
        }
    }
}

impl From<turnnet_iroh::SessionClosed> for TurnNetError {
    fn from(_: turnnet_iroh::SessionClosed) -> Self {
        Self::SessionClosed
    }
}

/// What an app callback reports when it throws. The Kotlin facade turns any
/// exception of the app's into `Failed`; anything else that escapes arrives
/// as an unexpected callback error and is converted here.
#[derive(Clone, PartialEq, Eq, Debug, thiserror::Error, uniffi::Error)]
pub enum CallbackError {
    #[error("callback failed: {reason}")]
    Failed { reason: String },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for CallbackError {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Failed { reason: e.reason }
    }
}
