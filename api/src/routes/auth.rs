//! `POST /auth/login`, `POST /auth/logout`, and sign-in with a provider: `GET /auth/config`,
//! `POST /auth/provider`.

use std::fmt;
use std::sync::atomic::Ordering;

use tokio::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use chrono::Utc;
use django_orm_bridge::types::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ApiJson, ClientAddr};
use crate::AppState;
use crate::auth::identity::{Credential, Provider, Refused};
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

/// `GET /auth/config`: which providers can sign somebody in, and the public ids their SDKs need.
/// Nothing secret, no token needed: the sign-in screen asks before anybody is signed in.
pub async fn config(State(state): State<AppState>) -> Json<Value> {
    let providers = state.verifier.providers();
    let ids = &providers.public;
    #[allow(unused_mut)]
    let mut body = json!({
        "google": {
            "configured": providers.configured(Provider::Google),
            "web_client_id": ids.google_web_client_id,
            "ios_client_id": ids.google_ios_client_id,
        },
        "apple": {
            "configured": providers.configured(Provider::Apple),
            "services_id": ids.apple_services_id,
            "bundle_id": ids.apple_bundle_id,
        },
        "facebook": {
            "configured": providers.configured(Provider::Facebook),
            "app_id": ids.facebook_app_id,
        },
        // Whether the fronts should show a password form: only where every user may log in
        // with one (PASSWORD_LOGIN=all, a development service). Otherwise it is staff's alone.
        "password_login": state.config.password_login == crate::config::PasswordLogin::All,
    });
    #[cfg(feature = "test-idp")]
    {
        body["test"] = json!({
            "configured": providers.configured(Provider::Test),
            "client_id": ids.test_client_id,
        });
    }
    Json(body)
}

/// The body of `POST /auth/provider`: the provider, and what its SDK gave the front: an ID token
/// with the nonce of this sign-in, or (Facebook on the web and Android) an access token. Its
/// `Debug` shows neither.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderRequest {
    pub provider: String,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub nonce: Option<String>,
}

impl fmt::Debug for ProviderRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderRequest")
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

/// Sign-in with Google, Apple or Facebook: the provider's token is verified
/// ([`auth::identity`]), its user found or created ([`auth::social`]), and the service's own
/// token answered exactly as `/auth/login` answers it.
pub async fn provider(
    State(state): State<AppState>,
    ClientAddr(addr): ClientAddr,
    ApiJson(request): ApiJson<ProviderRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let provider = Provider::parse(&request.provider)
        .ok_or_else(|| ApiError::Validation("provider: google, apple or facebook".into()))?;
    let credential = match (&request.id_token, &request.access_token, &request.nonce) {
        (Some(token), None, Some(nonce)) => Credential::IdToken { token, nonce },
        (None, Some(token), None) => Credential::AccessToken(token),
        _ => {
            return Err(ApiError::Validation(
                "send id_token with nonce, or access_token alone".into(),
            ));
        }
    };
    if !state.verifier.providers().configured(provider) {
        return Err(ApiError::ProviderNotConfigured);
    }
    let reservation = state
        .provider_limiter
        .reserve(provider.as_str(), addr, Instant::now())
        .map_err(|wait| ApiError::RateLimited {
            retry_after_secs: limiter::retry_after_secs(wait),
        })?;
    let identity = match state
        .verifier
        .verify(provider, credential, Utc::now())
        .await
    {
        Ok(identity) => identity,
        Err(refused) => {
            return Err(match refused {
                Refused::Invalid(reason) => {
                    reservation.failed();
                    tracing::info!(provider = provider.as_str(), ?reason, "sign-in refused");
                    ApiError::ProviderRefused
                }
                Refused::NotConfigured => {
                    reservation.release();
                    ApiError::ProviderNotConfigured
                }
                Refused::Unavailable => {
                    reservation.release();
                    tracing::warn!(provider = provider.as_str(), "the provider cannot be asked");
                    ApiError::Busy {
                        retry_after_secs: 5,
                    }
                }
            });
        }
    };
    let user = match auth::social::user_for(&state, &identity).await {
        Ok(user) => user,
        Err(error) => {
            reservation.release();
            return Err(error);
        }
    };
    reservation.succeeded();
    let (token, expires) = auth::issue_token(&state, &user).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(LoginResponse { token, expires }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_of_a_provider_request_hides_the_token_and_the_nonce() {
        let request: ProviderRequest = serde_json::from_str(
            r#"{"provider": "google", "id_token": "eyJ.secret.token", "nonce": "n0nce-n0nce-n0nce"}"#,
        )
        .unwrap();
        let text = format!("{request:?} {request:#?}");
        assert!(text.contains("google"));
        assert!(!text.contains("eyJ") && !text.contains("n0nce"), "{text}");
        assert!(
            serde_json::from_str::<ProviderRequest>(r#"{"provider": "google", "extra": 1}"#)
                .is_err()
        );
    }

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
