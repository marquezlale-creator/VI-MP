//! NAT punching (vimp_proto::rendezvous): the introducer service (`vimp-introducer`, [`Introducer`]) and the game
//! server's side of it ([`HostLink`], `sv_introducer` in server.cfg). See docs/INTRODUCER.md.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};
use vimp_proto::rendezvous::{self, Rdv};

/// The most datagrams one IP address may send the introducer in a window of WINDOW_MS (a server sends one in 20 s;
/// a player a few while joining).
const PER_IP: u32 = 20;
const WINDOW_MS: u64 = 10_000;
/// The most rooms kept: a flood of keys cannot grow it without end.
const MAX_ROOMS: usize = 100_000;

#[derive(Default)]
pub struct Introducer {
    /// room → the server's public address and when it last registered (ms).
    rooms: HashMap<String, (SocketAddr, u64)>,
    rate: HashMap<IpAddr, (u64, u32)>,
    pub registered: u64,
    pub introduced: u64,
}

impl Introducer {
    pub fn new() -> Introducer {
        Introducer::default()
    }

    pub fn rooms(&self) -> usize {
        self.rooms.len()
    }

    /// The server's address in `room`, if it registered within ROOM_TTL_S.
    pub fn room_addr(&self, room: &str, now_ms: u64) -> Option<SocketAddr> {
        self.rooms.get(room).filter(|(_, at)| now_ms.saturating_sub(*at) <= rendezvous::ROOM_TTL_S * 1000).map(|r| r.0)
    }

    /// One datagram from `from`: what to send, and to whom. `now_ms` is a steady clock, `unix_s` the wall clock
    /// (for the signed time of a REGISTER).
    pub fn handle(&mut self, from: SocketAddr, b: &[u8], now_ms: u64, unix_s: u64) -> Vec<(SocketAddr, Vec<u8>)> {
        let slot = self.rate.entry(from.ip()).or_insert((now_ms, 0));
        if now_ms.saturating_sub(slot.0) >= WINDOW_MS {
            *slot = (now_ms, 0);
        }
        slot.1 += 1;
        if slot.1 > PER_IP {
            return Vec::new();
        }
        match Rdv::decode(b) {
            Some(Rdv::Register { key, t, sig }) if rendezvous::register_ok(&key, t, &sig, unix_s) => {
                let room = rendezvous::room_of(&key);
                if self.rooms.len() >= MAX_ROOMS && !self.rooms.contains_key(&room) {
                    self.prune(now_ms);
                    if self.rooms.len() >= MAX_ROOMS {
                        return Vec::new();
                    }
                }
                self.rooms.insert(room.clone(), (from, now_ms));
                self.registered += 1;
                vec![(from, Rdv::Registered { room, addr: from }.encode())]
            }
            Some(Rdv::Lookup { room }) => match self.rooms.get(&room) {
                Some(&(host, at)) if now_ms.saturating_sub(at) <= rendezvous::ROOM_TTL_S * 1000 => {
                    self.introduced += 1;
                    vec![
                        (from, Rdv::Intro { found: true, addr: Some(host) }.encode()),
                        (host, Rdv::Intro { found: true, addr: Some(from) }.encode()),
                    ]
                }
                _ => vec![(from, Rdv::Intro { found: false, addr: None }.encode())],
            },
            _ => Vec::new(),
        }
    }

    /// Forgets rooms not heard from within their time, and old rate counters.
    pub fn prune(&mut self, now_ms: u64) {
        self.rooms.retain(|_, (_, at)| now_ms.saturating_sub(*at) <= rendezvous::ROOM_TTL_S * 1000);
        self.rate.retain(|_, (at, _)| now_ms.saturating_sub(*at) < WINDOW_MS);
    }
}

/// The most players one introducer relays at once, the bytes a second each may pass each way, and how long an idle
/// relay is kept.
pub const MAX_RELAYS: usize = 64;
pub const RELAY_BYTES_PER_S: u64 = 256 * 1024;
pub const RELAY_IDLE: Duration = Duration::from_secs(60);

struct Relay {
    sock: UdpSocket,
    /// Only datagrams from the address that asked for it (its IP) are passed on; the latest sender is the player.
    player_ip: IpAddr,
    player: Option<SocketAddr>,
    server: SocketAddr,
    last: Instant,
    window: Instant,
    up: u64,
    down: u64,
}

impl Relay {
    /// Whether `n` more bytes fit this second's budget (`up`: player to server).
    fn take(&mut self, n: usize, up: bool) -> bool {
        if self.window.elapsed() >= Duration::from_secs(1) {
            self.window = Instant::now();
            self.up = 0;
            self.down = 0;
        }
        let c = if up { &mut self.up } else { &mut self.down };
        *c += n as u64;
        *c <= RELAY_BYTES_PER_S
    }
}

/// The introducer as `vimp-introducer` runs it: its socket, the rooms, and (with a public address to offer, `--relay`)
/// a relay port for each player whose punching failed.
pub struct Service {
    pub sock: UdpSocket,
    pub intro: Introducer,
    relay_ip: Option<IpAddr>,
    relays: HashMap<u32, Relay>,
    start: Instant,
    pub relayed_bytes: u64,
}

impl Service {
    /// `relay_ip`: the address players reach this machine at, to offer relay ports on (None: no relay).
    pub fn new(sock: UdpSocket, relay_ip: Option<IpAddr>) -> std::io::Result<Service> {
        sock.set_nonblocking(true)?;
        Ok(Service { sock, intro: Introducer::new(), relay_ip, relays: HashMap::new(), start: Instant::now(), relayed_bytes: 0 })
    }

    pub fn relays(&self) -> usize {
        self.relays.len()
    }

    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn offer(&mut self, from: SocketAddr, room: &str) -> Rdv {
        let none = Rdv::RelayOffer { found: false, addr: None };
        let (Some(ip), Some(server)) = (self.relay_ip, self.intro.room_addr(room, self.now_ms())) else { return none };
        // The same player asking again: the same port.
        if let Some(r) = self.relays.values().find(|r| r.player_ip == from.ip() && r.server == server) {
            if let Ok(a) = r.sock.local_addr() {
                return Rdv::RelayOffer { found: true, addr: Some(SocketAddr::new(ip, a.port())) };
            }
        }
        self.relays.retain(|_, r| r.last.elapsed() < RELAY_IDLE);
        if self.relays.len() >= MAX_RELAYS {
            return none;
        }
        let bind = if ip.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let Ok(sock) = UdpSocket::bind(bind) else { return none };
        let (Ok(local), Ok(())) = (sock.local_addr(), sock.set_nonblocking(true)) else { return none };
        let mut tag;
        loop {
            use std::hash::BuildHasher;
            tag = std::collections::hash_map::RandomState::new().hash_one((from, Instant::now())) as u32;
            if tag != 0 && !self.relays.contains_key(&tag) {
                break;
            }
        }
        let now = Instant::now();
        self.relays.insert(tag, Relay { sock, player_ip: from.ip(), player: None, server, last: now, window: now, up: 0, down: 0 });
        Rdv::RelayOffer { found: true, addr: Some(SocketAddr::new(ip, local.port())) }
    }

    /// One round: everything waiting on the sockets, handled. True if anything came.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        let mut buf = [0u8; 2048];
        let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        while let Ok((n, from)) = self.sock.recv_from(&mut buf) {
            any = true;
            match Rdv::decode(&buf[..n]) {
                Some(Rdv::RelayReq { room }) => {
                    let o = self.offer(from, &room).encode();
                    let _ = self.sock.send_to(&o, from);
                }
                Some(Rdv::RelayData { tag, payload }) => {
                    if let Some(r) = self.relays.get_mut(&tag).filter(|r| r.server == from) {
                        if let (Some(p), true) = (r.player, r.take(payload.len(), false)) {
                            r.last = Instant::now();
                            self.relayed_bytes += payload.len() as u64;
                            let _ = r.sock.send_to(&payload, p);
                        }
                    }
                }
                _ => {
                    let now = self.now_ms();
                    for (to, b) in self.intro.handle(from, &buf[..n], now, unix) {
                        let _ = self.sock.send_to(&b, to);
                    }
                }
            }
        }
        let mut up: Vec<(SocketAddr, Vec<u8>)> = Vec::new();
        for (&tag, r) in self.relays.iter_mut() {
            while let Ok((n, from)) = r.sock.recv_from(&mut buf) {
                any = true;
                if from.ip() != r.player_ip || !r.take(n, true) {
                    continue;
                }
                r.player = Some(from);
                r.last = Instant::now();
                up.push((r.server, Rdv::RelayData { tag, payload: buf[..n].to_vec() }.encode()));
            }
        }
        for (to, b) in up {
            self.relayed_bytes += b.len() as u64;
            let _ = self.sock.send_to(&b, to);
        }
        any
    }

    pub fn prune(&mut self) {
        let now = self.now_ms();
        self.intro.prune(now);
        self.relays.retain(|_, r| r.last.elapsed() < RELAY_IDLE);
    }
}

/// What a datagram from the introducer means to the server: PUNCHes to send, a line for the log, and a relayed
/// player's game datagram (from its `relay_addr`).
#[derive(Debug, Default, PartialEq)]
pub struct FromIntroducer {
    pub send: Vec<(SocketAddr, Vec<u8>)>,
    pub log: Option<String>,
    pub relayed: Option<(SocketAddr, Vec<u8>)>,
}

/// The game server's link to an introducer: REGISTER every 20 s from the game socket, and PUNCH to each player the
/// introducer announces.
pub struct HostLink {
    pub introducer: SocketAddr,
    seed: [u8; 32],
    next: Option<Instant>,
    /// The room and the public address the introducer last reported (for the log, once).
    pub room: Option<(String, SocketAddr)>,
}

impl HostLink {
    pub fn new(introducer: SocketAddr, seed: [u8; 32]) -> HostLink {
        HostLink { introducer, seed, next: None, room: None }
    }

    /// The REGISTER to send now, if it is time.
    pub fn poll(&mut self, now: Instant, unix_s: u64) -> Option<Vec<u8>> {
        if self.next.is_some_and(|n| now < n) {
            return None;
        }
        self.next = Some(now + rendezvous::REGISTER_EVERY);
        Some(Rdv::register(&self.seed, unix_s).encode())
    }

    /// A datagram from the introducer.
    pub fn on_packet(&mut self, b: &[u8]) -> FromIntroducer {
        match Rdv::decode(b) {
            Some(Rdv::Registered { room, addr }) => {
                let log = (self.room.as_ref() != Some(&(room.clone(), addr))).then(|| {
                    format!("introducer: room {room}, seen as {addr}; players join with room:{room}@{}", self.introducer)
                });
                self.room = Some((room, addr));
                FromIntroducer { log, ..Default::default() }
            }
            // Three, as one can be lost; the player's own HELLOs keep the way open after.
            Some(Rdv::Intro { found: true, addr: Some(player) }) => {
                FromIntroducer { send: (0..3).map(|_| (player, Rdv::Punch.encode())).collect(), ..Default::default() }
            }
            Some(Rdv::RelayData { tag, payload }) if tag != 0 => {
                FromIntroducer { relayed: Some((rendezvous::relay_addr(tag), payload)), ..Default::default() }
            }
            _ => FromIntroducer::default(),
        }
    }

    /// A datagram for `to`: for a relayed player, what to send the introducer instead (None: send it as it is).
    pub fn wrap(&self, to: SocketAddr, payload: &[u8]) -> Option<Vec<u8>> {
        rendezvous::relay_tag(to).map(|tag| Rdv::RelayData { tag, payload: payload.to_vec() }.encode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn a_registered_room_introduces_both_sides() {
        let mut i = Introducer::new();
        let seed = [3u8; 32];
        let host = a("198.51.100.7:40001");
        let player = a("203.0.113.9:51000");
        let out = i.handle(host, &Rdv::register(&seed, 1000).encode(), 0, 1000);
        let room = rendezvous::room_of(&vimp_proto::identity::sign_bytes(&seed, b"").0);
        assert_eq!(out, vec![(host, Rdv::Registered { room: room.clone(), addr: host }.encode())]);
        let out = i.handle(player, &Rdv::Lookup { room: room.clone() }.encode(), 1_000, 1001);
        assert_eq!(
            out,
            vec![
                (player, Rdv::Intro { found: true, addr: Some(host) }.encode()),
                (host, Rdv::Intro { found: true, addr: Some(player) }.encode())
            ]
        );
        // The host's side punches toward the player.
        let mut link = HostLink::new(a("192.0.2.1:7790"), seed);
        let line = link.on_packet(&Rdv::Registered { room: room.clone(), addr: host }.encode()).log;
        assert!(line.unwrap().contains(&format!("room:{room}@192.0.2.1:7790")));
        assert_eq!(link.on_packet(&Rdv::Registered { room: room.clone(), addr: host }.encode()).log, None, "said once");
        let punches = link.on_packet(&out[1].1).send;
        assert_eq!(punches.len(), 3);
        assert!(punches.iter().all(|(to, b)| *to == player && Rdv::decode(b) == Some(Rdv::Punch)));
        // A room not heard from is forgotten.
        let late = i.handle(player, &Rdv::Lookup { room }.encode(), (rendezvous::ROOM_TTL_S + 1) * 1000, 1100);
        assert_eq!(late, vec![(player, Rdv::Intro { found: false, addr: None }.encode())]);
    }

    #[test]
    fn forged_old_and_floods_are_refused() {
        let mut i = Introducer::new();
        let host = a("198.51.100.7:40001");
        let mut reg = Rdv::register(&[4u8; 32], 1000).encode();
        assert!(i.handle(host, &reg, 0, 1000 + rendezvous::MAX_SKEW_S + 1).is_empty(), "a replayed REGISTER");
        reg[10] ^= 1;
        assert!(i.handle(host, &reg, 0, 1000).is_empty(), "another key without its signature");
        assert_eq!(i.rooms(), 0);
        let flood = a("203.0.113.66:1");
        let ask = Rdv::Lookup { room: "0123456789AB".into() }.encode();
        let answered = (0..50).filter(|_| !i.handle(flood, &ask, 5, 1000).is_empty()).count();
        assert_eq!(answered as u32, PER_IP, "at most PER_IP in a window");
        assert!(!i.handle(flood, &ask, 5 + WINDOW_MS, 1000).is_empty(), "the next window");
    }

    #[test]
    fn the_host_registers_every_20_s() {
        let mut link = HostLink::new(a("192.0.2.1:7790"), [1u8; 32]);
        let t0 = Instant::now();
        assert!(link.poll(t0, 5).is_some());
        assert!(link.poll(t0 + std::time::Duration::from_secs(19), 24).is_none());
        let b = link.poll(t0 + rendezvous::REGISTER_EVERY, 25).unwrap();
        assert!(matches!(Rdv::decode(&b), Some(Rdv::Register { t: 25, .. })));
    }
}
