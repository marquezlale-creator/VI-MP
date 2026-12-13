//! Meeting through an introducer, for a server behind a home router with no port open (NAT punching).
//!
//! The server keeps a "room" at an introducer (`vimp-introducer`, a small UDP service anyone can run on a machine
//! with a public address): every 20 s it sends REGISTER from its game socket, signed with its key (server.key), so
//! the router keeps a mapping open and the introducer learns the server's public address. A player joins with
//! `room:<code>@<introducer>`: the client sends LOOKUP from its own game socket; the introducer answers INTRO with the
//! server's address, and at the same moment tells the server the player's. The server sends PUNCH to the player,
//! which opens its router to the player's packets, and the player's HELLO goes straight to the server. Nothing of the
//! game goes through the introducer. (Ideas from sixm's and gecko-vimp's introducers, Kerosene's and Menyoo's
//! NAT notes; written for VI:MP.)
//!
//! It does not get through every router: two "symmetric" NATs (some mobile and company networks) need a relay,
//! which VI:MP does not run. Datagrams start with `VR` (game messages with `VM`), so neither side mistakes one for
//! the other.
//!
//! ```text
//! REGISTER   VR 1  key[32] t:u64 sig[64]      server -> introducer; sig: Ed25519 of "vimp-rdv-v1" || t (LE)
//! REGISTERED VR 2  room[12] addr              introducer -> server: the room's code and the address it sees
//! LOOKUP     VR 3  room[12]                   player -> introducer
//! INTRO      VR 4  found:u8 addr              introducer -> player (the server's address) and -> server (the player's)
//! PUNCH      VR 5                             server -> player
//! RELAY_REQ  VR 6  room[12]                   player -> introducer: punching failed, relay me
//! RELAY_OFFER VR 7 found:u8 addr              introducer -> player: send the game to this address instead
//! RELAY_DATA VR 8  tag:u32 payload            introducer <-> server: a relayed player's game datagram
//! addr: family:u8 (4 or 6), the address (4 or 16 bytes), port:u16 LE
//! ```
//!
//! The relay (an introducer started with `--relay`): when no PUNCH reaches the player within PUNCH_WAIT, the player
//! asks for a relay port and sends the game there as to a server; the introducer passes each datagram to the server
//! inside RELAY_DATA (over the mapping the server's REGISTERs keep open) and back. The server sees each relayed
//! player at an address of its own made from the tag (`relay_addr`), so nothing else in it changes.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

pub const MAGIC: [u8; 2] = *b"VR";
pub const REGISTER: u8 = 1;
pub const REGISTERED: u8 = 2;
pub const LOOKUP: u8 = 3;
pub const INTRO: u8 = 4;
pub const PUNCH: u8 = 5;
pub const RELAY_REQ: u8 = 6;
pub const RELAY_OFFER: u8 = 7;
pub const RELAY_DATA: u8 = 8;
/// How long a player waits for the server's PUNCH before asking for a relay.
pub const PUNCH_WAIT: Duration = Duration::from_millis(1500);
pub const DEFAULT_PORT: u16 = 7790;
pub const ROOM_LEN: usize = 12;
/// How often a server says it is still there; the introducer forgets a room after ROOM_TTL_S without it.
pub const REGISTER_EVERY: Duration = Duration::from_secs(20);
pub const ROOM_TTL_S: u64 = 70;
/// How far a REGISTER's time may be from the introducer's clock (a replayed one is older).
pub const MAX_SKEW_S: u64 = 300;
const SIGNED: &[u8] = b"vimp-rdv-v1";
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Debug, Clone, PartialEq)]
pub enum Rdv {
    Register { key: [u8; 32], t: u64, sig: [u8; 64] },
    Registered { room: String, addr: SocketAddr },
    Lookup { room: String },
    Intro { found: bool, addr: Option<SocketAddr> },
    Punch,
    RelayReq { room: String },
    RelayOffer { found: bool, addr: Option<SocketAddr> },
    RelayData { tag: u32, payload: Vec<u8> },
}

/// The address a relayed player has in the server: a unique local IPv6 address made of its tag.
pub fn relay_addr(tag: u32) -> SocketAddr {
    SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0xfd56, 0x5652, 0x454c, 0x4159, 0, 0, (tag >> 16) as u16, tag as u16)), 1)
}

/// The tag of a relayed player's address (`relay_addr`); None: a real address.
pub fn relay_tag(a: SocketAddr) -> Option<u32> {
    match a.ip() {
        IpAddr::V6(ip) if a.port() == 1 && ip.segments()[..6] == [0xfd56, 0x5652, 0x454c, 0x4159, 0, 0] => {
            let s = ip.segments();
            Some(u32::from(s[6]) << 16 | u32::from(s[7]))
        }
        _ => None,
    }
}

pub fn is_rdv(b: &[u8]) -> bool {
    b.len() >= 3 && b[..2] == MAGIC
}

/// A server's room code: 12 characters of Crockford's base32 from the SHA-256 of its public key.
pub fn room_of(key: &[u8; 32]) -> String {
    let h = crate::sha256::sha256(key);
    let v = u64::from_be_bytes(h[..8].try_into().unwrap()) >> 4; // 60 bits
    (0..ROOM_LEN).rev().map(|i| ALPHABET[((v >> (i * 5)) & 31) as usize] as char).collect()
}

/// A room code as typed: upper case, i/l read as 1 and o as 0, dashes and spaces left out.
pub fn normalize_room(s: &str) -> Option<String> {
    let mut o = String::new();
    for c in s.chars().filter(|c| *c != '-' && !c.is_whitespace()) {
        let c = match c.to_ascii_uppercase() {
            'I' | 'L' => '1',
            'O' => '0',
            c => c,
        };
        if !ALPHABET.contains(&(c as u8)) || !c.is_ascii() {
            return None;
        }
        o.push(c);
    }
    (o.len() == ROOM_LEN).then_some(o)
}

/// `room:<code>@<introducer host[:port]>` → the code and the introducer as typed (port added if missing).
pub fn parse_room_address(s: &str) -> Option<(String, String)> {
    let rest = s.trim().strip_prefix("room:")?;
    let (code, intro) = rest.split_once('@')?;
    let room = normalize_room(code)?;
    let intro = intro.trim();
    if intro.is_empty() {
        return None;
    }
    let has_port = match intro.strip_prefix('[') {
        Some(r) => r.contains("]:"),
        None => intro.matches(':').count() == 1 && intro.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()),
    };
    Some((room, if has_port { intro.to_string() } else { format!("{intro}:{DEFAULT_PORT}") }))
}

pub fn put_addr(v: &mut Vec<u8>, a: SocketAddr) {
    match a.ip() {
        IpAddr::V4(ip) => {
            v.push(4);
            v.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            v.push(6);
            v.extend_from_slice(&ip.octets());
        }
    }
    v.extend_from_slice(&a.port().to_le_bytes());
}

fn get_addr(b: &[u8]) -> Option<SocketAddr> {
    let (ip, rest): (IpAddr, &[u8]) = match *b.first()? {
        4 => (IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(b.get(1..5)?).ok()?)), b.get(5..)?),
        6 => (IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(b.get(1..17)?).ok()?)), b.get(17..)?),
        _ => return None,
    };
    Some(SocketAddr::new(ip, u16::from_le_bytes(rest.get(..2)?.try_into().ok()?)))
}

impl Rdv {
    pub fn encode(&self) -> Vec<u8> {
        let mut v = MAGIC.to_vec();
        match self {
            Rdv::Register { key, t, sig } => {
                v.push(REGISTER);
                v.extend_from_slice(key);
                v.extend_from_slice(&t.to_le_bytes());
                v.extend_from_slice(sig);
            }
            Rdv::Registered { room, addr } => {
                v.push(REGISTERED);
                v.extend_from_slice(room.as_bytes());
                put_addr(&mut v, *addr);
            }
            Rdv::Lookup { room } => {
                v.push(LOOKUP);
                v.extend_from_slice(room.as_bytes());
            }
            Rdv::Intro { found, addr } => {
                v.push(INTRO);
                v.push(*found as u8);
                if let Some(a) = addr {
                    put_addr(&mut v, *a);
                }
            }
            Rdv::Punch => v.push(PUNCH),
            Rdv::RelayReq { room } => {
                v.push(RELAY_REQ);
                v.extend_from_slice(room.as_bytes());
            }
            Rdv::RelayOffer { found, addr } => {
                v.push(RELAY_OFFER);
                v.push(*found as u8);
                if let Some(a) = addr {
                    put_addr(&mut v, *a);
                }
            }
            Rdv::RelayData { tag, payload } => {
                v.push(RELAY_DATA);
                v.extend_from_slice(&tag.to_le_bytes());
                v.extend_from_slice(payload);
            }
        }
        v
    }

    pub fn decode(b: &[u8]) -> Option<Rdv> {
        if !is_rdv(b) {
            return None;
        }
        let body = &b[3..];
        let room = |s: &[u8]| -> Option<String> { normalize_room(std::str::from_utf8(s.get(..ROOM_LEN)?).ok()?) };
        Some(match b[2] {
            REGISTER if body.len() == 104 => Rdv::Register {
                key: body[..32].try_into().ok()?,
                t: u64::from_le_bytes(body[32..40].try_into().ok()?),
                sig: body[40..104].try_into().ok()?,
            },
            REGISTERED => Rdv::Registered { room: room(body)?, addr: get_addr(body.get(ROOM_LEN..)?)? },
            LOOKUP if body.len() == ROOM_LEN => Rdv::Lookup { room: room(body)? },
            INTRO => {
                let found = *body.first()? != 0;
                Rdv::Intro { found, addr: if found { Some(get_addr(&body[1..])?) } else { None } }
            }
            PUNCH => Rdv::Punch,
            RELAY_REQ if body.len() == ROOM_LEN => Rdv::RelayReq { room: room(body)? },
            RELAY_OFFER => {
                let found = *body.first()? != 0;
                Rdv::RelayOffer { found, addr: if found { Some(get_addr(&body[1..])?) } else { None } }
            }
            RELAY_DATA if body.len() >= 4 => Rdv::RelayData { tag: u32::from_le_bytes(body[..4].try_into().ok()?), payload: body[4..].to_vec() },
            _ => return None,
        })
    }

    /// A REGISTER signed with the server's seed at `unix_s`.
    pub fn register(seed: &[u8; 32], unix_s: u64) -> Rdv {
        let mut msg = SIGNED.to_vec();
        msg.extend_from_slice(&unix_s.to_le_bytes());
        let (key, sig) = crate::identity::sign_bytes(seed, &msg);
        Rdv::Register { key, t: unix_s, sig }
    }
}

/// Whether a REGISTER's signature holds and its time is near `unix_now`.
pub fn register_ok(key: &[u8; 32], t: u64, sig: &[u8; 64], unix_now: u64) -> bool {
    let mut msg = SIGNED.to_vec();
    msg.extend_from_slice(&t.to_le_bytes());
    t.abs_diff(unix_now) <= MAX_SKEW_S && crate::identity::verify_bytes(key, &msg, sig)
}

/// The player's side, whole: the server's address (lookup), then up to PUNCH_WAIT for its PUNCH; with none (or
/// `relay_only`), a relay port from the introducer. The address to send the game to, and whether it is a relay.
pub fn meet(sock: &UdpSocket, introducer: SocketAddr, room: &str, timeout: Duration, relay_only: bool) -> Result<(SocketAddr, bool), String> {
    let host = lookup(sock, introducer, room, timeout)?;
    let old = sock.read_timeout().ok().flatten();
    let mut buf = [0u8; 1500];
    if !relay_only {
        let until = Instant::now() + PUNCH_WAIT;
        while Instant::now() < until {
            let _ = sock.set_read_timeout(Some(until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))));
            if let Ok((n, from)) = sock.recv_from(&mut buf) {
                if from == host && Rdv::decode(&buf[..n]) == Some(Rdv::Punch) {
                    let _ = sock.set_read_timeout(old);
                    return Ok((host, false));
                }
            }
        }
    }
    let ask = Rdv::RelayReq { room: room.to_string() }.encode();
    let start = Instant::now();
    let mut out = Err(format!("no PUNCH from the server, and the introducer {introducer} offers no relay"));
    'outer: while start.elapsed() < timeout {
        let _ = sock.send_to(&ask, introducer);
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            let _ = sock.set_read_timeout(Some(until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))));
            if let Ok((n, from)) = sock.recv_from(&mut buf) {
                match (from == introducer, Rdv::decode(&buf[..n])) {
                    (true, Some(Rdv::RelayOffer { found: true, addr: Some(a) })) => {
                        out = Ok((a, true));
                        break 'outer;
                    }
                    (true, Some(Rdv::RelayOffer { found: false, .. })) => break 'outer,
                    _ => {}
                }
            }
        }
    }
    let _ = sock.set_read_timeout(old);
    out
}

/// The player's side: asks `introducer` for `room` from `sock` (the socket the game then uses), every 500 ms until
/// it answers or `timeout` passes. Some(server address), or None (no answer, or no such room).
pub fn lookup(sock: &UdpSocket, introducer: SocketAddr, room: &str, timeout: Duration) -> Result<SocketAddr, String> {
    let ask = Rdv::Lookup { room: room.to_string() }.encode();
    let old = sock.read_timeout().ok().flatten();
    let start = Instant::now();
    let mut buf = [0u8; 64];
    let mut out = Err(format!("the introducer {introducer} did not answer"));
    'outer: while start.elapsed() < timeout {
        let _ = sock.send_to(&ask, introducer);
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            let _ = sock.set_read_timeout(Some(until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))));
            match sock.recv_from(&mut buf) {
                Ok((n, from)) if from == introducer => match Rdv::decode(&buf[..n]) {
                    Some(Rdv::Intro { found: true, addr: Some(a) }) => {
                        out = Ok(a);
                        break 'outer;
                    }
                    Some(Rdv::Intro { found: false, .. }) => {
                        out = Err(format!("no server in room {room} at {introducer} (is it running, with sv_introducer?)"));
                        break 'outer;
                    }
                    _ => {}
                },
                Ok(_) => {}
                Err(_) => {}
            }
        }
    }
    let _ = sock.set_read_timeout(old);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let v4: SocketAddr = "203.0.113.5:7788".parse().unwrap();
        let v6: SocketAddr = "[2001:db8::1]:30120".parse().unwrap();
        let reg = Rdv::register(&[9u8; 32], 1_700_000_000);
        for m in [
            reg.clone(),
            Rdv::Registered { room: "0123456789AB".into(), addr: v6 },
            Rdv::Lookup { room: "ZZZZZZZZZZZZ".into() },
            Rdv::Intro { found: true, addr: Some(v4) },
            Rdv::Intro { found: false, addr: None },
            Rdv::Punch,
            Rdv::RelayReq { room: "ABCDEFGHJKMN".into() },
            Rdv::RelayOffer { found: true, addr: Some(v4) },
            Rdv::RelayOffer { found: false, addr: None },
            Rdv::RelayData { tag: 0xDEADBEEF, payload: b"VM\x01hello".to_vec() },
        ] {
            assert_eq!(Rdv::decode(&m.encode()), Some(m.clone()), "{m:?}");
        }
        let Rdv::Register { key, t, sig } = reg else { unreachable!() };
        assert!(register_ok(&key, t, &sig, t + 10));
        assert!(!register_ok(&key, t, &sig, t + MAX_SKEW_S + 1), "too old: a replay");
        assert!(!register_ok(&key, t + 1, &sig, t), "the time is signed");
        assert_eq!(Rdv::decode(b"VM\x01hello"), None, "a game message is not one");
        assert_eq!(Rdv::decode(b"VR\x03short"), None);
        let a = relay_addr(0x1234_5678);
        assert_eq!(relay_tag(a), Some(0x1234_5678));
        assert_eq!(relay_tag(v4), None);
        assert_eq!(relay_tag(v6), None);
    }

    #[test]
    fn room_codes_and_addresses() {
        let room = room_of(&[1u8; 32]);
        assert_eq!(room.len(), ROOM_LEN);
        assert_eq!(room, room_of(&[1u8; 32]), "one key, one room");
        assert_ne!(room, room_of(&[2u8; 32]));
        assert_eq!(normalize_room(&format!("{}-{}", room[..6].to_lowercase(), &room[6..])), Some(room.clone()));
        assert_eq!(normalize_room("oil0000000001"), None, "13 characters");
        assert_eq!(normalize_room("OIL000000000"), Some("011000000000".into()));
        assert_eq!(normalize_room("U00000000000"), None, "U is not in the alphabet");
        assert_eq!(
            parse_room_address("room:abcdef-ghjkmn@intro.example.org"),
            Some(("ABCDEFGHJKMN".into(), "intro.example.org:7790".into()))
        );
        assert_eq!(parse_room_address("room:ABCDEFGHJKMN@1.2.3.4:9000").unwrap().1, "1.2.3.4:9000");
        assert_eq!(parse_room_address("room:ABCDEFGHJKMN@[2001:db8::1]:9000").unwrap().1, "[2001:db8::1]:9000");
        assert_eq!(parse_room_address("room:ABCDEFGHJKMN"), None, "the introducer is needed");
        assert_eq!(parse_room_address("1.2.3.4:7788"), None);
    }
}
