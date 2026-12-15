//! A small in-memory limiter of failed logins.
//!
//! Two keys, never the user name alone (that would let anyone lock a user out by sending wrong
//! passwords for the name):
//!
//! - the client address: all failures from one address, whatever the names;
//! - the pair (user name, client address): failures for one name from one address. A successful
//!   login clears it.
//!
//! When the client address is unknown, failures go to one conservative global bucket instead.
//! Only failures count. It lives in one process: several instances each count on their own, and
//! guessing spread over many addresses is not stopped by it (the README says so).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::RateLimit;

/// Above this many keys, expired windows are dropped on the next failure.
const PRUNE_ABOVE: usize = 10_000;
/// User names are keyed by their first characters only (Django allows 150).
const MAX_NAME_CHARS: usize = 150;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Addr(IpAddr),
    Pair(String, IpAddr),
    /// Every failure whose client address is unknown.
    UnknownAddr,
}

#[derive(Clone, Copy, Debug)]
struct Window {
    started: Instant,
    failures: u32,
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

    /// The keys of an attempt, each with its allowance.
    fn keys(&self, username: &str, addr: Option<IpAddr>) -> Vec<(Key, u32)> {
        match addr {
            Some(addr) => {
                let name: String = username.chars().take(MAX_NAME_CHARS).collect();
                vec![
                    (Key::Addr(addr), self.limit.per_address),
                    (Key::Pair(name, addr), self.limit.per_pair),
                ]
            }
            None => vec![(Key::UnknownAddr, self.limit.unknown_address)],
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Window>> {
        self.windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// May this attempt go ahead? Otherwise how long to wait: some key used up its window.
    /// Counts nothing.
    pub fn check(
        &self,
        username: &str,
        addr: Option<IpAddr>,
        now: Instant,
    ) -> Result<(), Duration> {
        let windows = self.lock();
        let mut wait = Duration::ZERO;
        for (key, allowed) in self.keys(username, addr) {
            if let Some(w) = windows.get(&key) {
                let elapsed = now.saturating_duration_since(w.started);
                if elapsed < self.limit.window && w.failures >= allowed {
                    wait = wait.max(self.limit.window - elapsed);
                }
            }
        }
        if wait.is_zero() { Ok(()) } else { Err(wait) }
    }

    /// Counts a failed login.
    pub fn failed(&self, username: &str, addr: Option<IpAddr>, now: Instant) {
        let keys = self.keys(username, addr);
        let mut windows = self.lock();
        if windows.len() > PRUNE_ABOVE {
            windows.retain(|_, w| now.saturating_duration_since(w.started) < self.limit.window);
        }
        for (key, _) in keys {
            let w = windows.entry(key).or_insert(Window {
                started: now,
                failures: 0,
            });
            if now.saturating_duration_since(w.started) >= self.limit.window {
                *w = Window {
                    started: now,
                    failures: 0,
                };
            }
            w.failures += 1;
        }
    }

    /// A successful login clears the pair's failures (not the address's).
    pub fn succeeded(&self, username: &str, addr: Option<IpAddr>) {
        if let Some(addr) = addr {
            let name: String = username.chars().take(MAX_NAME_CHARS).collect();
            self.lock().remove(&Key::Pair(name, addr));
        }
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
        per_pair: 3,
        per_address: 5,
        unknown_address: 4,
        window: Duration::from_secs(60),
    };

    fn ip(last: u8) -> Option<IpAddr> {
        Some(IpAddr::from([10, 0, 0, last]))
    }

    fn fail(limiter: &LoginLimiter, name: &str, addr: Option<IpAddr>, now: Instant, times: u32) {
        for _ in 0..times {
            assert!(limiter.check(name, addr, now).is_ok());
            limiter.failed(name, addr, now);
        }
    }

    #[test]
    fn a_pair_is_limited_but_the_name_is_not_locked_out_elsewhere() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        fail(&limiter, "anna", ip(1), t0, 3);
        let wait = limiter
            .check("anna", ip(1), t0 + Duration::from_secs(20))
            .unwrap_err();
        assert_eq!(wait, Duration::from_secs(40));
        assert_eq!(retry_after_secs(wait), 40);
        // the same name from another address: not affected
        assert!(limiter.check("anna", ip(2), t0).is_ok());
        // another name from the same address: not yet (the address allows 5)
        assert!(limiter.check("ben", ip(1), t0).is_ok());
        // the window passes
        assert!(
            limiter
                .check("anna", ip(1), t0 + Duration::from_secs(60))
                .is_ok()
        );
    }

    #[test]
    fn an_address_is_limited_for_every_name() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for name in ["a", "b", "c", "d", "e"] {
            fail(&limiter, name, ip(1), t0, 1);
        }
        assert!(limiter.check("f", ip(1), t0).is_err());
        assert!(limiter.check("f", ip(2), t0).is_ok());
    }

    #[test]
    fn success_clears_the_pair_only() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        fail(&limiter, "anna", ip(1), t0, 2);
        limiter.succeeded("anna", ip(1));
        fail(&limiter, "anna", ip(1), t0, 2); // would be the 4th failure without the reset
        assert!(limiter.check("anna", ip(1), t0).is_ok());
        // the address still remembers all four
        fail(&limiter, "ben", ip(1), t0, 1);
        assert!(limiter.check("carl", ip(1), t0).is_err());
    }

    #[test]
    fn unknown_addresses_share_one_bucket() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for name in ["a", "b", "c", "d"] {
            fail(&limiter, name, None, t0, 1);
        }
        assert!(limiter.check("anyone", None, t0).is_err());
        assert!(limiter.check("anyone", ip(1), t0).is_ok());
    }

    #[test]
    fn checking_counts_nothing() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for _ in 0..100 {
            assert!(limiter.check("anna", ip(1), t0).is_ok());
        }
    }

    #[test]
    fn long_names_share_one_key_and_old_windows_are_pruned() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        let long = "x".repeat(MAX_NAME_CHARS);
        for i in 0..3 {
            limiter.failed(&format!("{long}{i}"), ip(1), t0);
        }
        assert!(limiter.check(&format!("{long}zzz"), ip(1), t0).is_err());

        for i in 0..=PRUNE_ABOVE {
            limiter.failed("x", Some(IpAddr::from((i as u32).to_be_bytes())), t0);
        }
        limiter.failed("late", ip(9), t0 + Duration::from_secs(61));
        assert_eq!(limiter.windows.lock().unwrap().len(), 2);
    }

    #[test]
    fn retry_after_rounds_up() {
        assert_eq!(retry_after_secs(Duration::from_millis(1)), 1);
        assert_eq!(retry_after_secs(Duration::from_millis(1500)), 2);
        assert_eq!(retry_after_secs(Duration::ZERO), 1);
    }
}
