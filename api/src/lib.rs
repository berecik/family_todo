//! Family Todo's Rust service: authenticates against the password hashes Django stored and
//! serves the todo API over the models generated from the Django models (`models_rs/`), on
//! `SeaOrmStore`. The design is `docs/design.md`.
//!
//! [`app`] builds the router from an [`AppState`], so tests drive it without a socket; `main.rs`
//! reads the [`Config`], [`connect`]s (refusing a database whose migrations differ) and serves.

pub mod auth;
pub mod config;
pub mod error;
pub mod policy;
pub mod routes;

use std::sync::Arc;

use axum::Router;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{HeaderValue, Method, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use django_orm_bridge::SeaOrmStore;
use tokio::sync::Semaphore;
use tower_http::cors::CorsLayer;
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::{Instrument, Level};

pub use config::Config;
use error::{ApiError, REQUEST_ID};

/// Request bodies are small JSON objects.
pub const MAX_BODY_BYTES: usize = 16 * 1024;
/// Logins that may wait for or hold a hashing permit, per permit; beyond that a login is answered
/// 503 with `Retry-After` at once instead of queueing.
pub const MAX_QUEUED_LOGINS_PER_PERMIT: usize = 4;
/// Every request is answered within this time (503 `timeout` otherwise).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// What every handler gets: the store, the configuration, the login limiter.
#[derive(Clone)]
pub struct AppState {
    pub store: Arc<SeaOrmStore>,
    pub config: Arc<Config>,
    pub limiter: Arc<auth::limiter::LoginLimiter>,
    pub counters: Arc<auth::AuthCounters>,
    /// One permit per CPU: a PBKDF2 run holds one until it finishes, also when its request was
    /// dropped, so at most this many run at once.
    pub hashing: Arc<Semaphore>,
    /// `MAX_QUEUED_LOGINS_PER_PERMIT` places per hashing permit for logins waiting or hashing.
    pub login_queue: Arc<Semaphore>,
}

impl AppState {
    pub fn new(store: SeaOrmStore, config: Config) -> AppState {
        let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
        AppState {
            store: Arc::new(store),
            limiter: Arc::new(auth::limiter::LoginLimiter::new(config.login_limit)),
            config: Arc::new(config),
            counters: Arc::default(),
            hashing: Arc::new(Semaphore::new(cpus)),
            login_queue: Arc::new(Semaphore::new(cpus * MAX_QUEUED_LOGINS_PER_PERMIT)),
        }
    }
}

/// The service's router.
pub fn app(state: AppState) -> Router {
    let cors = cors(&state.config);
    let router = Router::new()
        .route("/auth/login", post(routes::auth::login))
        .route("/auth/logout", post(routes::auth::logout))
        .route("/me", get(routes::me::me))
        .route(
            "/families/{id}/lists",
            get(routes::lists::index).post(routes::lists::create),
        )
        .route(
            "/lists/{id}",
            get(routes::lists::show).delete(routes::lists::destroy),
        )
        .route("/lists/{id}/todos", post(routes::todos::create))
        .route(
            "/todos/{id}",
            patch(routes::todos::update).delete(routes::todos::destroy),
        )
        .fallback(|| async { ApiError::NotFound })
        .method_not_allowed_fallback(|| async { ApiError::MethodNotAllowed })
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        // One line per request: method, path (ids only), status, latency. No headers, no bodies.
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        .layer(middleware::from_fn(request_context))
        .with_state(state);
    match cors {
        Some(cors) => router.layer(cors),
        None => router,
    }
}

/// Gives each request an id (its log span's, the `x-request-id` answer header's and the error
/// body's), and answers 503 `timeout` when it takes longer than `REQUEST_TIMEOUT`.
async fn request_context(request: Request, next: Next) -> Response {
    let id = auth::token::random_hex(8);
    let span = tracing::info_span!("request", id = %id);
    let mut response = REQUEST_ID
        .scope(id.clone(), async move {
            match tokio::time::timeout(REQUEST_TIMEOUT, next.run(request)).await {
                Ok(response) => response,
                Err(_) => {
                    tracing::warn!("request timed out");
                    ApiError::Timeout.into_response()
                }
            }
        })
        .instrument(span)
        .await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}

/// CORS for the origins of `ALLOWED_ORIGINS`; none (no CORS headers) when it is empty.
fn cors(config: &Config) -> Option<CorsLayer> {
    if config.allowed_origins.is_empty() {
        return None;
    }
    Some(
        CorsLayer::new()
            .allow_origin(config.allowed_origins.clone())
            .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
            .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
            .max_age(std::time::Duration::from_secs(3600)),
    )
}

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error("cannot connect to the database: {0}")]
    Connect(sea_orm::DbErr),
    /// The database's applied Django migrations are not the ones `models_rs` was generated from.
    #[error("{0}")]
    Schema(django_orm_bridge::BridgeError),
}

/// Connects to `database_url` and refuses a database whose applied Django migrations are not
/// those the models were generated from (`ensure_schema`).
pub async fn connect(database_url: &str) -> Result<SeaOrmStore, StartupError> {
    let mut options = sea_orm::ConnectOptions::new(database_url);
    // SQLx would log every statement; the token lookups carry token hashes as parameters.
    options.sqlx_logging(false);
    let db = sea_orm::Database::connect(options)
        .await
        .map_err(StartupError::Connect)?;
    django_orm_bridge::ensure_schema(&db, &family_todo_models::SCHEMA_VERSION)
        .await
        .map_err(StartupError::Schema)?;
    Ok(SeaOrmStore::new(db))
}
