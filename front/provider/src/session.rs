//! Logging in and out against the service's `/auth/login` and `/auth/logout`, and signing in with
//! Google, Apple or Facebook (`/auth/config`, `/auth/provider`). The token is the host app's to
//! keep (its secure storage); here it lives only in memory, in [`Api`].
//!
//! A sign-in with a provider: the front asks [`new_nonce`] for a nonce, gives the provider's SDK
//! its `hashed` form, and passes the ID token it gets back with the `nonce` itself. The service
//! checks that the token carries the hash: a token that leaks without its nonce is of no use.

// See views.rs: values only go out, and cannot fail to serialise.
#![cfg_attr(target_arch = "wasm32", allow(deprecated))]

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::generated::error::{ErrorKind, ProviderError};
use crate::http::{Api, Failure, FailureKind, Method, Transport};
use crate::views::{InvitationOffer, SessionUser, SignInConfig};

/// What a login or a sign-in gives: the token, to keep in the platform's secure storage, and when
/// it expires (Django's text). Nobody is signed in by it yet: the front starts the session with
/// the token (`start(token)` of its data root) and then asks the session's `welcome`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(target_arch = "wasm32", derive(tsify::Tsify))]
#[cfg_attr(target_arch = "wasm32", tsify(into_wasm_abi))]
pub struct SignedIn {
    pub token: String,
    pub expires: String,
}

/// Never prints the token.
impl fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedIn")
            .field("token", &"<redacted>")
            .field("expires", &self.expires)
            .finish()
    }
}

/// A session welcomed (`DataSession::welcome`): who is signed in, and what the invitation link
/// that waited for this sign-in offers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(target_arch = "wasm32", derive(tsify::Tsify))]
#[cfg_attr(target_arch = "wasm32", tsify(into_wasm_abi))]
pub struct Session {
    pub user: SessionUser,
    /// What the invitation link that waited for this sign-in offers: ask the person its
    /// `question`, then `accept_invitation` or `decline_invitation`. Nobody has joined yet.
    pub offer: Option<InvitationOffer>,
    /// Why the link that waited cannot be used, in words to show; the sign-in stands.
    pub invitation_error: Option<String>,
}

/// A failed request as the fronts see it.
pub fn failed(failure: Failure) -> ProviderError {
    match failure.kind {
        FailureKind::Unreachable | FailureKind::Busy => {
            ProviderError::new(ErrorKind::Unavailable, failure.message)
        }
        // the service no longer takes the session's token: the session is over
        FailureKind::Unauthorized => ProviderError::session_end(failure.message),
        FailureKind::InvalidCredentials => {
            ProviderError::app(crate::account::INVALID_CREDENTIALS, failure.message)
        }
        FailureKind::SignInRefused => {
            ProviderError::app(crate::account::SIGN_IN_REFUSED, failure.message)
        }
        FailureKind::RateLimited => {
            let error = ProviderError::new(ErrorKind::RateLimited, failure.message);
            match failure.retry_after_secs {
                Some(secs) => ProviderError {
                    retry_after_secs: Some(secs.max(1)),
                    ..error.with_message(format!(
                        "Too many attempts. Try again in {}.",
                        wait_text(secs)
                    ))
                },
                None => error.with_message("Too many attempts. Try again in a few minutes."),
            }
        }
        FailureKind::NotFound => ProviderError::new(ErrorKind::NotFound, failure.message)
            .with_message("This is no longer here. It may have been deleted on another device."),
        // the service's own words, written for people
        FailureKind::Refused | FailureKind::Forbidden => {
            ProviderError::new(ErrorKind::Refused, failure.message.clone())
                .with_message(failure.message)
        }
        FailureKind::Unexpected => ProviderError::new(ErrorKind::Internal, failure.message),
    }
}

/// How long to wait, in words.
fn wait_text(secs: u32) -> String {
    match secs {
        0..=1 => "a second".to_owned(),
        2..=89 => format!("{secs} seconds"),
        _ => format!("{} minutes", secs.div_ceil(60)),
    }
}

/// The token and its expiry of a login's or a sign-in's answer.
fn signed(answer: Option<serde_json::Value>, path: &str) -> Result<SignedIn, ProviderError> {
    let text = |key| {
        answer
            .as_ref()
            .and_then(|a| a.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| {
                ProviderError::new(
                    ErrorKind::Internal,
                    format!("{path}: no {key} in the answer"),
                )
            })
    };
    Ok(SignedIn {
        token: text("token")?,
        expires: text("expires")?,
    })
}

/// `POST /auth/login`: the token and its expiry. The password goes into the request and
/// nowhere else.
pub async fn login<T: Transport>(
    api: &Api<T>,
    username: &str,
    password: &str,
) -> Result<SignedIn, ProviderError> {
    let body = json!({"username": username, "password": password});
    let answer = api
        .call_as(None, Method::Post, "/auth/login", Some(body))
        .await
        .map_err(failed)?;
    signed(answer, "/auth/login")
}

/// `POST /auth/provider`: the service's own token for what a provider's SDK gave. With a
/// `nonce`, `token` is an ID token (Google, Apple, Facebook on iOS); without, an access token
/// (Facebook on the web and Android). Both go into the request and nowhere else.
pub async fn sign_in_with<T: Transport>(
    api: &Api<T>,
    provider: &str,
    token: &str,
    nonce: Option<&str>,
) -> Result<SignedIn, ProviderError> {
    let body = match nonce {
        Some(nonce) => json!({"provider": provider, "id_token": token, "nonce": nonce}),
        None => json!({"provider": provider, "access_token": token}),
    };
    let answer = api
        .call_as(None, Method::Post, "/auth/provider", Some(body))
        .await
        .map_err(failed)?;
    signed(answer, "/auth/provider")
}

/// `GET /auth/config`: which providers the service can sign somebody in with.
pub async fn config<T: Transport>(api: &Api<T>) -> Result<SignInConfig, ProviderError> {
    let answer = api
        .call_as(None, Method::Get, "/auth/config", None)
        .await
        .map_err(failed)?;
    SignInConfig::of(&answer.unwrap_or_default()).ok_or_else(|| {
        ProviderError::new(
            ErrorKind::Internal,
            "/auth/config: the answer does not read",
        )
    })
}

/// The nonce of one sign-in with a provider.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(target_arch = "wasm32", derive(tsify::Tsify))]
#[cfg_attr(target_arch = "wasm32", tsify(into_wasm_abi))]
pub struct SignInNonce {
    /// For `sign_in_with`, beside the ID token. Keep it in memory until then; show it nowhere.
    pub nonce: String,
    /// For the provider's SDK (its `nonce` parameter): the SHA-256 of `nonce`, in hex.
    pub hashed: String,
}

/// Never prints the nonce.
impl fmt::Debug for SignInNonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInNonce")
            .field("nonce", &"<redacted>")
            .field("hashed", &self.hashed)
            .finish()
    }
}

const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// What the provider's SDK is given for `nonce`: its SHA-256, in hex.
pub fn hashed_nonce(nonce: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(nonce.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A nonce of 32 random bytes (43 characters of base64url) and its hash.
pub fn new_nonce() -> Result<SignInNonce, ProviderError> {
    let bytes = crate::platform::random_bytes::<32>()
        .map_err(|why| ProviderError::new(ErrorKind::Internal, why))?;
    let mut nonce = String::with_capacity(43);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            nonce.push(BASE64URL[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    Ok(SignInNonce {
        hashed: hashed_nonce(&nonce),
        nonce,
    })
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
