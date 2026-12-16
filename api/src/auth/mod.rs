//! Authentication against the password hashes Django stored, and the tokens the service gives
//! out (docs/design.md, "Authentication").
//!
//! - `authenticate`: the user by name, refused when unknown or inactive, the password verified
//!   against `auth_user.password`; every attempt does the same PBKDF2 work (at least Django's
//!   current count), so a wrong name and a wrong password take the same time.
//! - `issue_token`: a random token, stored as its SHA-256 with the fingerprint of the password.
//! - [`identity`]: a provider's token (Google, Apple, Facebook) verified; [`social`]: the user
//!   of that identity, found in allauth's tables or created with it.
//! - [`AuthUser`]: the extractor every other route uses, checking the bearer token.

pub mod identity;
pub mod limiter;
pub mod password;
pub mod social;
pub mod token;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use chrono::{SubsecRound, TimeDelta, Utc};
use django_orm_bridge::types::DateTime;
use family_todo_models::accounts::auth_token::{self, AuthTokenLike};
use family_todo_models::auth::user;
use subtle::ConstantTimeEq;
use tokio::sync::OwnedSemaphorePermit;

use crate::AppState;
use crate::error::ApiError;
use password::{DjangoHash, MAX_PASSWORD_BYTES, Unverifiable};

/// Django's limit for `auth_user.username`.
const MAX_USERNAME_CHARS: usize = 150;
/// `last_used` is written at most this often per token.
pub const LAST_USED_RESOLUTION: TimeDelta = TimeDelta::seconds(60);

/// The PBKDF2 rounds logins have run, on stored hashes and thrown away. Read by the tests to
/// prove that every attempt does the same work, whoever it names.
#[derive(Debug, Default)]
pub struct AuthCounters {
    pub attempts: AtomicU64,
    pub real_iterations: AtomicU64,
    pub dummy_iterations: AtomicU64,
    /// PBKDF2 runs going on now, and the most there ever were at once.
    pub hashing_now: AtomicU64,
    pub hashing_max: AtomicU64,
    /// Logins whose answer was held back by the account-wide slow-down, and for how long in all.
    pub slowed: AtomicU64,
    pub slowed_ms: AtomicU64,
}

/// Why a login was refused: logged, never told to the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    UnknownUser,
    Inactive,
    /// `PASSWORD_LOGIN=staff` (the default) and the user is not staff: members have no password
    /// login, whatever password they have.
    NotStaff,
    Unverifiable(Unverifiable),
    PasswordTooLong,
    WrongPassword,
    /// The store gave the user without `password` (a secret field, `None` when not read). Never
    /// the case with `SeaOrmStore`; refused rather than guessed.
    PasswordNotRead,
}

/// The user's stored password value (Django's encoded hash).
fn stored_password(user: &user::Model) -> Result<String, Refusal> {
    user.password.clone().ok_or(Refusal::PasswordNotRead)
}

/// Whether `token` was issued under `user`'s current password: the fingerprint it stores equals
/// the SHA-256 of the stored password value, compared in constant time. A secret the store did not
/// read is an internal error, never a match.
#[cfg(test)]
fn issued_under(token: &auth_token::Model, user: &user::Model) -> Result<bool, ApiError> {
    let (stored, issued) = secrets(token, user)?;
    Ok(same_password(issued, stored))
}

/// The user's stored password value and the fingerprint the token was issued with.
fn secrets<'a>(
    token: &'a auth_token::Model,
    user: &'a user::Model,
) -> Result<(&'a str, &'a str), ApiError> {
    let (Some(stored), Some(issued)) = (
        user.password.as_deref(),
        token.password_fingerprint.as_deref(),
    ) else {
        tracing::error!(
            token_id = token.id,
            user_id = user.id,
            "a secret column was not read"
        );
        return Err(ApiError::Internal);
    };
    Ok((stored, issued))
}

/// Whether `fingerprint` is the SHA-256 of `stored_password`, compared in constant time.
fn same_password(fingerprint: &str, stored_password: &str) -> bool {
    let current = token::password_fingerprint(stored_password);
    bool::from(current.as_bytes().ct_eq(fingerprint.as_bytes()))
}

/// What the validity of a token is decided on: its row's and its user's columns, however they
/// were read (through the models by [`session`], in one statement by the data API's check).
pub struct Held<'a> {
    pub token_id: i64,
    pub user_id: i32,
    pub expires: DateTime,
    pub active: bool,
    pub password_fingerprint: &'a str,
    pub stored_password: &'a str,
}

/// THE conditions of a token that is still good at `now`: not expired, its user active, and
/// issued under the user's current password (any change of the stored value, a new password, a
/// hash upgrade, a bulk update that skipped Django's signals, locks it out). Every refusal is
/// the same [`ApiError::Unauthorized`]; why is logged, never told.
pub fn valid(held: &Held<'_>, now: DateTime) -> Result<(), ApiError> {
    let reason = if held.expires <= now {
        "expired"
    } else if !held.active {
        "inactive user"
    } else if !same_password(held.password_fingerprint, held.stored_password) {
        "password changed"
    } else {
        return Ok(());
    };
    tracing::info!(
        token_id = held.token_id,
        user_id = held.user_id,
        reason,
        "token refused"
    );
    Err(ApiError::Unauthorized)
}

/// A place in the login queue: at most [`crate::MAX_QUEUED_LOGINS_PER_PERMIT`] logins per hashing
/// permit wait or hash at once; beyond that the login is answered 503 at once.
pub fn admit(state: &AppState) -> Result<OwnedSemaphorePermit, ApiError> {
    state.login_queue.clone().try_acquire_owned().map_err(|_| {
        tracing::debug!("login queue full");
        ApiError::Busy {
            retry_after_secs: 1,
        }
    })
}

/// The user `username` if `password` is theirs. Every refusal is [`ApiError::InvalidCredentials`],
/// after the same PBKDF2 work as any other attempt ([`password::verify_with_equal_work`]).
///
/// The hashing permit (and the queue place `admitted`) move into the blocking task and are given
/// back only when the hash is done, also when the request is dropped meanwhile: at most one hash
/// per permit runs, whatever the clients do. `verifying` is set when the hash is about to start.
pub async fn authenticate(
    state: &AppState,
    username: &str,
    password: String,
    admitted: OwnedSemaphorePermit,
    verifying: Arc<AtomicBool>,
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
    // A refusal here takes the path of an unknown user: the same PBKDF2 work as a wrong
    // password, the same answer.
    let staff_only = state.config.password_login == crate::config::PasswordLogin::Staff;
    let stored = match &found {
        Some(u) => match (u.is_active, u.is_staff) {
            (Some(false), _) => Err(Refusal::Inactive),
            (Some(true), Some(false)) if staff_only => Err(Refusal::NotStaff),
            (Some(true), Some(_)) => stored_password(u),
            // a secret column the store did not read: refused rather than guessed
            _ => Err(Refusal::PasswordNotRead),
        },
        None => Err(Refusal::UnknownUser),
    };

    let counters = state.counters.clone();
    let permit = state
        .hashing
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| ApiError::Internal)?;
    let user_id = found.as_ref().map(|u| u.id);
    // No await between this and the spawn: once set, the hash runs.
    verifying.store(true, Ordering::SeqCst);
    let outcome = tokio::task::spawn_blocking(move || {
        let _held = (permit, admitted);
        let running = counters.hashing_now.fetch_add(1, Ordering::SeqCst) + 1;
        counters.hashing_max.fetch_max(running, Ordering::SeqCst);
        let parsed = match &stored {
            Err(refusal) => Err(*refusal),
            Ok(_) if password.len() > MAX_PASSWORD_BYTES => Err(Refusal::PasswordTooLong),
            Ok(encoded) => DjangoHash::parse(encoded).map_err(Refusal::Unverifiable),
        };
        let (ok, work) = password::verify_with_equal_work(&password, parsed.as_ref().ok());
        counters.attempts.fetch_add(1, Ordering::Relaxed);
        counters
            .real_iterations
            .fetch_add(work.real.into(), Ordering::Relaxed);
        counters
            .dummy_iterations
            .fetch_add(work.dummy.into(), Ordering::Relaxed);
        counters.hashing_now.fetch_sub(1, Ordering::SeqCst);
        let outcome = match parsed {
            Err(refusal) => Err(refusal),
            Ok(_) if ok => Ok(()),
            Ok(_) => Err(Refusal::WrongPassword),
        };
        // Logged here, so an attempt whose client hung up leaves a trace too.
        if let Err(reason) = outcome {
            tracing::info!(reason = ?reason, user_id, "login refused");
        }
        outcome
    })
    .await
    .map_err(|_| ApiError::Internal)?;

    match (outcome, found) {
        (Ok(()), Some(user)) => Ok(user),
        _ => Err(ApiError::InvalidCredentials),
    }
}

/// A new token for `user`, returned once; the database keeps its SHA-256 and the fingerprint of
/// the user's password as it is now.
pub async fn issue_token(
    state: &AppState,
    user: &user::Model,
) -> Result<(String, DateTime), ApiError> {
    let stored = user.password.as_deref().ok_or_else(|| {
        tracing::error!(user_id = user.id, "the user's password was not read");
        ApiError::Internal
    })?;
    let token = token::new_token();
    // PostgreSQL keeps microseconds: answer with the value as stored.
    let expires = (Utc::now().fixed_offset() + state.config.token_ttl).trunc_subsecs(6);
    auth_token::Model::objects(&*state.store)
        .create(auth_token::New {
            id: None,
            user_id: user.id,
            token_hash: token::token_hash(&token),
            password_fingerprint: token::password_fingerprint(stored),
            created: None, // Django's auto_now_add, applied by the store
            expires,
            last_used: None,
        })
        .await
        .map_err(ApiError::store)?;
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
        session(state, &token::token_hash(presented)).await
    }
}

/// The session of the token whose SHA-256 is `token_hash`, checked as on every request: the
/// token's row, its expiry, that the user is still active, and that the token was issued under
/// the user's current password; `last_used` is written at most once a minute. Any refusal is
/// the same [`ApiError::Unauthorized`].
///
/// By the hash, so that a connection of the data API ([`crate::data`]), which checks its session
/// again before every request it carries out, keeps the hash and not the token.
pub async fn session(state: &AppState, token_hash: &str) -> Result<AuthUser, ApiError> {
    let store = &*state.store;
    let token = auth_token::Model::objects(store)
        .filter(auth_token::fields::TOKEN_HASH.exact(token_hash))
        .first()
        .await?
        .ok_or(ApiError::Unauthorized)?;

    let now = Utc::now().fixed_offset();
    let user = match token.user(store).await {
        Ok(user) => user,
        Err(django_orm_bridge::StoreError::DoesNotExist { .. }) => {
            return Err(ApiError::Unauthorized);
        }
        Err(other) => return Err(other.into()),
    };
    let (stored_password, password_fingerprint) = secrets(&token, &user)?;
    let held = Held {
        token_id: token.id,
        user_id: user.id,
        expires: token.expires,
        active: active(&user)?,
        password_fingerprint,
        stored_password,
    };
    valid(&held, now)?;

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

/// `auth_user.is_active`. Of a user, everything but the id and the names is a secret field (the
/// data API shows a user to the members of their families): `None` is "not read", which the
/// service's own store never gives, and is a fault, never a yes or a no.
pub fn active(user: &user::Model) -> Result<bool, ApiError> {
    user.is_active.ok_or_else(|| not_read(user, "is_active"))
}

/// `auth_user.is_staff`, as [`active`].
pub fn staff(user: &user::Model) -> Result<bool, ApiError> {
    user.is_staff.ok_or_else(|| not_read(user, "is_staff"))
}

fn not_read(user: &user::Model, column: &'static str) -> ApiError {
    tracing::error!(user_id = user.id, column, "a secret column was not read");
    ApiError::Internal
}

/// The token of `Authorization: Bearer <token>`, if the header holds something that can be one.
fn bearer_token(parts: &Parts) -> Option<&str> {
    let value = parts.headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && token::looks_like_token(token)).then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(password: Option<&str>) -> user::Model {
        user::Model {
            id: 7,
            password: password.map(str::to_owned),
            last_login: None,
            is_superuser: Some(false),
            username: "anna".into(),
            first_name: String::new(),
            last_name: String::new(),
            email: Some(String::new()),
            is_staff: Some(false),
            is_active: Some(true),
            date_joined: Some(Utc::now().fixed_offset()),
        }
    }

    fn token(fingerprint: Option<&str>) -> auth_token::Model {
        auth_token::Model {
            id: 1,
            user_id: 7,
            token_hash: Some("f".repeat(64)),
            password_fingerprint: fingerprint.map(str::to_owned),
            created: Utc::now().fixed_offset(),
            expires: Utc::now().fixed_offset(),
            last_used: None,
        }
    }

    const STORED: &str = "pbkdf2_sha256$1500000$salt$aGFzaA==";

    #[test]
    fn a_password_that_was_not_read_is_refused_not_guessed() {
        assert_eq!(stored_password(&user(Some(STORED))), Ok(STORED.to_owned()));
        assert_eq!(stored_password(&user(None)), Err(Refusal::PasswordNotRead));
    }

    #[test]
    fn a_token_matches_the_password_it_was_issued_under() {
        let fingerprint = token::password_fingerprint(STORED);
        let anna = user(Some(STORED));
        assert!(matches!(
            issued_under(&token(Some(&fingerprint)), &anna),
            Ok(true)
        ));
        assert!(matches!(
            issued_under(&token(Some(&"0".repeat(64))), &anna),
            Ok(false)
        ));
        // A secret the store did not read is a fault of the service, never a match or a guess.
        assert!(matches!(
            issued_under(&token(None), &anna),
            Err(ApiError::Internal)
        ));
        assert!(matches!(
            issued_under(&token(Some(&fingerprint)), &user(None)),
            Err(ApiError::Internal)
        ));
    }

    #[test]
    fn debug_of_a_user_and_a_token_hides_their_secrets() {
        let fingerprint = token::password_fingerprint(STORED);
        let text = format!("{:?} {:#?}", user(Some(STORED)), token(Some(&fingerprint)));
        assert!(text.contains("anna"));
        for secret in [STORED, &fingerprint, &"f".repeat(64)] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}
