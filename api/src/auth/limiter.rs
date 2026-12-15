//! A small in-memory limiter of login attempts, per user name and per client address.
//!
//! It lives in one process: several instances of the service each count on their own, so it is
//! not enough behind a load balancer (the README says so).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::RateLimit;

/// Above this many keys, expired windows are dropped on the next attempt.
const PRUNE_ABOVE: usize = 10_000;
/// User names are counted by their first characters only (Django allows 150).
const MAX_KEY_CHARS: usize = 150;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    User(String),
    Addr(IpAddr),
}

#[derive(Clone, Copy, Debug)]
struct Window {
    started: Instant,
    attempts: u32,
}

pub struct LoginLimiter {
    limit: RateLimit,
    windows: Mutex<HashMap<Key, Window>>,
}

impl LoginLimiter {
    pub fn new(limit: RateLimit) -> LoginLimiter {
        LoginLimiter {
            limit,
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// Counts one attempt for `username` and for `addr` (when known), or refuses it, with how long
    /// to wait, when either has used up its window. A refused attempt is not counted.
    pub fn attempt(
        &self,
        username: &str,
        addr: Option<IpAddr>,
        now: Instant,
    ) -> Result<(), Duration> {
        let username: String = username.chars().take(MAX_KEY_CHARS).collect();
        let keys: Vec<Key> = std::iter::once(Key::User(username))
            .chain(addr.map(Key::Addr))
            .collect();
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if windows.len() > PRUNE_ABOVE {
            windows.retain(|_, w| now.saturating_duration_since(w.started) < self.limit.window);
        }

        let mut wait = Duration::ZERO;
        for key in &keys {
            if let Some(w) = windows.get(key) {
                let elapsed = now.saturating_duration_since(w.started);
                if elapsed < self.limit.window && w.attempts >= self.limit.attempts {
                    wait = wait.max(self.limit.window - elapsed);
                }
            }
        }
        if !wait.is_zero() {
            return Err(wait);
        }
        for key in keys {
            let w = windows.entry(key).or_insert(Window {
                started: now,
                attempts: 0,
            });
            if now.saturating_duration_since(w.started) >= self.limit.window {
                *w = Window {
                    started: now,
                    attempts: 0,
                };
            }
            w.attempts += 1;
        }
        Ok(())
    }
}

/// `Retry-After` in whole seconds, rounded up, at least 1.
pub fn retry_after_secs(wait: Duration) -> u64 {
    let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    secs.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: RateLimit = RateLimit {
        attempts: 3,
        window: Duration::from_secs(60),
    };

    fn ip(last: u8) -> Option<IpAddr> {
        Some(IpAddr::from([10, 0, 0, last]))
    }

    #[test]
    fn refuses_a_user_name_after_the_limit_and_recovers() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for i in 0..3 {
            assert!(limiter.attempt("anna", ip(i), t0).is_ok());
        }
        // a fourth address, the same name: refused, for the rest of the window
        let wait = limiter
            .attempt("anna", ip(9), t0 + Duration::from_secs(20))
            .unwrap_err();
        assert_eq!(wait, Duration::from_secs(40));
        assert_eq!(retry_after_secs(wait), 40);
        // other names from a fresh address are not affected
        assert!(limiter.attempt("ben", ip(9), t0).is_ok());
        // the window has passed
        assert!(
            limiter
                .attempt("anna", ip(9), t0 + Duration::from_secs(60))
                .is_ok()
        );
    }

    #[test]
    fn refuses_an_address_after_the_limit() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for name in ["a", "b", "c"] {
            assert!(limiter.attempt(name, ip(1), t0).is_ok());
        }
        assert!(limiter.attempt("d", ip(1), t0).is_err());
        assert!(limiter.attempt("d", ip(2), t0).is_ok());
    }

    #[test]
    fn a_refused_attempt_is_not_counted() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for _ in 0..3 {
            limiter.attempt("anna", None, t0).unwrap();
        }
        for _ in 0..10 {
            assert!(limiter.attempt("anna", None, t0).is_err());
        }
        // "ben" from the same unknown address is not limited: no address key without an address
        assert!(limiter.attempt("ben", None, t0).is_ok());
    }

    #[test]
    fn long_names_share_one_key_and_old_windows_are_pruned() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        let long = "x".repeat(MAX_KEY_CHARS);
        for i in 0..3 {
            limiter.attempt(&format!("{long}{i}"), None, t0).unwrap();
        }
        assert!(limiter.attempt(&format!("{long}zzz"), None, t0).is_err());

        for i in 0..=PRUNE_ABOVE {
            limiter.attempt(&format!("user{i}"), None, t0).unwrap();
        }
        limiter
            .attempt("late", None, t0 + Duration::from_secs(61))
            .unwrap();
        assert_eq!(limiter.windows.lock().unwrap().len(), 1);
    }

    #[test]
    fn retry_after_rounds_up() {
        assert_eq!(retry_after_secs(Duration::from_millis(1)), 1);
        assert_eq!(retry_after_secs(Duration::from_millis(1500)), 2);
        assert_eq!(retry_after_secs(Duration::ZERO), 1);
    }
}
