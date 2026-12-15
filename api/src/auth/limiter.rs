//! A small in-memory limiter of logins, in three parts (the numbers are in `config.rs`):
//!
//! - **per client address** (an IPv6 address counts as its /64): failed logins from one place,
//!   whatever the names; past the limit, 429.
//! - **per pair of user name and address**: failed logins for one name from one place; past the
//!   limit, 429. A successful login clears it.
//! - **per user name, from anywhere**: never blocks (that would let anyone lock a user out), but
//!   past a threshold every login for the name, right or wrong, is answered later: 250 ms per
//!   failure over the threshold, at most 5 s. A success does not clear it; it only ages out.
//!
//! An attempt **reserves** its slot before the password is verified, under one lock, so parallel
//! requests cannot all pass the check before any is counted. A failure keeps the slot; a success
//! clears the pair and gives the address slot back; any other error gives both back.
//! Requests whose address is unknown share one bucket instead of the first two.
//!
//! Each map holds at most `max_keys` keys (expired ones are dropped first, then the oldest), so
//! the limiter cannot be made to eat memory. It lives in one process: several instances each
//! count on their own, and a large distributed attack is not stopped by it.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

use crate::config::RateLimit;

/// User names are keyed by their first characters only (Django allows 150).
const MAX_NAME_CHARS: usize = 150;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Addr(IpAddr),
    Pair(String, IpAddr),
    /// Every attempt whose client address is unknown.
    UnknownAddr,
}

#[derive(Clone, Copy, Debug)]
struct Window {
    started: Instant,
    count: u32,
}

/// Windows by key, at most `cap` of them.
struct Windows<K> {
    map: HashMap<K, Window>,
}

impl<K: Eq + Hash + Clone> Windows<K> {
    fn new() -> Self {
        Windows {
            map: HashMap::new(),
        }
    }

    /// The count of `key` in its current window.
    fn count(&self, key: &K, now: Instant, window: Duration) -> (u32, Duration) {
        match self.map.get(key) {
            Some(w) if now.saturating_duration_since(w.started) < window => {
                (w.count, window - now.saturating_duration_since(w.started))
            }
            _ => (0, Duration::ZERO),
        }
    }

    fn add(&mut self, key: K, now: Instant, window: Duration, cap: usize) {
        if !self.map.contains_key(&key) && self.map.len() >= cap {
            self.map
                .retain(|_, w| now.saturating_duration_since(w.started) < window);
            if self.map.len() >= cap {
                let oldest = self
                    .map
                    .iter()
                    .min_by_key(|(_, w)| w.started)
                    .map(|(k, _)| k.clone());
                if let Some(oldest) = oldest {
                    self.map.remove(&oldest);
                }
            }
        }
        let w = self.map.entry(key).or_insert(Window {
            started: now,
            count: 0,
        });
        if now.saturating_duration_since(w.started) >= window {
            *w = Window {
                started: now,
                count: 0,
            };
        }
        w.count += 1;
    }

    fn give_back(&mut self, key: &K) {
        if let Some(w) = self.map.get_mut(key) {
            w.count = w.count.saturating_sub(1);
        }
    }
}

struct State {
    blocking: Windows<Key>,
    accounts: Windows<String>,
}

pub struct LoginLimiter {
    limit: RateLimit,
    state: Mutex<State>,
}

/// The slots an attempt holds while its password is verified. Hand it back with
/// [`LoginLimiter::succeeded`], [`LoginLimiter::failed`] or [`LoginLimiter::release`].
#[must_use]
pub struct Reservation {
    keys: Vec<Key>,
    name: String,
}

/// IPv4 as it is; an IPv4-mapped IPv6 address as IPv4; any other IPv6 address as its /64, the
/// block one client usually controls.
pub fn client_key(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V4(_) => addr,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(Ipv6Addr::from(v6.to_bits() & !((1u128 << 64) - 1))),
        },
    }
}

fn name_key(username: &str) -> String {
    username.chars().take(MAX_NAME_CHARS).collect()
}

impl LoginLimiter {
    pub fn new(limit: RateLimit) -> LoginLimiter {
        LoginLimiter {
            limit,
            state: Mutex::new(State {
                blocking: Windows::new(),
                accounts: Windows::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The blocking keys of an attempt, each with its allowance.
    fn keys(&self, name: &str, addr: Option<IpAddr>) -> Vec<(Key, u32)> {
        match addr.map(client_key) {
            Some(addr) => vec![
                (Key::Addr(addr), self.limit.per_address),
                (Key::Pair(name.to_owned(), addr), self.limit.per_pair),
            ],
            None => vec![(Key::UnknownAddr, self.limit.unknown_address)],
        }
    }

    /// Checks the limits and counts the attempt, in one step; or how long to wait.
    pub fn reserve(
        &self,
        username: &str,
        addr: Option<IpAddr>,
        now: Instant,
    ) -> Result<Reservation, Duration> {
        let name = name_key(username);
        let keys = self.keys(&name, addr);
        let mut state = self.lock();
        let mut wait = Duration::ZERO;
        for (key, allowed) in &keys {
            let (count, left) = state.blocking.count(key, now, self.limit.window);
            if count >= *allowed {
                wait = wait.max(left);
            }
        }
        if !wait.is_zero() {
            return Err(wait);
        }
        for (key, _) in &keys {
            state
                .blocking
                .add(key.clone(), now, self.limit.window, self.limit.max_keys);
        }
        Ok(Reservation {
            keys: keys.into_iter().map(|(k, _)| k).collect(),
            name,
        })
    }

    /// A wrong password (or no such user): the slots stay counted, and the name's account-wide
    /// failures grow.
    pub fn failed(&self, reservation: Reservation, now: Instant) {
        self.lock().accounts.add(
            reservation.name,
            now,
            self.limit.window,
            self.limit.max_keys,
        );
    }

    /// A successful login: the pair is cleared and the address slot given back. The name's
    /// account-wide failures stay (only time clears them).
    pub fn succeeded(&self, reservation: Reservation) {
        let mut state = self.lock();
        for key in &reservation.keys {
            match key {
                Key::Pair(..) => {
                    state.blocking.map.remove(key);
                }
                _ => state.blocking.give_back(key),
            }
        }
    }

    /// Neither (the database failed): every slot is given back.
    pub fn release(&self, reservation: Reservation) {
        let mut state = self.lock();
        for key in &reservation.keys {
            state.blocking.give_back(key);
        }
    }

    /// How long to hold the answer to a login for `username`: nothing up to the threshold of
    /// account-wide failures, then `account_step` per failure over it, at most `account_max_delay`.
    pub fn delay(&self, username: &str, now: Instant) -> Duration {
        let (failures, _) = self
            .lock()
            .accounts
            .count(&name_key(username), now, self.limit.window);
        let over = failures.saturating_sub(self.limit.account_threshold);
        self.limit
            .account_step
            .saturating_mul(over)
            .min(self.limit.account_max_delay)
    }

    #[cfg(test)]
    fn sizes(&self) -> (usize, usize) {
        let state = self.lock();
        (state.blocking.map.len(), state.accounts.map.len())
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
        account_threshold: 2,
        account_step: Duration::from_millis(250),
        account_max_delay: Duration::from_secs(1),
        max_keys: 100,
    };

    fn ip(last: u8) -> Option<IpAddr> {
        Some(IpAddr::from([10, 0, 0, last]))
    }

    fn fail(limiter: &LoginLimiter, name: &str, addr: Option<IpAddr>, now: Instant, times: u32) {
        for _ in 0..times {
            let r = limiter.reserve(name, addr, now).expect("not limited yet");
            limiter.failed(r, now);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_pair_is_limited_but_the_name_is_not_locked_out_elsewhere() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        fail(&limiter, "anna", ip(1), t0, 3);
        let wait = limiter
            .reserve("anna", ip(1), t0 + Duration::from_secs(20))
            .err()
            .unwrap();
        assert_eq!(wait, Duration::from_secs(40));
        assert_eq!(retry_after_secs(wait), 40);
        assert!(limiter.reserve("anna", ip(2), t0).is_ok());
        assert!(limiter.reserve("ben", ip(1), t0).is_ok());
        assert!(
            limiter
                .reserve("anna", ip(1), t0 + Duration::from_secs(60))
                .is_ok()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn reserving_counts_before_the_outcome_is_known() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        // three attempts in flight at once use up the pair
        let held: Vec<_> = (0..3)
            .map(|_| limiter.reserve("anna", ip(1), t0).unwrap())
            .collect();
        assert!(limiter.reserve("anna", ip(1), t0).is_err());
        // a database error gives the slots back
        for r in held {
            limiter.release(r);
        }
        assert!(limiter.reserve("anna", ip(1), t0).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_is_limited_for_every_name() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for name in ["a", "b", "c", "d", "e"] {
            fail(&limiter, name, ip(1), t0, 1);
        }
        assert!(limiter.reserve("f", ip(1), t0).is_err());
        assert!(limiter.reserve("f", ip(2), t0).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn success_clears_the_pair_and_gives_the_address_slot_back() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        fail(&limiter, "anna", ip(1), t0, 2);
        limiter.succeeded(limiter.reserve("anna", ip(1), t0).unwrap());
        fail(&limiter, "anna", ip(1), t0, 2); // the pair: 2 again, not 4
        assert!(limiter.reserve("anna", ip(1), t0).is_ok_and(|r| {
            limiter.release(r);
            true
        }));
        // the address: 4 failures (the success gave its slot back), one more allowed
        fail(&limiter, "ben", ip(1), t0, 1);
        assert!(limiter.reserve("carl", ip(1), t0).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_addresses_share_one_bucket() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for name in ["a", "b", "c", "d"] {
            fail(&limiter, name, None, t0, 1);
        }
        assert!(limiter.reserve("anyone", None, t0).is_err());
        assert!(limiter.reserve("anyone", ip(1), t0).is_ok());
    }

    #[test]
    fn ipv6_counts_by_its_64_prefix_and_mapped_ipv4_as_ipv4() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff:ffff:ffff:ffff".parse().unwrap();
        let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(client_key(a), "2001:db8:1:2::".parse::<IpAddr>().unwrap());
        assert_eq!(client_key(a), client_key(b));
        assert_ne!(client_key(a), client_key(other));
        let mapped: IpAddr = "::ffff:192.0.2.7".parse().unwrap();
        assert_eq!(client_key(mapped), "192.0.2.7".parse::<IpAddr>().unwrap());
        assert_eq!(
            client_key("192.0.2.7".parse().unwrap()),
            "192.0.2.7".parse::<IpAddr>().unwrap()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn one_ipv6_prefix_is_one_address() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        for i in 0..5u16 {
            let addr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, i, i, i, i));
            fail(&limiter, &format!("n{i}"), Some(addr), t0, 1);
        }
        let same_prefix = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 9, 9, 9, 9));
        assert!(limiter.reserve("x", Some(same_prefix), t0).is_err());
        // and the pair, too: one name from many addresses of one prefix
        let limiter = LoginLimiter::new(LIMIT);
        for i in 0..3u16 {
            let addr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 2, 0, 0, 0, i));
            fail(&limiter, "anna", Some(addr), t0, 1);
        }
        let addr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 2, 0, 0, 0, 99));
        assert!(limiter.reserve("anna", Some(addr), t0).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn account_wide_failures_slow_down_but_never_block() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        // failures from many addresses: no pair or address is limited
        for i in 0..2 {
            fail(&limiter, "anna", ip(i), t0, 1);
        }
        assert_eq!(
            limiter.delay("anna", t0),
            Duration::ZERO,
            "up to the threshold"
        );
        fail(&limiter, "anna", ip(10), t0, 1);
        assert_eq!(limiter.delay("anna", t0), Duration::from_millis(250));
        fail(&limiter, "anna", ip(11), t0, 1);
        assert_eq!(
            limiter.delay("anna", t0),
            Duration::from_millis(500),
            "it grows"
        );
        for i in 20..30 {
            fail(&limiter, "anna", ip(i), t0, 1);
        }
        assert_eq!(limiter.delay("anna", t0), Duration::from_secs(1), "capped");
        // a success (a right password, which still gets in) does not clear it
        limiter.succeeded(limiter.reserve("anna", ip(50), t0).unwrap());
        assert_eq!(limiter.delay("anna", t0), Duration::from_secs(1));
        // others are not slowed down
        assert_eq!(limiter.delay("ben", t0), Duration::ZERO);

        // the handler sleeps it, whatever the outcome; with the paused clock, exactly
        let before = Instant::now();
        tokio::time::sleep(limiter.delay("anna", Instant::now())).await;
        assert_eq!(before.elapsed(), Duration::from_secs(1));

        // it ages out with the window
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(limiter.delay("anna", Instant::now()), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn the_maps_stay_within_their_caps() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        let mut now = t0;
        for i in 0..1000u32 {
            now += Duration::from_millis(1);
            let addr = Some(IpAddr::from(i.to_be_bytes()));
            if let Ok(r) = limiter.reserve(&format!("name{i}"), addr, now) {
                limiter.failed(r, now);
            }
        }
        let (blocking, accounts) = limiter.sizes();
        assert!(blocking <= LIMIT.max_keys, "{blocking}");
        assert!(accounts <= LIMIT.max_keys, "{accounts}");
        // the newest keys are kept
        let last = Some(IpAddr::from(999u32.to_be_bytes()));
        for _ in 0..2 {
            let r = limiter.reserve("name999", last, now).unwrap();
            limiter.failed(r, now);
        }
        assert!(limiter.reserve("name999", last, now).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn long_names_share_one_key() {
        let limiter = LoginLimiter::new(LIMIT);
        let t0 = Instant::now();
        let long = "x".repeat(MAX_NAME_CHARS);
        for i in 0..3 {
            fail(&limiter, &format!("{long}{i}"), ip(1), t0, 1);
        }
        assert!(limiter.reserve(&format!("{long}zzz"), ip(1), t0).is_err());
    }

    #[test]
    fn retry_after_rounds_up() {
        assert_eq!(retry_after_secs(Duration::from_millis(1)), 1);
        assert_eq!(retry_after_secs(Duration::from_millis(1500)), 2);
        assert_eq!(retry_after_secs(Duration::ZERO), 1);
    }
}
