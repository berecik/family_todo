//! The service's configuration, from the environment. Nothing reads a `.env` file.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{HeaderName, HeaderValue};
use django_orm_bridge::remote::{CONNECTIONS_PER_CALLER, Limits, Rate};

use crate::auth::identity::Providers;

/// The throw-away database of the repository's `docker-compose.yml`.
pub const DEFAULT_DATABASE_URL: &str = "postgres://postgres:postgres@127.0.0.1:5455/family_todo";
pub const DEFAULT_BIND: &str = "127.0.0.1:8088";
/// The design's token lifetime.
pub const DEFAULT_TOKEN_TTL_DAYS: i64 = 30;
const MAX_TOKEN_TTL_DAYS: i64 = 365;

// The login limiter (`auth/limiter.rs`), all in one place. In one window:
/// failed logins for one user name from one client address (an IPv6 address counts as its /64);
pub const LOGIN_FAILURES_PER_PAIR: u32 = 10;
/// failed logins from one client address, whatever the names;
pub const LOGIN_FAILURES_PER_ADDRESS: u32 = 30;
/// failed logins of all requests whose client address is unknown, together;
pub const LOGIN_FAILURES_UNKNOWN_ADDRESS: u32 = 30;
/// failed logins for one user name from anywhere after which every login for it is slowed down
/// (never refused): by `LOGIN_SLOWDOWN_STEP` per failure over it, at most `LOGIN_SLOWDOWN_MAX`.
pub const LOGIN_SLOWDOWN_AFTER: u32 = 20;
pub const LOGIN_SLOWDOWN_STEP: Duration = Duration::from_millis(250);
pub const LOGIN_SLOWDOWN_MAX: Duration = Duration::from_secs(5);
pub const LOGIN_WINDOW: Duration = Duration::from_secs(5 * 60);
/// At most this many keys in each of the limiter's maps (a window: a few hundred bytes with its
/// name, so about 20 MB at most for both maps).
///
/// What filling a map costs. Only *verified* failures protect a window from eviction (a request
/// refused with 429 or 503, or dropped before its hash started, protects nothing), and each
/// verified failure costs the service one PBKDF2 run of 1.5 M rounds, about 0.16 s of one CPU,
/// while the attacker sends one request and waits for a hashing permit. The cheapest protected
/// windows: from one address, 3 names × 10 failures make the address window and 3 pair windows
/// protected, 4 windows for 30 verified failures (7.5 per window). Filling 50 000 windows thus
/// takes 375 000 verified failures within one 5-minute window: about 60 000 CPU-seconds of
/// hashing, while the service hashes at most about 1 900 logins per CPU in 5 minutes (one permit
/// per CPU). The names map needs 20 verified failures per protected name (1 000 000). Before that
/// point the attacker exhausts the hashing capacity instead, which makes logins slow or 503 for
/// everyone (an availability cost, bounded by the permits and the queue) but fills no map. And if
/// a map is ever full of protected windows, it fails closed: new keys share the overflow bucket.
pub const LOGIN_LIMITER_MAX_KEYS: usize = 50_000;
/// Failed logins allowed, together, to all keys that a saturated map cannot track alone.
pub const LOGIN_OVERFLOW_FAILURES: u32 = 10;

/// Who `POST /auth/login` lets in (`PASSWORD_LOGIN`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordLogin {
    /// The default: only staff (`auth_user.is_staff`). Members sign in with a provider.
    Staff,
    /// Every active user with a usable password: the demo's and the tests' users. Accepted only
    /// together with `DEBUG=1`.
    All,
}

#[derive(Clone)]
pub struct Config {
    /// May hold a password: never logged (see the `Debug` impl).
    pub database_url: String,
    pub bind: SocketAddr,
    pub token_ttl: chrono::TimeDelta,
    /// CORS origins; empty: no CORS headers at all (the default).
    pub allowed_origins: Vec<HeaderValue>,
    pub login_limit: RateLimit,
    /// The header a trusted reverse proxy puts the client address in (`TRUSTED_PROXY_HEADER`,
    /// such as `X-Real-IP`). None (the default): the connection's peer address, and no
    /// forwarded header is ever read.
    pub trusted_proxy_header: Option<HeaderName>,
    /// Sign-in with Google, Apple and Facebook: the client ids (and Facebook's app secret, which
    /// its `Debug` hides). A provider without its variables is not configured, and refused.
    pub providers: Providers,
    /// `DEBUG=1`: a development service. It changes nothing by itself; it is what
    /// `PASSWORD_LOGIN=all` needs beside it.
    pub debug: bool,
    pub password_login: PasswordLogin,
    /// What one user and one connection may take of the data API (`GET /ws`).
    pub data: DataLimits,
}

/// The limits of the data API: what one user may hold, and what `serve` takes per connection
/// (the bridge's `Limits`: a message of 1 MiB, 32 requests in flight, an answer taken within
/// 30 s, and the two below). Each has a variable; the defaults are generous for a person with a
/// few devices and tabs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DataLimits {
    /// `DATA_CONNECTIONS_PER_USER`: data connections one user may have open at once (the
    /// bridge's `Connections`). An upgrade over it is refused (429 `too_many_connections`; a
    /// page's accepted and closed with 4429); no older connection is closed for it.
    pub connections_per_user: usize,
    /// What `serve` is given for each connection:
    ///
    /// - `DATA_IDLE_TIMEOUT_SECS` (`Limits::idle_timeout`): a connection with no request for
    ///   this long is closed, 1000 `idle`. A front opens a new one at its next call.
    /// - `DATA_REQUESTS_BURST` and `DATA_REQUESTS_PER_SECOND` (`Limits::requests`): requests one
    ///   connection may send at once, and how fast that allowance comes back. A request over it
    ///   is answered `rate_limited` with the time to wait, not carried out; the connection stays.
    ///   (The variable takes 1 or more; a rate of 0, which only code can set, means "never": the
    ///   tests count frames exactly with it.)
    pub served: Limits,
}

pub const DEFAULT_DATA_CONNECTIONS_PER_USER: usize = CONNECTIONS_PER_CALLER;

impl Default for DataLimits {
    /// The bridge's defaults: 8 connections a user, 100 requests at once and 50 a second, closed
    /// after 300 s idle.
    fn default() -> Self {
        DataLimits {
            connections_per_user: DEFAULT_DATA_CONNECTIONS_PER_USER,
            served: Limits::default().on_error(crate::data::log_store_error),
        }
    }
}

/// Failed logins allowed per `window`, for each key of the limiter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimit {
    pub per_pair: u32,
    pub per_address: u32,
    pub unknown_address: u32,
    pub window: Duration,
    pub account_threshold: u32,
    pub account_step: Duration,
    pub account_max_delay: Duration,
    pub max_keys: usize,
    pub overflow_allowance: u32,
}

impl Default for RateLimit {
    fn default() -> Self {
        RateLimit {
            per_pair: LOGIN_FAILURES_PER_PAIR,
            per_address: LOGIN_FAILURES_PER_ADDRESS,
            unknown_address: LOGIN_FAILURES_UNKNOWN_ADDRESS,
            window: LOGIN_WINDOW,
            account_threshold: LOGIN_SLOWDOWN_AFTER,
            account_step: LOGIN_SLOWDOWN_STEP,
            account_max_delay: LOGIN_SLOWDOWN_MAX,
            max_keys: LOGIN_LIMITER_MAX_KEYS,
            overflow_allowance: LOGIN_OVERFLOW_FAILURES,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{name}: {problem}")]
    Invalid { name: &'static str, problem: String },
}

fn invalid(name: &'static str, problem: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        name,
        problem: problem.into(),
    }
}

impl Config {
    /// `DATABASE_URL`, `BIND`, `TOKEN_TTL_DAYS`, `ALLOWED_ORIGINS` (comma separated),
    /// `TRUSTED_PROXY_HEADER`, `DEBUG`, `PASSWORD_LOGIN`, the data API's limits
    /// ([`DataLimits`]), and the providers' ids
    /// ([`Providers::from_lookup`]).
    pub fn from_env() -> Result<Config, ConfigError> {
        Config::from_lookup(|name| std::env::var(name).ok())
    }

    /// The same from any lookup, for tests. An empty value counts as unset.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
        let get = |name: &str| lookup(name).filter(|v| !v.trim().is_empty());

        let database_url = get("DATABASE_URL").unwrap_or_else(|| DEFAULT_DATABASE_URL.to_owned());
        let bind = get("BIND")
            .unwrap_or_else(|| DEFAULT_BIND.to_owned())
            .parse::<SocketAddr>()
            .map_err(|_| {
                invalid(
                    "BIND",
                    "expected an address and port, such as 127.0.0.1:8088",
                )
            })?;
        let days = match get("TOKEN_TTL_DAYS") {
            None => DEFAULT_TOKEN_TTL_DAYS,
            Some(text) => text
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|d| (1..=MAX_TOKEN_TTL_DAYS).contains(d))
                .ok_or_else(|| {
                    invalid(
                        "TOKEN_TTL_DAYS",
                        format!("expected a whole number of days from 1 to {MAX_TOKEN_TTL_DAYS}"),
                    )
                })?,
        };
        let allowed_origins = match get("ALLOWED_ORIGINS") {
            None => Vec::new(),
            Some(text) => text
                .split(',')
                .map(str::trim)
                .filter(|o| !o.is_empty())
                .map(|origin| {
                    if origin == "*" || !(origin.starts_with("http://") || origin.starts_with("https://")) {
                        return Err(invalid(
                            "ALLOWED_ORIGINS",
                            "expected origins such as https://todo.example.org, separated by commas (no '*')",
                        ));
                    }
                    HeaderValue::from_str(origin.trim_end_matches('/'))
                        .map_err(|_| invalid("ALLOWED_ORIGINS", "an origin is not a valid header value"))
                })
                .collect::<Result<_, _>>()?,
        };
        let trusted_proxy_header = get("TRUSTED_PROXY_HEADER")
            .map(|name| {
                HeaderName::from_bytes(name.trim().as_bytes())
                    .map_err(|_| invalid("TRUSTED_PROXY_HEADER", "not a header name"))
            })
            .transpose()?;
        let debug = get("DEBUG")
            .is_some_and(|v| ["1", "true", "yes"].contains(&v.trim().to_lowercase().as_str()));
        let password_login = match get("PASSWORD_LOGIN").as_deref().map(str::trim) {
            None | Some("staff") => PasswordLogin::Staff,
            Some("all") if debug => PasswordLogin::All,
            Some("all") => {
                return Err(invalid(
                    "PASSWORD_LOGIN",
                    "`all` lets every user log in with a password and is for development only: \
                     it is accepted only together with DEBUG=1 (set DEBUG=1 as well, or \
                     PASSWORD_LOGIN=staff)",
                ));
            }
            Some(_) => return Err(invalid("PASSWORD_LOGIN", "expected `staff` or `all`")),
        };
        // a whole number of at least 1 (0 would switch the data API off, by a typo)
        let whole = |name: &'static str, default: u64, max: u64| -> Result<u64, ConfigError> {
            match get(name) {
                None => Ok(default),
                Some(text) => text
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .filter(|n| (1..=max).contains(n))
                    .ok_or_else(|| {
                        invalid(name, format!("expected a whole number from 1 to {max}"))
                    }),
            }
        };
        let defaults = DataLimits::default();
        let rate = defaults.served.rate.unwrap_or(Rate {
            burst: 100,
            per_second: 50,
        });
        let idle = defaults
            .served
            .idle_timeout
            .unwrap_or(Duration::from_secs(300));
        let data = DataLimits {
            connections_per_user: whole(
                "DATA_CONNECTIONS_PER_USER",
                defaults.connections_per_user as u64,
                10_000,
            )? as usize,
            served: defaults
                .served
                .idle_timeout(Duration::from_secs(whole(
                    "DATA_IDLE_TIMEOUT_SECS",
                    idle.as_secs(),
                    86_400,
                )?))
                .requests(
                    whole("DATA_REQUESTS_BURST", rate.burst.into(), 100_000)? as u32,
                    whole("DATA_REQUESTS_PER_SECOND", rate.per_second.into(), 100_000)? as u32,
                ),
        };
        Ok(Config {
            data,
            database_url,
            bind,
            token_ttl: chrono::TimeDelta::days(days),
            allowed_origins,
            login_limit: RateLimit::default(),
            trusted_proxy_header,
            providers: Providers::from_lookup(get)?,
            debug,
            password_login,
        })
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("database_url", &"<redacted>")
            .field("bind", &self.bind)
            .field("token_ttl", &self.token_ttl)
            .field("allowed_origins", &self.allowed_origins)
            .field("login_limit", &self.login_limit)
            .field("trusted_proxy_header", &self.trusted_proxy_header)
            .field("providers", &self.providers)
            .field("debug", &self.debug)
            .field("password_login", &self.password_login)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|name| vars.get(name).cloned())
    }

    #[test]
    fn defaults() {
        let c = config(&[]).unwrap();
        assert_eq!(c.database_url, DEFAULT_DATABASE_URL);
        assert_eq!(c.bind.to_string(), DEFAULT_BIND);
        assert_eq!(c.token_ttl, chrono::TimeDelta::days(30));
        assert!(c.allowed_origins.is_empty());
        assert_eq!(c.login_limit, RateLimit::default());
        assert_eq!(c.login_limit.per_pair, 10);
        assert_eq!(c.login_limit.window, Duration::from_secs(300));
        assert!(c.trusted_proxy_header.is_none());
        assert_eq!(c.providers, Providers::default());
    }

    #[test]
    fn values_and_refusals() {
        let c = config(&[
            ("TOKEN_TTL_DAYS", "7"),
            ("BIND", "0.0.0.0:9000"),
            (
                "ALLOWED_ORIGINS",
                "http://localhost:5173, https://todo.example.org/",
            ),
        ])
        .unwrap();
        assert_eq!(c.token_ttl, chrono::TimeDelta::days(7));
        assert_eq!(
            c.allowed_origins,
            ["http://localhost:5173", "https://todo.example.org"]
        );
        assert!(config(&[("TOKEN_TTL_DAYS", "0")]).is_err());
        assert!(config(&[("TOKEN_TTL_DAYS", "many")]).is_err());
        assert!(config(&[("BIND", "localhost")]).is_err());
        assert!(config(&[("ALLOWED_ORIGINS", "*")]).is_err());
        let c = config(&[("TRUSTED_PROXY_HEADER", "X-Real-IP")]).unwrap();
        assert_eq!(c.trusted_proxy_header.unwrap(), "x-real-ip");
        assert!(config(&[("TRUSTED_PROXY_HEADER", "bad header")]).is_err());
    }

    #[test]
    fn debug_hides_the_database_url_and_the_app_secret() {
        let c = config(&[
            ("DATABASE_URL", "postgres://u:hunter2@db/x"),
            ("FACEBOOK_APP_ID", "123"),
            ("FACEBOOK_APP_SECRET", "app-s3cret"),
        ])
        .unwrap();
        let text = format!("{c:?}");
        assert!(
            !text.contains("hunter2") && !text.contains("app-s3cret"),
            "{text}"
        );
        assert!(config(&[("FACEBOOK_APP_ID", "123")]).is_err());
    }
}
