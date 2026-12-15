//! One error type for every handler, answered as `{"error": {"code": ..., "message": ...}}`.
//!
//! The codes are stable; the messages are for people. Nothing internal (a database message, SQL)
//! reaches the client: such errors are logged here and answered as `internal`.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use django_orm_bridge::StoreError;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// No token, or a token that is not (or no longer) valid. Always the same answer.
    #[error("authentication required")]
    Unauthorized,
    /// A refused login: unknown user, wrong password, inactive user, unusable or unsupported
    /// hash. Always the same answer.
    #[error("invalid username or password")]
    InvalidCredentials,
    #[error("too many login attempts")]
    RateLimited { retry_after_secs: u64 },
    /// Missing, or not reachable by this user: the two are not told apart.
    #[error("not found")]
    NotFound,
    #[error("method not allowed")]
    MethodNotAllowed,
    /// A value that is well formed JSON of the right type but not acceptable.
    #[error("{0}")]
    Validation(String),
    /// A user id that is not a member of the family concerned.
    #[error("{0}")]
    NotAMember(&'static str),
    /// The body does not fit the request type (an unknown field, a wrong type, a missing field).
    #[error("{0}")]
    InvalidBody(String),
    #[error("the body is not valid JSON")]
    InvalidJson,
    #[error("send the body as application/json")]
    UnsupportedMediaType,
    #[error("the body is too large")]
    PayloadTooLarge,
    /// Logged where it is made; the client learns nothing more.
    #[error("internal error")]
    Internal,
}

impl ApiError {
    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            ApiError::InvalidCredentials => (StatusCode::UNAUTHORIZED, "invalid_credentials"),
            ApiError::RateLimited { .. } => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            ApiError::MethodNotAllowed => (StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed"),
            ApiError::Validation(_) => (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            ApiError::NotAMember(_) => (StatusCode::UNPROCESSABLE_ENTITY, "not_a_family_member"),
            ApiError::InvalidBody(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_body"),
            ApiError::InvalidJson => (StatusCode::BAD_REQUEST, "invalid_json"),
            ApiError::UnsupportedMediaType => {
                (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type")
            }
            ApiError::PayloadTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
            ApiError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }

    /// A store error that a handler did not expect: logged (the store's text names models and
    /// constraints, never parameter values), answered as `internal`.
    pub fn store(error: StoreError) -> ApiError {
        match error {
            StoreError::DoesNotExist { .. } => ApiError::NotFound,
            other => {
                tracing::error!(error = %other, "store error");
                ApiError::Internal
            }
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> ApiError {
        ApiError::store(error)
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> ApiError {
        match rejection {
            // serde's text: "unknown field `x`, expected one of ...", "missing field `title`"
            JsonRejection::JsonDataError(e) => ApiError::InvalidBody(e.body_text()),
            JsonRejection::JsonSyntaxError(_) => ApiError::InvalidJson,
            JsonRejection::MissingJsonContentType(_) => ApiError::UnsupportedMediaType,
            JsonRejection::BytesRejection(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                ApiError::PayloadTooLarge
            }
            _ => ApiError::InvalidJson,
        }
    }
}

impl From<PathRejection> for ApiError {
    /// An id that does not parse as the model's key type names no row this user can reach.
    fn from(_: PathRejection) -> ApiError {
        ApiError::NotFound
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        let body = json!({"error": {"code": code, "message": self.to_string()}});
        let mut response = (status, Json(body)).into_response();
        let headers = response.headers_mut();
        match self {
            ApiError::Unauthorized => {
                headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            }
            ApiError::RateLimited { retry_after_secs } => {
                headers.insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs));
            }
            _ => {}
        }
        response
    }
}
