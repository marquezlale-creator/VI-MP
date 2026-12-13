//! `vimp-bot --audit SECONDS`: one bot joins, stands still and grades what the server sends it: OK, WARN or FAIL
//! per check, and an exit code of 1 on any FAIL, for CI and testers ("does sync still work on this server?").
//! The idea comes from Kerosene's synccheck and gecko-vimp's tests; written for VI:MP.
//!
//! It reads the raw datagrams, so it judges the server, not the bot's own client:
//! - the snapshot rate against the tick rate WELCOME gave (under 25 %: FAIL, under 75 %: WARN);
//! - the longest gap between snapshots (over 1 s: WARN);
//! - every pose finite and within 20 km of the map's origin (else FAIL);
//! - speeds a pose implies against the one before it (over 120 m/s, more than twice: WARN; a teleport may happen);
//! - a pose's time going backwards for one entity, in the same datagram stream (more than twice: WARN);
//! - datagrams larger than 1200 bytes (FAIL: they may not cross the internet whole);
//! - two entities of the same kind within 25 cm (WARN: a duplicate copy);
//! - the round trip of PINGs (p50 and p95; over 250 ms p95: WARN).

use std::collections::BTreeMap;

use vimp_proto::{Msg, Pose};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Ok,
    Warn,
    Fail,
}

impl Verdict {
    pub fn word(self) -> &'static str {
        match self {
            Verdict::Ok => "OK",
            Verdict::Warn => "WARN",
            Verdict::Fail => "FAIL",
        }
    }
}

/// One line of the report.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub name: &'static str,
    pub value: String,
    pub verdict: Verdict,
}

#[derive(Default)]
struct Seen {
    last: Option<(u32, Pose)>,
    poses: u64,
    fast: u32,
    backwards: u32,
}

/// What came from the server, as it came.
#[derive(Default)]
pub struct Audit {
    tick_hz: Option<u16>,
    first: Option<u64>,
    last: Option<u64>,
    snapshots: u64,
    last_snapshot: Option<u64>,
    worst_gap: u64,
    big: u64,
    biggest: usize,
    bad_poses: u64,
    entities: BTreeMap<u16, Seen>,
    rtts: Vec<u64>,
}

pub const MAX_DATAGRAM: usize = 1200;
pub const MAX_COORD: f32 = 20_000.0;
pub const MAX_SPEED: f32 = 120.0;

impl Audit {
    /// A datagram from the server at `now` (the bot's clock, ms).
    pub fn on_datagram(&mut self, b: &[u8], now: u64) {
        self.first.get_or_insert(now);
        self.last = Some(now);
        if b.len() > MAX_DATAGRAM {
            self.big += 1;
        }
        self.biggest = self.biggest.max(b.len());
        match Msg::decode(b) {
            Some(Msg::Welcome { tick_hz, .. }) => self.tick_hz = Some(tick_hz),
            Some(Msg::Pong { t, .. }) if t != 0 && now >= t => self.rtts.push(now - t),
            Some(Msg::Snapshot { moved, .. }) => {
                if let Some(prev) = self.last_snapshot {
                    self.worst_gap = self.worst_gap.max(now - prev);
                }
                self.last_snapshot = Some(now);
                self.snapshots += 1;
                for m in moved {
                    let ok = m.pose.pos.iter().all(|c| c.is_finite() && c.abs() <= MAX_COORD);
                    if !ok {
                        self.bad_poses += 1;
                        continue;
                    }
                    let e = self.entities.entry(m.net).or_default();
                    e.poses += 1;
                    if let Some((pt, pp)) = e.last {
                        let dt = m.t.wrapping_sub(pt) as i32;
                        if dt < 0 {
                            e.backwards += 1;
                            continue;
                        }
                        if dt > 0 {
                            let d = (m.pose.dist2(&pp)).sqrt();
                            if d / (dt as f32 / 1000.0) > MAX_SPEED {
                                e.fast += 1;
                            }
                        }
                    }
                    e.last = Some((m.t, m.pose));
                }
            }
            _ => {}
        }
    }

    /// The report: one line per check.
    pub fn report(&self) -> Vec<Check> {
        let mut out = Vec::new();
        let secs = match (self.first, self.last) {
            (Some(a), Some(b)) if b > a => (b - a) as f64 / 1000.0,
            _ => 0.0,
        };
        // Snapshot rate.
        let (value, verdict) = match self.tick_hz {
            None => ("no WELCOME".to_string(), Verdict::Fail),
            Some(hz) if secs > 0.0 => {
                let rate = self.snapshots as f64 / secs;
                let share = rate / hz as f64;
                let v = if share < 0.25 { Verdict::Fail } else if share < 0.75 { Verdict::Warn } else { Verdict::Ok };
                // The tick's snapshots and, with vimp_relay instant, the batches between them: often more than tick_hz.
                (format!("{rate:.1} snapshots/s (tick {hz}/s)"), v)
            }
            Some(_) => ("nothing received".to_string(), Verdict::Fail),
        };
        out.push(Check { name: "snapshot rate", value, verdict });
        out.push(Check {
            name: "longest gap",
            value: format!("{} ms", self.worst_gap),
            verdict: if self.worst_gap > 1000 { Verdict::Warn } else { Verdict::Ok },
        });
        out.push(Check {
            name: "poses at a real place",
            value: format!("{} not finite or beyond {MAX_COORD} m", self.bad_poses),
            verdict: if self.bad_poses > 0 { Verdict::Fail } else { Verdict::Ok },
        });
        let fast: u32 = self.entities.values().map(|e| e.fast).sum();
        out.push(Check {
            name: "plausible speeds",
            value: format!("{fast} jump(s) over {MAX_SPEED} m/s"),
            verdict: if fast > 2 { Verdict::Warn } else { Verdict::Ok },
        });
        let back: u32 = self.entities.values().map(|e| e.backwards).sum();
        out.push(Check {
            name: "time goes forward",
            value: format!("{back} pose(s) older than the one before"),
            verdict: if back > 2 { Verdict::Warn } else { Verdict::Ok },
        });
        out.push(Check {
            name: "datagram size",
            value: format!("largest {} B, {} over {MAX_DATAGRAM} B", self.biggest, self.big),
            verdict: if self.big > 0 { Verdict::Fail } else { Verdict::Ok },
        });
        // Duplicates: two entities whose newest poses are within 25 cm.
        let last: Vec<(u16, Pose)> = self.entities.iter().filter_map(|(&n, e)| e.last.map(|l| (n, l.1))).collect();
        let mut dups = 0;
        for (i, a) in last.iter().enumerate() {
            for b in &last[i + 1..] {
                if a.1.dist2(&b.1) < 0.25 * 0.25 {
                    dups += 1;
                }
            }
        }
        out.push(Check {
            name: "no duplicate copies",
            value: format!("{} entities seen, {dups} pair(s) within 25 cm", self.entities.len()),
            verdict: if dups > 0 { Verdict::Warn } else { Verdict::Ok },
        });
        let mut r = self.rtts.clone();
        r.sort_unstable();
        let pct = |p: f64| r.get(((r.len() as f64 - 1.0) * p).round() as usize).copied().unwrap_or(0);
        out.push(Check {
            name: "round trip",
            value: if r.is_empty() { "no PONG".into() } else { format!("p50 {} ms, p95 {} ms", pct(0.5), pct(0.95)) },
            verdict: if r.is_empty() { Verdict::Warn } else if pct(0.95) > 250 { Verdict::Warn } else { Verdict::Ok },
        });
        out
    }

    /// The worst verdict of a report.
    pub fn worst(report: &[Check]) -> Verdict {
        report.iter().map(|c| c.verdict).max().unwrap_or(Verdict::Ok)
    }
}

/// The report as a table.
pub fn table(report: &[Check]) -> String {
    let w = report.iter().map(|c| c.name.len()).max().unwrap_or(0);
    report.iter().map(|c| format!("{:<5} {:<w$}  {}\n", c.verdict.word(), c.name, c.value)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vimp_proto::Moved;

    fn snap(tick: u32, moved: Vec<Moved>) -> Vec<u8> {
        Msg::Snapshot { tick, moved }.encode()
    }

    fn at(x: f32) -> Pose {
        Pose { pos: [x, 0.0, 0.0], ..Default::default() }
    }

    #[test]
    fn a_healthy_stream_is_ok() {
        let mut a = Audit::default();
        a.on_datagram(&Msg::Welcome { id: 1, tick_hz: 20, server_ms: 0 }.encode(), 0);
        for i in 0..200u32 {
            let now = 50 * i as u64;
            a.on_datagram(&snap(i, vec![Moved { net: 7, t: i * 50, pose: at(i as f32 * 0.07) }]), now);
            if i % 20 == 0 {
                a.on_datagram(&Msg::Pong { t: now, server_ms: 0 }.encode(), now + 40);
            }
        }
        let r = a.report();
        assert_eq!(Audit::worst(&r), Verdict::Ok, "{}", table(&r));
    }

    #[test]
    fn broken_streams_are_caught() {
        let mut a = Audit::default();
        a.on_datagram(&Msg::Welcome { id: 1, tick_hz: 20, server_ms: 0 }.encode(), 0);
        // 2 snapshots a second (10 % of the rate), a pose 50 km out, a teleporting entity, a duplicate, and a huge datagram.
        for i in 0..20u32 {
            let now = 500 * i as u64;
            let x = if i % 2 == 0 { 0.0 } else { 500.0 };
            a.on_datagram(&snap(i, vec![Moved { net: 7, t: i * 500, pose: at(x) }, Moved { net: 8, t: i * 500, pose: at(x + 0.1) }]), now);
        }
        a.on_datagram(&snap(99, vec![Moved { net: 9, t: 1, pose: at(50_000.0) }]), 10_001);
        a.on_datagram(&vec![0u8; 1300], 10_002);
        let r = a.report();
        let v = |name: &str| r.iter().find(|c| c.name == name).unwrap().verdict;
        assert_eq!(v("snapshot rate"), Verdict::Fail, "{}", table(&r));
        assert_eq!(v("poses at a real place"), Verdict::Fail);
        assert_eq!(v("plausible speeds"), Verdict::Warn);
        assert_eq!(v("no duplicate copies"), Verdict::Warn);
        assert_eq!(v("datagram size"), Verdict::Fail);
        assert_eq!(Audit::worst(&r), Verdict::Fail);
        assert!(table(&r).contains("FAIL  snapshot rate"));
    }
}
