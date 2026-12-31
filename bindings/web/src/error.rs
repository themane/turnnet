//! Errors as JavaScript sees them: an `Error` with a stable `code`, the same
//! names as Kotlin's `TurnNetException`. Texts carry no addresses, ids or
//! secrets, so they are safe to log.

use turnnet_iroh::{SessionError, StartError};
use wasm_bindgen::prelude::*;

pub(crate) fn refuse(code: &str, text: &str) -> JsValue {
    let e = js_sys::Error::new(text);
    e.set_name("TurnNetError");
    // Setting a plain property on a fresh object cannot fail.
    let _ = js_sys::Reflect::set(&e, &"code".into(), &code.into());
    e.into()
}

pub(crate) fn start_error(e: StartError) -> JsValue {
    let code = match &e {
        StartError::BadBindAddress => "BadBindAddress",
        StartError::Bind(_) => "BindFailed",
        StartError::NotInBrowser(_) => "NotInBrowser",
        StartError::BadRelayConfig(_) => "BadRelayConfig",
    };
    refuse(code, &e.to_string())
}

pub(crate) fn session_error(e: SessionError) -> JsValue {
    let code = match &e {
        SessionError::Busy => "Busy",
        SessionError::ShutDown => "ShutDown",
        SessionError::Create(_) => "CreateFailed",
        SessionError::Options(_) => "InvalidOptions",
        SessionError::Restore(_) => "RestoreFailed",
        SessionError::ProfileMismatch => "ProfileMismatch",
    };
    refuse(code, &e.to_string())
}

pub(crate) fn closed(_: turnnet_iroh::SessionClosed) -> JsValue {
    refuse("SessionClosed", "the session has stopped")
}
