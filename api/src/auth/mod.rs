//! Authentication against the password hashes Django stored, and the tokens the service gives
//! out (docs/design.md, "Authentication").
//!
//! - `authenticate`: the user by name, refused when unknown or inactive, the password verified
//!   against `auth_user.password`; every outcome costs exactly one PBKDF2 computation, so a wrong
//!   name and a wrong password take the same time.
//! - `issue_token`: a random token, stored as its SHA-256 with the fingerprint of the password.
//! - [`AuthUser`]: the extractor every other route uses, checking the bearer token.

pub mod limiter;
pub mod password;
pub mod token;

use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use chrono::{TimeDelta, Utc};
use django_orm_bridge::types::DateTime;
use family_todo_models::accounts::auth_token::{self, AuthTokenLike};
use family_todo_models::auth::user;
use subtle::ConstantTimeEq;

use crate::AppState;
use crate::error::ApiError;
use password::{DjangoHash, MAX_PASSWORD_BYTES, Unverifiable};

/// Django's limit for `auth_user.username`.
const MAX_USERNAME_CHARS: usize = 150;
/// `last_used` is written at most this often per token.
pub const LAST_USED_RESOLUTION: TimeDelta = TimeDelta::seconds(60);

/// How many PBKDF2 computations logins have run, real and dummy. Read by the tests to prove that
/// a login for an unknown user does the same work as one with a wrong password.
#[derive(Debug, Default)]
pub struct AuthCounters {
    pub verifications: AtomicU64,
    pub dummy_verifications: AtomicU64,
}

/// Why a login was refused: logged, never told to the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    UnknownUser,
    Inactive,
    Unverifiable(Unverifiable),
    PasswordTooLong,
    WrongPassword,
}

/// The user `username` if `password` is theirs. Every refusal is [`ApiError::InvalidCredentials`].
pub async fn authenticate(
    state: &AppState,
    username: &str,
    password: String,
) -> Result<user::Model, ApiError> {
    let found = if username.is_empty()
        || username.contains('\0')
        || username.chars().count() > MAX_USERNAME_CHARS
    {
        None
    } else {
        user::Model::objects(&*state.store)
            .filter(user::fields::USERNAME.exact(username))
            .first()
            .await?
    };
    let stored = match &found {
        Some(u) if u.is_active => Ok(u.password.clone()),
        Some(_) => Err(Refusal::Inactive),
        None => Err(Refusal::UnknownUser),
    };

    let counters = state.counters.clone();
    let _permit = state
        .hashing
        .acquire()
        .await
        .map_err(|_| ApiError::Internal)?;
    let outcome = tokio::task::spawn_blocking(move || {
        let hash = match stored {
            Err(refusal) => Err(refusal),
            Ok(_) if password.len() > MAX_PASSWORD_BYTES => Err(Refusal::PasswordTooLong),
            Ok(ref encoded) => DjangoHash::parse(encoded).map_err(Refusal::Unverifiable),
        };
        match hash {
            Ok(hash) => {
                counters.verifications.fetch_add(1, Ordering::Relaxed);
                if hash.verify(&password) {
                    Ok(())
                } else {
                    Err(Refusal::WrongPassword)
                }
            }
            Err(refusal) => {
                // The same work as a real verification, so the answer takes as long.
                password::dummy_verify(&password);
                counters.dummy_verifications.fetch_add(1, Ordering::Relaxed);
                Err(refusal)
            }
        }
    })
    .await
    .map_err(|_| ApiError::Internal)?;

    match (outcome, found) {
        (Ok(()), Some(user)) => Ok(user),
        (outcome, found) => {
            let reason = outcome.err().unwrap_or(Refusal::UnknownUser);
            tracing::info!(reason = ?reason, user_id = found.map(|u| u.id), "login refused");
            Err(ApiError::InvalidCredentials)
        }
    }
}

/// A new token for `user`, returned once; the database keeps its SHA-256 and the fingerprint of
/// the user's password as it is now.
pub async fn issue_token(
    state: &AppState,
    user: &user::Model,
) -> Result<(String, DateTime), ApiError> {
    let token = token::new_token();
    let expires = Utc::now().fixed_offset() + state.config.token_ttl;
    auth_token::Model::objects(&*state.store)
        .create(auth_token::New {
            id: None,
            user_id: user.id,
            token_hash: token::token_hash(&token),
            password_fingerprint: token::password_fingerprint(&user.password),
            created: None, // Django's auto_now_add, applied by the store
            expires,
            last_used: None,
        })
        .await
        .map_err(|error| {
            // The error may quote the row: log its kind only.
            tracing::error!(kind = store_error_kind(&error), "storing a token failed");
            ApiError::Internal
        })?;
    tracing::info!(user_id = user.id, "login succeeded");
    Ok((token, expires))
}

/// The authenticated user of a request, and the token row it came with.
pub struct AuthUser {
    pub user: user::Model,
    pub token: auth_token::Model,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<AuthUser, ApiError> {
        let presented = bearer_token(parts).ok_or(ApiError::Unauthorized)?;
        let store = &*state.store;
        let token = auth_token::Model::objects(store)
            .filter(auth_token::fields::TOKEN_HASH.exact(token::token_hash(presented)))
            .first()
            .await?
            .ok_or(ApiError::Unauthorized)?;

        let now = Utc::now().fixed_offset();
        if token.expires <= now {
            return Err(refused(&token, "expired"));
        }
        let user = match token.user(store).await {
            Ok(user) => user,
            Err(django_orm_bridge::StoreError::DoesNotExist { .. }) => {
                return Err(ApiError::Unauthorized);
            }
            Err(other) => return Err(other.into()),
        };
        if !user.is_active {
            return Err(refused(&token, "inactive user"));
        }
        // Bound to the password it was issued under: any change of the stored value (a new
        // password, a hash upgrade, a bulk update that skipped Django's signals) locks it out.
        let current = token::password_fingerprint(&user.password);
        if !bool::from(
            current
                .as_bytes()
                .ct_eq(token.password_fingerprint.as_bytes()),
        ) {
            return Err(refused(&token, "password changed"));
        }

        let stale = token
            .last_used
            .is_none_or(|t| now - t >= LAST_USED_RESOLUTION);
        let token = if stale {
            auth_token::Model::objects(store)
                .filter(auth_token::fields::ID.exact(token.id))
                .update(auth_token::Changes {
                    last_used: Some(Some(now)),
                    ..Default::default()
                })
                .await?;
            auth_token::Model {
                last_used: Some(now),
                ..token
            }
        } else {
            token
        };
        Ok(AuthUser { user, token })
    }
}

fn refused(token: &auth_token::Model, reason: &'static str) -> ApiError {
    tracing::info!(
        token_id = token.id(),
        user_id = token.user_id(),
        reason,
        "token refused"
    );
    ApiError::Unauthorized
}

/// The token of `Authorization: Bearer <token>`, if the header holds something that can be one.
fn bearer_token(parts: &Parts) -> Option<&str> {
    let value = parts.headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && token::looks_like_token(token)).then_some(token)
}

/// The variant of a store error, for logs that must not quote a row.
pub fn store_error_kind(error: &django_orm_bridge::StoreError) -> &'static str {
    use django_orm_bridge::StoreError::*;
    match error {
        DoesNotExist { .. } => "does_not_exist",
        MultipleObjectsReturned { .. } => "multiple_objects_returned",
        Backend(_) => "backend",
        Conflict(_) => "conflict",
        ForeignKey(_) => "foreign_key",
        Refused(_) => "refused",
        NotCached { .. } => "not_cached",
        Query(_) => "query",
        _ => "other",
    }
}
