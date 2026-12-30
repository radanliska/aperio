//! In-memory throttling of failed logins (ARCHITECTURE 8: protects against password guessing
//! and against locking users out of the directory).
//!
//! Policy: at most [`MAX_FAILURES`] login attempts per username inside a [`WINDOW`]; further
//! attempts for that username are refused (without asking the directory) until the window that
//! started with the first attempt ends. An attempt is **counted when it starts** ([`LoginThrottle::begin`]),
//! not when it fails, so a burst of parallel guesses cannot all slip through before the first
//! failure is recorded. A successful login clears the record ([`LoginThrottle::succeed`]); an
//! attempt that failed because the directory was down is taken back ([`LoginThrottle::refund`]).
//!
//! The key is the username after [`normalize_username`]: lower-cased, whitespace runs collapsed
//! to one space, and characters directories ignore when comparing names removed, so trivial
//! variants of one account ("Alice", " alice", "al\u{ad}ice") share a counter. Behind an ingress
//! the client address is the proxy's, and a directory lockout is per account anyway. Unknown
//! and known users are treated alike, so the limiter reveals nothing about which users exist.
//! State is per replica.
//!
//! Memory is bounded by [`MAX_ENTRIES`]. When the table is full, expired records go first, then
//! the record with the fewest attempts (oldest first): an attacker who floods the table with
//! throw-away usernames evicts other throw-away records, not the counters of accounts under
//! attack.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

/// Failed attempts allowed per window.
pub const MAX_FAILURES: u32 = 5;
/// Length of the counting window.
pub const WINDOW: Duration = Duration::from_secs(5 * 60);
/// Upper bound on tracked usernames (memory guard against flooding with random names).
const MAX_ENTRIES: usize = 20_000;

struct Entry {
    failures: u32,
    window_start: Instant,
}

/// Failed-login limiter.
pub struct LoginThrottle {
    entries: Mutex<HashMap<String, Entry>>,
    max_failures: u32,
}

impl Default for LoginThrottle {
    fn default() -> Self {
        Self::with_limit(MAX_FAILURES)
    }
}

/// Attempts allowed per client address and window by the per-address throttle of the local
/// login. Higher than the per-user limit because one address may be a whole office behind a NAT.
pub const MAX_FAILURES_PER_ADDRESS: u32 = 20;

/// The throttle key of a username: what the directory would most likely treat as the same
/// account. Lower-cased (Unicode-aware), whitespace runs collapsed to one space and trimmed,
/// and format and variation-selector characters that LDAP string preparation (RFC 4518) maps
/// to nothing removed. Other compatibility forms (NFKC) are not folded.
pub fn normalize_username(username: &str) -> String {
    let filtered: String = username
        .chars()
        .filter(|c| !is_ignorable(*c))
        .collect::<String>();
    filtered
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn is_ignorable(c: char) -> bool {
    c.is_control() && !c.is_whitespace()
        || matches!(
            c,
            '\u{ad}' | '\u{34f}' | '\u{1806}' | '\u{180b}'..='\u{180d}' | '\u{200b}'..='\u{200d}'
                | '\u{2060}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
        )
}

impl LoginThrottle {
    /// A limiter that allows `max_failures` attempts per key and [`WINDOW`].
    pub fn with_limit(max_failures: u32) -> Self {
        Self {
            entries: Mutex::default(),
            max_failures,
        }
    }

    /// Counts an attempt for `username` and answers `Err(retry_after)` when the username is
    /// currently blocked (the attempt is then not counted and must not be made).
    pub fn begin(&self, username: &str) -> Result<(), Duration> {
        self.begin_at(username, Instant::now())
    }

    /// Clears the record after a successful login.
    pub fn succeed(&self, username: &str) {
        self.lock().remove(&normalize_username(username));
    }

    /// Takes one counted attempt back: the attempt did not test the password (directory down).
    pub fn refund(&self, username: &str) {
        let k = normalize_username(username);
        let mut map = self.lock();
        if let Some(entry) = map.get_mut(&k) {
            entry.failures = entry.failures.saturating_sub(1);
            if entry.failures == 0 {
                map.remove(&k);
            }
        }
    }

    /// Drops expired records; called periodically.
    pub fn sweep(&self) {
        let now = Instant::now();
        self.lock()
            .retain(|_, e| now.saturating_duration_since(e.window_start) < WINDOW);
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin_at(&self, username: &str, now: Instant) -> Result<(), Duration> {
        let k = normalize_username(username);
        let mut map = self.lock();
        if let Some(entry) = map.get_mut(&k) {
            let age = now.saturating_duration_since(entry.window_start);
            if age >= WINDOW {
                entry.failures = 0;
                entry.window_start = now;
            } else if entry.failures >= self.max_failures {
                return Err(WINDOW - age);
            }
            entry.failures += 1;
            return Ok(());
        }
        if map.len() >= MAX_ENTRIES {
            map.retain(|_, e| now.saturating_duration_since(e.window_start) < WINDOW);
            if map.len() >= MAX_ENTRIES
                && let Some(weakest) = map
                    .iter()
                    .min_by_key(|(_, e)| (e.failures, e.window_start))
                    .map(|(k, _)| k.clone())
            {
                map.remove(&weakest);
            }
        }
        map.insert(
            k,
            Entry {
                failures: 1,
                window_start: now,
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_max_attempts_until_the_window_ends() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for i in 0..MAX_FAILURES {
            let name = ["Alice", "alice", "ALICE ", " alice", "aLiCe"][i as usize];
            assert!(t.begin_at(name, t0).is_ok());
        }
        let wait = t
            .begin_at("alice", t0 + Duration::from_secs(60))
            .unwrap_err();
        assert_eq!(wait, WINDOW - Duration::from_secs(60));
        // A refused attempt is not counted: the window still ends at t0 + WINDOW.
        assert!(t.begin_at("bob", t0).is_ok());
        assert!(t.begin_at("alice", t0 + WINDOW).is_ok());
    }

    #[test]
    fn the_limit_is_configurable_for_the_per_address_throttle() {
        let t = LoginThrottle::with_limit(MAX_FAILURES_PER_ADDRESS);
        let t0 = Instant::now();
        let allowed = (0..100)
            .filter(|_| t.begin_at("203.0.113.9", t0).is_ok())
            .count();
        assert_eq!(allowed, MAX_FAILURES_PER_ADDRESS as usize);
        // Another address is unaffected.
        assert!(t.begin_at("203.0.113.10", t0).is_ok());
        // IPv6 text is a key like any other.
        assert!(t.begin_at("2001:DB8::1", t0).is_ok());
        assert!(t.begin_at("2001:db8::1", t0).is_ok());
    }

    #[test]
    fn parallel_attempts_cannot_overshoot_the_limit() {
        // Every attempt is counted before the directory is asked, so a burst of N concurrent
        // guesses lets exactly MAX_FAILURES through.
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        let allowed = (0..100)
            .filter(|_| t.begin_at("victim", t0).is_ok())
            .count();
        assert_eq!(allowed, MAX_FAILURES as usize);
    }

    #[test]
    fn success_clears_refund_takes_back_and_old_attempts_expire() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        for _ in 0..3 {
            t.begin_at("a", t0).unwrap();
        }
        t.succeed("a");
        assert!(t.is_empty());
        for _ in 0..MAX_FAILURES {
            t.begin_at("a", t0).unwrap();
        }
        assert!(t.begin_at("a", t0).is_err());
        t.refund("a");
        assert!(
            t.begin_at("a", t0).is_ok(),
            "the refunded attempt is free again"
        );
        t.refund("nobody"); // unknown names are ignored
        // After the window the count starts over.
        assert!(
            t.begin_at("a", t0 + WINDOW + Duration::from_secs(1))
                .is_ok()
        );
        assert!(
            t.begin_at("a", t0 + WINDOW + Duration::from_secs(2))
                .is_ok()
        );
    }

    #[test]
    fn variants_of_a_name_share_one_counter() {
        for (a, b) in [
            ("alice", "ALICE"),
            ("alice", "  alice\t"),
            ("alice", "ali\u{ad}ce"),
            ("alice", "ali\u{200b}ce"),
            ("alice", "\u{feff}alice"),
            ("john smith", "John  Smith"),
            ("john smith", "john\u{a0}smith"),
            ("john smith", "JOHN \n SMITH"),
            ("\u{c4}da", "\u{e4}da"),
            ("alice", "al\0ice"),
        ] {
            assert_eq!(
                normalize_username(a),
                normalize_username(b),
                "{a:?} vs {b:?}"
            );
        }
        assert_ne!(normalize_username("alice"), normalize_username("alicf"));
        assert_ne!(normalize_username("alice"), normalize_username("al ice"));
        assert_eq!(normalize_username(""), "");
    }

    #[test]
    fn memory_is_bounded_and_flooding_does_not_evict_accounts_under_attack() {
        let t = LoginThrottle::default();
        let t0 = Instant::now();
        // The victim is blocked.
        for _ in 0..MAX_FAILURES {
            t.begin_at("victim", t0).unwrap();
        }
        for i in 0..MAX_ENTRIES + 500 {
            let _ = t.begin_at(&format!("user{i}"), t0 + Duration::from_millis(i as u64));
        }
        assert!(t.len() <= MAX_ENTRIES);
        assert!(
            t.begin_at("victim", t0 + Duration::from_secs(1)).is_err(),
            "the flood evicted the counter of an account under attack"
        );
    }
}
