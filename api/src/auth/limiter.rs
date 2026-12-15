//! A small in-memory limiter of logins, in three parts (the numbers are in `config.rs`):
//!
//! - **per client address** (an IPv6 address counts as its /64): failed logins from one place,
//!   whatever the names; past the limit, 429.
//! - **per pair of user name and address**: failed logins for one name from one place; past the
//!   limit, 429. A successful login clears its failures.
//! - **per user name, from anywhere**: never refuses (that would let anyone lock a user out); past
//!   a threshold every answer for the name, right or wrong, is held back: 250 ms per failure over
//!   the threshold, at most 5 s. This adds latency only: it does not cap parallel attempts. A
//!   success does not clear it; it only ages out.
//!
//! **Reservations.** An attempt reserves an in-flight slot on its keys under one lock, before
//! anything slow happens, so parallel requests cannot all pass the check: a key refuses when its
//! verified failures plus the attempts in flight reach its allowance. The [`Reservation`] then
//! ends exactly once: `failed` (the password was verified and is wrong: the slot becomes a
//! failure), `succeeded` (the pair's failures are cleared, the slots freed), `release` (nothing
//! was verified: a database error, or the request was turned away before hashing: the slots are
//! freed). Dropped without either, as when the client disconnects, it counts as a failure if its
//! verification had started, and is released otherwise.
//!
//! **Bounded, failing closed.** Each map holds at most `max_keys` windows. Only *verified*
//! failures protect a window: a new key in a full map may evict (after the expired windows) the
//! oldest window that is below its allowance, has nothing in flight and is not one of the current
//! attempt's own keys. When nothing can go, the new key shares the map's overflow bucket (small
//! allowance; for names, the bucket's delay); the map is then marked saturated for one window,
//! during which new keys go to the bucket without scanning. A window that went missing reads as
//! "at its limit". Expired windows are swept every few hundred calls. One process only: several
//! instances count on their own, and a large distributed attack is only bounded by the hashing
//! capacity (see `config.rs`).

use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use crate::config::RateLimit;

/// User names are keyed by their first characters only (Django allows 150).
const MAX_NAME_CHARS: usize = 150;
/// Expired windows are swept every this many calls.
const SWEEP_EVERY: u64 = 256;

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
    /// Verified failures in this window.
    count: u32,
    /// Reserved attempts not ended yet.
    in_flight: u32,
    /// The key's allowance: a window with this many verified failures is never evicted.
    allowed: u32,
}

impl Window {
    fn new(now: Instant, allowed: u32) -> Window {
        Window {
            started: now,
            count: 0,
            in_flight: 0,
            allowed,
        }
    }

    fn live(&self, now: Instant, window: Duration) -> bool {
        now.saturating_duration_since(self.started) < window
    }

    /// A new window when this one has expired; the attempts in flight stay.
    fn refresh(&mut self, now: Instant, window: Duration) {
        if !self.live(now, window) {
            self.started = now;
            self.count = 0;
        }
    }
}

/// Where an attempt is counted: its own window, or the map's overflow bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot<K> {
    Own(K),
    Overflow,
}

/// Windows by key, at most `cap` of them, and the overflow bucket.
struct Windows<K> {
    map: HashMap<K, Window>,
    overflow: Window,
    cap: usize,
    window: Duration,
    calls: u64,
    /// While in the future, keys that are not tracked go to the overflow bucket without a scan.
    saturated_until: Option<Instant>,
    warned_at: Option<Instant>,
    name: &'static str,
}

impl<K: Eq + Hash + Clone> Windows<K> {
    fn new(name: &'static str, cap: usize, window: Duration, overflow_allowed: u32) -> Self {
        Windows {
            map: HashMap::new(),
            overflow: Window::new(Instant::now(), overflow_allowed),
            cap,
            window,
            calls: 0,
            saturated_until: None,
            warned_at: None,
            name,
        }
    }

    /// Drops windows that expired and hold nothing in flight.
    fn sweep(&mut self, now: Instant) {
        let window = self.window;
        self.map
            .retain(|_, w| w.live(now, window) || w.in_flight > 0);
        if self.map.len() < self.cap {
            self.saturated_until = None;
        }
    }

    fn saturated(&self, now: Instant) -> bool {
        self.saturated_until.is_some_and(|until| now < until)
    }

    /// The slot of `key`, making a window for it when there is room. `protected`: the keys of the
    /// current attempt, never chosen for eviction.
    fn slot(&mut self, key: &K, allowed: u32, now: Instant, protected: &[K]) -> Slot<K> {
        self.calls += 1;
        if self.calls.is_multiple_of(SWEEP_EVERY) {
            self.sweep(now);
        }
        if self.map.contains_key(key) {
            return Slot::Own(key.clone());
        }
        if self.saturated(now) {
            return Slot::Overflow; // no scan while saturated
        }
        if self.map.len() >= self.cap {
            self.sweep(now);
        }
        if self.map.len() >= self.cap {
            let window = self.window;
            let victim = self
                .map
                .iter()
                .filter(|(k, w)| {
                    w.in_flight == 0
                        && (w.count < w.allowed || !w.live(now, window))
                        && !protected.contains(k)
                })
                .min_by_key(|(_, w)| w.started)
                .map(|(k, _)| k.clone());
            match victim {
                Some(victim) => {
                    self.map.remove(&victim);
                }
                None => {
                    self.saturated_until = Some(now + window);
                    if self
                        .warned_at
                        .is_none_or(|t| now.saturating_duration_since(t) >= window)
                    {
                        self.warned_at = Some(now);
                        tracing::warn!(
                            map = self.name,
                            "login limiter saturated: new keys share the overflow bucket"
                        );
                    }
                    return Slot::Overflow;
                }
            }
        }
        self.map.insert(key.clone(), Window::new(now, allowed));
        Slot::Own(key.clone())
    }

    fn get_mut(&mut self, slot: &Slot<K>) -> Option<&mut Window> {
        match slot {
            Slot::Own(key) => self.map.get_mut(key),
            Slot::Overflow => Some(&mut self.overflow),
        }
    }

    /// Whether the slot is full (verified failures plus attempts in flight), and how long until
    /// its window ends. A missing window is full: fail closed.
    fn full(&mut self, slot: &Slot<K>, now: Instant) -> Option<Duration> {
        let window = self.window;
        match self.get_mut(slot) {
            Some(w) => {
                w.refresh(now, window);
                (w.count + w.in_flight >= w.allowed)
                    .then(|| window - now.saturating_duration_since(w.started))
            }
            None => Some(window),
        }
    }

    /// Verified failures of the slot in its current window (a missing window: none).
    fn failures(&self, slot: &Slot<K>, now: Instant) -> u32 {
        let w = match slot {
            Slot::Own(key) => self.map.get(key),
            Slot::Overflow => Some(&self.overflow),
        };
        w.filter(|w| w.live(now, self.window))
            .map_or(0, |w| w.count)
    }

    fn start(&mut self, slot: &Slot<K>) {
        if let Some(w) = self.get_mut(slot) {
            w.in_flight += 1;
        }
    }

    /// Ends an attempt in flight: as a verified failure, or not.
    fn end(&mut self, slot: &Slot<K>, failed: bool, now: Instant) {
        let window = self.window;
        if let Some(w) = self.get_mut(slot) {
            w.in_flight = w.in_flight.saturating_sub(1);
            if failed {
                w.refresh(now, window);
                w.count += 1;
            }
        }
    }

    /// A failure without a reservation (the name map).
    fn add(&mut self, slot: &Slot<K>, now: Instant) {
        self.start(slot);
        self.end(slot, true, now);
    }
}

struct State {
    blocking: Windows<Key>,
    accounts: Windows<String>,
    /// Refusals since the last warn-level summary.
    limited: u64,
    summarized_at: Option<Instant>,
}

pub struct LoginLimiter {
    limit: RateLimit,
    state: Mutex<State>,
}

/// The slots an attempt holds; see the module's documentation for how it ends.
#[must_use]
pub struct Reservation {
    limiter: Arc<LoginLimiter>,
    slots: Vec<Slot<Key>>,
    name: String,
    verifying: Arc<AtomicBool>,
    ended: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Failed,
    Succeeded,
    Released,
}

impl Reservation {
    /// Set by the verification when it starts (it then holds a hashing permit).
    pub fn verifying_flag(&self) -> Arc<AtomicBool> {
        self.verifying.clone()
    }

    pub fn failed(self) {
        self.failed_at(Instant::now());
    }

    pub fn failed_at(mut self, now: Instant) {
        self.end(End::Failed, now);
    }

    pub fn succeeded(mut self) {
        self.end(End::Succeeded, Instant::now());
    }

    pub fn release(mut self) {
        self.end(End::Released, Instant::now());
    }

    fn end(&mut self, how: End, now: Instant) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        let mut state = self.limiter.lock();
        for slot in &self.slots {
            state.blocking.end(slot, how == End::Failed, now);
            if how == End::Succeeded
                && let Slot::Own(Key::Pair(..)) = slot
                && let Some(w) = state.blocking.get_mut(slot)
            {
                w.count = 0;
            }
        }
        if how == End::Failed {
            let limit = self.limiter.limit;
            let name = std::slice::from_ref(&self.name);
            let slot = state
                .accounts
                .slot(&self.name, limit.account_threshold, now, name);
            state.accounts.add(&slot, now);
        }
    }
}

impl Drop for Reservation {
    /// The request went away before its answer (the client disconnected): a verification that
    /// had started counts as a failure, else nothing is counted.
    fn drop(&mut self) {
        if !self.ended {
            let verified = self.verifying.load(Ordering::SeqCst);
            tracing::info!(
                counted_as_failure = verified,
                "login abandoned before its answer"
            );
            let how = if verified { End::Failed } else { End::Released };
            self.end(how, Instant::now());
        }
    }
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
                blocking: Windows::new(
                    "address",
                    limit.max_keys,
                    limit.window,
                    limit.overflow_allowance,
                ),
                accounts: Windows::new(
                    "account",
                    limit.max_keys,
                    limit.window,
                    limit.account_threshold,
                ),
                limited: 0,
                summarized_at: None,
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

    /// Checks the limits and reserves an in-flight slot on every key, in one step; or how long to
    /// wait.
    pub fn reserve(
        self: &Arc<Self>,
        username: &str,
        addr: Option<IpAddr>,
        now: Instant,
    ) -> Result<Reservation, Duration> {
        let name = name_key(username);
        let keys = self.keys(&name, addr);
        let own: Vec<Key> = keys.iter().map(|(k, _)| k.clone()).collect();
        let mut state = self.lock();
        let mut slots: Vec<Slot<Key>> = Vec::new();
        for (key, allowed) in &keys {
            let slot = state.blocking.slot(key, *allowed, now, &own);
            if !slots.contains(&slot) {
                slots.push(slot);
            }
        }
        let mut wait = Duration::ZERO;
        for slot in &slots {
            if let Some(left) = state.blocking.full(slot, now) {
                wait = wait.max(left);
            }
        }
        if !wait.is_zero() {
            state.limited += 1;
            let window = self.limit.window;
            if state
                .summarized_at
                .is_none_or(|t| now.saturating_duration_since(t) >= window)
            {
                tracing::warn!(
                    limited = state.limited,
                    "login attempts limited since the last summary"
                );
                state.limited = 0;
                state.summarized_at = Some(now);
            } else {
                tracing::debug!("login attempt limited");
            }
            return Err(wait);
        }
        for slot in &slots {
            state.blocking.start(slot);
        }
        drop(state);
        Ok(Reservation {
            limiter: self.clone(),
            slots,
            name,
            verifying: Arc::default(),
            ended: false,
        })
    }

    /// How long to hold the answer to a login for `username`: nothing up to the threshold of
    /// account-wide failures, then `account_step` per failure over it, at most `account_max_delay`.
    /// A name not tracked while the map is saturated takes the overflow bucket's delay.
    pub fn delay(&self, username: &str, now: Instant) -> Duration {
        let state = self.lock();
        let name = name_key(username);
        let slot = if !state.accounts.map.contains_key(&name) && state.accounts.saturated(now) {
            Slot::Overflow
        } else {
            Slot::Own(name)
        };
        let over = state
            .accounts
            .failures(&slot, now)
            .saturating_sub(self.limit.account_threshold);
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
        overflow_allowance: 2,
    };

    fn limiter(limit: RateLimit) -> Arc<LoginLimiter> {
        Arc::new(LoginLimiter::new(limit))
    }

    fn ip(last: u8) -> Option<IpAddr> {
        Some(IpAddr::from([10, 0, 0, last]))
    }

    fn fail(limiter: &Arc<LoginLimiter>, name: &str, addr: Option<IpAddr>, now: Instant, n: u32) {
        for _ in 0..n {
            limiter
                .reserve(name, addr, now)
                .expect("not limited yet")
                .failed_at(now);
        }
    }

    /// A reservation dropped before its verification is released: checking counts nothing.
    fn allowed(
        limiter: &Arc<LoginLimiter>,
        name: &str,
        addr: Option<IpAddr>,
        now: Instant,
    ) -> bool {
        limiter.reserve(name, addr, now).is_ok()
    }

    #[tokio::test(start_paused = true)]
    async fn a_pair_is_limited_but_the_name_is_not_locked_out_elsewhere() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
        fail(&limiter, "anna", ip(1), t0, 3);
        let wait = limiter
            .reserve("anna", ip(1), t0 + Duration::from_secs(20))
            .err()
            .unwrap();
        assert_eq!(wait, Duration::from_secs(40));
        assert_eq!(retry_after_secs(wait), 40);
        assert!(allowed(&limiter, "anna", ip(2), t0));
        assert!(allowed(&limiter, "ben", ip(1), t0));
        assert!(allowed(
            &limiter,
            "anna",
            ip(1),
            t0 + Duration::from_secs(60)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn attempts_in_flight_count_until_they_end() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
        let held: Vec<_> = (0..3)
            .map(|_| limiter.reserve("anna", ip(1), t0).unwrap())
            .collect();
        assert!(
            !allowed(&limiter, "anna", ip(1), t0),
            "three in flight fill the pair"
        );
        for r in held {
            r.release(); // a database error: nothing verified
        }
        assert!(allowed(&limiter, "anna", ip(1), t0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_reservation_counts_only_if_its_verification_started() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
        for _ in 0..10 {
            drop(limiter.reserve("anna", ip(1), t0).unwrap()); // dropped while queued
        }
        assert!(allowed(&limiter, "anna", ip(1), t0), "nothing counted");
        for _ in 0..3 {
            let r = limiter.reserve("anna", ip(1), t0).unwrap();
            r.verifying_flag().store(true, Ordering::SeqCst);
            drop(r); // the client hung up during the hash
        }
        assert!(!allowed(&limiter, "anna", ip(1), t0), "counted as failures");
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_is_limited_for_every_name() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
        for name in ["a", "b", "c", "d", "e"] {
            fail(&limiter, name, ip(1), t0, 1);
        }
        assert!(!allowed(&limiter, "f", ip(1), t0));
        assert!(allowed(&limiter, "f", ip(2), t0));
    }

    #[tokio::test(start_paused = true)]
    async fn success_clears_the_pair_and_frees_the_address_slot() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
        fail(&limiter, "anna", ip(1), t0, 2);
        limiter.reserve("anna", ip(1), t0).unwrap().succeeded();
        fail(&limiter, "anna", ip(1), t0, 2); // the pair: 2 again, not 4
        assert!(allowed(&limiter, "anna", ip(1), t0));
        // the address: 4 failures (the success counted none), one more allowed
        fail(&limiter, "ben", ip(1), t0, 1);
        assert!(!allowed(&limiter, "carl", ip(1), t0));
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_addresses_share_one_bucket() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
        for name in ["a", "b", "c", "d"] {
            fail(&limiter, name, None, t0, 1);
        }
        assert!(!allowed(&limiter, "anyone", None, t0));
        assert!(allowed(&limiter, "anyone", ip(1), t0));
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
        let v4: IpAddr = "192.0.2.7".parse().unwrap();
        assert_eq!(client_key(v4), v4);
    }

    #[tokio::test(start_paused = true)]
    async fn one_ipv6_prefix_is_one_address() {
        let t0 = Instant::now();
        let by_address = limiter(LIMIT);
        for i in 0..5u16 {
            let addr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, i, i, i, i));
            fail(&by_address, &format!("n{i}"), Some(addr), t0, 1);
        }
        let same_prefix = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 9, 9, 9, 9));
        assert!(!allowed(&by_address, "x", Some(same_prefix), t0));
        // and the pair, too: one name from many addresses of one prefix
        let by_pair = limiter(LIMIT);
        for i in 0..3u16 {
            let addr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 2, 0, 0, 0, i));
            fail(&by_pair, "anna", Some(addr), t0, 1);
        }
        let addr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 2, 0, 0, 0, 99));
        assert!(!allowed(&by_pair, "anna", Some(addr), t0));
    }

    #[tokio::test(start_paused = true)]
    async fn account_wide_failures_slow_down_but_never_block() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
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
        // a success (a right password still gets in) does not clear it
        limiter.reserve("anna", ip(50), t0).unwrap().succeeded();
        assert_eq!(limiter.delay("anna", t0), Duration::from_secs(1));
        assert_eq!(
            limiter.delay("ben", t0),
            Duration::ZERO,
            "others are not slowed"
        );

        // the handler sleeps it, whatever the outcome; with the paused clock, exactly
        let before = Instant::now();
        tokio::time::sleep(limiter.delay("anna", Instant::now())).await;
        assert_eq!(before.elapsed(), Duration::from_secs(1));

        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(
            limiter.delay("anna", Instant::now()),
            Duration::ZERO,
            "ages out"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_maps_stay_within_their_caps() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
        let mut now = t0;
        for i in 0..1000u32 {
            now += Duration::from_millis(1);
            let addr = Some(IpAddr::from(i.to_be_bytes()));
            if let Ok(r) = limiter.reserve(&format!("name{i}"), addr, now) {
                r.failed_at(now);
            }
        }
        let (blocking, accounts) = limiter.sizes();
        assert!(blocking <= LIMIT.max_keys, "{blocking}");
        assert!(accounts <= LIMIT.max_keys, "{accounts}");
        let last = Some(IpAddr::from(999u32.to_be_bytes()));
        fail(&limiter, "name999", last, now, 2);
        assert!(!allowed(&limiter, "name999", last, now));
    }

    /// Floods the maps with new keys, each failing once (below every limit).
    fn flood(limiter: &Arc<LoginLimiter>, n: u32, now: Instant) {
        for i in 0..n {
            let addr = Some(IpAddr::from((0x0b00_0000 + i).to_be_bytes()));
            if let Ok(r) = limiter.reserve(&format!("flood{i}"), addr, now) {
                r.failed_at(now);
            }
        }
    }

    const SMALL: RateLimit = RateLimit {
        max_keys: 20,
        ..LIMIT
    };

    #[tokio::test(start_paused = true)]
    async fn a_blocked_address_stays_blocked_when_the_map_is_flooded() {
        let limiter = limiter(SMALL);
        let t0 = Instant::now();
        for name in ["a", "b", "c", "d", "e"] {
            fail(&limiter, name, ip(1), t0, 1);
        }
        assert!(!allowed(&limiter, "f", ip(1), t0));
        flood(&limiter, 500, t0);
        assert!(limiter.sizes().0 <= SMALL.max_keys);
        assert!(!allowed(&limiter, "f", ip(1), t0), "still blocked");
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_pair_stays_blocked_when_the_map_is_flooded() {
        let limiter = limiter(SMALL);
        let t0 = Instant::now();
        fail(&limiter, "anna", ip(2), t0, 3);
        flood(&limiter, 500, t0);
        assert!(!allowed(&limiter, "anna", ip(2), t0), "still blocked");
    }

    #[tokio::test(start_paused = true)]
    async fn a_slowed_name_stays_slowed_when_the_map_is_flooded() {
        let limiter = limiter(SMALL);
        let t0 = Instant::now();
        for i in 0..4 {
            fail(&limiter, "anna", ip(30 + i), t0, 1);
        }
        assert_eq!(limiter.delay("anna", t0), Duration::from_millis(500));
        flood(&limiter, 500, t0);
        assert!(limiter.sizes().1 <= SMALL.max_keys);
        assert_eq!(
            limiter.delay("anna", t0),
            Duration::from_millis(500),
            "still slowed"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_map_full_of_verified_limits_sends_new_keys_to_the_overflow_and_recovers() {
        let limiter = limiter(RateLimit {
            per_pair: 1,
            per_address: 1,
            max_keys: 4,
            ..LIMIT
        });
        let t0 = Instant::now();
        fail(&limiter, "a", ip(1), t0, 1);
        fail(&limiter, "b", ip(2), t0, 1);
        // 4 windows at their limit; new keys share the overflow bucket: 2 failures, then limited
        fail(&limiter, "c", ip(3), t0, 1);
        fail(&limiter, "d", ip(4), t0, 1);
        assert!(
            !allowed(&limiter, "e", ip(5), t0),
            "the overflow bucket is used up"
        );
        assert!(
            !allowed(&limiter, "a", ip(1), t0),
            "the tracked ones stay blocked"
        );
        assert_eq!(limiter.sizes().0, 4);
        assert!(
            allowed(&limiter, "e", ip(5), t0 + Duration::from_secs(60)),
            "recovers"
        );
    }

    /// The reviewer's probe 2: requests that reserve and never hash (dropped while waiting for a
    /// permit) can neither fill the map nor block anybody.
    #[tokio::test(start_paused = true)]
    async fn requests_that_never_hash_cannot_saturate_the_map() {
        let limiter = limiter(SMALL);
        let t0 = Instant::now();
        for i in 0..3000u32 {
            let addr = Some(IpAddr::from((0x0c00_0000 + i / 3).to_be_bytes()));
            for _ in 0..5 {
                if let Ok(r) = limiter.reserve(&format!("n{}", i % 3), addr, t0) {
                    drop(r); // dropped before its verification started
                }
            }
        }
        assert!(limiter.lock().blocking.saturated_until.is_none());
        for i in 0..200u32 {
            let addr = Some(IpAddr::from((0x0d00_0000 + i).to_be_bytes()));
            assert!(allowed(&limiter, "newcomer", addr, t0), "newcomer {i}");
        }
    }

    /// The reviewer's probe 3: a full map with exactly one evictable window. The attempt's pair
    /// key must not evict the address window the same attempt just made, so it stays limited.
    #[tokio::test(start_paused = true)]
    async fn an_attempt_never_evicts_its_own_window() {
        let limiter = limiter(RateLimit {
            max_keys: 2,
            unknown_address: 1,
            ..LIMIT
        });
        let t0 = Instant::now();
        fail(&limiter, "x", None, t0, 1); // the unknown-address window, at its limit
        let mut admitted = 0;
        for _ in 0..1000 {
            if let Ok(r) = limiter.reserve("anna", ip(1), t0) {
                admitted += 1;
                r.failed_at(t0);
            }
        }
        // the map has room for one of the attempt's two windows; the other goes to the overflow
        assert!(
            admitted <= LIMIT.overflow_allowance.max(LIMIT.per_pair) as usize,
            "{admitted} of 1000 admitted"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn names_a_saturated_map_cannot_track_share_the_overflow_delay() {
        let limiter = limiter(RateLimit {
            max_keys: 2,
            ..LIMIT
        });
        let t0 = Instant::now();
        for (n, name) in ["a", "b"].iter().enumerate() {
            for i in 0..3 {
                fail(&limiter, name, ip(10 * n as u8 + i), t0, 1);
            }
        }
        for i in 0..4 {
            fail(&limiter, &format!("new{i}"), ip(100 + i), t0, 1);
        }
        assert_eq!(limiter.sizes().1, 2);
        assert_eq!(limiter.delay("someone", t0), Duration::from_millis(500));
        assert_eq!(limiter.delay("a", t0), Duration::from_millis(250));
        assert_eq!(
            limiter.delay("someone", t0 + Duration::from_secs(60)),
            Duration::ZERO
        );
    }

    #[tokio::test(start_paused = true)]
    async fn long_names_share_one_key() {
        let limiter = limiter(LIMIT);
        let t0 = Instant::now();
        let long = "x".repeat(MAX_NAME_CHARS);
        for i in 0..3 {
            fail(&limiter, &format!("{long}{i}"), ip(1), t0, 1);
        }
        assert!(!allowed(&limiter, &format!("{long}zzz"), ip(1), t0));
    }

    #[test]
    fn retry_after_rounds_up() {
        assert_eq!(retry_after_secs(Duration::from_millis(1)), 1);
        assert_eq!(retry_after_secs(Duration::from_millis(1500)), 2);
        assert_eq!(retry_after_secs(Duration::ZERO), 1);
    }
}
