//! Blobs: messages larger than one item (script events, resource files), cut into BLOB items
//! of at most `MAX_DATA` bytes. The reliable lane hands items over in order, so a receiver just
//! appends pieces until one says there are no more.
//!
//! A client that has not sent a blob is never sent one: an older vimp.asi does not know the item,
//! and an item it cannot read would hold its lane. A client that runs scripts says so with HELLO_SCRIPTS.

use crate::{Item, MAX_DATA};

/// Client to server, first thing: "I run scripts" (body: nothing).
pub const KIND_HELLO_SCRIPTS: u8 = 1;
/// A script event, both ways: string name, then the arguments (msgpack, as FiveM packs them).
pub const KIND_EVENT: u8 = 2;
/// Server to client: a file of a resource. string resource, string path, then the bytes.
pub const KIND_FILE: u8 = 3;
/// Server to client: start a resource whose files were sent: string resource, then its client scripts
/// in the order they run (strings). KIND_STOP: the resource's name, the whole body (UTF-8, no
/// length; see `stop`). A START of a resource the client already runs replaces it.
pub const KIND_START: u8 = 4;
pub const KIND_STOP: u8 = 5;
/// Both ways: a state bag key. string bag ("player:3", "global", "entity:12"), string key, msgpack
/// value (nil: removed). A client may only set keys of its own player bag.
pub const KIND_STATE: u8 = 6;
/// Server to client: a replicated convar. string name, string value.
pub const KIND_CONVAR: u8 = 7;
/// Text chat. Client to server: the line (UTF-8). Server to client: u16 sender's player id (0: the
/// server itself), string name, string line (see `chat`).
pub const KIND_CHAT: u8 = 8;
/// Client to server, after WELCOME: "I show chat" (body: nothing). Only such clients are sent KIND_CHAT.
pub const KIND_HELLO_CHAT: u8 = 9;
/// Both ways, after WELCOME (body: nothing). Client: "I take vehicles the server hands me, and ask for seats".
/// Server, in answer: "I hand vehicles over and check seats". Only such clients are sent the three below,
/// and a client sends KIND_SEAT_REQUEST only to a server that answered (an older one ignores both).
pub const KIND_HELLO_VEHICLES: u8 = 10;
/// Server to client: who drives (simulates and reports) a vehicle now: `owner` (see `owner`).
pub const KIND_OWNER: u8 = 11;
/// Client to server: take (or leave) a seat of a vehicle (see `seat_request`).
pub const KIND_SEAT_REQUEST: u8 = 12;
/// Server to client: who sits in a seat now, or why a request of ours was refused (see `seat`).
pub const KIND_SEAT: u8 = 13;
/// Both ways, after WELCOME (body: nothing). Client: "I put latent events back together". Server, in
/// answer: the same. Only such a peer is sent KIND_LATENT; any other gets the event as KIND_EVENT at once.
pub const KIND_HELLO_LATENT: u8 = 14;
/// Both ways: a piece of a latent event (`latent`).
pub const KIND_LATENT: u8 = 15;
/// Both ways, after WELCOME. Client (body: nothing): "I report hits on the others' copies and take hurts".
/// Server, in answer: one byte, its PvP rule (`PVP_*`). Only such clients are sent KIND_HURT, and only their
/// hits are taken; a client sends KIND_HIT only to a server that answered (an older one ignores all three).
pub const KIND_HELLO_COMBAT: u8 = 16;
/// Client to server: our shot or blow took health from another player's copy here (see `hit`).
pub const KIND_HIT: u8 = 17;
/// Server to client: another player's shot or blow took health from us (see `hurt`).
pub const KIND_HURT: u8 = 18;
/// Client to server, every few seconds: what it sent and what it drew of the others since its last report (see
/// `sync_report`). The server compares it with what it relayed and logs the differences (`sync` in the server).
/// An older server ignores it.
pub const KIND_SYNC_REPORT: u8 = 19;
/// Both ways, after WELCOME (body: nothing). Client: "I drop and pick up weapons". Server, in answer: the same,
/// then a KIND_DROPPED for every weapon on the ground (a player who joins late sees them). Only such clients are
/// sent KIND_DROPPED and KIND_PICKED, and only their KIND_DROP and KIND_PICKUP are taken (see `drop`).
pub const KIND_HELLO_DROPS: u8 = 20;
/// Client to server: we dropped a weapon (died, or let it go) (see `drop`).
pub const KIND_DROP: u8 = 21;
/// Server to client: a weapon is on the ground (see `dropped`).
pub const KIND_DROPPED: u8 = 22;
/// Client to server: we pick up that weapon (see `pickup`). The first to ask gets it.
pub const KIND_PICKUP: u8 = 23;
/// Server to client: that weapon is gone from the ground, taken by a player (0: it lay too long, or the server
/// took it) (see `picked`). The taker's game gives the weapon to its own player.
pub const KIND_PICKED: u8 = 24;
/// Both ways (empty). Client to server: we can send our log (vimp.ini log_upload=1). Server to client, the answer
/// of a server that keeps its players' logs (vimp_client_logs on): send it, from its first line, as KIND_LOG.
pub const KIND_HELLO_LOGS: u8 = 25;
/// Client to server, after the server's KIND_HELLO_LOGS: the next whole lines of the client's log (UTF-8, `\n` after
/// each), at most LOG_CHUNK bytes, in order. The server appends them to that player's file.
pub const KIND_LOG: u8 = 26;
/// The most a KIND_LOG carries: small, so that a lost piece holds back little of the reliable channel behind it.
pub const LOG_CHUNK: usize = 1024;
/// Client to server, before KIND_HELLO_SCRIPTS: the resource files I keep from earlier visits (any server), as u16
/// count and count x u64, the first 8 bytes of each file's SHA-256. An older server ignores it. (Idea from
/// gecko-vimp's cached download; written for VI:MP.)
pub const KIND_HELLO_CACHE: u8 = 27;
/// Server to client, in place of a KIND_FILE whose hash the client said it keeps: str resource, str path, then the
/// file's whole SHA-256 (32 bytes). The client takes its kept file only if its hash is that one.
pub const KIND_FILE_CACHED: u8 = 28;
/// Client to server: str resource, str path: I do not have that file after all (KIND_FILE_CACHED): send it.
pub const KIND_FILE_WANT: u8 = 29;
/// Server to client, shared population (vimp_population): u8 role (0 off, 1 guest: the world stays empty and the
/// host's people and cars are shown, 2 host: the game's own people and cars near it are shared), u8 the most people
/// it shares, u8 the most cars, u16 the radius in metres.
pub const KIND_POPULATION: u8 = 30;
pub const POP_OFF: u8 = 0;
pub const POP_GUEST: u8 = 1;
pub const POP_HOST: u8 = 2;
/// The most hashes a KIND_HELLO_CACHE carries.
pub const MAX_CACHE_HASHES: usize = 8192;

/// The PvP rule in the KIND_HELLO_COMBAT answer.
pub const PVP_OFF: u8 = 0;
pub const PVP_OPT_IN: u8 = 1;
pub const PVP_ON: u8 = 2;
pub const PVP_TEAMS: u8 = 3;

/// Why a vehicle changed hands (KIND_OWNER).
pub const OWNER_DRIVER: u8 = 1;
/// Its driver got out: the nearest player who can take it.
pub const OWNER_NEAREST: u8 = 2;
/// Its owner left the server.
pub const OWNER_LEFT: u8 = 3;
/// The player it was handed to sent no pose of it within `vimp_server::HANDOVER_MS`.
pub const OWNER_SILENT: u8 = 4;
/// Its owner went far from it and another player is near (or no one is: the server keeps it); or the server kept it
/// and a player came near.
pub const OWNER_DISTANCE: u8 = 5;

/// KIND_SEAT results: the seat's state (to everyone who sees the vehicle), or a refusal (to the asker).
pub const SEAT_OK: u8 = 0;
pub const SEAT_TAKEN: u8 = 1;
pub const SEAT_TOO_FAR: u8 = 2;
pub const SEAT_NO_VEHICLE: u8 = 3;
/// To the player pulled out of a seat by a jack (`SEAT_REQUEST_JACK`): `player` is who took it. Their game gets
/// their ped out. An older client takes it as a refusal it did not ask for, and does nothing.
pub const SEAT_JACKED: u8 = 4;

/// KIND_SEAT_REQUEST's last byte: leave the seat, take it if free, or take it from the player in it (a jack: the
/// server gives it when its `vimp_jacking` is on). An older server reads any byte but 0 as a take: it refuses a
/// jack with SEAT_TAKEN, as before.
pub const SEAT_REQUEST_LEAVE: u8 = 0;
pub const SEAT_REQUEST_TAKE: u8 = 1;
pub const SEAT_REQUEST_JACK: u8 = 2;

/// The longest chat line, in characters; longer ones are cut.
pub const MAX_CHAT_CHARS: usize = 150;

/// The largest blob a receiver accepts (a resource file, a big event).
pub const MAX_BLOB: usize = 4 << 20;

/// The items that carry `body` as a blob of `kind`. An empty body is one empty item.
pub fn split(kind: u8, body: &[u8]) -> Vec<Item> {
    if body.is_empty() {
        return vec![Item::Blob { kind, more: false, data: vec![] }];
    }
    let n = body.len().div_ceil(MAX_DATA);
    body.chunks(MAX_DATA)
        .enumerate()
        .map(|(i, c)| Item::Blob { kind, more: i + 1 < n, data: c.to_vec() })
        .collect()
}

/// Puts the pieces back together (one per direction and peer).
#[derive(Debug, Default)]
pub struct Asm {
    kind: Option<u8>,
    buf: Vec<u8>,
    /// Too big: the rest of this blob is dropped.
    skip: bool,
}

impl Asm {
    /// A BLOB item's fields; the whole blob once its last piece is in.
    pub fn push(&mut self, kind: u8, more: bool, data: &[u8]) -> Option<(u8, Vec<u8>)> {
        if self.kind != Some(kind) {
            // A new blob (a piece of another kind cannot belong to the one being built).
            self.buf.clear();
            self.skip = false;
            self.kind = Some(kind);
        }
        if !self.skip {
            if self.buf.len() + data.len() > MAX_BLOB {
                self.skip = true;
                self.buf = Vec::new();
            } else {
                self.buf.extend_from_slice(data);
            }
        }
        if more {
            return None;
        }
        self.kind = None;
        let skipped = std::mem::replace(&mut self.skip, false);
        let body = std::mem::take(&mut self.buf);
        (!skipped).then_some((kind, body))
    }
}

/// Strings inside a blob body: u16 length and UTF-8 (names can be longer than a protocol string).
pub fn put_str(out: &mut Vec<u8>, s: &str) {
    let b = &s.as_bytes()[..s.len().min(u16::MAX as usize)];
    out.extend_from_slice(&(b.len() as u16).to_le_bytes());
    out.extend_from_slice(b);
}

/// Reads a string written by `put_str` off the front of `b`.
pub fn take_str<'a>(b: &mut &'a [u8]) -> Option<&'a str> {
    if b.len() < 2 {
        return None;
    }
    let n = u16::from_le_bytes([b[0], b[1]]) as usize;
    if b.len() < 2 + n {
        return None;
    }
    let s = std::str::from_utf8(&b[2..2 + n]).ok()?;
    *b = &b[2 + n..];
    Some(s)
}

/// A script event's body: its name and its packed arguments.
pub fn event(name: &str, args: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(2 + name.len() + args.len());
    put_str(&mut v, name);
    v.extend_from_slice(args);
    v
}

pub fn read_event(mut b: &[u8]) -> Option<(String, Vec<u8>)> {
    let name = take_str(&mut b)?.to_string();
    Some((name, b.to_vec()))
}

/// A resource file's body.
pub fn file(resource: &str, path: &str, bytes: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + resource.len() + path.len() + bytes.len());
    put_str(&mut v, resource);
    put_str(&mut v, path);
    v.extend_from_slice(bytes);
    v
}

pub fn state(bag: &str, key: &str, value: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    put_str(&mut v, bag);
    put_str(&mut v, key);
    v.extend_from_slice(value);
    v
}

pub fn read_state(b: &[u8]) -> Option<(String, String, Vec<u8>)> {
    read_file(b)
}

pub fn convar(name: &str, value: &str) -> Vec<u8> {
    let mut v = Vec::new();
    put_str(&mut v, name);
    put_str(&mut v, value);
    v
}

pub fn read_convar(mut b: &[u8]) -> Option<(String, String)> {
    Some((take_str(&mut b)?.to_string(), take_str(&mut b)?.to_string()))
}

pub fn start(resource: &str, scripts: &[String]) -> Vec<u8> {
    let mut v = Vec::new();
    put_str(&mut v, resource);
    for s in scripts {
        put_str(&mut v, s);
    }
    v
}

/// A STOP's body: the name as is (what clients since the first scripts build read).
pub fn stop(resource: &str) -> Vec<u8> {
    resource.as_bytes().to_vec()
}

pub fn read_stop(b: &[u8]) -> Option<String> {
    std::str::from_utf8(b).ok().map(str::to_string)
}

pub fn read_start(mut b: &[u8]) -> Option<(String, Vec<String>)> {
    let r = take_str(&mut b)?.to_string();
    let mut s = Vec::new();
    while !b.is_empty() {
        s.push(take_str(&mut b)?.to_string());
    }
    Some((r, s))
}

/// The first 8 bytes of a SHA-256, as KIND_HELLO_CACHE lists files.
pub fn hash_prefix(h: &[u8; 32]) -> u64 {
    u64::from_le_bytes(h[..8].try_into().unwrap())
}

pub fn hello_cache(prefixes: &[u64]) -> Vec<u8> {
    let n = prefixes.len().min(MAX_CACHE_HASHES);
    let mut v = Vec::with_capacity(2 + 8 * n);
    v.extend_from_slice(&(n as u16).to_le_bytes());
    for p in &prefixes[..n] {
        v.extend_from_slice(&p.to_le_bytes());
    }
    v
}

pub fn read_hello_cache(b: &[u8]) -> Option<Vec<u64>> {
    let n = u16::from_le_bytes(b.get(..2)?.try_into().ok()?) as usize;
    if n > MAX_CACHE_HASHES || b.len() < 2 + 8 * n {
        return None;
    }
    Some((0..n).map(|i| u64::from_le_bytes(b[2 + 8 * i..10 + 8 * i].try_into().unwrap())).collect())
}

pub fn file_cached(resource: &str, path: &str, hash: &[u8; 32]) -> Vec<u8> {
    let mut v = Vec::new();
    put_str(&mut v, resource);
    put_str(&mut v, path);
    v.extend_from_slice(hash);
    v
}

pub fn read_file_cached(mut b: &[u8]) -> Option<(String, String, [u8; 32])> {
    let r = take_str(&mut b)?.to_string();
    let p = take_str(&mut b)?.to_string();
    Some((r, p, b.get(..32)?.try_into().ok()?))
}

pub fn file_want(resource: &str, path: &str) -> Vec<u8> {
    let mut v = Vec::new();
    put_str(&mut v, resource);
    put_str(&mut v, path);
    v
}

pub fn read_file_want(mut b: &[u8]) -> Option<(String, String)> {
    Some((take_str(&mut b)?.to_string(), take_str(&mut b)?.to_string()))
}

pub fn read_file(mut b: &[u8]) -> Option<(String, String, Vec<u8>)> {
    let r = take_str(&mut b)?.to_string();
    let p = take_str(&mut b)?.to_string();
    Some((r, p, b.to_vec()))
}

/// A chat line as the server hands it out: who said it (0 and "" for the server) and what.
pub fn chat(from: u16, name: &str, line: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(6 + name.len() + line.len());
    v.extend_from_slice(&from.to_le_bytes());
    put_str(&mut v, name);
    put_str(&mut v, line);
    v
}

pub fn read_chat(b: &[u8]) -> Option<(u16, String, String)> {
    if b.len() < 2 {
        return None;
    }
    let from = u16::from_le_bytes([b[0], b[1]]);
    let mut rest = &b[2..];
    Some((from, take_str(&mut rest)?.to_string(), take_str(&mut rest)?.to_string()))
}

/// KIND_OWNER: u16 vehicle net, u16 owner (0: the server keeps it, still), u16 epoch (one more at every
/// hand-over: a MOVE of the vehicle that carries another epoch is dropped), u8 reason (`OWNER_*`).
pub fn owner(net: u16, owner: u16, epoch: u16, reason: u8) -> Vec<u8> {
    let mut v = net.to_le_bytes().to_vec();
    v.extend_from_slice(&owner.to_le_bytes());
    v.extend_from_slice(&epoch.to_le_bytes());
    v.push(reason);
    v
}

pub fn read_owner(b: &[u8]) -> Option<(u16, u16, u16, u8)> {
    let u = |i: usize| -> Option<u16> { Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?)) };
    Some((u(0)?, u(2)?, u(4)?, *b.get(6)?))
}

/// KIND_SEAT_REQUEST: u16 vehicle net, i8 seat (-1 the driver), u8 1 take / 0 leave.
pub fn seat_request(net: u16, seat: i8, take: bool) -> Vec<u8> {
    let mut v = net.to_le_bytes().to_vec();
    v.push(seat as u8);
    v.push(take as u8);
    v
}

pub fn read_seat_request(b: &[u8]) -> Option<(u16, i8, bool)> {
    Some((u16::from_le_bytes(b.get(0..2)?.try_into().ok()?), *b.get(2)? as i8, *b.get(3)? != 0))
}

/// KIND_SEAT_REQUEST asking to take a seat from the player in it (`SEAT_REQUEST_JACK`).
pub fn seat_request_jack(net: u16, seat: i8) -> Vec<u8> {
    let mut v = net.to_le_bytes().to_vec();
    v.push(seat as u8);
    v.push(SEAT_REQUEST_JACK);
    v
}

/// KIND_SEAT_REQUEST with its last byte as it came (`SEAT_REQUEST_*`; any other byte but 0 is a take).
pub fn read_seat_request_mode(b: &[u8]) -> Option<(u16, i8, u8)> {
    Some((u16::from_le_bytes(b.get(0..2)?.try_into().ok()?), *b.get(2)? as i8, *b.get(3)?))
}

/// KIND_SEAT: u16 vehicle net, i8 seat, u16 player in it (0: free), u8 result (`SEAT_*`; with a refusal the
/// player is whoever holds the seat, 0 if no one).
pub fn seat(net: u16, seat: i8, player: u16, result: u8) -> Vec<u8> {
    let mut v = net.to_le_bytes().to_vec();
    v.push(seat as u8);
    v.extend_from_slice(&player.to_le_bytes());
    v.push(result);
    v
}

pub fn read_seat(b: &[u8]) -> Option<(u16, i8, u16, u8)> {
    Some((
        u16::from_le_bytes(b.get(0..2)?.try_into().ok()?),
        *b.get(2)? as i8,
        u16::from_le_bytes(b.get(3..5)?.try_into().ok()?),
        *b.get(5)?,
    ))
}

/// KIND_HIT: u16 the player hit, u16 damage (the game's health points), u64 the weapon in hand (its item hash as
/// NODE_WEAPON sends it; 0 none).
pub fn hit(target: u16, damage: u16, weapon: u64) -> Vec<u8> {
    let mut v = target.to_le_bytes().to_vec();
    v.extend_from_slice(&damage.to_le_bytes());
    v.extend_from_slice(&weapon.to_le_bytes());
    v
}

pub fn read_hit(b: &[u8]) -> Option<(u16, u16, u64)> {
    Some((
        u16::from_le_bytes(b.get(0..2)?.try_into().ok()?),
        u16::from_le_bytes(b.get(2..4)?.try_into().ok()?),
        u64::from_le_bytes(b.get(4..12)?.try_into().ok()?),
    ))
}

/// KIND_HURT: u16 the player who did it, u16 damage, u64 the weapon (as in KIND_HIT).
pub fn hurt(attacker: u16, damage: u16, weapon: u64) -> Vec<u8> {
    hit(attacker, damage, weapon)
}

pub fn read_hurt(b: &[u8]) -> Option<(u16, u16, u64)> {
    read_hit(b)
}

/// KIND_DROP: u64 the weapon (its item hash, as NODE_WEAPON has it), u16 rounds (0: the game's usual), f32 x, y, z.
pub fn drop(weapon: u64, ammo: u16, pos: [f32; 3]) -> Vec<u8> {
    let mut v = weapon.to_le_bytes().to_vec();
    v.extend_from_slice(&ammo.to_le_bytes());
    for c in pos {
        v.extend_from_slice(&c.to_le_bytes());
    }
    v
}

pub fn read_drop(b: &[u8]) -> Option<(u64, u16, [f32; 3])> {
    let weapon = u64::from_le_bytes(b.get(0..8)?.try_into().ok()?);
    let ammo = u16::from_le_bytes(b.get(8..10)?.try_into().ok()?);
    let mut pos = [0f32; 3];
    for (i, c) in pos.iter_mut().enumerate() {
        *c = f32::from_le_bytes(b.get(10 + 4 * i..14 + 4 * i)?.try_into().ok()?);
    }
    pos.iter().all(|c| c.is_finite()).then_some((weapon, ammo, pos))
}

/// One weapon on the ground, as KIND_DROPPED carries it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dropped {
    /// The server's number for it (never 0, not used again while the server runs).
    pub id: u32,
    /// The player who dropped it.
    pub by: u16,
    pub weapon: u64,
    pub ammo: u16,
    pub pos: [f32; 3],
}

/// KIND_DROPPED: u32 id, u16 the player who dropped it, then the KIND_DROP body.
pub fn dropped(d: &Dropped) -> Vec<u8> {
    let mut v = d.id.to_le_bytes().to_vec();
    v.extend_from_slice(&d.by.to_le_bytes());
    v.extend_from_slice(&drop(d.weapon, d.ammo, d.pos));
    v
}

pub fn read_dropped(b: &[u8]) -> Option<Dropped> {
    let id = u32::from_le_bytes(b.get(0..4)?.try_into().ok()?);
    let by = u16::from_le_bytes(b.get(4..6)?.try_into().ok()?);
    let (weapon, ammo, pos) = read_drop(b.get(6..)?)?;
    Some(Dropped { id, by, weapon, ammo, pos })
}

/// KIND_PICKUP: u32 the id of the weapon on the ground.
pub fn pickup(id: u32) -> Vec<u8> {
    id.to_le_bytes().to_vec()
}

pub fn read_pickup(b: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(0..4)?.try_into().ok()?))
}

/// KIND_PICKED: u32 the id, u16 the player who took it (0: none, it is just gone).
pub fn picked(id: u32, by: u16) -> Vec<u8> {
    let mut v = id.to_le_bytes().to_vec();
    v.extend_from_slice(&by.to_le_bytes());
    v
}

pub fn read_picked(b: &[u8]) -> Option<(u32, u16)> {
    Some((u32::from_le_bytes(b.get(0..4)?.try_into().ok()?), u16::from_le_bytes(b.get(4..6)?.try_into().ok()?)))
}

/// KIND_SYNC_REPORT's flags for one other player's copy.
pub const SYNC_SPAWNED: u8 = 1; // the copy exists here
pub const SYNC_COMPARABLE: u8 = 2; // on foot and read: `held` is what it has in hand
pub const SYNC_WEAPON_FAILED: u8 = 4; // its player's weapon could not be given to it
pub const SYNC_PLAYER_AIMS: u8 = 8; // its player aims, as this client knows it
pub const SYNC_AIM_ON: u8 = 16; // the copy has an aim order
pub const SYNC_GUN_TASK_MISS: u8 = 32; // since the last report the game said the copy's gun task was off
pub const SYNC_REPORT_VERSION: u8 = 1;

/// One other player in a KIND_SYNC_REPORT: counts since the last report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncEntry {
    pub id: u16,
    /// Its SHOOT events that arrived, were drawn, and were not drawn (copy dead, in a vehicle, too late).
    pub got: u16,
    pub shown: u16,
    pub skipped: u16,
    /// The weapon item its copy holds (0: nothing), when `SYNC_COMPARABLE`.
    pub held: u32,
    pub flags: u8,
    /// Aim orders the game did not take.
    pub aim_failed: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncReport {
    /// Our own SHOOT events sent since the last report.
    pub sent: u32,
    pub entries: Vec<SyncEntry>,
}

/// KIND_SYNC_REPORT: u8 version, u32 sent, u16 count, then per player u16 id, u16 got, u16 shown, u16 skipped,
/// u32 held, u8 flags, u8 aim_failed.
pub fn sync_report(r: &SyncReport) -> Vec<u8> {
    let mut v = vec![SYNC_REPORT_VERSION];
    v.extend_from_slice(&r.sent.to_le_bytes());
    v.extend_from_slice(&(r.entries.len() as u16).to_le_bytes());
    for e in &r.entries {
        v.extend_from_slice(&e.id.to_le_bytes());
        v.extend_from_slice(&e.got.to_le_bytes());
        v.extend_from_slice(&e.shown.to_le_bytes());
        v.extend_from_slice(&e.skipped.to_le_bytes());
        v.extend_from_slice(&e.held.to_le_bytes());
        v.push(e.flags);
        v.push(e.aim_failed);
    }
    v
}

pub fn read_sync_report(b: &[u8]) -> Option<SyncReport> {
    if *b.first()? != SYNC_REPORT_VERSION {
        return None;
    }
    let u16_at = |o: usize| Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?));
    let sent = u32::from_le_bytes(b.get(1..5)?.try_into().ok()?);
    let n = u16_at(5)? as usize;
    if b.len() != 7 + n * 14 {
        return None;
    }
    let mut entries = Vec::with_capacity(n);
    for i in 0..n {
        let o = 7 + i * 14;
        entries.push(SyncEntry {
            id: u16_at(o)?,
            got: u16_at(o + 2)?,
            shown: u16_at(o + 4)?,
            skipped: u16_at(o + 6)?,
            held: u32::from_le_bytes(b.get(o + 8..o + 12)?.try_into().ok()?),
            flags: *b.get(o + 12)?,
            aim_failed: *b.get(o + 13)?,
        });
    }
    Some(SyncReport { sent, entries })
}

/// What a player typed, made fit to show: invalid UTF-8 replaced, control characters (new lines,
/// colour codes' escapes) turned into spaces, runs of spaces folded, cut to `MAX_CHAT_CHARS`.
/// None when nothing is left.
pub fn clean_chat(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let mut out = String::with_capacity(text.len().min(4 * MAX_CHAT_CHARS));
    let mut chars = 0;
    let mut space = false;
    for c in text.chars() {
        let c = if c.is_control() || c.is_whitespace() { ' ' } else { c };
        if c == ' ' {
            space = !out.is_empty();
            continue;
        }
        if space {
            if chars + 1 >= MAX_CHAT_CHARS {
                break;
            }
            out.push(' ');
            chars += 1;
            space = false;
        }
        if chars >= MAX_CHAT_CHARS {
            break;
        }
        out.push(c);
        chars += 1;
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {

    #[test]
    fn drops_round_trip() {
        let d = Dropped { id: 7, by: 3, weapon: 0x1B06_D571, ammo: 60, pos: [1.5, -2.0, 30.25] };
        assert_eq!(read_dropped(&dropped(&d)), Some(d));
        assert_eq!(read_drop(&drop(5, 0, [0.0; 3])), Some((5, 0, [0.0; 3])));
        assert_eq!(read_drop(&drop(5, 0, [f32::NAN, 0.0, 0.0])), None, "not a place");
        assert_eq!(read_drop(&[0; 10]), None, "too short");
        assert_eq!(read_pickup(&pickup(9)), Some(9));
        assert_eq!(read_picked(&picked(9, 4)), Some((9, 4)));
        assert_eq!(read_picked(&[1, 0, 0]), None);
    }

    #[test]
    fn sync_report_round_trip_and_layout() {
        let r = SyncReport {
            sent: 5,
            entries: vec![SyncEntry { id: 11, got: 8, shown: 7, skipped: 1, held: 0x9FCA_D864, flags: SYNC_SPAWNED | SYNC_COMPARABLE, aim_failed: 2 }],
        };
        let b = sync_report(&r);
        // As client/syncreport.h writes it: u8 version, u32 sent, u16 count, then 14 bytes a player.
        assert_eq!(b, vec![1, 5, 0, 0, 0, 1, 0, 11, 0, 8, 0, 7, 0, 1, 0, 0x64, 0xD8, 0xCA, 0x9F, 3, 2]);
        assert_eq!(read_sync_report(&b), Some(r));
        assert_eq!(read_sync_report(&sync_report(&SyncReport::default())), Some(SyncReport::default()));
        assert_eq!(read_sync_report(&b[..b.len() - 1]), None, "cut short");
        let mut other = b.clone();
        other[0] = 2;
        assert_eq!(read_sync_report(&other), None, "another version");
        assert_eq!(read_sync_report(&[]), None);
    }
    use super::*;

    #[test]
    fn hit_and_hurt_round_trip() {
        let b = hit(7, 34, 0x1B06_D571_0000_0001);
        assert_eq!(b.len(), 12);
        assert_eq!(read_hit(&b), Some((7, 34, 0x1B06_D571_0000_0001)));
        assert_eq!(read_hurt(&hurt(3, 250, 0)), Some((3, 250, 0)));
        assert_eq!(read_hit(&b[..11]), None);
    }

    fn feed(a: &mut Asm, items: Vec<Item>) -> Vec<(u8, Vec<u8>)> {
        items
            .into_iter()
            .filter_map(|it| match it {
                Item::Blob { kind, more, data } => a.push(kind, more, &data),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn blobs_of_every_size_come_back_whole() {
        let mut a = Asm::default();
        for n in [0, 1, MAX_DATA - 1, MAX_DATA, MAX_DATA + 1, 5 * MAX_DATA, 12_345] {
            let body: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
            let items = split(KIND_FILE, &body);
            assert_eq!(items.len(), n.div_ceil(MAX_DATA).max(1));
            assert_eq!(feed(&mut a, items), vec![(KIND_FILE, body)]);
        }
    }

    #[test]
    fn back_to_back_blobs_stay_apart() {
        let mut a = Asm::default();
        let mut items = split(KIND_EVENT, &event("pma-voice:setTalkingMode", &[0x91, 0x02]));
        items.extend(split(KIND_FILE, &file("pma-voice", "client/main.lua", &[b'x'; 500])));
        items.extend(split(KIND_START, &start("pma-voice", &["shared.lua".into(), "client/main.lua".into()])));
        let got = feed(&mut a, items);
        assert_eq!(got.len(), 3);
        assert_eq!(read_event(&got[0].1), Some(("pma-voice:setTalkingMode".into(), vec![0x91, 0x02])));
        let (r, p, b) = read_file(&got[1].1).unwrap();
        assert_eq!((r.as_str(), p.as_str(), b.len()), ("pma-voice", "client/main.lua", 500));
        assert_eq!(read_start(&got[2].1), Some(("pma-voice".into(), vec!["shared.lua".into(), "client/main.lua".into()])));
    }

    #[test]
    fn chat_round_trip_and_cleaning() {
        let body = chat(7, "Lucía", "¿vamos al puerto?");
        assert_eq!(read_chat(&body), Some((7, "Lucía".into(), "¿vamos al puerto?".into())));
        assert_eq!(read_chat(&[1]), None);
        assert_eq!(clean_chat(b"  hola \n\t mundo  "), Some("hola mundo".into()));
        assert_eq!(clean_chat(b" \r\n "), None);
        assert_eq!(clean_chat(&[0x68, 0xFF, 0x69]), Some("h\u{FFFD}i".into()));
        let long = "ñ".repeat(400);
        assert_eq!(clean_chat(long.as_bytes()).unwrap().chars().count(), MAX_CHAT_CHARS);
    }

    #[test]
    fn too_big_is_dropped_and_the_next_one_still_arrives() {
        let mut a = Asm::default();
        let mut items = split(KIND_FILE, &vec![0u8; MAX_BLOB + 1]);
        items.extend(split(KIND_FILE, b"ok"));
        assert_eq!(feed(&mut a, items), vec![(KIND_FILE, b"ok".to_vec())]);
    }
}
