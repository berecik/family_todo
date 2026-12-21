//! Family Todo's Rust service: authenticates against the password hashes Django stored and
//! serves the models generated from the Django models (`models_rs/`), on `SeaOrmStore`, through
//! django_orm_bridge's data API (`GET /ws`, [`data`]) under the policy ([`policy::data`]). The
//! design is `docs/design.md`.
//!
//! [`app`] builds the router from an [`AppState`], so tests drive it without a socket; `main.rs`
//! reads the [`Config`], [`connect`]s (refusing a database whose migrations differ) and serves.

pub mod auth;
pub mod config;
pub mod data;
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
use axum::routing::{delete, get, post};
use django_orm_bridge::SeaOrmStore;
use tokio::sync::Semaphore;
use tower_http::cors::CorsLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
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
    /// Refused sign-ins with a provider's token, per client address (and per provider and
    /// address): the login limiter's rules, on a map of its own.
    pub provider_limiter: Arc<auth::limiter::LoginLimiter>,
    /// Refused invitation tokens, per client address and per user and address.
    pub accept_limiter: Arc<auth::limiter::LoginLimiter>,
    /// The providers' tokens are verified here; its network is the only one the service has.
    pub verifier: Arc<auth::identity::Verifier>,
    pub counters: Arc<auth::AuthCounters>,
    /// One permit per CPU: a PBKDF2 run holds one until it finishes, also when its request was
    /// dropped, so at most this many run at once.
    pub hashing: Arc<Semaphore>,
    /// `MAX_QUEUED_LOGINS_PER_PERMIT` places per hashing permit for logins waiting or hashing.
    pub login_queue: Arc<Semaphore>,
    /// What a caller of the data API may do (`policy::data`), built once.
    pub data: Arc<django_orm_bridge::remote::Policy<policy::Member>>,
    /// The data connections each user has open (the bridge's `Connections`:
    /// `DATA_CONNECTIONS_PER_USER` caps them). A clone counts the same connections.
    pub data_connections: django_orm_bridge::remote::Connections<i32>,
    /// The contract of the data API's upgrade (the library's), with the refusals of pages
    /// under way. A clone counts the same refusals.
    pub data_upgrade: django_orm_bridge::remote::axum::DataUpgrade,
}

impl AppState {
    /// With the service's own network for the providers' keys: HTTPS.
    pub fn new(store: SeaOrmStore, config: Config) -> AppState {
        let fetch: Arc<dyn auth::identity::Fetch> = match auth::identity::HttpsFetch::new() {
            Ok(fetch) => Arc::new(fetch),
            Err(_) => {
                tracing::error!("no HTTPS client: sign-in with a provider will answer 503");
                Arc::new(NoNetwork)
            }
        };
        AppState::with_fetch(store, config, fetch)
    }

    /// With `fetch` as the network of the providers' verifier (the tests give a fake).
    pub fn with_fetch(
        store: SeaOrmStore,
        config: Config,
        fetch: Arc<dyn auth::identity::Fetch>,
    ) -> AppState {
        let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
        let connections_per_user = config.data.connections_per_user;
        AppState {
            store: Arc::new(store),
            limiter: Arc::new(auth::limiter::LoginLimiter::new(config.login_limit)),
            provider_limiter: Arc::new(auth::limiter::LoginLimiter::new(config.login_limit)),
            accept_limiter: Arc::new(auth::limiter::LoginLimiter::new(config.login_limit)),
            verifier: Arc::new(auth::identity::Verifier::new(
                config.providers.clone(),
                fetch,
            )),
            config: Arc::new(config),
            counters: Arc::default(),
            hashing: Arc::new(Semaphore::new(cpus)),
            login_queue: Arc::new(Semaphore::new(cpus * MAX_QUEUED_LOGINS_PER_PERMIT)),
            data: Arc::new(policy::data()),
            data_connections: django_orm_bridge::remote::Connections::new(connections_per_user),
            data_upgrade: django_orm_bridge::remote::axum::DataUpgrade::new(),
        }
    }
}

/// The network of a service whose HTTPS client could not be made: nothing answers.
struct NoNetwork;

impl auth::identity::Fetch for NoNetwork {
    fn get<'a>(
        &'a self,
        _url: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<auth::identity::Fetched, auth::identity::FetchFailed>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { Err(auth::identity::FetchFailed) })
    }
}

/// The service's router.
pub fn app(state: AppState) -> Router {
    let cors = cors(&state.config);
    let router = Router::new()
        .route("/auth/login", post(routes::auth::login))
        .route("/auth/logout", post(routes::auth::logout))
        .route("/auth/config", get(routes::auth::config))
        .route("/auth/provider", post(routes::auth::provider))
        .route(
            "/families/{id}/invitations",
            get(routes::invitations::index).post(routes::invitations::create),
        )
        .route(
            "/families/{id}/invitations/{invitation_id}",
            delete(routes::invitations::revoke),
        )
        .route("/invitations/accept", post(routes::invitations::accept))
        .route("/invitations/preview", post(routes::invitations::preview))
        .route("/families/{id}/leave", post(routes::families::leave))
        .route("/me", get(routes::me::me))
        // the data: every model the policy names, through the bridge's data API
        .route("/ws", get(data::ws))
        .fallback(|| async { ApiError::NotFound })
        .method_not_allowed_fallback(|| async { ApiError::MethodNotAllowed })
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        // One line per request: method, path (ids only), status, latency. No headers, no bodies,
        // and no query string: nothing of this service takes one, and what a client puts there
        // by mistake (a token) is not for a log.
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|request: &Request| {
                    tracing::info_span!(
                        "request",
                        method = %request.method(),
                        path = logged(request.uri()),
                    )
                })
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        .layer(middleware::from_fn(request_context))
        .with_state(state);
    match cors {
        Some(cors) => router.layer(cors),
        None => router,
    }
}

/// What the request log keeps of an address: its path, never its query.
fn logged(uri: &axum::http::Uri) -> &str {
    uri.path()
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

/// Why the service does not start. **Nothing of the driver's error is kept**: for an address it
/// cannot parse its text is the whole address, password and all, and this error is logged. What
/// went wrong is told by the kind of the driver's error alone, as the bridge's `rust-api`
/// scaffold does.
#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(
        "DATABASE_URL cannot be parsed: a postgres:// address, the user and the password \
         percent-encoded"
    )]
    Unparsable,
    #[error(
        "the database cannot be reached: the host, the port, the user and the password of \
         DATABASE_URL (a blank or a % in the password is percent-encoded too)"
    )]
    Unreachable,
    /// The database's applied Django migrations are not the ones `models_rs` was generated from
    /// (or could not be read: then the driver's text is left out too).
    #[error("{}", schema_text(.0))]
    Schema(django_orm_bridge::BridgeError),
}

/// What is said of the schema check: its own text (migration names), never the driver's.
fn schema_text(error: &django_orm_bridge::BridgeError) -> String {
    match error {
        django_orm_bridge::BridgeError::Db(_) => {
            "the database's applied migrations could not be read".to_owned()
        }
        other => other.to_string(),
    }
}

/// Connects to `database_url` and refuses a database whose applied Django migrations are not
/// those the models were generated from (`ensure_schema`).
pub async fn connect(database_url: &str) -> Result<SeaOrmStore, StartupError> {
    connect_counted(database_url).await.map(|(store, _)| store)
}

/// [`connect`], and a count of the statements the connection has run since: what the tests
/// measure the cost of a request with.
pub async fn connect_counted(
    database_url: &str,
) -> Result<(SeaOrmStore, Arc<std::sync::atomic::AtomicU64>), StartupError> {
    let mut options = sea_orm::ConnectOptions::new(database_url);
    // SQLx would log every statement; the token lookups carry token hashes as parameters.
    options.sqlx_logging(false);
    let mut db = sea_orm::Database::connect(options)
        .await
        .map_err(|error| match error {
            sea_orm::DbErr::Conn(sea_orm::RuntimeErr::Internal(_)) => StartupError::Unparsable,
            _ => StartupError::Unreachable,
        })?;
    django_orm_bridge::ensure_schema(&db, &family_todo_models::SCHEMA_VERSION)
        .await
        .map_err(StartupError::Schema)?;
    let statements = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counted = statements.clone();
    db.set_metric_callback(move |_| {
        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    Ok((SeaOrmStore::new(db), statements))
}

/// The service's log levels: `RUST_LOG` when given (`env`), else `family_todo_api=info,
/// tower_http=info`. **Whatever is asked, the WebSocket library (`tungstenite`,
/// `tokio_tungstenite`, and every module of theirs) logs at most `debug`**: at `trace` it logs
/// whole frames, the rows and titles of the data API. The cap is a filter of its own beside
/// `RUST_LOG`'s, so no directive of `RUST_LOG` (`tungstenite::protocol=trace`) lifts it, and it
/// enables nothing by itself: the library is silent unless `RUST_LOG` names it.
pub fn log_filter<S>(env: Option<&str>) -> impl tracing_subscriber::layer::Filter<S> + use<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::filter::{FilterExt, filter_fn};
    let asked = env
        .and_then(|text| EnvFilter::try_new(text).ok())
        .unwrap_or_else(|| EnvFilter::new("family_todo_api=info,tower_http=info"));
    let capped = filter_fn(|meta| {
        let target = meta.target();
        let websocket = ["tungstenite", "tokio_tungstenite"].iter().any(|library| {
            target
                .strip_prefix(library)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
        });
        !websocket || *meta.level() <= tracing::Level::DEBUG
    });
    asked.and(capped)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review of Task 18 (M3) and of Task 19 (M1): at `trace` the WebSocket library logs whole
    /// frames (rows, titles): whatever `RUST_LOG` asks, tungstenite and tokio_tungstenite (every
    /// module) log at most `debug`, and by default not at all.
    #[test]
    fn the_websocket_library_never_logs_frames() {
        use tracing::Level;
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::{Layer, fmt};
        // `enabled!` takes a constant target: one per case
        let enabled = |target: &str, level: Level| match (target, level) {
            ("tokio_tungstenite", Level::TRACE) => {
                tracing::enabled!(target: "tokio_tungstenite", Level::TRACE)
            }
            ("tokio_tungstenite", _) => {
                tracing::enabled!(target: "tokio_tungstenite", Level::DEBUG)
            }
            ("tungstenite::protocol", Level::TRACE) => {
                tracing::enabled!(target: "tungstenite::protocol", Level::TRACE)
            }
            ("tungstenite::protocol", _) => {
                tracing::enabled!(target: "tungstenite::protocol", Level::DEBUG)
            }
            (_, Level::TRACE) => tracing::enabled!(target: "family_todo_api", Level::TRACE),
            _ => tracing::enabled!(target: "family_todo_api", Level::INFO),
        };
        let websocket = ["tungstenite::protocol", "tokio_tungstenite"];
        // (what RUST_LOG asks, whether the library logs at debug)
        for (asked, debug) in [
            (Some("trace"), true),
            (Some("tungstenite=trace,tokio_tungstenite=trace"), true),
            (
                Some("tungstenite::protocol=trace,tokio_tungstenite=trace"),
                true,
            ),
            (Some("family_todo_api=warn"), false),
            (None, false),
        ] {
            let layer = fmt::layer()
                .with_writer(std::io::sink)
                .with_filter(log_filter(asked));
            let subscriber = tracing_subscriber::registry().with(layer);
            tracing::subscriber::with_default(subscriber, || {
                for target in websocket {
                    assert!(
                        !enabled(target, Level::TRACE),
                        "{asked:?}: {target} at trace"
                    );
                    assert_eq!(enabled(target, Level::DEBUG), debug, "{asked:?}: {target}");
                }
                if asked == Some("trace") {
                    assert!(enabled("family_todo_api", Level::TRACE));
                }
                if asked.is_none() {
                    assert!(enabled("family_todo_api", Level::INFO));
                }
            });
        }
    }

    /// Review, Minor 10: an upgrade sent with `?token=...` is refused, and its token is not in
    /// the request's log line either.
    #[test]
    fn the_request_log_keeps_the_path_and_never_the_query() {
        let uri: axum::http::Uri = "/ws?token=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&x=1"
            .parse()
            .unwrap();
        assert_eq!(logged(&uri), "/ws");
        let uri: axum::http::Uri = "/families/7/invitations".parse().unwrap();
        assert_eq!(logged(&uri), "/families/7/invitations");
    }
}
