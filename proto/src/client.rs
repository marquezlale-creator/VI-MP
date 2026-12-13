//! The protocol side of a client, with no socket and no game: what to send, and what is known
//! of the other entities. vimp-bot and the tests use it; client/vimp.cpp does the same in C++.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::{blob, latent};
use crate::{newer16, ClockSync, Item, Moved, Msg, Pose, RelRecv, RelSend, Timeline, VERSION};

/// An entity of someone else's, as this client knows it.
#[derive(Debug, Default)]
pub struct Remote {
    pub owner: u16,
    pub kind: u8,
    /// node kind -> (version, data)
    pub nodes: BTreeMap<u8, (u16, Vec<u8>)>,
    pub timeline: Timeline,
}

/// An event from someone else: (entity, shared-clock time, kind, data).
pub type Event = (u16, u32, u8, Vec<u8>);

#[derive(Debug)]
pub struct Client {
    pub name: String,
    /// The install's key, said in HELLO (the server makes the `license:` identifier of it).
    pub key: Option<String>,
    /// The server's password (sv_password). Sent as the proof of the server's CHALLENGE; in clear only to a server
    /// that does not challenge (an older one, which says it needs a password).
    pub password: Option<String>,
    /// The salt of the server's last CHALLENGE, and whether it asked for the password.
    challenge: Option<([u8; 16], bool)>,
    /// The server did not challenge but asked for the password: send it in clear (an older server).
    password_plain: bool,
    /// Resource files kept from earlier visits, by SHA-256 (None: no cache). `hello_cache` tells the server; files
    /// that come whole are kept here; a KIND_FILE_CACHED is taken from here, or asked for again.
    pub cache: Option<std::collections::HashMap<[u8; 32], Vec<u8>>>,
    /// Files asked for again, by resource: its START waits for them.
    wanted: BTreeMap<String, usize>,
    held_starts: BTreeMap<String, Vec<u8>>,
    /// The player's key (32 random bytes; identity.rs): each answer to a CHALLENGE is signed with it.
    pub identity: Option<[u8; 32]>,
    /// The session's REBIND token (WELCOME), and when the server was last heard.
    pub token: Option<u64>,
    last_heard: Option<u64>,
    last_rebind: Option<u64>,
    /// This start's session number, said in HELLO and repeated in WELCOME (0: an older client, sends none).
    pub session: u64,
    pub id: Option<u16>,
    pub refused: Option<String>,
    /// What the server's scripts show while they decide whether to let us in (CONNECTING).
    pub connecting: Option<String>,
    pub clock: ClockSync,
    tx: RelSend,
    rx: RelRecv,
    pub remotes: BTreeMap<u16, Remote>,
    /// My entities other than my player: my number for it -> its network id.
    pub mine: BTreeMap<u16, u16>,
    /// Events received, for the caller to take.
    pub events: Vec<Event>,
    /// Whole blobs from the server (kind, body), for the caller to take.
    pub blobs: Vec<(u8, Vec<u8>)>,
    /// The server hands vehicles over and checks seats (it answered HELLO_VEHICLES).
    pub vehicles: bool,
    /// Vehicles the server handed to me (or kept with me): net -> epoch. Their MOVEs carry the epoch.
    pub driving: BTreeMap<u16, u16>,
    /// Every vehicle's owner as the server last said: net -> (owner, epoch).
    pub owners: BTreeMap<u16, (u16, u16)>,
    /// Who sits where, as the server says: (vehicle, seat) -> player.
    pub seats: BTreeMap<(u16, i8), u16>,
    /// Seat requests of mine the server refused: (vehicle, seat, who holds it, blob::SEAT_*).
    pub refused_seats: Vec<(u16, i8, u16, u8)>,
    /// Seats I was pulled out of by a jack: (vehicle, seat, who took it).
    pub jacked: Vec<(u16, i8, u16)>,
    /// The server puts latent events back together (it answered HELLO_LATENT).
    pub latent: bool,
    latent_out: latent::Outbox,
    latent_in: latent::Inbox,
    asm: blob::Asm,
    my_nodes: HashMap<(u16, u8), (u16, Vec<u8>)>,
    last_hello: Option<u64>,
    last_ping: Option<u64>,
    pings: u32,
    move_seq: u32,
    out: Vec<Vec<u8>>,
}

/// A session number for a new start: never 0, different for each start in this process.
fn new_session(name: &str) -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STARTS: AtomicU64 = AtomicU64::new(0);
    let mut h: u64 = 0x9E37_79B9_7F4A_7C15 ^ STARTS.fetch_add(1, Ordering::Relaxed).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    for c in name.bytes() {
        h = (h ^ c as u64).wrapping_mul(0x0100_0000_01B3);
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    (h ^ t).max(1)
}

impl Client {
    pub fn new(name: &str) -> Client {
        Client {
            name: name.to_string(),
            id: None,
            refused: None,
            connecting: None,
            clock: ClockSync::default(),
            tx: RelSend::default(),
            rx: RelRecv::default(),
            remotes: BTreeMap::new(),
            mine: BTreeMap::new(),
            events: Vec::new(),
            blobs: Vec::new(),
            vehicles: false,
            driving: BTreeMap::new(),
            owners: BTreeMap::new(),
            seats: BTreeMap::new(),
            refused_seats: Vec::new(),
            jacked: Vec::new(),
            latent: false,
            latent_out: latent::Outbox::default(),
            latent_in: latent::Inbox::default(),
            asm: blob::Asm::default(),
            my_nodes: HashMap::new(),
            last_hello: None,
            key: None,
            password: None,
            challenge: None,
            password_plain: false,
            cache: None,
            identity: None,
            wanted: BTreeMap::new(),
            held_starts: BTreeMap::new(),
            token: None,
            last_heard: None,
            last_rebind: None,
            session: new_session(name),
            last_ping: None,
            pings: 0,
            move_seq: 0,
            out: Vec::new(),
        }
    }

    pub fn on_datagram(&mut self, b: &[u8], now: u64) {
        // What shows the server knows our address (a PONG goes to anyone who pings, known or not).
        if !matches!(Msg::decode(b), Some(Msg::Pong { .. })) {
            self.last_heard = Some(now);
        }
        // A password server: answer at once with the proof for this salt.
        if let Some((salt, flags)) = crate::read_challenge(b) {
            if self.id.is_none() {
                let needs = flags & crate::CH_PASSWORD != 0;
                if needs && self.password.as_deref().unwrap_or("").is_empty() {
                    self.refused = Some("this server needs a password".into());
                } else {
                    self.challenge = Some((salt, needs));
                    self.last_hello = None;
                }
            }
            return;
        }
        if let Some((session, text)) = Msg::read_connecting(b) {
            if self.id.is_none() && session == self.session {
                self.connecting = Some(text);
            }
            return;
        }
        let Some(m) = Msg::decode(b) else { return };
        match m {
            // A WELCOME for another start of ours (it came late) is not ours.
            Msg::Welcome { .. } if Msg::welcome_session(b).is_some_and(|s| self.session != 0 && s != self.session) => {}
            Msg::Welcome { id, server_ms, .. } if self.id.is_none() => {
                self.id = Some(id);
                self.token = Msg::welcome_token(b);
                if self.clock.offset.is_none() {
                    self.clock.offset = Some(server_ms as i64 - now as i64);
                }
                // Everything already set goes again: the server is new to us.
                let nodes: Vec<_> = self.my_nodes.iter().map(|(k, v)| (*k, v.clone())).collect();
                for ((net, node), (version, data)) in nodes {
                    self.tx.push(Item::Node { net, node, version, data });
                }
            }
            // An older server asks for the password and never challenges: then in clear, once.
            Msg::Refuse { reason }
                if self.id.is_none()
                    && reason == "this server needs a password"
                    && self.password.as_deref().is_some_and(|p| !p.is_empty())
                    && self.challenge.is_none()
                    && !self.password_plain =>
            {
                self.password_plain = true;
                self.last_hello = None;
            }
            Msg::Refuse { reason } => self.refused = Some(Msg::refuse_text(b).unwrap_or(reason)),
            Msg::Pong { t, server_ms } => self.clock.on_pong(t, server_ms, now),
            Msg::Snapshot { moved, .. } => {
                for Moved { net, t, pose } in moved {
                    if let Some(r) = self.remotes.get_mut(&net) {
                        r.timeline.push(t, pose);
                    }
                }
            }
            Msg::Ack { upto, mask } => self.tx.on_ack_at(upto, mask, now),
            Msg::Rel { seq, item } => {
                for it in self.rx.on_rel(seq, item) {
                    self.on_item(it);
                }
            }
            _ => {}
        }
    }

    fn on_item(&mut self, it: Item) {
        match it {
            Item::Entity { net, owner, kind, local } => {
                if Some(owner) == self.id && local != 0 {
                    self.mine.insert(local, net);
                    return;
                }
                let r = self.remotes.entry(net).or_default();
                r.owner = owner;
                r.kind = kind;
            }
            Item::Gone { net } => {
                self.remotes.remove(&net);
            }
            Item::Node { net, node, version, data } => {
                let r = self.remotes.entry(net).or_default();
                let take = r.nodes.get(&node).is_none_or(|(v, _)| newer16(version, *v));
                if take {
                    r.nodes.insert(node, (version, data));
                }
            }
            Item::Event { net, t, event, data } => self.events.push((net, t, event, data)),
            Item::Blob { kind, more, data } => {
                if let Some((kind, body)) = self.asm.push(kind, more, &data) {
                    match kind {
                        // A latent event: handed over as an ordinary one once it is whole.
                        blob::KIND_LATENT => {
                            if let Some(event) = self.latent_in.push(&body) {
                                self.blobs.push((blob::KIND_EVENT, event));
                            }
                        }
                        // A file we keep: taken from the cache when its hash matches, else asked for whole.
                        blob::KIND_FILE_CACHED => {
                            let Some((res, path, hash)) = blob::read_file_cached(&body) else { return };
                            let kept = self.cache.as_ref().and_then(|c| c.get(&hash)).filter(|b| crate::sha256::sha256(b) == hash).cloned();
                            match kept {
                                Some(bytes) => self.blobs.push((blob::KIND_FILE, blob::file(&res, &path, &bytes))),
                                None => {
                                    *self.wanted.entry(res.clone()).or_default() += 1;
                                    self.send_blob(blob::KIND_FILE_WANT, &blob::file_want(&res, &path));
                                }
                            }
                        }
                        blob::KIND_FILE => {
                            if let Some((res, _, bytes)) = blob::read_file(&body) {
                                if let Some(c) = self.cache.as_mut() {
                                    c.insert(crate::sha256::sha256(&bytes), bytes);
                                }
                                self.blobs.push((kind, body));
                                // The last file asked for again: the START that waited goes now.
                                if let Some(n) = self.wanted.get_mut(&res) {
                                    *n -= 1;
                                    if *n == 0 {
                                        self.wanted.remove(&res);
                                        if let Some(start) = self.held_starts.remove(&res) {
                                            self.blobs.push((blob::KIND_START, start));
                                        }
                                    }
                                }
                            }
                        }
                        blob::KIND_START => {
                            let res = blob::read_start(&body).map(|s| s.0).unwrap_or_default();
                            if self.wanted.contains_key(&res) {
                                self.held_starts.insert(res, body);
                            } else {
                                self.blobs.push((kind, body));
                            }
                        }
                        _ => {
                            self.latent |= kind == blob::KIND_HELLO_LATENT;
                            self.on_vehicle_blob(kind, &body);
                            self.blobs.push((kind, body));
                        }
                    }
                }
            }
            Item::Claim { .. } => {}
        }
    }

    /// HELLO_VEHICLES, KIND_OWNER and KIND_SEAT from the server.
    fn on_vehicle_blob(&mut self, kind: u8, body: &[u8]) {
        match kind {
            blob::KIND_HELLO_VEHICLES => self.vehicles = true,
            blob::KIND_OWNER => {
                let Some((net, owner, epoch, _)) = blob::read_owner(body) else { return };
                self.owners.insert(net, (owner, epoch));
                if Some(owner) == self.id {
                    // Mine to drive now: the server stops sending its poses (it is no longer someone else's).
                    self.driving.insert(net, epoch);
                    self.remotes.remove(&net);
                } else {
                    self.driving.remove(&net);
                    if let Some((&local, _)) = self.mine.iter().find(|(_, &n)| n == net) {
                        self.mine.remove(&local);
                    }
                }
            }
            blob::KIND_SEAT => {
                let Some((net, seat, player, result)) = blob::read_seat(body) else { return };
                if result == blob::SEAT_JACKED {
                    self.jacked.push((net, seat, player));
                } else if result != blob::SEAT_OK {
                    self.refused_seats.push((net, seat, player, result));
                } else if player == 0 {
                    self.seats.remove(&(net, seat));
                } else {
                    self.seats.insert((net, seat), player);
                }
            }
            _ => {}
        }
    }

    /// Say we take vehicles the server hands us (HELLO_VEHICLES).
    /// Tells the server which files this client keeps (KIND_HELLO_CACHE): before HELLO_SCRIPTS.
    pub fn hello_cache(&mut self) {
        let list: Vec<u64> = self.cache.as_ref().map(|c| c.keys().map(blob::hash_prefix).collect()).unwrap_or_default();
        self.send_blob(blob::KIND_HELLO_CACHE, &blob::hello_cache(&list));
    }

    pub fn hello_vehicles(&mut self) {
        self.send_blob(blob::KIND_HELLO_VEHICLES, &[]);
    }

    /// Ask for a seat of a vehicle (-1 the driver's), or leave it.
    pub fn request_seat(&mut self, net: u16, seat: i8, take: bool) {
        self.send_blob(blob::KIND_SEAT_REQUEST, &blob::seat_request(net, seat, take));
    }

    /// Ask to take a seat from the player in it (a jack).
    pub fn request_seat_jack(&mut self, net: u16, seat: i8) {
        self.send_blob(blob::KIND_SEAT_REQUEST, &blob::seat_request_jack(net, seat));
    }

    /// A pose of a vehicle the server handed me, with its epoch; of one of my own (claimed) vehicles, with
    /// the epoch the server last said (0 at first).
    pub fn send_vehicle_move(&mut self, net: u16, pose: Pose, now: u64) {
        let (Some(_), Some(t)) = (self.id, self.server_now(now)) else { return };
        let epoch = self.driving.get(&net).copied().or(self.owners.get(&net).map(|o| o.1)).unwrap_or(0);
        self.move_seq = self.move_seq.wrapping_add(1);
        self.out.push(Msg::move_with_epoch(net, self.move_seq, t, &pose, epoch));
    }

    /// The shared clock now, once known.
    pub fn server_now(&self, now: u64) -> Option<u32> {
        self.clock.server_now(now)
    }

    /// My pose (or that of an entity of mine), stamped with the shared clock.
    pub fn send_move(&mut self, net: u16, pose: Pose, now: u64) {
        let (Some(_), Some(t)) = (self.id, self.server_now(now)) else { return };
        self.move_seq = self.move_seq.wrapping_add(1);
        self.out.push(Msg::Move { net, seq: self.move_seq, t, pose }.encode());
    }

    /// A state node of mine: sent (reliably) only when it changes, and again after a rejoin.
    pub fn set_node(&mut self, net: u16, node: u8, data: Vec<u8>) {
        let e = self.my_nodes.entry((net, node)).or_insert((0, Vec::new()));
        if e.0 != 0 && e.1 == data {
            return;
        }
        e.0 = e.0.wrapping_add(1).max(1);
        e.1 = data.clone();
        let version = e.0;
        if self.id.is_some() {
            self.tx.push(Item::Node { net, node, version, data });
        }
    }

    pub fn event(&mut self, net: u16, event: u8, data: Vec<u8>, now: u64) {
        let (Some(_), Some(t)) = (self.id, self.server_now(now)) else { return };
        self.tx.push(Item::Event { net, t, event, data });
    }

    /// A blob to the server (HELLO_SCRIPTS, a script event), reliably and in order.
    pub fn send_blob(&mut self, kind: u8, body: &[u8]) {
        for it in blob::split(kind, body) {
            self.tx.push(it);
        }
    }

    /// Say we put latent events back together (HELLO_LATENT).
    pub fn hello_latent(&mut self) {
        self.send_blob(blob::KIND_HELLO_LATENT, &[]);
    }

    /// TriggerLatentServerEvent: in pieces at `rate` bytes a second (0: the default); at once to a
    /// server that has not answered HELLO_LATENT. False: too big, or too much waits already.
    pub fn latent_event(&mut self, name: &str, args: &[u8], rate: i64) -> bool {
        let body = blob::event(name, args);
        if self.latent {
            return self.latent_out.push(Arc::new(body), rate);
        }
        self.send_blob(blob::KIND_EVENT, &body);
        true
    }

    pub fn claim(&mut self, local: u16, kind: u8) {
        self.tx.push(Item::Claim { local, kind });
    }

    pub fn release(&mut self, local: u16) {
        if let Some(net) = self.mine.remove(&local) {
            self.tx.push(Item::Gone { net });
        }
    }

    /// Call often (every frame or tick): HELLO until welcomed, PINGs (4 quick ones, then one a
    /// second), reliable items due, the ACK. Returns the datagrams to send.
    pub fn tick(&mut self, now: u64) -> Vec<Vec<u8>> {
        if self.id.is_none() {
            if self.refused.is_none() && self.last_hello.is_none_or(|t| now.saturating_sub(t) >= 1000) {
                let pw = self.password.as_deref().unwrap_or("");
                let field = match self.challenge {
                    Some((salt, needs)) => crate::proof_field(&crate::password_proof(&salt, if needs { pw } else { "" })),
                    _ if self.password_plain => pw.as_bytes().to_vec(),
                    _ => Vec::new(),
                };
                self.out.push(match (&self.key, self.session) {
                    (k, s) if s != 0 => {
                        let mut h = Msg::hello_with_flags(&self.name, k.as_deref().unwrap_or(""), &field, s, crate::HF_CHALLENGE);
                        if let (Some(seed), Some((salt, _))) = (self.identity, self.challenge) {
                            let (pk, sig) = crate::identity::sign(&seed, &salt);
                            h.extend(crate::identity::block(&pk, &sig));
                        }
                        h
                    }
                    (Some(k), _) => Msg::hello_with_key(&self.name, k),
                    (None, _) => Msg::Hello { version: VERSION, name: self.name.clone() }.encode(),
                });
                self.last_hello = Some(now);
            }
        } else {
            // Nothing from the server for 2 s: our router may have given us another port. Once a second, our
            // session's token, so the server moves the session to wherever we now come from.
            if let (Some(token), Some(heard)) = (self.token, self.last_heard) {
                if now.saturating_sub(heard) >= 2000 && self.last_rebind.is_none_or(|t| now.saturating_sub(t) >= 1000) {
                    self.out.push(crate::rebind(token));
                    self.last_rebind = Some(now);
                }
            }
            let every = if self.pings < 4 { 250 } else { 1000 };
            if self.last_ping.is_none_or(|t| now.saturating_sub(t) >= every) {
                self.out.push(Msg::Ping { t: now }.encode());
                self.last_ping = Some(now);
                self.pings += 1;
            }
            for piece in self.latent_out.pump(now, self.tx.unacked()) {
                self.send_blob(blob::KIND_LATENT, &piece);
            }
            for m in self.tx.due(now, 32) {
                self.out.push(m.encode());
            }
        }
        if let Some(a) = self.rx.take_ack() {
            self.out.push(a.encode());
        }
        std::mem::take(&mut self.out)
    }

    pub fn bye(&mut self) -> Vec<u8> {
        Msg::Bye.encode()
    }

    pub fn unacked(&self) -> usize {
        self.tx.unacked()
    }
}
