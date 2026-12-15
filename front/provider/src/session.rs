//! Logging in and out against the service's `/auth/login` and `/auth/logout`. The token is the
//! host app's to keep (its secure storage); here it lives only in memory, in [`Api`].

// See views.rs: values only go out, and cannot fail to serialise.
#![cfg_attr(target_arch = "wasm32", allow(deprecated))]

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{ErrorKind, ProviderError};
use crate::http::{Api, Failure, FailureKind, Method, Transport};
use crate::views::SessionUser;

/// What a login gives: the token, to keep in the platform's secure storage and to give back to
/// `resume` at the next start, when it expires (Django's text), and who logged in.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(target_arch = "wasm32", derive(tsify::Tsify))]
#[cfg_attr(target_arch = "wasm32", tsify(into_wasm_abi))]
pub struct Session {
    pub token: String,
    pub expires: String,
    pub user: SessionUser,
}

/// Never prints the token.
impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("token", &"<redacted>")
            .field("expires", &self.expires)
            .field("user", &self.user)
            .finish()
    }
}

/// A failed request as the fronts see it.
pub fn failed(failure: Failure) -> ProviderError {
    let kind = match failure.kind {
        FailureKind::Unreachable | FailureKind::Busy => ErrorKind::Unavailable,
        FailureKind::Unauthorized => ErrorKind::Unauthorized,
        FailureKind::InvalidCredentials => ErrorKind::InvalidCredentials,
        FailureKind::RateLimited => ErrorKind::RateLimited,
        FailureKind::NotFound => ErrorKind::NotFound,
        FailureKind::Refused => return ProviderError::refused(failure.message),
        FailureKind::Unexpected => ErrorKind::Internal,
    };
    ProviderError::new(kind, failure.message).retry_after(failure.retry_after_secs)
}

/// `POST /auth/login`: the token and its expiry. The password goes into the request and
/// nowhere else.
pub async fn login<T: Transport>(
    api: &Api<T>,
    username: &str,
    password: &str,
) -> Result<(String, String), ProviderError> {
    let body = json!({"username": username, "password": password});
    let answer = api
        .call(Method::Post, "/auth/login", Some(body))
        .await
        .map_err(failed)?;
    let text = |key| {
        answer
            .as_ref()
            .and_then(|a| a.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| {
                ProviderError::new(
                    ErrorKind::Internal,
                    format!("/auth/login: no {key} in the answer"),
                )
            })
    };
    Ok((text("token")?, text("expires")?))
}

/// `POST /auth/logout` with `token` (named, not the session's: by now the session may be
/// another): the service deletes the token. A token it no longer knows is logged out
/// already.
pub async fn logout<T: Transport>(api: &Api<T>, token: String) -> Result<(), ProviderError> {
    let told = api.call_as(Some(token), Method::Post, "/auth/logout", None);
    match told.await {
        Ok(_) => Ok(()),
        Err(failure) if failure.kind == FailureKind::Unauthorized => Ok(()),
        Err(failure) => Err(failed(failure)),
    }
}
