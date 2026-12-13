//! VI:MP wire protocol, version 2 (docs/PROTOCOL.md, design in docs/SYNC-V2.md).
//!
//! One UDP datagram is one message. Every message starts with the magic
//! `b"VM"` and a type byte; numbers are little-endian, floats are IEEE f32.
//! The C++ client (client/vimp.cpp) speaks the same layout by hand.
//!
//! What travels:
//! - **Entities**: anything the network knows (a player, later a vehicle or a ped). Each has a
//!   network id (`net`) and an owner, the player whose game drives it. A player's own entity has
//!   the player's id as its `net`.
//! - **Movement**: unreliable, 20 Hz (MOVE up, SNAPSHOT down), stamped with the shared clock.
//! - **Reliable items** (REL/ACK, see [`RelSend`] and [`RelRecv`]): entity info, state nodes
//!   (name, model, weapon, vehicle, health: sent when they change, kept by the server for late
//!   joiners) and events (a jump, getting into a car), delivered once and in order.
//! - **The shared clock**: the server's milliseconds. PING/PONG let each client estimate it
//!   ([`ClockSync`]), so every pose and event carries the moment it happened on one timeline.

pub mod blob;
pub mod client;
pub mod latent;
pub mod rec;
pub mod sim;
pub mod sha256;
pub mod joincode;
pub mod identity;
pub mod model;
pub mod rendezvous;
mod timeline;
pub use timeline::Timeline;

use std::collections::BTreeMap;

pub const MAGIC: [u8; 2] = *b"VM";
pub const VERSION: u16 = 2;
pub const DEFAULT_PORT: u16 = 7788;
/// The server's tick rate: snapshots of poses per second. WELCOME tells the client; the client sends its
/// own pose 20 times a second whatever this is, so above 20 a snapshot often repeats the last one.
pub const DEFAULT_TICK_HZ: u16 = 20;
/// Below 10 Hz the gap between snapshots (100 ms) nears the client's interpolation delay (delay_ms, 120).
pub const MIN_TICK_HZ: u16 = 10;
pub const MAX_TICK_HZ: u16 = 30;
/// How far (metres) a player sees others: entities come into range within it and leave beyond it plus
/// RANGE_HYSTERESIS, so one on the edge does not blink in and out.
pub const DEFAULT_RANGE: f32 = 300.0;
pub const MIN_RANGE: f32 = 50.0;
pub const MAX_RANGE: f32 = 1000.0;
pub const RANGE_HYSTERESIS: f32 = 50.0;
pub const MAX_NAME: usize = 32;
/// The most bytes of the whole reason of a REFUSE (`Msg::refuse_with_text`).
pub const MAX_REFUSE_TEXT: usize = 512;
/// The most bytes of data in one node or event.
pub const MAX_DATA: usize = 200;

// Message types. Client to server: HELLO, MOVE, BYE, PING; server to client: PONG, WELCOME,
// REFUSE, SNAPSHOT; both ways: REL, ACK.
pub const HELLO: u8 = 1;
pub const MOVE: u8 = 2;
pub const BYE: u8 = 3;
pub const PING: u8 = 4;
pub const PONG: u8 = 5;
pub const WELCOME: u8 = 10;
pub const REFUSE: u8 = 11;
pub const SNAPSHOT: u8 = 12;
pub const REL: u8 = 20;
pub const ACK: u8 = 21;
/// Client to server: my address changed (a router gave me another port); this is my session's token (u64, from
/// WELCOME). Sent once a second after 2 s with nothing from the server.
pub const REBIND: u8 = 9;
/// The server moves a session to the address of a REBIND only once its old address has been silent this long.
pub const REBIND_AFTER_MS: u64 = 3_000;
/// Anyone to server, no HELLO needed: what are you? (u64 asker's time). Answered with INFO_REPLY.
pub const INFO: u8 = 6;
pub const INFO_REPLY: u8 = 13;
/// Voice (docs/VOICE.md): unreliable, one Opus frame (20 ms) per datagram.
pub const VOICE: u8 = 7;
pub const VOICE_STATE: u8 = 8;
pub const VOICE_FROM: u8 = 14;
/// Server to client: what became of the voice frames we sent (at most four a second while talking).
pub const VOICE_ACK: u8 = 15;
/// Server to client: not let in yet, and the text for its screen (playerConnecting deferrals).
pub const CONNECTING: u8 = 16;
/// Server to client: prove you get what is sent to your address (and, with CH_PASSWORD, that you know the password)
/// before you get a place: 16 bytes of salt, u8 flags.
pub const CHALLENGE: u8 = 17;
/// CHALLENGE flag: this server has a password; the proof is made with it (else with an empty one).
pub const CH_PASSWORD: u8 = 1;
/// HELLO flag (a u8 after the session number): I answer a CHALLENGE (so I sent no password in clear).
pub const HF_CHALLENGE: u8 = 1;
/// The first byte of a HELLO's password field that holds a proof (then its 32 bytes) instead of a password: text
/// never starts with it (0xFF is not UTF-8).
pub const PROOF_MARK: u8 = 0xFF;
/// A CHALLENGE's salt changes every this many ms; a proof of the current or the last one is taken (30 to 60 s).
pub const CHALLENGE_MS: u64 = 30_000;
/// VOICE_ACK flag: a server script muted us, our frames go to no one.
pub const VA_MUTED: u8 = 1;
/// VOICE flag: also to every player within `range` metres of the speaker (the server's positions).
pub const VF_PROXIMITY: u8 = 1;
/// At most this many channels and players in one VOICE (and listened channels in a VOICE_STATE).
pub const MAX_VOICE_TARGETS: usize = 64;

// Reliable item kinds.
pub const ITEM_ENTITY: u8 = 1;
pub const ITEM_GONE: u8 = 2;
pub const ITEM_NODE: u8 = 3;
pub const ITEM_EVENT: u8 = 4;
pub const ITEM_CLAIM: u8 = 5;
/// A piece of a blob (resources and script events): see `blob`.
pub const ITEM_BLOB: u8 = 6;

// Entity kinds.
pub const ENTITY_PLAYER: u8 = 1;
pub const ENTITY_VEHICLE: u8 = 2;
pub const ENTITY_PED: u8 = 3;
/// In a CLAIM only: a vehicle of the game's own traffic, shared by a population host (it becomes an ENTITY_VEHICLE).
pub const ENTITY_TRAFFIC: u8 = 4;
/// An object (a prop) a server script made (CreateObject): the server keeps it; every game near shows it still.
pub const ENTITY_OBJECT: u8 = 5;

// Node kinds (the state of an entity that changes now and then).
/// The player's name (UTF-8, at most 32 bytes).
pub const NODE_IDENTITY: u8 = 1;
/// u64 model key, u64 outfit (0: unknown).
pub const NODE_APPEARANCE: u8 = 2;
/// u64 weapon (0: unarmed), u8 flags (bit 0 aiming).
pub const NODE_WEAPON: u8 = 3;
/// u16 vehicle net id (0: on foot), i8 seat (-1 driver, as the game counts).
pub const NODE_VEHICLE: u8 = 4;
/// i16 health, u8 dead.
pub const NODE_HEALTH: u8 = 5;
/// u8 motion (MOTION_*), u8 bits (MB_*), u16 the vehicle being got into, i8 its seat (client/anim.h).
pub const NODE_MOTION: u8 = 6;
/// On a vehicle: i8 steering, u8 throttle, u8 brake, u8 handbrake (its driver's controls).
pub const NODE_CONTROLS: u8 = 7;
/// On a vehicle, from its owner: 6 bytes of parts (doors open, doors broken, tyres burst, windows gone, body and
/// engine health x 250), u8 flags (bit 0 burnout), u32 preset (client/vehstate.h).
pub const NODE_VEHSTATE: u8 = 8;
/// On a player, from its owner: what it wears, in up to three parts (nodes 9, 10 and 11; client/outfit.h): u8 format
/// (1), u8 parts, u8 items in all, u8 0, u32 fold of the whole list, then up to 24 items of u32 hash, u32 variant.
pub const NODE_OUTFIT: u8 = 9;

// Event kinds (things that happen at a moment).
pub const EVENT_JUMP: u8 = 1;
pub const EVENT_ENTER_VEHICLE: u8 = 2;
pub const EVENT_LEAVE_VEHICLE: u8 = 3;
pub const EVENT_SHOOT: u8 = 4;
/// u8 phase (1 fights, 0 stops), u16 target net id (0: no one), u64 weapon, f32 x y z.
pub const EVENT_MELEE: u8 = 5;
/// Reserved: scenario / emote hash replay on copies (design: docs/EMOTES-SYNC.md). Not sent by clients yet.
pub const EVENT_SCENARIO: u8 = 6;

// MOTION node: one exclusive state (the pose flags stay as they were).
pub const MOTION_IDLE: u8 = 0;
pub const MOTION_WALK: u8 = 1;
pub const MOTION_RUN: u8 = 2;
pub const MOTION_SPRINT: u8 = 3;
pub const MOTION_JUMP: u8 = 4;
pub const MOTION_FALL: u8 = 5;
pub const MOTION_SWIM: u8 = 6;
pub const MOTION_CLIMB: u8 = 7;
pub const MOTION_RAGDOLL: u8 = 8;
pub const MOTION_COVER: u8 = 9;
pub const MOTION_VEHICLE: u8 = 10;
pub const MOTION_DEAD: u8 = 11;
/// MOTION bits: ducking; getting into the vehicle the node names.
pub const MB_DUCK: u8 = 1;
pub const MB_ENTERING: u8 = 2;

// Pose flags: bits 0-1 the gait (0 still, 1 walk, 2 run, 3 sprint), then states.
pub const GAIT_MASK: u8 = 3;
pub const F_JUMP: u8 = 1 << 2;
pub const F_FALL: u8 = 1 << 3;
pub const F_DUCK: u8 = 1 << 4;
pub const F_VEHICLE: u8 = 1 << 5;
pub const F_SWIM: u8 = 1 << 6;
pub const F_CLIMB: u8 = 1 << 7;

/// Where an entity is and how it moves.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pose {
    pub pos: [f32; 3],
    pub heading: f32,
    pub vel: [f32; 3],
    pub flags: u8,
    /// Pitch and roll, degrees (a vehicle on a slope; 0 for a ped).
    pub rot: [f32; 2],
}

impl Pose {
    pub const SIZE: usize = 4 * 7 + 1 + 4 * 2;

    pub fn dist2(&self, o: &Pose) -> f32 {
        let d = [self.pos[0] - o.pos[0], self.pos[1] - o.pos[1], self.pos[2] - o.pos[2]];
        d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
    }
}

/// One entry of a snapshot: an entity's pose at shared-clock time `t`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moved {
    pub net: u16,
    pub t: u32,
    pub pose: Pose,
}

/// What a reliable message carries.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// An entity exists (server to client). `local` is the owner's own number for it (from its
    /// CLAIM), sent only to the owner; 0 otherwise.
    Entity { net: u16, owner: u16, kind: u8, local: u16 },
    /// An entity is gone, or out of your range.
    Gone { net: u16 },
    /// A state node. The server keeps the newest `version` of each (net, node).
    Node { net: u16, node: u8, version: u16, data: Vec<u8> },
    /// Something that happened at shared-clock time `t`.
    Event { net: u16, t: u32, event: u8, data: Vec<u8> },
    /// Client to server: give me a network id for an entity of mine (`local`: my number for it).
    Claim { local: u16, kind: u8 },
    /// A piece of a blob of `kind` (`blob::KIND_*`); `more`: further pieces follow. The lane is in
    /// order, so the pieces of one blob arrive one after another.
    Blob { kind: u8, more: bool, data: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Hello { version: u16, name: String },
    Move { net: u16, seq: u32, t: u32, pose: Pose },
    Bye,
    Ping { t: u64 },
    Pong { t: u64, server_ms: u64 },
    Welcome { id: u16, tick_hz: u16, server_ms: u64 },
    Refuse { reason: String },
    Snapshot { tick: u32, moved: Vec<Moved> },
    Rel { seq: u32, item: Item },
    /// Every reliable item up to `upto` arrived; bit i of `mask`: item `upto + 2 + i` arrived too.
    Ack { upto: u32, mask: u32 },
    /// Client to server: one Opus frame for the members of `channels` (and those listening to
    /// them), for `players`, and with `VF_PROXIMITY` for everyone within `range` metres.
    Voice { seq: u16, flags: u8, range: f32, channels: Vec<i32>, players: Vec<u16>, data: Vec<u8> },
    /// Client to server: the voice channel I am in (0: none) and the channels I listen to.
    VoiceState { channel: i32, listens: Vec<i32> },
    /// Server to client: a frame of `from`'s voice, who talks at `range` metres.
    VoiceFrom { from: u16, seq: u16, range: f32, data: Vec<u8> },
    /// Server to client: our frame `seq` arrived and went to `heard_by` players (`VA_*` flags).
    VoiceAck { seq: u16, heard_by: u16, flags: u8 },
}

/// Is version `a` newer than `b` (16-bit, wrapping)?
pub fn newer16(a: u16, b: u16) -> bool {
    (a.wrapping_sub(b) as i16) > 0
}

/// `a - b` for shared-clock times (wrapping u32 milliseconds).
pub fn tdiff(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

struct W(Vec<u8>);
impl W {
    fn new(t: u8) -> W {
        W(vec![MAGIC[0], MAGIC[1], t])
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v)
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn str(&mut self, s: &str) {
        let b = clip(s).as_bytes();
        self.u8(b.len() as u8);
        self.0.extend_from_slice(b);
    }
    fn bytes(&mut self, b: &[u8]) {
        let b = &b[..b.len().min(MAX_DATA)];
        self.u8(b.len() as u8);
        self.0.extend_from_slice(b);
    }
    fn pose(&mut self, p: &Pose) {
        for v in p.pos {
            self.f32(v)
        }
        self.f32(p.heading);
        for v in p.vel {
            self.f32(v)
        }
        self.u8(p.flags);
        self.f32(p.rot[0]);
        self.f32(p.rot[1]);
    }
    fn item(&mut self, it: &Item) {
        match it {
            Item::Entity { net, owner, kind, local } => {
                self.u8(ITEM_ENTITY);
                self.u16(*net);
                self.u16(*owner);
                self.u8(*kind);
                self.u16(*local);
            }
            Item::Gone { net } => {
                self.u8(ITEM_GONE);
                self.u16(*net);
            }
            Item::Node { net, node, version, data } => {
                self.u8(ITEM_NODE);
                self.u16(*net);
                self.u8(*node);
                self.u16(*version);
                self.bytes(data);
            }
            Item::Event { net, t, event, data } => {
                self.u8(ITEM_EVENT);
                self.u16(*net);
                self.u32(*t);
                self.u8(*event);
                self.bytes(data);
            }
            Item::Claim { local, kind } => {
                self.u8(ITEM_CLAIM);
                self.u16(*local);
                self.u8(*kind);
            }
            Item::Blob { kind, more, data } => {
                self.u8(ITEM_BLOB);
                self.u8(*kind);
                self.u8(*more as u8);
                self.bytes(data);
            }
        }
    }
}

/// A name cut to `MAX_NAME` bytes on a character boundary.
pub fn clip(s: &str) -> &str {
    if s.len() <= MAX_NAME {
        return s;
    }
    let mut end = MAX_NAME;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

struct R<'a>(&'a [u8]);
impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        let v = f32::from_le_bytes(self.take(4)?.try_into().ok()?);
        v.is_finite().then_some(v)
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u8()? as usize;
        if n > MAX_NAME {
            return None;
        }
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn bytes(&mut self) -> Option<Vec<u8>> {
        let n = self.u8()? as usize;
        if n > MAX_DATA {
            return None;
        }
        Some(self.take(n)?.to_vec())
    }
    fn list<T>(&mut self, f: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.u8()? as usize;
        if n > MAX_VOICE_TARGETS {
            return None;
        }
        (0..n).map(|_| f(self)).collect()
    }
    fn pose(&mut self) -> Option<Pose> {
        Some(Pose {
            pos: [self.f32()?, self.f32()?, self.f32()?],
            heading: self.f32()?,
            vel: [self.f32()?, self.f32()?, self.f32()?],
            flags: self.u8()?,
            rot: [self.f32()?, self.f32()?],
        })
    }
    fn item(&mut self) -> Option<Item> {
        Some(match self.u8()? {
            ITEM_ENTITY => Item::Entity { net: self.u16()?, owner: self.u16()?, kind: self.u8()?, local: self.u16()? },
            ITEM_GONE => Item::Gone { net: self.u16()? },
            ITEM_NODE => Item::Node { net: self.u16()?, node: self.u8()?, version: self.u16()?, data: self.bytes()? },
            ITEM_EVENT => Item::Event { net: self.u16()?, t: self.u32()?, event: self.u8()?, data: self.bytes()? },
            ITEM_CLAIM => Item::Claim { local: self.u16()?, kind: self.u8()? },
            ITEM_BLOB => Item::Blob { kind: self.u8()?, more: self.u8()? != 0, data: self.bytes()? },
            _ => return None,
        })
    }
}

impl Msg {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Msg::Hello { version, name } => {
                let mut w = W::new(HELLO);
                w.u16(*version);
                w.str(name);
                w.0
            }
            Msg::Move { net, seq, t, pose } => {
                let mut w = W::new(MOVE);
                w.u16(*net);
                w.u32(*seq);
                w.u32(*t);
                w.pose(pose);
                w.0
            }
            Msg::Bye => W::new(BYE).0,
            Msg::Ping { t } => {
                let mut w = W::new(PING);
                w.u64(*t);
                w.0
            }
            Msg::Pong { t, server_ms } => {
                let mut w = W::new(PONG);
                w.u64(*t);
                w.u64(*server_ms);
                w.0
            }
            Msg::Welcome { id, tick_hz, server_ms } => {
                let mut w = W::new(WELCOME);
                w.u16(*id);
                w.u16(*tick_hz);
                w.u64(*server_ms);
                w.0
            }
            Msg::Refuse { reason } => {
                let mut w = W::new(REFUSE);
                w.str(reason);
                w.0
            }
            Msg::Snapshot { tick, moved } => {
                let mut w = W::new(SNAPSHOT);
                w.u32(*tick);
                w.u8(moved.len().min(255) as u8);
                for m in moved.iter().take(255) {
                    w.u16(m.net);
                    w.u32(m.t);
                    w.pose(&m.pose);
                }
                w.0
            }
            Msg::Rel { seq, item } => {
                let mut w = W::new(REL);
                w.u32(*seq);
                w.item(item);
                w.0
            }
            Msg::Ack { upto, mask } => {
                let mut w = W::new(ACK);
                w.u32(*upto);
                w.u32(*mask);
                w.0
            }
            Msg::Voice { seq, flags, range, channels, players, data } => {
                let mut w = W::new(VOICE);
                w.u16(*seq);
                w.u8(*flags);
                w.f32(*range);
                let ch = &channels[..channels.len().min(MAX_VOICE_TARGETS)];
                w.u8(ch.len() as u8);
                for c in ch {
                    w.u32(*c as u32);
                }
                let pl = &players[..players.len().min(MAX_VOICE_TARGETS)];
                w.u8(pl.len() as u8);
                for p in pl {
                    w.u16(*p);
                }
                w.bytes(data);
                w.0
            }
            Msg::VoiceState { channel, listens } => {
                let mut w = W::new(VOICE_STATE);
                w.u32(*channel as u32);
                let l = &listens[..listens.len().min(MAX_VOICE_TARGETS)];
                w.u8(l.len() as u8);
                for c in l {
                    w.u32(*c as u32);
                }
                w.0
            }
            Msg::VoiceFrom { from, seq, range, data } => {
                let mut w = W::new(VOICE_FROM);
                w.u16(*from);
                w.u16(*seq);
                w.f32(*range);
                w.bytes(data);
                w.0
            }
            Msg::VoiceAck { seq, heard_by, flags } => {
                let mut w = W::new(VOICE_ACK);
                w.u16(*seq);
                w.u16(*heard_by);
                w.u8(*flags);
                w.0
            }
        }
    }

    pub fn decode(b: &[u8]) -> Option<Msg> {
        if b.len() < 3 || b[..2] != MAGIC {
            return None;
        }
        let mut r = R(&b[3..]);
        let m = match b[2] {
            HELLO => Msg::Hello { version: r.u16()?, name: r.str()? },
            MOVE => Msg::Move { net: r.u16()?, seq: r.u32()?, t: r.u32()?, pose: r.pose()? },
            BYE => Msg::Bye,
            PING => Msg::Ping { t: r.u64()? },
            PONG => Msg::Pong { t: r.u64()?, server_ms: r.u64()? },
            WELCOME => Msg::Welcome { id: r.u16()?, tick_hz: r.u16()?, server_ms: r.u64()? },
            REFUSE => Msg::Refuse { reason: r.str()? },
            SNAPSHOT => {
                let tick = r.u32()?;
                let n = r.u8()? as usize;
                let mut moved = Vec::with_capacity(n);
                for _ in 0..n {
                    moved.push(Moved { net: r.u16()?, t: r.u32()?, pose: r.pose()? });
                }
                Msg::Snapshot { tick, moved }
            }
            REL => Msg::Rel { seq: r.u32()?, item: r.item()? },
            ACK => Msg::Ack { upto: r.u32()?, mask: r.u32()? },
            VOICE => {
                let (seq, flags, range) = (r.u16()?, r.u8()?, r.f32()?);
                let channels = r.list(|r| Some(r.u32()? as i32))?;
                let players = r.list(|r| r.u16())?;
                Msg::Voice { seq, flags, range, channels, players, data: r.bytes()? }
            }
            VOICE_STATE => Msg::VoiceState { channel: r.u32()? as i32, listens: r.list(|r| Some(r.u32()? as i32))? },
            VOICE_FROM => Msg::VoiceFrom { from: r.u16()?, seq: r.u16()?, range: r.f32()?, data: r.bytes()? },
            VOICE_ACK => Msg::VoiceAck { seq: r.u16()?, heard_by: r.u16()?, flags: r.u8()? },
            _ => return None,
        };
        Some(m)
    }

    /// A MOVE of a vehicle with its owner's epoch after the pose (KIND_OWNER): an older server does not read
    /// past the pose, a newer one drops a MOVE whose epoch is not the vehicle's.
    pub fn move_with_epoch(net: u16, seq: u32, t: u32, pose: &Pose, epoch: u16) -> Vec<u8> {
        let mut b = Msg::Move { net, seq, t, pose: *pose }.encode();
        b.extend_from_slice(&epoch.to_le_bytes());
        b
    }

    /// The epoch a MOVE carries after its pose, if any (older clients send none).
    pub fn move_epoch(b: &[u8]) -> Option<u16> {
        const AT: usize = 3 + 2 + 4 + 4 + Pose::SIZE;
        if b.len() < AT + 2 || b[..2] != MAGIC || b[2] != MOVE {
            return None;
        }
        Some(u16::from_le_bytes([b[AT], b[AT + 1]]))
    }

    /// The protocol version a HELLO asks for, even from a client too old to decode (v1 HELLO
    /// is u16 version, name, u64 model: the version is in the same place).
    pub fn hello_version(b: &[u8]) -> Option<u16> {
        if b.len() < 5 || b[..2] != MAGIC || b[2] != HELLO {
            return None;
        }
        Some(u16::from_le_bytes([b[3], b[4]]))
    }

    /// The install's key a HELLO may carry after the name (the server makes the player's
    /// `license:` identifier of it): 16 to 64 letters and digits. Older clients send none, and
    /// older servers do not read past the name.
    pub fn hello_key(b: &[u8]) -> Option<String> {
        Self::hello_version(b)?;
        let name = *b.get(5)? as usize;
        let at = 6 + name;
        let n = *b.get(at)? as usize;
        let key = b.get(at + 1..at + 1 + n)?;
        if !(16..=64).contains(&n) || !key.iter().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        Some(String::from_utf8_lossy(key).into_owned())
    }

    /// A HELLO with the install's key after the name.
    pub fn hello_with_key(name: &str, key: &str) -> Vec<u8> {
        let mut b = Msg::Hello { version: VERSION, name: name.to_string() }.encode();
        b.push(key.len().min(64) as u8);
        b.extend_from_slice(&key.as_bytes()[..key.len().min(64)]);
        b
    }

    /// The server's password a HELLO may carry after the key (a key of length 0 when the client
    /// has none): u8 length, then the bytes. None: no password was sent.
    pub fn hello_password(b: &[u8]) -> Option<String> {
        Self::hello_version(b)?;
        let at = 6 + *b.get(5)? as usize;
        let at = at + 1 + *b.get(at)? as usize;
        let n = *b.get(at)? as usize;
        let pw = b.get(at + 1..at + 1 + n)?;
        Some(String::from_utf8_lossy(pw).into_owned())
    }

    /// A HELLO with the install's key (may be empty) and the server's password.
    pub fn hello_with_password(name: &str, key: &str, password: &str) -> Vec<u8> {
        let mut b = Self::hello_with_key(name, key);
        let pw = &password.as_bytes()[..password.len().min(MAX_PASSWORD)];
        b.push(pw.len() as u8);
        b.extend_from_slice(pw);
        b
    }
}


impl Msg {
    /// A HELLO with everything after the name: the install's key (may be empty), the password (may be empty) and
    /// the client's session number (`session`, random per start: a client that starts over picks a new one).
    /// An older server reads the key and the password where they always were and nothing after them.
    pub fn hello_with_session(name: &str, key: &str, password: &str, session: u64) -> Vec<u8> {
        let mut b = Self::hello_with_password(name, key, password);
        b.extend_from_slice(&session.to_le_bytes());
        b
    }

    /// A HELLO with everything, the password field as bytes (empty, a password, or PROOF_MARK and a proof), then the
    /// session number and the flags (HF_CHALLENGE). An older server reads up to the session number.
    pub fn hello_with_flags(name: &str, key: &str, password_field: &[u8], session: u64, flags: u8) -> Vec<u8> {
        let mut b = Self::hello_with_key(name, key);
        let pw = &password_field[..password_field.len().min(MAX_PASSWORD)];
        b.push(pw.len() as u8);
        b.extend_from_slice(pw);
        b.extend_from_slice(&session.to_le_bytes());
        b.push(flags);
        b
    }

    /// A HELLO's password field as sent (None: no field).
    pub fn hello_password_raw(b: &[u8]) -> Option<&[u8]> {
        Self::hello_version(b)?;
        let at = 6 + *b.get(5)? as usize;
        let at = at + 1 + *b.get(at)? as usize;
        let n = *b.get(at)? as usize;
        b.get(at + 1..at + 1 + n)
    }

    /// The identity block a HELLO carries after its flags (identity.rs): public key and signature.
    pub fn hello_identity(b: &[u8]) -> Option<([u8; 32], [u8; 64])> {
        Self::hello_version(b)?;
        let at = 6 + *b.get(5)? as usize;
        let at = at + 1 + *b.get(at)? as usize;
        let at = at + 1 + *b.get(at)? as usize + 8 + 1;
        if *b.get(at)? != identity::ID_ED25519 {
            return None;
        }
        Some((b.get(at + 1..at + 33)?.try_into().ok()?, b.get(at + 33..at + 97)?.try_into().ok()?))
    }

    /// The flags a HELLO carries after its session number (0: none, an older client).
    pub fn hello_flags(b: &[u8]) -> u8 {
        (|| {
            Self::hello_version(b)?;
            let at = 6 + *b.get(5)? as usize;
            let at = at + 1 + *b.get(at)? as usize;
            let at = at + 1 + *b.get(at)? as usize;
            b.get(at + 8).copied()
        })()
        .unwrap_or(0)
    }

    /// The session number a HELLO carries after the password, if any (older clients send none).
    pub fn hello_session(b: &[u8]) -> Option<u64> {
        Self::hello_version(b)?;
        let at = 6 + *b.get(5)? as usize;
        let at = at + 1 + *b.get(at)? as usize;
        let at = at + 1 + *b.get(at)? as usize;
        let s = b.get(at..at + 8)?;
        Some(u64::from_le_bytes(s.try_into().ok()?))
    }

    /// A WELCOME that repeats the session number of the HELLO it answers (an older client reads no further than
    /// the server's clock).
    pub fn welcome_with_session(id: u16, tick_hz: u16, server_ms: u64, session: u64) -> Vec<u8> {
        let mut b = Msg::Welcome { id, tick_hz, server_ms }.encode();
        b.extend_from_slice(&session.to_le_bytes());
        b
    }

    /// A WELCOME with the session number and, after it, the session's token for REBIND (an older client reads no
    /// further than the session number).
    pub fn welcome_with_token(id: u16, tick_hz: u16, server_ms: u64, session: u64, token: u64) -> Vec<u8> {
        let mut b = Self::welcome_with_session(id, tick_hz, server_ms, session);
        b.extend_from_slice(&token.to_le_bytes());
        b
    }

    /// The REBIND token a WELCOME carries, if any.
    pub fn welcome_token(b: &[u8]) -> Option<u64> {
        const AT: usize = 3 + 2 + 2 + 8 + 8;
        if b.len() < AT + 8 || b[..2] != MAGIC || b[2] != WELCOME {
            return None;
        }
        Some(u64::from_le_bytes(b[AT..AT + 8].try_into().ok()?))
    }

    /// The session number a WELCOME repeats, if any (an older server sends none).
    pub fn welcome_session(b: &[u8]) -> Option<u64> {
        const AT: usize = 3 + 2 + 2 + 8;
        if b.len() < AT + 8 || b[..2] != MAGIC || b[2] != WELCOME {
            return None;
        }
        Some(u64::from_le_bytes(b[AT..AT + 8].try_into().ok()?))
    }

    /// A REFUSE with, after the short reason every client reads, the whole one: u16 length and UTF-8, at
    /// most [`MAX_REFUSE_TEXT`] bytes (an older client reads no further than the short one).
    pub fn refuse_with_text(reason: &str, text: &str) -> Vec<u8> {
        let mut b = Msg::Refuse { reason: reason.into() }.encode();
        let mut end = text.len().min(MAX_REFUSE_TEXT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        b.extend_from_slice(&(end as u16).to_le_bytes());
        b.extend_from_slice(&text.as_bytes()[..end]);
        b
    }

    /// CONNECTING: the server has not let this client in yet; `text` is for its screen. `session`:
    /// the one of the HELLO it answers.
    pub fn connecting(session: u64, text: &str) -> Vec<u8> {
        let mut end = text.len().min(MAX_REFUSE_TEXT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut w = W::new(CONNECTING);
        w.u64(session);
        w.0.extend_from_slice(&(end as u16).to_le_bytes());
        w.0.extend_from_slice(&text.as_bytes()[..end]);
        w.0
    }

    /// A CONNECTING's session and text.
    pub fn read_connecting(b: &[u8]) -> Option<(u64, String)> {
        if b.len() < 13 || b[..2] != MAGIC || b[2] != CONNECTING {
            return None;
        }
        let session = u64::from_le_bytes(b[3..11].try_into().ok()?);
        let len = u16::from_le_bytes(b[11..13].try_into().ok()?) as usize;
        let s = b.get(13..13 + len.min(MAX_REFUSE_TEXT))?;
        Some((session, String::from_utf8(s.to_vec()).ok()?))
    }

    /// The whole reason of a REFUSE, if it carries one.
    pub fn refuse_text(b: &[u8]) -> Option<String> {
        if b.len() < 4 || b[..2] != MAGIC || b[2] != REFUSE {
            return None;
        }
        let at = 4 + b[3] as usize;
        let len = u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize;
        let s = b.get(at + 2..at + 2 + len.min(MAX_REFUSE_TEXT))?;
        String::from_utf8(s.to_vec()).ok()
    }
}

// ---- server info (the server list and freeroam spawn) ------------------------------------------

/// REBIND: u64 token (the idea comes from GotTwoApples' address moves; written for VI:MP).
pub fn rebind(token: u64) -> Vec<u8> {
    let mut b = vec![MAGIC[0], MAGIC[1], REBIND];
    b.extend_from_slice(&token.to_le_bytes());
    b
}

/// The token of a REBIND, or None if `b` is not one.
pub fn read_rebind(b: &[u8]) -> Option<u64> {
    if b.len() < 11 || b[..2] != MAGIC || b[2] != REBIND {
        return None;
    }
    Some(u64::from_le_bytes(b[3..11].try_into().ok()?))
}

/// CHALLENGE: 16 bytes of salt, then flags (CH_PASSWORD). Ideas from ReVIved-MP (a password challenge) and
/// gecko-vimp (a stateless connection cookie); written for VI:MP.
pub fn challenge(salt: &[u8; 16], flags: u8) -> Vec<u8> {
    let mut b = vec![MAGIC[0], MAGIC[1], CHALLENGE];
    b.extend_from_slice(salt);
    b.push(flags);
    b
}

/// The salt and flags of a CHALLENGE, or None if `b` is not one.
pub fn read_challenge(b: &[u8]) -> Option<([u8; 16], u8)> {
    if b.len() < 19 || b[..2] != MAGIC || b[2] != CHALLENGE {
        return None;
    }
    Some((b[3..19].try_into().ok()?, b.get(19).copied().unwrap_or(0)))
}

/// The proof of a password for a CHALLENGE's salt: SHA-256("vimp-password-v1" | salt | password). The password
/// itself never crosses the network, and a proof seen once is no good for another salt.
pub fn password_proof(salt: &[u8; 16], password: &str) -> [u8; 32] {
    let mut m = b"vimp-password-v1".to_vec();
    m.extend_from_slice(salt);
    m.extend_from_slice(password.as_bytes());
    sha256::sha256(&m)
}

/// A HELLO's password field holding a proof: PROOF_MARK, then the 32 bytes.
pub fn proof_field(proof: &[u8; 32]) -> Vec<u8> {
    let mut f = vec![PROOF_MARK];
    f.extend_from_slice(proof);
    f
}

/// What a server says about itself to anyone who asks with INFO (the `vimp servers` list, and the
/// game client in freeroam, which asks where to put the player). Not part of a session: no HELLO needed.
#[derive(Debug, Clone, PartialEq)]
#[derive(Default)]
pub struct ServerInfo {
    /// The asker's INFO time, echoed (round trip).
    pub t: u64,
    pub version: u16,
    pub name: String,
    pub players: u8,
    pub max: u8,
    /// Where a freeroam player starts (x, y, z, heading), if the server says.
    pub spawn: Option<[f32; 4]>,
    /// It asks for a password (sv_password). Older servers do not say: false.
    pub locked: bool,
    /// What the server says of itself (`sets sv_projectDesc`), at most MAX_INFO_TEXT bytes; its tags (`sets tags
    /// "a, b"`, at most MAX_INFO_TAGS of MAX_NAME bytes) and game type (`sets gametype`); how long it has run; its PvP
    /// rule (blob::PVP_*; 255 unknown). Older servers say none of these. (The idea of a richer status comes from
    /// ReVIved-MP.)
    pub description: String,
    pub tags: Vec<String>,
    pub gametype: String,
    pub uptime_s: u32,
    pub pvp: u8,
}

/// The longest description an INFO_REPLY carries (it stays well under the 512 bytes a client reads).
pub const MAX_INFO_TEXT: usize = 128;
pub const MAX_INFO_TAGS: usize = 5;

/// `s` cut to at most `max` bytes, on a character boundary.
pub fn clip_to(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The longest password a HELLO carries (bytes).
pub const MAX_PASSWORD: usize = 64;

/// INFO: u64 the asker's time.
pub fn info_request(t: u64) -> Vec<u8> {
    let mut w = W::new(INFO);
    w.u64(t);
    w.0
}

/// The time of an INFO, or None if `b` is not one.
pub fn read_info_request(b: &[u8]) -> Option<u64> {
    if b.len() < 3 || b[..2] != MAGIC || b[2] != INFO {
        return None;
    }
    R(&b[3..]).u64()
}

impl ServerInfo {
    /// INFO_REPLY: u64 t, u16 version, string name, u8 players, u8 max, u8 has spawn, then if so 4 × f32,
    /// then u8 locked (older clients stop before it).
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W::new(INFO_REPLY);
        w.u64(self.t);
        w.u16(self.version);
        w.str(&self.name);
        w.u8(self.players);
        w.u8(self.max);
        match self.spawn {
            Some(s) => {
                w.u8(1);
                for v in s {
                    w.f32(v)
                }
            }
            None => w.u8(0),
        }
        w.u8(self.locked as u8);
        // Then (newer servers) the description, tags, game type, uptime and PvP rule.
        let d = clip_to(&self.description, MAX_INFO_TEXT).as_bytes();
        w.u8(d.len() as u8);
        w.0.extend_from_slice(d);
        let tags: Vec<&String> = self.tags.iter().filter(|t| !t.trim().is_empty()).take(MAX_INFO_TAGS).collect();
        w.u8(tags.len() as u8);
        for t in tags {
            w.str(t);
        }
        w.str(&self.gametype);
        w.0.extend_from_slice(&self.uptime_s.to_le_bytes());
        w.u8(self.pvp);
        w.0
    }

    pub fn decode(b: &[u8]) -> Option<ServerInfo> {
        if b.len() < 3 || b[..2] != MAGIC || b[2] != INFO_REPLY {
            return None;
        }
        let mut r = R(&b[3..]);
        let (t, version, name, players, max) = (r.u64()?, r.u16()?, r.str()?, r.u8()?, r.u8()?);
        let spawn = if r.u8()? != 0 { Some([r.f32()?, r.f32()?, r.f32()?, r.f32()?]) } else { None };
        let locked = r.u8().unwrap_or(0) != 0;
        let mut info = ServerInfo { t, version, name, players, max, spawn, locked, pvp: 255, ..Default::default() };
        // An older server stops here.
        (|| -> Option<()> {
            let n = r.u8()? as usize;
            if n > MAX_INFO_TEXT {
                return None;
            }
            info.description = String::from_utf8_lossy(r.take(n)?).into_owned();
            let tags = (r.u8()? as usize).min(MAX_INFO_TAGS);
            for _ in 0..tags {
                info.tags.push(r.str()?);
            }
            info.gametype = r.str()?;
            info.uptime_s = u32::from_le_bytes(r.take(4)?.try_into().ok()?);
            info.pvp = r.u8()?;
            Some(())
        })();
        Some(info)
    }
}

// ---- typed node data ------------------------------------------------------------------------------

pub fn appearance(model: u64, outfit: u64) -> Vec<u8> {
    let mut v = model.to_le_bytes().to_vec();
    v.extend_from_slice(&outfit.to_le_bytes());
    v
}

pub fn read_appearance(d: &[u8]) -> Option<(u64, u64)> {
    let model = u64::from_le_bytes(d.get(0..8)?.try_into().ok()?);
    let outfit = d.get(8..16).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()));
    Some((model, outfit))
}

/// WEAPON: the weapon in hand (0: unarmed) and whether it is aimed.
pub fn weapon(hash: u64, aiming: bool) -> Vec<u8> {
    let mut v = hash.to_le_bytes().to_vec();
    v.push(aiming as u8);
    v
}

pub fn read_weapon(d: &[u8]) -> Option<(u64, bool)> {
    Some((u64::from_le_bytes(d.get(0..8)?.try_into().ok()?), d.get(8).is_some_and(|b| b & 1 != 0)))
}

/// HEALTH: health points and dead.
pub fn health(hp: i16, dead: bool) -> Vec<u8> {
    let mut v = hp.to_le_bytes().to_vec();
    v.push(dead as u8);
    v
}

pub fn read_health(d: &[u8]) -> Option<(i16, bool)> {
    Some((i16::from_le_bytes(d.get(0..2)?.try_into().ok()?), *d.get(2)? != 0))
}

/// SHOOT event data: where the shot went (x, y, z). Nothing is hit: it is shown, not simulated.
pub fn shot(target: [f32; 3]) -> Vec<u8> {
    target.iter().flat_map(|v| v.to_le_bytes()).collect()
}

pub fn read_shot(d: &[u8]) -> Option<[f32; 3]> {
    let f = |i: usize| -> Option<f32> { Some(f32::from_le_bytes(d.get(i * 4..i * 4 + 4)?.try_into().ok()?)) };
    Some([f(0)?, f(1)?, f(2)?])
}

/// VEHICLE node and ENTER_VEHICLE event data: the vehicle's net id (0: on foot) and the seat
/// (-1 the driver, as the game counts). LEAVE_VEHICLE carries the vehicle's net id alone.
pub fn vehicle(net: u16, seat: i8) -> Vec<u8> {
    let mut v = net.to_le_bytes().to_vec();
    v.push(seat as u8);
    v
}

pub fn read_vehicle(d: &[u8]) -> Option<(u16, i8)> {
    Some((u16::from_le_bytes(d.get(0..2)?.try_into().ok()?), *d.get(2)? as i8))
}

/// MOTION node: the state, its bits, and the vehicle (net, seat) being got into (0: none).
pub fn motion(state: u8, bits: u8, enter_net: u16, enter_seat: i8) -> Vec<u8> {
    let mut v = vec![state, bits];
    v.extend_from_slice(&enter_net.to_le_bytes());
    v.push(enter_seat as u8);
    v
}

pub fn read_motion(d: &[u8]) -> Option<(u8, u8, u16, i8)> {
    let (state, bits) = (*d.first()?, *d.get(1)?);
    let net = d.get(2..4).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    Some((state, bits, net, d.get(4).map_or(0, |b| *b as i8)))
}

/// CONTROLS node: steering -1..1 (left negative, as the game reads it), throttle, brake, handbrake 0..1.
pub fn controls(steer: f32, throttle: f32, brake: f32, handbrake: f32) -> Vec<u8> {
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    vec![(steer.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8, u(throttle), u(brake), u(handbrake)]
}

pub fn read_controls(d: &[u8]) -> Option<[f32; 4]> {
    let b = d.get(0..4)?;
    Some([b[0] as i8 as f32 / 127.0, b[1] as f32 / 255.0, b[2] as f32 / 255.0, b[3] as f32 / 255.0])
}

/// MELEE event data: phase (1 fights, 0 stops), the target's net id (0: no one), weapon, where the fighter is.
pub fn melee(phase: u8, target: u16, weapon: u64, at: [f32; 3]) -> Vec<u8> {
    let mut v = vec![phase];
    v.extend_from_slice(&target.to_le_bytes());
    v.extend_from_slice(&weapon.to_le_bytes());
    v.extend(at.iter().flat_map(|f| f.to_le_bytes()));
    v
}

pub fn read_melee(d: &[u8]) -> Option<(u8, u16, u64, [f32; 3])> {
    let phase = *d.first()?;
    let target = u16::from_le_bytes(d.get(1..3)?.try_into().ok()?);
    let weapon = d.get(3..11).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()));
    let f = |i: usize| d.get(11 + i * 4..15 + i * 4).map_or(0.0, |b| f32::from_le_bytes(b.try_into().unwrap()));
    Some((phase, target, weapon, [f(0), f(1), f(2)]))
}

// ---- the reliable channel -------------------------------------------------------------------------

/// The sending half of a reliable channel: items numbered from 1, sent again until an ACK covers them:
/// after `resend_ms`, or with `adaptive` (the default) after twice the measured round trip plus 30 ms, between
/// `min_resend_ms` and `resend_ms`. The channel hands items over in order, so a lost one holds back every item
/// after it until it is sent again: on a 40 ms round trip that wait was 200 ms, now 110.
#[derive(Debug)]
pub struct RelSend {
    next: u32,
    pending: BTreeMap<u32, (Item, Option<u64>)>,
    pub resend_ms: u64,
    pub min_resend_ms: u64,
    pub adaptive: bool,
    /// How many items went out more than once (for the stats and the tests).
    pub resent: u64,
    /// When each item still pending went out, if only once (an ack of a resent item says nothing of the round trip).
    first_sent: BTreeMap<u32, u64>,
    /// The smoothed round trip (ms) measured from acks, once there is one.
    pub srtt: Option<f64>,
    last_now: u64,
}

impl Default for RelSend {
    fn default() -> Self {
        RelSend {
            next: 1,
            pending: BTreeMap::new(),
            resend_ms: 200,
            min_resend_ms: 60,
            adaptive: true,
            resent: 0,
            first_sent: BTreeMap::new(),
            srtt: None,
            last_now: 0,
        }
    }
}

impl RelSend {
    pub fn push(&mut self, item: Item) -> u32 {
        let seq = self.next;
        self.next = self.next.wrapping_add(1);
        self.pending.insert(seq, (item, None));
        seq
    }

    /// How long an item waits for its ack before it goes again.
    pub fn resend_after(&self) -> u64 {
        match self.srtt {
            Some(r) if self.adaptive => ((r * 2.0) as u64 + 30).clamp(self.min_resend_ms, self.resend_ms.max(self.min_resend_ms)),
            _ => self.resend_ms,
        }
    }

    /// The messages to send now: new items, and old ones not acked within `resend_after`.
    /// At most `max` (a burst limit), oldest first.
    pub fn due(&mut self, now_ms: u64, max: usize) -> Vec<Msg> {
        self.last_now = self.last_now.max(now_ms);
        let wait = self.resend_after();
        let mut out = Vec::new();
        for (&seq, (item, sent)) in self.pending.iter_mut() {
            if out.len() >= max {
                break;
            }
            match sent {
                Some(t) if now_ms.saturating_sub(*t) < wait => continue,
                Some(_) => {
                    self.resent += 1;
                    self.first_sent.remove(&seq);
                }
                None => {
                    self.first_sent.insert(seq, now_ms);
                }
            }
            *sent = Some(now_ms);
            out.push(Msg::Rel { seq, item: item.clone() });
        }
        out
    }

    /// An ACK, at the time of the last `due` call (see `on_ack_at`).
    pub fn on_ack(&mut self, upto: u32, mask: u32) {
        let now = self.last_now;
        self.on_ack_at(upto, mask, now);
    }

    /// An ACK that came at `now`: the items it covers are done, and those sent only once measure the round trip.
    pub fn on_ack_at(&mut self, upto: u32, mask: u32, now: u64) {
        self.last_now = self.last_now.max(now);
        let mut acked: Vec<u32> = self.pending.range(..=upto).map(|(&s, _)| s).collect();
        for i in 0..32 {
            if mask & (1 << i) != 0 {
                acked.push(upto.wrapping_add(2 + i));
            }
        }
        for s in acked {
            if self.pending.remove(&s).is_some() {
                if let Some(t) = self.first_sent.remove(&s) {
                    let rtt = now.saturating_sub(t) as f64;
                    self.srtt = Some(match self.srtt {
                        Some(r) => r * 0.875 + rtt * 0.125,
                        None => rtt,
                    });
                }
            }
        }
        // Wrapped sequence numbers below `upto` (the range above misses them): as before, everything up to it.
        self.pending.retain(|&s, _| s.wrapping_sub(upto) as i32 > 0);
        self.first_sent.retain(|s, _| self.pending.contains_key(s));
    }

    pub fn unacked(&self) -> usize {
        self.pending.len()
    }
}

/// The receiving half: hands items over once each, in order, and says what to ack.
#[derive(Debug)]
pub struct RelRecv {
    next: u32,
    early: BTreeMap<u32, Item>,
    ack_due: bool,
}

impl Default for RelRecv {
    fn default() -> Self {
        RelRecv { next: 1, early: BTreeMap::new(), ack_due: false }
    }
}

impl RelRecv {
    /// The items now ready, in order (none for a repeat, or one that comes before a gap).
    pub fn on_rel(&mut self, seq: u32, item: Item) -> Vec<Item> {
        self.ack_due = true;
        let ahead = seq.wrapping_sub(self.next);
        if ahead >= 4096 {
            return Vec::new(); // already delivered, or absurdly far ahead
        }
        if ahead > 0 {
            self.early.insert(seq, item);
            return Vec::new();
        }
        let mut out = vec![item];
        self.next = self.next.wrapping_add(1);
        while let Some(it) = self.early.remove(&self.next) {
            out.push(it);
            self.next = self.next.wrapping_add(1);
        }
        out
    }

    pub fn ack(&self) -> Msg {
        let upto = self.next.wrapping_sub(1);
        let mut mask = 0u32;
        for i in 0..32 {
            if self.early.contains_key(&upto.wrapping_add(2 + i)) {
                mask |= 1 << i;
            }
        }
        Msg::Ack { upto, mask }
    }

    /// An ACK, if anything arrived since the last one.
    pub fn take_ack(&mut self) -> Option<Msg> {
        std::mem::take(&mut self.ack_due).then(|| self.ack())
    }
}

// ---- the shared clock -----------------------------------------------------------------------------

/// The client's estimate of the server's clock, from PING/PONG: of the last 8 answers, the one
/// with the shortest round trip (the least queueing), assuming the way there took half of it.
#[derive(Debug, Default)]
pub struct ClockSync {
    samples: Vec<(u64, i64)>,
    pub offset: Option<i64>,
    pub rtt_ms: Option<u64>,
}

impl ClockSync {
    pub fn on_pong(&mut self, sent_local: u64, server_ms: u64, now_local: u64) {
        let rtt = now_local.saturating_sub(sent_local);
        let off = server_ms as i64 + (rtt / 2) as i64 - now_local as i64;
        self.samples.push((rtt, off));
        if self.samples.len() > 8 {
            self.samples.remove(0);
        }
        let best = self.samples.iter().min_by_key(|s| s.0).unwrap();
        self.rtt_ms = Some(best.0);
        self.offset = Some(best.1);
    }

    /// The shared clock now (u32 milliseconds, as the messages carry it).
    pub fn server_now(&self, now_local: u64) -> Option<u32> {
        Some((now_local as i64 + self.offset?) as u32)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_password_proof_is_what_vimp_asi_computes() {
        // The same vector is in client/sha256_test.cpp: both sides must agree byte for byte.
        let salt: [u8; 16] = core::array::from_fn(|i| i as u8);
        let hex: String = password_proof(&salt, "hunter2").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "be4652d4584ce2269f8025f776b926c1f5a8315b155a080935ad080694801492");
        let b = challenge(&salt, CH_PASSWORD);
        assert_eq!(read_challenge(&b), Some((salt, CH_PASSWORD)));
        assert_eq!(read_challenge(&b[..18]), None);
        let h = Msg::hello_with_flags("Ana", "", &proof_field(&password_proof(&salt, "x")), 9, HF_CHALLENGE);
        assert_eq!(Msg::hello_flags(&h), HF_CHALLENGE);
        assert_eq!(Msg::hello_session(&h), Some(9));
        assert_eq!(Msg::hello_password_raw(&h).map(|f| f.len()), Some(33));
        assert_eq!(Msg::hello_flags(&Msg::hello_with_session("Ana", "", "", 9)), 0, "an older client sends no flags");
    }

    use super::*;

    fn pose(x: f32) -> Pose {
        Pose { pos: [x, -5531.26, 7.01], heading: 90.0, vel: [1.0, 0.0, 0.0], flags: 1, rot: [2.0, -1.5] }
    }

    #[test]
    fn every_message_round_trips() {
        let all = vec![
            Msg::Hello { version: VERSION, name: "Zoë".into() },
            Msg::Move { net: 3, seq: 7, t: 123_456, pose: pose(-2349.14) },
            Msg::Bye,
            Msg::Ping { t: 123 },
            Msg::Pong { t: 456, server_ms: 789 },
            Msg::Welcome { id: 3, tick_hz: 20, server_ms: 1000 },
            Msg::Refuse { reason: "server full".into() },
            Msg::Snapshot { tick: 99, moved: vec![Moved { net: 1, t: 5, pose: pose(1.0) }, Moved { net: 2, t: 6, pose: pose(2.0) }] },
            Msg::Rel { seq: 1, item: Item::Entity { net: 4, owner: 3, kind: ENTITY_VEHICLE, local: 9 } },
            Msg::Rel { seq: 2, item: Item::Gone { net: 4 } },
            Msg::Rel { seq: 3, item: Item::Node { net: 3, node: NODE_APPEARANCE, version: 2, data: appearance(0xFBF1_DAE4_1545_B75D, 7) } },
            Msg::Rel { seq: 4, item: Item::Event { net: 3, t: 99, event: EVENT_JUMP, data: vec![] } },
            Msg::Rel { seq: 5, item: Item::Claim { local: 1, kind: ENTITY_VEHICLE } },
            Msg::Rel { seq: 6, item: Item::Blob { kind: blob::KIND_EVENT, more: true, data: vec![1, 2, 3] } },
            Msg::Ack { upto: 10, mask: 0b101 },
            Msg::Voice { seq: 65535, flags: VF_PROXIMITY, range: 3.0, channels: vec![1, -1, 70000], players: vec![2, 9], data: vec![0xFC; 80] },
            Msg::VoiceState { channel: 5, listens: vec![5, 6] },
            Msg::VoiceFrom { from: 2, seq: 3, range: 6.0, data: vec![1, 2, 3] },
            Msg::VoiceAck { seq: 7, heard_by: 3, flags: VA_MUTED },
        ];
        for m in all {
            assert_eq!(Msg::decode(&m.encode()), Some(m));
        }
    }

    #[test]
    fn the_move_message_has_the_size_the_client_expects() {
        // magic 2 + type 1 + net 2 + seq 4 + t 4 + pose 37
        assert_eq!(Msg::Move { net: 0, seq: 0, t: 0, pose: Pose::default() }.encode().len(), 50);
        assert_eq!(Pose::SIZE, 37);
    }

    #[test]
    fn garbage_and_truncated_messages_are_refused() {
        assert_eq!(Msg::decode(b"XX\x01"), None);
        let mut b = Msg::Move { net: 1, seq: 1, t: 0, pose: pose(0.0) }.encode();
        b.pop();
        assert_eq!(Msg::decode(&b), None);
        let mut nan = Msg::Move { net: 1, seq: 1, t: 0, pose: pose(0.0) }.encode();
        nan[13..17].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(Msg::decode(&nan), None);
        assert_eq!(Msg::decode(&[b'V', b'M', REL, 1, 0, 0, 0, 99]), None);
    }

    #[test]
    fn an_old_hello_shows_its_version() {
        // v1: version 1, name "a", u64 model.
        let v1 = [b'V', b'M', HELLO, 1, 0, 1, b'a', 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(Msg::hello_version(&v1), Some(1));
        assert_eq!(Msg::hello_version(&Msg::Hello { version: VERSION, name: "x".into() }.encode()), Some(2));
        // The install's key rides after the name, and a HELLO with it still decodes as a HELLO.
        let plain = Msg::Hello { version: VERSION, name: "Ana".into() }.encode();
        assert_eq!(Msg::hello_key(&plain), None);
        let keyed = Msg::hello_with_key("Ana", "0123456789abcdef0123");
        assert_eq!(Msg::hello_key(&keyed).as_deref(), Some("0123456789abcdef0123"));
        assert_eq!(Msg::decode(&keyed), Some(Msg::Hello { version: VERSION, name: "Ana".into() }));
        assert_eq!(Msg::hello_key(&Msg::hello_with_key("Ana", "short")), None);
        assert_eq!(Msg::hello_key(&Msg::hello_with_key("Ana", "has spaces and such!")), None);
        // The password rides after the key, with or without one.
        assert_eq!(Msg::hello_password(&keyed), None);
        let pw = Msg::hello_with_password("Ana", "0123456789abcdef0123", "s3cret pass");
        assert_eq!(Msg::hello_key(&pw).as_deref(), Some("0123456789abcdef0123"));
        assert_eq!(Msg::hello_password(&pw).as_deref(), Some("s3cret pass"));
        let pw = Msg::hello_with_password("Ana", "", "x");
        assert_eq!(Msg::hello_key(&pw), None);
        assert_eq!(Msg::hello_password(&pw).as_deref(), Some("x"));
        assert_eq!(Msg::decode(&pw), Some(Msg::Hello { version: VERSION, name: "Ana".into() }));
    }

    #[test]
    fn server_info_round_trips() {
        assert_eq!(read_info_request(&info_request(77)), Some(77));
        assert_eq!(read_info_request(&Msg::Ping { t: 77 }.encode()), None);
        for (spawn, locked) in [(None, false), (Some([1.0, -2.5, 30.0, 90.0]), true)] {
            let i = ServerInfo { t: 5, version: VERSION, name: "Home".into(), players: 3, max: 32, spawn, locked, pvp: 255, ..Default::default() };
            assert_eq!(ServerInfo::decode(&i.encode()), Some(i.clone()));
            // An older server's reply ends at the locked byte (the 8 bytes of empty newer fields cut), or before it.
            let full = i.encode();
            let old = &full[..full.len() - 8];
            assert_eq!(ServerInfo::decode(old).map(|x| (x.locked, x.pvp, x.uptime_s)), Some((locked, 255, 0)));
            assert_eq!(ServerInfo::decode(&old[..old.len() - 1]).map(|x| x.locked), Some(false));
        }
        // A newer server says more.
        let rich = ServerInfo {
            t: 1,
            version: VERSION,
            name: "Leonida RP".into(),
            players: 40,
            max: 64,
            description: "Serious roleplay. ".repeat(10),
            tags: vec!["roleplay".into(), "economy".into(), "".into(), "a".into(), "b".into(), "c".into(), "d".into()],
            gametype: "Freeroam".into(),
            uptime_s: 86_400,
            pvp: 2,
            ..Default::default()
        };
        let got = ServerInfo::decode(&rich.encode()).unwrap();
        assert_eq!(got.description.len(), MAX_INFO_TEXT, "cut to the limit");
        assert_eq!(got.tags, vec!["roleplay", "economy", "a", "b", "c"], "empty ones out, five at most");
        assert_eq!((got.gametype.as_str(), got.uptime_s, got.pvp), ("Freeroam", 86_400, 2));
        assert!(rich.encode().len() < 512, "within what a client reads");
        assert_eq!(Msg::decode(&info_request(1)), None);
    }

    #[test]
    fn long_names_are_cut_on_a_character_boundary() {
        let s = "ñ".repeat(40);
        assert!(clip(&s).len() <= MAX_NAME);
        assert!(clip(&s).chars().all(|c| c == 'ñ'));
    }

    #[test]
    fn node_data_round_trips() {
        assert_eq!(read_appearance(&appearance(5, 6)), Some((5, 6)));
        assert_eq!(read_vehicle(&vehicle(300, -1)), Some((300, -1)));
        assert_eq!(read_weapon(&weapon(0xDEAD_BEEF_0000_0001, true)), Some((0xDEAD_BEEF_0000_0001, true)));
        assert_eq!(read_health(&health(-5, true)), Some((-5, true)));
        assert_eq!(read_shot(&shot([1.5, -2.0, 3.25])), Some([1.5, -2.0, 3.25]));
        assert_eq!(read_shot(&[0, 1]), None);
    }

    #[test]
    fn a_move_may_carry_an_epoch_and_still_decodes() {
        let p = pose(1.0);
        let b = Msg::move_with_epoch(4, 9, 77, &p, 513);
        assert_eq!(Msg::decode(&b), Some(Msg::Move { net: 4, seq: 9, t: 77, pose: p }));
        assert_eq!(Msg::move_epoch(&b), Some(513));
        assert_eq!(Msg::move_epoch(&Msg::Move { net: 4, seq: 9, t: 77, pose: p }.encode()), None);
        assert_eq!(blob::read_owner(&blob::owner(5, 6, 7, blob::OWNER_SILENT)), Some((5, 6, 7, blob::OWNER_SILENT)));
        assert_eq!(blob::read_seat_request(&blob::seat_request(5, -1, true)), Some((5, -1, true)));
        assert_eq!(blob::read_seat_request_mode(&blob::seat_request_jack(5, -1)), Some((5, -1, blob::SEAT_REQUEST_JACK)));
        assert_eq!(blob::read_seat_request(&blob::seat_request_jack(5, -1)), Some((5, -1, true)), "an older server: a take");
        assert_eq!(blob::read_seat_request_mode(&blob::seat_request(5, 0, false)), Some((5, 0, blob::SEAT_REQUEST_LEAVE)));
        assert_eq!(blob::read_seat(&blob::seat(5, 2, 9, blob::SEAT_TAKEN)), Some((5, 2, 9, blob::SEAT_TAKEN)));
    }

    #[test]
    fn versions_and_times_wrap() {
        assert!(newer16(1, 0));
        assert!(newer16(0, 65535));
        assert!(!newer16(5, 5));
        assert!(!newer16(4, 5));
        assert_eq!(tdiff(5, u32::MAX), 6);
    }

    #[test]
    fn the_receiver_orders_and_drops_repeats() {
        let mut r = RelRecv::default();
        let it = |n: u16| Item::Gone { net: n };
        assert!(r.on_rel(2, it(2)).is_empty());
        assert_eq!(r.ack(), Msg::Ack { upto: 0, mask: 1 });
        assert_eq!(r.on_rel(1, it(1)), vec![it(1), it(2)]);
        assert!(r.on_rel(1, it(1)).is_empty());
        assert_eq!(r.ack(), Msg::Ack { upto: 2, mask: 0 });
    }

    #[test]
    fn the_resend_wait_follows_the_round_trip() {
        let mut s = RelSend::default();
        assert_eq!(s.resend_after(), 200, "no round trip measured yet");
        for k in 0..20u64 {
            s.push(Item::Gone { net: 1 });
            assert_eq!(s.due(k * 100, 8).len(), 1);
            s.on_ack_at((k + 1) as u32, 0, k * 100 + 40); // 40 ms round trip
        }
        assert_eq!(s.resend_after(), 110);
        s.push(Item::Gone { net: 1 });
        assert_eq!(s.due(5000, 8).len(), 1);
        assert!(s.due(5100, 8).is_empty(), "not yet");
        assert_eq!(s.due(5110, 8).len(), 1, "sent again after 110 ms, not 200");
        let mut old = RelSend { adaptive: false, ..RelSend::default() };
        old.srtt = Some(40.0);
        assert_eq!(old.resend_after(), 200, "adaptive off: the fixed wait");
        let mut slow = RelSend::default();
        slow.srtt = Some(500.0);
        assert_eq!(slow.resend_after(), 200, "never above resend_ms");
    }

    #[test]
    fn the_sender_resends_until_acked() {
        let mut s = RelSend::default();
        s.push(Item::Gone { net: 1 });
        s.push(Item::Gone { net: 2 });
        assert_eq!(s.due(0, 64).len(), 2);
        assert_eq!(s.due(100, 64).len(), 0);
        s.on_ack(0, 1); // the 2nd arrived
        let again = s.due(250, 64);
        assert_eq!(again, vec![Msg::Rel { seq: 1, item: Item::Gone { net: 1 } }]);
        s.on_ack(2, 0);
        assert_eq!(s.unacked(), 0);
    }

    #[test]
    fn the_clock_uses_the_quickest_answer() {
        let mut c = ClockSync::default();
        c.on_pong(1000, 50_000, 1100); // rtt 100
        c.on_pong(2000, 51_005, 2010); // rtt 10: server is 49_000 ahead
        assert_eq!(c.rtt_ms, Some(10));
        assert_eq!(c.offset, Some(49_000));
        assert_eq!(c.server_now(3000), Some(52_000));
    }

    /// The animation sync's data, byte for byte as client/anim.h writes it (anim_test checks the same bytes).
    #[test]
    fn motion_controls_and_melee_data() {
        let m = motion(MOTION_SPRINT, MB_DUCK | MB_ENTERING, 0x1234, -1);
        assert_eq!(m, vec![3, 3, 0x34, 0x12, 0xFF]);
        assert_eq!(read_motion(&m), Some((MOTION_SPRINT, 3, 0x1234, -1)));
        assert_eq!(read_motion(&[MOTION_JUMP, 0]), Some((MOTION_JUMP, 0, 0, 0)));
        assert_eq!(read_motion(&[1]), None);
        let c = controls(-1.0, 0.5, 1.0, 0.0);
        assert_eq!(c, vec![0x81, 128, 255, 0]);
        let r = read_controls(&c).unwrap();
        assert!((r[0] + 1.0).abs() < 0.01 && (r[1] - 0.5).abs() < 0.01 && r[2] == 1.0 && r[3] == 0.0);
        assert_eq!(controls(3.0, 2.0, -1.0, 0.0)[0], 127);
        let e = melee(1, 3, 0xA271_9263, [1.5, 0.0, -2.0]);
        assert_eq!(e.len(), 23);
        assert_eq!(read_melee(&e), Some((1, 3, 0xA271_9263, [1.5, 0.0, -2.0])));
        assert_eq!(read_melee(&[0, 0, 0]), Some((0, 0, 0, [0.0; 3])));
        assert_eq!(read_melee(&[1]), None);
    }
}
