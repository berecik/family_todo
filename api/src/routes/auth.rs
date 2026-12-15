//! `POST /auth/login` and `POST /auth/logout`.

use std::fmt;
use std::sync::atomic::Ordering;

use tokio::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use django_orm_bridge::types::DateTime;
use serde::{Deserialize, Serialize};

use super::{ApiJson, ClientAddr};
use crate::AppState;
use crate::auth::{self, AuthUser, limiter};
use crate::error::ApiError;

/// The login body. Its `Debug` leaves the password out.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The token, given once. No `Debug`: nothing should print it.
#[derive(Serialize)]
pub struct LoginResponse {
    pub token: String,
    #[serde(with = "django_orm_bridge::serde_datetime")]
    pub expires: DateTime,
}

pub async fn login(
    State(state): State<AppState>,
    ClientAddr(addr): ClientAddr,
    ApiJson(request): ApiJson<LoginRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let now = Instant::now();
    // 1. Reserve before anything slow: parallel attempts cannot all pass the check.
    let reservation = state
        .limiter
        .reserve(&request.username, addr, now)
        .map_err(|wait| ApiError::RateLimited {
            retry_after_secs: limiter::retry_after_secs(wait),
        })?;
    // 2. A place in the login queue, or 503 at once (the reservation is released: nothing hashed).
    let admitted = match auth::admit(&state) {
        Ok(admitted) => admitted,
        Err(busy) => {
            reservation.release();
            return Err(busy);
        }
    };
    // 3. The account-wide slow-down, the same for a right and a wrong password.
    let delay = state.limiter.delay(&request.username, now);
    let LoginRequest { username, password } = request;
    let verifying = reservation.verifying_flag();
    let outcome = auth::authenticate(&state, &username, password, admitted, verifying).await;
    match &outcome {
        Ok(_) => reservation.succeeded(),
        Err(ApiError::InvalidCredentials) => reservation.failed(),
        Err(_) => reservation.release(),
    }
    if !delay.is_zero() {
        let counters = &state.counters;
        counters.slowed.fetch_add(1, Ordering::Relaxed);
        counters
            .slowed_ms
            .fetch_add(delay.as_millis() as u64, Ordering::Relaxed);
        tracing::debug!(delay_ms = delay.as_millis() as u64, "login slowed down");
        tokio::time::sleep(delay).await;
    }
    let user = outcome?;
    let (token, expires) = auth::issue_token(&state, &user).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(LoginResponse { token, expires }),
    ))
}

/// Deletes the token the request came with.
pub async fn logout(State(state): State<AppState>, auth: AuthUser) -> Result<StatusCode, ApiError> {
    let token_id = auth.token.id;
    auth.token.delete(&*state.store).await?;
    tracing::info!(token_id, user_id = auth.user.id, "logout");
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_of_a_login_request_hides_the_password() {
        let request: LoginRequest =
            serde_json::from_str(r#"{"username": "anna", "password": "s3cret-Passw0rd"}"#).unwrap();
        let text = format!("{request:?} {request:#?}");
        assert!(text.contains("anna"));
        assert!(!text.contains("s3cret-Passw0rd"), "{text}");
    }

    #[test]
    fn a_login_request_refuses_unknown_fields() {
        assert!(
            serde_json::from_str::<LoginRequest>(
                r#"{"username": "a", "password": "b", "remember": true}"#
            )
            .is_err()
        );
    }
}
