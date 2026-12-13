//! Limits on what anyone can make the server do before they are a player: answer the server list's INFO, answer a
//! HELLO (WELCOME, or a REFUSE) and try passwords. UDP's source address can be forged, so an answer bigger than the
//! question, sent as often as asked, turns the server into an amplifier against whoever's address was forged; and a
//! password server answered every wrong guess at once.
//!
//! - INFO: at most [`INFO_RATE`] answers a second to one address (burst [`INFO_BURST`]), and [`INFO_GLOBAL_RATE`] in
//!   all. The server list asks a few times a second at most.
//! - HELLO from an address that is not a player: at most [`HELLO_RATE`] a second per address (burst
//!   [`HELLO_BURST`]); past it the HELLO is not answered (the client repeats it every second anyway).
//! - Wrong passwords: after [`PASSWORD_TRIES`] wrong ones from one address within [`PASSWORD_WINDOW_MS`], its HELLOs
//!   are refused without looking at the password for [`PASSWORD_LOCK_MS`].
//!
//! The tables are kept small: an address idle for [`FORGET_MS`] is forgotten, and at most [`MAX_TRACKED`] are kept
//! (a flood of forged addresses only meets the global limit).
//!
//! Ideas from GotTwoApples (HELLO rate per address), gecko-vimp (answers no bigger than questions, rate limits) and
//! Menyoo DX12 (throttle before login), written anew.

use std::collections::HashMap;
use std::net::IpAddr;

use crate::combat::Bucket;

pub const INFO_RATE: f64 = 10.0;
pub const INFO_BURST: f64 = 20.0;
pub const INFO_GLOBAL_RATE: f64 = 2000.0;
pub const HELLO_RATE: f64 = 5.0;
pub const HELLO_BURST: f64 = 10.0;
pub const PASSWORD_TRIES: u32 = 5;
pub const PASSWORD_WINDOW_MS: u64 = 60_000;
pub const PASSWORD_LOCK_MS: u64 = 60_000;
pub const FORGET_MS: u64 = 120_000;
pub const MAX_TRACKED: usize = 8192;

#[derive(Clone, Debug)]
struct Seen {
    info: Bucket,
    hello: Bucket,
    /// Wrong passwords: how many in the window that began at `.1`.
    wrong: (u32, u64),
    locked_until: u64,
    last: u64,
}

impl Seen {
    fn new(now: u64) -> Seen {
        Seen { info: Bucket::new(INFO_BURST), hello: Bucket::new(HELLO_BURST), wrong: (0, now), locked_until: 0, last: now }
    }
}

/// What was turned away, for the stats line and the tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuardStats {
    pub info_dropped: u64,
    pub hello_dropped: u64,
    pub password_locked: u64,
}

#[derive(Debug)]
pub struct Guard {
    seen: HashMap<IpAddr, Seen>,
    info_all: Bucket,
    swept: u64,
    pub stats: GuardStats,
}

impl Default for Guard {
    fn default() -> Self {
        Guard { seen: HashMap::new(), info_all: Bucket::new(INFO_GLOBAL_RATE), swept: 0, stats: GuardStats::default() }
    }
}

impl Guard {
    fn entry(&mut self, ip: IpAddr, now: u64) -> Option<&mut Seen> {
        if now.saturating_sub(self.swept) >= FORGET_MS / 4 {
            self.swept = now;
            self.seen.retain(|_, s| now.saturating_sub(s.last) < FORGET_MS || s.locked_until > now);
        }
        if !self.seen.contains_key(&ip) && self.seen.len() >= MAX_TRACKED {
            return None;
        }
        let s = self.seen.entry(ip).or_insert_with(|| Seen::new(now));
        s.last = now;
        Some(s)
    }

    /// May an INFO from `ip` be answered now?
    pub fn info(&mut self, ip: IpAddr, now: u64) -> bool {
        let mine = self.entry(ip, now).is_none_or(|s| s.info.take(now, INFO_RATE, INFO_BURST));
        let ok = mine && self.info_all.take(now, INFO_GLOBAL_RATE, INFO_GLOBAL_RATE);
        if !ok {
            self.stats.info_dropped += 1;
        }
        ok
    }

    /// May a HELLO from `ip` (not a player's address) be answered now?
    pub fn hello(&mut self, ip: IpAddr, now: u64) -> bool {
        // Untracked (the table is full): only the per-address limit is lost; INFO's global limit still holds.
        let ok = self.entry(ip, now).is_none_or(|s| s.hello.take(now, HELLO_RATE, HELLO_BURST));
        if !ok {
            self.stats.hello_dropped += 1;
        }
        ok
    }

    /// Is `ip` kept out for guessing passwords? Then how many more seconds.
    pub fn password_locked(&mut self, ip: IpAddr, now: u64) -> Option<u64> {
        let s = self.seen.get(&ip)?;
        if s.locked_until > now {
            self.stats.password_locked += 1;
            Some((s.locked_until - now).div_ceil(1000))
        } else {
            None
        }
    }

    /// A wrong password from `ip`. True when this one locks it.
    pub fn wrong_password(&mut self, ip: IpAddr, now: u64) -> bool {
        let Some(s) = self.entry(ip, now) else { return false };
        if now.saturating_sub(s.wrong.1) > PASSWORD_WINDOW_MS {
            s.wrong = (0, now);
        }
        s.wrong.0 += 1;
        if s.wrong.0 >= PASSWORD_TRIES {
            s.wrong = (0, now);
            s.locked_until = now + PASSWORD_LOCK_MS;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }

    #[test]
    fn info_is_answered_within_its_rate_per_address() {
        let mut g = Guard::default();
        let answered = (0..100).filter(|_| g.info(ip(1), 1000)).count();
        assert_eq!(answered, INFO_BURST as usize);
        assert!(g.info(ip(2), 1000), "another address has its own");
        // A second later, about INFO_RATE more.
        let later = (0..100).filter(|_| g.info(ip(1), 2000)).count();
        assert_eq!(later, INFO_RATE as usize);
        assert_eq!(g.stats.info_dropped, 80 + 90);
    }

    #[test]
    fn hellos_past_the_rate_are_not_answered() {
        let mut g = Guard::default();
        let answered = (0..50).filter(|_| g.hello(ip(1), 0)).count();
        assert_eq!(answered, HELLO_BURST as usize);
        assert!(g.hello(ip(1), 1000));
    }

    #[test]
    fn guessing_passwords_locks_the_address_for_a_while() {
        let mut g = Guard::default();
        for i in 0..PASSWORD_TRIES - 1 {
            assert!(!g.wrong_password(ip(1), i as u64 * 1000));
            assert_eq!(g.password_locked(ip(1), i as u64 * 1000), None);
        }
        assert!(g.wrong_password(ip(1), 5000));
        assert_eq!(g.password_locked(ip(1), 5000), Some(60));
        assert_eq!(g.password_locked(ip(2), 5000), None, "only that address");
        assert_eq!(g.password_locked(ip(1), 5000 + PASSWORD_LOCK_MS), None, "until the lock ends");
        // Wrong guesses spread out over more than the window never lock.
        let mut g = Guard::default();
        for i in 0..20u64 {
            assert!(!g.wrong_password(ip(1), i * (PASSWORD_WINDOW_MS / 2)), "{i}");
        }
    }

    #[test]
    fn idle_addresses_are_forgotten_and_the_table_is_bounded() {
        let mut g = Guard::default();
        for n in 0..=255u8 {
            g.hello(ip(n), 0);
        }
        assert_eq!(g.seen.len(), 256);
        g.hello(ip(1), FORGET_MS + 1);
        assert_eq!(g.seen.len(), 1);
        let mut g = Guard::default();
        for n in 0..(MAX_TRACKED as u32 + 100) {
            let a = IpAddr::from((0x0A00_0000u32 + n).to_be_bytes());
            assert!(g.hello(a, 0));
        }
        assert_eq!(g.seen.len(), MAX_TRACKED);
    }
}
