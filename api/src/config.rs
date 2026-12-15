//! The service's configuration, from the environment. Nothing reads a `.env` file.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use axum::http::HeaderValue;

/// The throw-away database of the repository's `docker-compose.yml`.
pub const DEFAULT_DATABASE_URL: &str = "postgres://postgres:postgres@127.0.0.1:5455/family_todo";
pub const DEFAULT_BIND: &str = "127.0.0.1:8088";
/// The design's token lifetime.
pub const DEFAULT_TOKEN_TTL_DAYS: i64 = 30;
const MAX_TOKEN_TTL_DAYS: i64 = 365;

/// Login attempts allowed per user name and, separately, per client address, in one window.
pub const LOGIN_ATTEMPTS: u32 = 10;
pub const LOGIN_WINDOW: Duration = Duration::from_secs(5 * 60);

#[derive(Clone)]
pub struct Config {
    /// May hold a password: never logged (see the `Debug` impl).
    pub database_url: String,
    pub bind: SocketAddr,
    pub token_ttl: chrono::TimeDelta,
    /// CORS origins; empty: no CORS headers at all (the default).
    pub allowed_origins: Vec<HeaderValue>,
    pub login_limit: RateLimit,
}

/// `attempts` per `window`, for each key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimit {
    pub attempts: u32,
    pub window: Duration,
}

impl Default for RateLimit {
    fn default() -> Self {
        RateLimit {
            attempts: LOGIN_ATTEMPTS,
            window: LOGIN_WINDOW,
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
    /// `DATABASE_URL`, `BIND`, `TOKEN_TTL_DAYS`, `ALLOWED_ORIGINS` (comma separated).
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
        Ok(Config {
            database_url,
            bind,
            token_ttl: chrono::TimeDelta::days(days),
            allowed_origins,
            login_limit: RateLimit::default(),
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
        assert_eq!(
            c.login_limit,
            RateLimit {
                attempts: 10,
                window: Duration::from_secs(300)
            }
        );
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
    }

    #[test]
    fn debug_hides_the_database_url() {
        let c = config(&[("DATABASE_URL", "postgres://u:hunter2@db/x")]).unwrap();
        assert!(!format!("{c:?}").contains("hunter2"));
    }
}
