//! A masterlist: the public server list the launcher shows (Servers > Public), as `vimp-masterlist` runs it. Servers
//! with `sv_master 1` POST heartbeats (server/src/master.rs); the launcher GETs the list (cli/src/masterlist.rs).
//! docs/MASTERLIST.md describes both ends.
//!
//! What it checks:
//! - A **signed** heartbeat (`t`, `key`, `sig`; `master::check_signed`) must hold, and its `t` be within MAX_SKEW_S of
//!   the masterlist's clock (an old one replayed is refused). The listing then belongs to the key: another key, or an
//!   unsigned heartbeat, cannot take that address while the listing lives; the key may move to a new address.
//! - `--require-signed` refuses unsigned heartbeats altogether.
//! - Every field is checked (name, port, counts, version); a listing lives TTL_S seconds without a heartbeat.
//! - **Verified**: the masterlist asks the server itself (an INFO request over UDP to the address the heartbeat came
//!   from); only servers that answered are listed, unless `?all=1`.
//! - One heartbeat per address and port every MIN_GAP_MS; at most MAX_LISTINGS listings.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

pub const TTL_S: u64 = 120;
pub const MAX_SKEW_S: u64 = 300;
pub const MIN_GAP_MS: u64 = 10_000;
pub const MAX_LISTINGS: usize = 5_000;
pub const MAX_BODY: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct Listing {
    pub name: String,
    pub addr: SocketAddr,
    pub players: u32,
    pub max_players: u32,
    pub version: String,
    pub locked: bool,
    pub verified: bool,
    pub key: Option<[u8; 32]>,
    pub last_ms: u64,
}

/// A value of a flat JSON object.
#[derive(Debug, Clone, PartialEq)]
pub enum J {
    S(String),
    N(f64),
    B(bool),
    Null,
}

/// A flat JSON object (strings, numbers, booleans, null; no nesting), as heartbeats are. None: not one.
pub fn parse_flat(s: &str) -> Option<Vec<(String, J)>> {
    let b = s.trim().as_bytes();
    let mut i = 0;
    let ws = |i: &mut usize| {
        while *i < b.len() && (b[*i] as char).is_ascii_whitespace() {
            *i += 1;
        }
    };
    let string = |i: &mut usize| -> Option<String> {
        if b.get(*i) != Some(&b'"') {
            return None;
        }
        *i += 1;
        let mut out = Vec::new();
        while *i < b.len() {
            match b[*i] {
                b'"' => {
                    *i += 1;
                    return String::from_utf8(out).ok();
                }
                b'\\' => {
                    let e = *b.get(*i + 1)?;
                    *i += 2;
                    match e {
                        b'"' | b'\\' | b'/' => out.push(e),
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' | b'f' => out.push(b' '),
                        b'u' => {
                            let h = std::str::from_utf8(b.get(*i..*i + 4)?).ok()?;
                            let c = char::from_u32(u32::from_str_radix(h, 16).ok()?).unwrap_or('\u{fffd}');
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                            *i += 4;
                        }
                        _ => return None,
                    }
                }
                c => {
                    out.push(c);
                    *i += 1;
                }
            }
        }
        None
    };
    ws(&mut i);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut out = Vec::new();
    ws(&mut i);
    if b.get(i) == Some(&b'}') {
        return (i + 1 == b.len()).then_some(out);
    }
    loop {
        ws(&mut i);
        let k = string(&mut i)?;
        ws(&mut i);
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        ws(&mut i);
        let v = match *b.get(i)? {
            b'"' => J::S(string(&mut i)?),
            b't' if b[i..].starts_with(b"true") => {
                i += 4;
                J::B(true)
            }
            b'f' if b[i..].starts_with(b"false") => {
                i += 5;
                J::B(false)
            }
            b'n' if b[i..].starts_with(b"null") => {
                i += 4;
                J::Null
            }
            _ => {
                let start = i;
                while i < b.len() && matches!(b[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    i += 1;
                }
                J::N(std::str::from_utf8(&b[start..i]).ok()?.parse().ok()?)
            }
        };
        out.push((k, v));
        ws(&mut i);
        match b.get(i)? {
            b',' => i += 1,
            b'}' => return (i + 1 == b.len()).then_some(out),
            _ => return None,
        }
    }
}

fn jstr(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[derive(Default)]
pub struct Masterlist {
    pub require_signed: bool,
    listings: HashMap<SocketAddr, Listing>,
}

impl Masterlist {
    pub fn new(require_signed: bool) -> Masterlist {
        Masterlist { require_signed, listings: HashMap::new() }
    }

    pub fn len(&self) -> usize {
        self.listings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.listings.is_empty()
    }

    pub fn get(&self, addr: &SocketAddr) -> Option<&Listing> {
        self.listings.get(addr)
    }

    fn live(&self, l: &Listing, now_ms: u64) -> bool {
        now_ms.saturating_sub(l.last_ms) <= TTL_S * 1000
    }

    /// A heartbeat `body` from `ip`: the answer's JSON (`{"ok":true,"verified":..,"ttl":120}`), or why it is refused.
    /// Ok(true in .1) when the server should be asked whether it answers (not verified yet).
    pub fn heartbeat(&mut self, ip: IpAddr, body: &str, now_ms: u64, unix_s: u64) -> Result<(String, bool), String> {
        if body.len() > MAX_BODY {
            return Err("too long".into());
        }
        let fields = parse_flat(body).ok_or("not a JSON object")?;
        let get = |k: &str| fields.iter().find(|f| f.0 == k).map(|f| &f.1);
        let num = |k: &str| match get(k) {
            Some(J::N(n)) if *n >= 0.0 && n.fract() == 0.0 && *n <= u32::MAX as f64 => Some(*n as u32),
            _ => None,
        };
        let name = match get("name") {
            Some(J::S(s)) => crate::master::clean_name(s),
            _ => return Err("no name".into()),
        };
        let port = num("port").filter(|p| (1..=65535).contains(p)).ok_or("no port")? as u16;
        let players = num("players").ok_or("no players")?;
        let max_players = num("max_players").unwrap_or(0);
        if max_players > 1024 || players > max_players.max(players.min(1024)) || players > 1024 {
            return Err("bad player counts".into());
        }
        let version = match get("version") {
            Some(J::S(s)) if s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c)) => s.clone(),
            None | Some(J::Null) => String::new(),
            _ => return Err("bad version".into()),
        };
        let locked = matches!(get("locked"), Some(J::B(true)));
        let key = match crate::master::check_signed(body) {
            Some((_, false)) => return Err("the signature does not hold".into()),
            Some((pk, true)) => {
                let t = num("t").map(u64::from).or_else(|| match get("t") {
                    Some(J::N(n)) if *n >= 0.0 => Some(*n as u64),
                    _ => None,
                });
                match t {
                    Some(t) if t.abs_diff(unix_s) <= MAX_SKEW_S => Some(pk),
                    _ => return Err("the heartbeat's time is too far from ours (replayed, or a wrong clock)".into()),
                }
            }
            None if self.require_signed => return Err("only signed heartbeats are taken".into()),
            None => None,
        };
        let addr = SocketAddr::new(ip, port);
        if let Some(held) = self.listings.get(&addr) {
            if self.live(held, now_ms) {
                if held.key.is_some() && held.key != key {
                    return Err("this address is listed under another key".into());
                }
                if now_ms.saturating_sub(held.last_ms) < MIN_GAP_MS {
                    return Err("too soon".into());
                }
            }
        }
        // The key moved: its old address goes.
        if let Some(k) = key {
            self.listings.retain(|a, l| *a == addr || l.key != Some(k));
        }
        if !self.listings.contains_key(&addr) && self.listings.len() >= MAX_LISTINGS {
            self.prune(now_ms);
            if self.listings.len() >= MAX_LISTINGS {
                return Err("the list is full".into());
            }
        }
        let verified = self.listings.get(&addr).is_some_and(|l| l.verified && self.live(l, now_ms));
        self.listings.insert(addr, Listing { name, addr, players, max_players, version, locked, verified, key, last_ms: now_ms });
        Ok((format!("{{\"ok\":true,\"verified\":{verified},\"ttl\":{TTL_S}}}"), !verified))
    }

    /// The server at `addr` answered an INFO request.
    pub fn mark_verified(&mut self, addr: SocketAddr) {
        if let Some(l) = self.listings.get_mut(&addr) {
            l.verified = true;
        }
    }

    pub fn prune(&mut self, now_ms: u64) {
        self.listings.retain(|_, l| now_ms.saturating_sub(l.last_ms) <= TTL_S * 1000);
    }

    /// `{"servers":[...]}` as cli/src/masterlist.rs reads it: the live listings, verified ones only unless `all`.
    pub fn list_json(&self, now_ms: u64, all: bool) -> String {
        let mut v: Vec<&Listing> = self.listings.values().filter(|l| self.live(l, now_ms) && (all || l.verified)).collect();
        v.sort_by(|a, b| b.players.cmp(&a.players).then(a.name.cmp(&b.name)));
        let items: Vec<String> = v
            .iter()
            .map(|l| {
                format!(
                    "{{\"name\":{},\"ip\":{},\"port\":{},\"players\":{},\"max_players\":{},\"version\":{},\"verified\":{},\"locked\":{},\"signed\":{}}}",
                    jstr(&l.name),
                    jstr(&l.addr.ip().to_string()),
                    l.addr.port(),
                    l.players,
                    if l.max_players == 0 { "null".to_string() } else { l.max_players.to_string() },
                    jstr(&l.version),
                    l.verified,
                    l.locked,
                    l.key.is_some()
                )
            })
            .collect();
        format!("{{\"servers\":[{}]}}", items.join(","))
    }
}

/// One HTTP request's method, path and body, from what came on the connection; None: not complete or not HTTP.
pub fn parse_http(raw: &[u8]) -> Option<(String, String, String)> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let len = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return Some((method, path, String::new()));
    }
    let body = raw.get(end + 4..end + 4 + len)?;
    Some((method, path, String::from_utf8_lossy(body).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::master::{signed_json, Heartbeat};

    fn hb(name: &str, players: usize) -> Heartbeat {
        Heartbeat { name: name.into(), port: 30120, players, max_players: 32, version: "0.2.7".into(), locked: false }
    }
    const IP: &str = "198.51.100.7";

    #[test]
    fn flat_json() {
        assert_eq!(
            parse_flat(r#" {"a":"x\"yé","b":-1.5,"c":true,"d":null} "#),
            Some(vec![("a".into(), J::S("x\"yé".into())), ("b".into(), J::N(-1.5)), ("c".into(), J::B(true)), ("d".into(), J::Null)])
        );
        assert_eq!(parse_flat("{}"), Some(vec![]));
        assert_eq!(parse_flat(r#"{"a":1} x"#), None);
        assert_eq!(parse_flat(r#"{"a":[1]}"#), None, "no nesting");
        assert_eq!(parse_flat(r#"{"a":"open"#), None);
    }

    #[test]
    fn signed_heartbeats_hold_their_address() {
        let mut m = Masterlist::new(false);
        let ip: IpAddr = IP.parse().unwrap();
        let mine = [1u8; 32];
        let body = signed_json(&hb("Mine, with a comma", 3), &mine, 1_000_000);
        let (reply, ask) = m.heartbeat(ip, &body, 0, 1_000_010).unwrap();
        assert_eq!((reply.as_str(), ask), (r#"{"ok":true,"verified":false,"ttl":120}"#, true));
        let addr = SocketAddr::new(ip, 30120);
        assert_eq!(m.get(&addr).unwrap().name, "Mine, with a comma");
        assert!(m.list_json(1, false).contains("\"servers\":[]"), "not verified yet");
        m.mark_verified(addr);
        let list = m.list_json(1, false);
        assert!(list.contains(r#""name":"Mine, with a comma","ip":"198.51.100.7","port":30120,"players":3"#) && list.contains(r#""signed":true"#), "{list}");
        // Someone else's key, or no key, cannot take the address; a forged body does not hold; an old one is refused.
        let other = signed_json(&hb("Fake", 30), &[2u8; 32], 1_000_000);
        assert!(m.heartbeat(ip, &other, 20_000, 1_000_020).unwrap_err().contains("another key"));
        assert!(m.heartbeat(ip, &hb("Fake", 30).json(), 20_000, 1_000_020).unwrap_err().contains("another key"));
        let forged = body.replace(r#""players":3"#, r#""players":30"#);
        assert!(m.heartbeat(ip, &forged, 20_000, 1_000_020).unwrap_err().contains("signature"));
        assert!(m.heartbeat(ip, &body, 20_000, 1_000_000 + MAX_SKEW_S + 1).unwrap_err().contains("time"));
        // Too soon, then fine; it stays verified.
        let again = signed_json(&hb("Mine, with a comma", 4), &mine, 1_000_005);
        assert!(m.heartbeat(ip, &again, 5_000, 1_000_005).unwrap_err().contains("soon"));
        assert_eq!(m.heartbeat(ip, &again, 15_000, 1_000_015).unwrap().0, r#"{"ok":true,"verified":true,"ttl":120}"#);
        // The key moves to a new address: the old listing goes.
        let moved: IpAddr = "203.0.113.20".parse().unwrap();
        m.heartbeat(moved, &again, 30_000, 1_000_030).unwrap();
        assert!(m.get(&addr).is_none() && m.len() == 1);
        // Once the listing died, an unsigned server may use the address.
        assert!(m.heartbeat(moved, &hb("Next", 1).json(), 30_000 + TTL_S * 1000 + 1, 1_000_200).is_ok());
    }

    #[test]
    fn checks_and_require_signed() {
        let mut m = Masterlist::new(true);
        let ip: IpAddr = IP.parse().unwrap();
        assert!(m.heartbeat(ip, &hb("x", 1).json(), 0, 0).unwrap_err().contains("only signed"));
        let mut m = Masterlist::new(false);
        assert!(m.heartbeat(ip, r#"{"name":"x","port":0,"players":1}"#, 0, 0).is_err(), "port 0");
        assert!(m.heartbeat(ip, r#"{"name":"x","port":1,"players":5000,"max_players":32}"#, 0, 0).is_err());
        assert!(m.heartbeat(ip, r#"{"name":"x","port":1,"players":1,"version":"<script>"}"#, 0, 0).is_err());
        assert!(m.heartbeat(ip, &"x".repeat(MAX_BODY + 1), 0, 0).is_err());
        assert!(m.heartbeat(ip, r#"{"name":"^1Red\u0007","port":7788,"players":0}"#, 0, 0).is_ok());
        assert!(m.list_json(0, true).contains(r#""name":"Red""#), "{}", m.list_json(0, true));
        assert!(m.list_json(TTL_S * 1000 + 1, true).contains("[]"), "expired");
    }

    #[test]
    fn http_requests() {
        let raw = b"POST /heartbeat HTTP/1.1\r\nHost: x\r\nContent-Length: 7\r\n\r\n{\"a\":1}";
        assert_eq!(parse_http(raw), Some(("POST".into(), "/heartbeat".into(), "{\"a\":1}".into())));
        assert_eq!(parse_http(b"POST /heartbeat HTTP/1.1\r\nContent-Length: 7\r\n\r\n{\"a\""), None, "not all there yet");
        assert_eq!(parse_http(b"GET /servers?all=1 HTTP/1.1\r\n\r\n").map(|r| r.1), Some("/servers?all=1".into()));
    }
}
