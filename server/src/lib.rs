//! The VI:MP server's logic, with no socket: datagrams in, datagrams out. main.rs puts it on a
//! UDP socket; the tests put it on a simulated network.
//!
//! It knows the entities (players and what they claim), keeps the latest pose and the latest
//! version of every node of each, and gives each player what is in range: SNAPSHOTs of poses
//! tick_hz times a second (20 by default), and, reliably, the entities coming into range with all their nodes, the
//! nodes that change and the events that happen. It simulates nothing.

pub mod ace;
pub mod admin;
pub mod bans;
pub mod combat;
pub mod db;
pub mod deferral;
pub mod entities;
pub mod drops;
pub mod guard;
pub mod http;
pub mod introducer;
pub mod ident;
pub mod kvp;
pub mod luaval;
pub mod manager;
pub mod master;
pub mod masterlist;
pub mod pvp;
pub mod ratelimit;
pub mod resources;
pub mod script;
pub mod sync;
pub mod upnp;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;

use vimp_proto::{blob, latent};
use vimp_proto::{
    newer16, read_info_request, read_shot, read_vehicle, Item, Moved, Msg, Pose, RelRecv, RelSend, ServerInfo, DEFAULT_RANGE,
    DEFAULT_TICK_HZ, ENTITY_PED, ENTITY_PLAYER, ENTITY_TRAFFIC, ENTITY_VEHICLE, EVENT_SHOOT, MAX_RANGE, MAX_TICK_HZ, MIN_RANGE, MIN_TICK_HZ, NODE_IDENTITY,
    NODE_HEALTH, NODE_VEHICLE, NODE_WEAPON, RANGE_HYSTERESIS, VA_MUTED, VERSION, VF_PROXIMITY,
};

pub const TICK_HZ: u16 = DEFAULT_TICK_HZ;
/// Long enough for a game that stalls while it loads or makes a ped (the client pings from its own thread).
pub const TIMEOUT_MS: u64 = 20_000;
/// The drop reason of a session replaced by the same player joining again (FiveM: "Reconnecting").
pub const RECONNECTED: &str = "reconnecting";
/// Session numbers of earlier starts remembered per address (a HELLO with one of them is ignored).
pub const REPLACED_KEPT: usize = 4;
/// How long a kicked player's PINGs are answered with REFUSE again, in case the first was lost.
pub const KICKED_MEMORY_MS: u64 = 30_000;

/// A player just put out: its REFUSE, and the session it was for.
struct Kicked {
    session: Option<u64>,
    refuse: Vec<u8>,
    until: u64,
}

/// What the ban list may know a client by, as GetPlayerIdentifiers gives them: `license:` of its
/// install key, `vimpkey:` of its signed key (identity.rs), `vimp:<name>` and `ip:`.
fn identifiers_of(from: SocketAddr, name: &str, license: Option<&str>, key: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = license.iter().map(|l| format!("license:{l}")).collect();
    v.extend(key.map(|k| format!("vimpkey:{k}")));
    v.push(format!("vimp:{name}"));
    v.push(format!("ip:{}", from.ip()));
    v
}
/// Entries per snapshot datagram (43 bytes each: under 1200 bytes).
pub const PER_PACKET: usize = 27;
/// Entities a player may claim besides its own.
pub const MAX_CLAIMS: usize = 16;
/// Shared population (Config::population): a player becomes a host unless a host is within POP_SPACING metres (in
/// its bucket); its game shares its own people and cars within POP_RADIUS. Looked at every POP_EVERY_MS.
pub const POP_SPACING: f32 = 150.0;
pub const POP_RADIUS: u16 = 120;
pub const POP_EVERY_MS: u64 = 1000;
pub const MAX_POPULATION: u8 = 32;
/// The most poses of one entity a snapshot carries besides its newest (those that came since the last tick).
pub const FRESH_KEPT: usize = 3;
/// Chat: at most this many lines from one player in `CHAT_WINDOW_MS`.
pub const CHAT_BURST: usize = 5;
pub const CHAT_WINDOW_MS: u64 = 5_000;
/// Voice: the farthest a VF_PROXIMITY frame reaches, whatever the speaker asks (metres).
pub const MAX_VOICE_RANGE: f32 = 100.0;
/// Voice: a listener hears by proximity at most this many talkers at once, the nearest (a crowd of 30 talking was 30
/// streams to decode and mix in every game near it). Channels and targeted voice (radio, phone) are not counted.
/// Idea from sixm.
pub const MAX_PROXIMITY_TALKERS: usize = 8;
/// Voice: a talker counts as talking to a listener for this long after its last frame reached them.
pub const TALKER_HOLD_MS: u64 = 300;
/// Voice: frames a player may send in one second (50 is 20 ms frames; the rest is slack).
pub const MAX_VOICE_PER_S: u32 = 75;
/// Voice: how often a speaker is told what became of its frames (VOICE_ACK), in milliseconds.
pub const VOICE_ACK_MS: u64 = 250;
/// Vehicles (blob::KIND_OWNER): a player handed a vehicle that sends no pose of it within this long loses it to
/// the next nearest player who can take it, or to the server (which keeps it still).
pub const HANDOVER_MS: u64 = 2_000;
/// MOVEs one entity's owner may send a second on average (a client sends 20), and how many at once.
pub const MOVE_RATE: f64 = 60.0;
pub const MOVE_BURST: f64 = 120.0;
/// A position farther than this from the map's origin on any axis (metres) is not a place: such a MOVE is dropped.
pub const MAX_COORD: f32 = 100_000.0;
/// A player's own position that moved faster than this (m/s) since its last one is logged as a jump: a teleport a
/// script made, or a cheat. Nothing is refused (a server-side teleport would be too). (Idea from SixM's movement check.)
pub const JUMP_SPEED: f32 = 250.0;
/// After a respawn or the first pose, jumps are not counted for this long.
pub const JUMP_GRACE_MS: u64 = 3_000;

/// Reliable items one player may leave unacked before it is put out: a client that pings but never acks would
/// otherwise make the server keep (and resend) everything for it for good. Far above a big resource download.
pub const MAX_UNACKED: usize = 65_536;
/// The farthest (metres) a vehicle is handed to a player when its driver gets out or its owner leaves.
pub const OWNER_REACH: f32 = 150.0;
/// A vehicle with no driver stays with its owner while the owner is within this many metres of it...
pub const VEHICLE_KEEP_M: f32 = OWNER_REACH;
/// ...and, up to this far, unless another player who can take it is at least VEHICLE_MARGIN_M nearer. Beyond it, it
/// goes to the nearest player within OWNER_REACH, or the server keeps it. A vehicle the server keeps goes to the first
/// player who comes within OWNER_REACH. The gap between the distances keeps it from changing hands back and forth.
pub const VEHICLE_RELEASE_M: f32 = 250.0;
pub const VEHICLE_MARGIN_M: f32 = 50.0;
/// How often vehicles with no driver are looked at.
pub const VEHICLE_REBALANCE_MS: u64 = 1000;

/// Who should own a vehicle with no driver: its owner's distance (None: the server keeps it, or the owner has no
/// position), and the nearest player within OWNER_REACH who can take it, with their distance. None: as it is;
/// Some(0): the server keeps it. Ideas from GotTwoApples, traidy2222/sixm, SixM and gecko-vimp, which all move a
/// vehicle away from an owner who left it behind.
pub fn vehicle_owner_choice(owner_dist: Option<f32>, nearest: Option<(u16, f32)>) -> Option<u16> {
    match owner_dist {
        Some(d) if d <= VEHICLE_KEEP_M => None,
        Some(d) if d <= VEHICLE_RELEASE_M => nearest.filter(|&(_, n)| n + VEHICLE_MARGIN_M <= d).map(|(id, _)| id),
        Some(_) => Some(nearest.map_or(0, |(id, _)| id)),
        None => nearest.map(|(id, _)| id),
    }
}

/// The farthest (metres) a player may be from a vehicle to be given one of its seats.
pub const SEAT_REACH: f32 = 12.0;
/// A seat given on request is held this long for the player's VEHICLE node to say they sit there.
pub const SEAT_HOLD_MS: u64 = 10_000;
/// After a jack, how long the player pulled out may still name that seat in its VEHICLE node (its game takes a
/// moment to get its ped out) without taking it back.
pub const JACK_HOLD_MS: u64 = 6_000;
/// Network ids from here up to deferral::TEMP_IDS are the scripts' (server CreateVehicle): the runtime gives one at
/// once, as FiveM does, and players and claims never get one.
pub const SCRIPT_ID_FIRST: u16 = 60_000;
/// A vehicle the server keeps (its owner left, no one near could take it) goes after this long.
pub const KEPT_MS: u64 = 300_000;

#[derive(Debug, Clone)]
pub struct Config {
    pub max: usize,
    /// Ticks (snapshots) per second, MIN_TICK_HZ to MAX_TICK_HZ (`Config::set_tick_hz`).
    pub tick_hz: u16,
    /// Seen within range_in metres, until beyond range_out (`Config::set_range`).
    pub range_in: f32,
    pub range_out: f32,
    /// The name the server list shows.
    pub name: String,
    /// Where freeroam players start (x, y, z, heading); None: where their game puts them.
    pub spawn: Option<[f32; 4]>,
    /// sv_password: players must send it in their HELLO to join. None or empty: anyone joins.
    pub password: Option<String>,
    /// vimp_pvp: who may hurt whom (`pvp`).
    pub pvp: pvp::Rule,
    /// vimp_jacking: a player may take a seat from another player (blob::SEAT_REQUEST_JACK). Off: such a request
    /// is refused as taken, as before.
    pub jacking: bool,
    /// vimp_weapon_drops (on by default): weapons players drop lie on the ground for everyone and can be picked up
    /// (`drops`). Off: the server answers no HELLO_DROPS, so clients drop nothing.
    pub weapon_drops: bool,
    /// vimp_client_logs (off by default): players' games that offer their log (HELLO_LOGS) are asked for it and send
    /// it as KIND_LOG; it goes to `client_logs_dir`/<date>/<time>-<name>-id<id>.log (UTC), one file per visit, for the
    /// server's owner to read when something went wrong. Each player is told so in the chat.
    pub client_logs: bool,
    /// vimp_client_logs_dir: where those files go (default client-logs, beside the server).
    pub client_logs_dir: String,
    /// vimp_client_log_max_mb: one file stops growing at this size (default 50).
    pub client_log_max_mb: u64,
    /// vimp_client_logs_total_mb: no more is written once the folder holds this much (default 2000).
    pub client_logs_total_mb: u64,
    /// vimp_relay instant (default): a pose goes on to the players who see its entity as it comes, and a reliable item
    /// (an event, a node) as soon as it is queued, not at the next tick (up to 50 ms later at 20 Hz). tick: as before.
    pub relay_instant: bool,
    /// vimp_relay_batch_ms: with relay_instant, a player is sent poses at most once in this many ms: a pose goes at
    /// once if the last went that long ago, else with the others at the end of the wait, one datagram (up to
    /// PER_PACKET poses), not one per pose. With 32 players a client got ~640 datagrams a second, the server ~20 000;
    /// 10 ms: at most ~100 a second per client, and no wait at all with a few players. 0: each at once.
    pub relay_batch_ms: u64,
    /// vimp_death_messages: a chat line to everyone when a player dies: who killed them (the last player whose hit
    /// reached them, within KILL_CREDIT_MS) or that they died. Off: no line.
    pub death_messages: bool,
    /// vimp_crowd_near (20; 0: off): a player who sees more entities than this gets the nearest this many (and any
    /// within CROWD_NEAR_M) at full rate, and the others at most every CROWD_INTERVAL_MS (at once when their pose
    /// flags change): in a crowd each client got every pose of everyone, N x 20 a second. Idea from sixm, which
    /// measured 40 and 80 players costing the same this way.
    pub crowd_near: usize,
    /// vimp_population (0, off: a world with players only): one player in each area shares the game's own people
    /// and cars, at most this many people (and half as many cars), and the others see them (ideas from ReVIved-MP,
    /// sixm, gecko-vimp and GotTwoApples). MAX_POPULATION at most.
    pub population: u8,
    /// vimp_license_from_key (off): a player who proved a signed key (`vimpkey:`) gets `license:` made of that key
    /// (`ident::license_from_key`) instead of its install key; the install's goes on as `license_old:`, for scripts
    /// moving their data, and bans by it still hold. Off by default: turning it on changes every keyed player's
    /// `license:`, so data kept under the old values has to be moved (docs/IDENTITY.md).
    pub license_from_key: bool,
    /// vimp_password_plain (on by default): a password sent in clear in HELLO (an older vimp.asi) is taken. Off: only
    /// the proof of a CHALLENGE is (a newer vimp.asi never sends the password itself to a server that challenges).
    pub password_plain: bool,
    /// What the server list shows of it besides its name: `sets sv_projectDesc`, `sets tags "a, b"`, `sets gametype`.
    pub description: String,
    pub tags: Vec<String>,
    pub gametype: String,
    /// vimp_record (off by default): every player's path, 10 rows a second, in the client's recording format
    /// (`proto::rec`: t_ms,x,y,z,heading,vx,vy,vz,flags,model), one file per visit under `records/<date>/`, for
    /// `vimp-bot --replay` and for looking into what happened. (Ideas from gecko-vimp's sv_record and ReVIved-MP.)
    pub record: bool,
    /// vimp_require_challenge (off by default): a client that does not answer a CHALLENGE (an older vimp.asi) is
    /// refused, so every player proved its address before it got a place.
    pub require_challenge: bool,
}

/// Crowds (`Config::crowd_near`): entities this near always go at full rate...
pub const CROWD_NEAR_M: f32 = 60.0;
/// ...the others at most this often: under the client's playback delay (~120 ms), so they still move smoothly.
pub const CROWD_INTERVAL_MS: u64 = 100;
/// An entity at full rate keeps it until it is this many places past the cut (no flicker at the edge).
pub const CROWD_HYSTERESIS: usize = 4;

/// A death is put down to the last player who hurt the victim this long before it, at most.
pub const KILL_CREDIT_MS: u64 = 10_000;

impl Default for Config {
    fn default() -> Self {
        Config {
            max: 32,
            tick_hz: DEFAULT_TICK_HZ,
            range_in: DEFAULT_RANGE,
            range_out: DEFAULT_RANGE + RANGE_HYSTERESIS,
            name: "VI:MP".into(),
            spawn: None,
            password: None,
            pvp: pvp::Rule::default(),
            jacking: true,
            weapon_drops: true,
            client_logs: false,
            client_logs_dir: "client-logs".into(),
            client_log_max_mb: 50,
            client_logs_total_mb: 2000,
            relay_instant: true,
            relay_batch_ms: 10,
            death_messages: true,
            crowd_near: 20,
            population: 0,
            license_from_key: false,
            password_plain: true,
            require_challenge: false,
            record: false,
            description: String::new(),
            tags: Vec::new(),
            gametype: String::new(),
        }
    }
}

impl Config {
    /// Sets the tick rate within MIN_TICK_HZ..=MAX_TICK_HZ; returns what it set.
    pub fn set_tick_hz(&mut self, hz: u16) -> u16 {
        self.tick_hz = hz.clamp(MIN_TICK_HZ, MAX_TICK_HZ);
        self.tick_hz
    }

    /// Sets the range within MIN_RANGE..=MAX_RANGE (and the leaving range above it); returns what it set.
    pub fn set_range(&mut self, metres: f32) -> f32 {
        let r = if metres.is_finite() { metres.clamp(MIN_RANGE, MAX_RANGE) } else { DEFAULT_RANGE };
        self.range_in = r;
        self.range_out = r + RANGE_HYSTERESIS;
        r
    }

    fn locked(&self) -> bool {
        self.password.as_deref().is_some_and(|p| !p.is_empty())
    }
}

struct Player {
    addr: SocketAddr,
    name: String,
    last_seen: u64,
    tx: RelSend,
    rx: RelRecv,
    /// The entities this player has been told about and still sees.
    sees: HashSet<u16>,
    /// Pieces of the blob this player is sending.
    asm: blob::Asm,
    /// It said it puts latent events back together (HELLO_LATENT): it is sent them in pieces.
    latent: bool,
    latent_out: latent::Outbox,
    latent_in: latent::Inbox,
    /// It said it runs scripts (HELLO_SCRIPTS): it may be sent blobs.
    scripts: bool,
    /// It said it shows chat (HELLO_CHAT): it is sent chat lines.
    chat: bool,
    /// When its last chat lines arrived (for the rate limit).
    said: VecDeque<u64>,
    /// Voice: the channel this player is in (0: none), the ones they listen to, and the rate limit
    /// (the second it counts, frames in it).
    voice_channel: i32,
    voice_listens: HashSet<i32>,
    voice_window: (u64, u32),
    /// Muted by a server script (MumbleSetPlayerMuted): their voice goes to no one.
    voice_muted: bool,
    /// When this player was last told what became of its voice (VOICE_ACK).
    voice_ack_at: u64,
    /// The talkers it hears by proximity now: talker -> (when their last frame reached it, how far they were).
    voice_heard: HashMap<u16, (u64, f32)>,
    /// What goes after `license:` in its identifiers, if its HELLO had an install's key.
    license: Option<String>,
    /// It said it takes vehicles handed over and asks for seats (HELLO_VEHICLES): it is sent KIND_OWNER and
    /// KIND_SEAT, and vehicles may be handed to it. An older client keeps its vehicles and is handed none.
    vehicles: bool,
    /// The session number its HELLO carried (a random number per start of the client): a HELLO from the same
    /// address with another one is a client that started over. None: an older client.
    session: Option<u64>,
    /// The session numbers this address had before (replaced by a newer start), the newest last: a HELLO with
    /// one of them is a late copy from an earlier start and is ignored.
    replaced: Vec<u64>,
    /// It said it reports hits and takes hurts (HELLO_COMBAT): its hits are taken and it is sent KIND_HURT.
    combat: bool,
    /// Its SHOOT events and HITs, rate limited (`combat`).
    shots: combat::Bucket,
    hits: combat::Bucket,
    /// It said it drops and picks up weapons (HELLO_DROPS): it is sent KIND_DROPPED and KIND_PICKED.
    drops: bool,
    /// Routing bucket (FiveM: SetPlayerRoutingBucket); only entities in the same bucket are visible.
    bucket: i32,
    /// Dead, as its HEALTH node last said (`death_messages`).
    dead: bool,
    /// vimp_client_logs: the file its log goes to (relative to client_logs_dir), once it offered it and was asked.
    log_file: Option<String>,
    /// Its log, rate limited: the second it counts and the bytes in it; bytes dropped for the rate since the last note.
    log_window: (u64, usize),
    log_dropped: usize,
    /// The last player whose hit reached it: who, when, with what (0: their car).
    last_hurt: Option<(u16, u64, u64)>,
    /// Crowds: the entities it gets at the slower rate (they are not relayed instantly), and when each last went
    /// to it with which flags.
    crowd: HashSet<u16>,
    crowd_sent: HashMap<u16, (u64, u8)>,
    /// It answered a CHALLENGE from this address: a HELLO starting a new session here must answer one too (a forged
    /// one cannot, so it cannot put this player out).
    proven: bool,
    /// Secret, given in WELCOME: a REBIND with it moves this session to a new address (its router changed port).
    token: u64,
    /// What goes after `vimpkey:`: the key it signed its CHALLENGE with (None: an older client, or no key).
    key_id: Option<String>,
    /// vimp_license_from_key: its install key's license, now `license_old:` (`license` is the key's).
    license_old: Option<String>,
    /// The files it keeps from earlier visits (KIND_HELLO_CACHE): first 8 bytes of each SHA-256.
    cache: HashSet<u64>,
    /// Its PvP state as last told to the scripts (passive, team).
    pvp_told: Option<(bool, u8)>,
    /// vimp_record: its file (under records/), and when its last row was written.
    rec_file: Option<String>,
    rec_last: u64,
    /// Its last own pose (time, position), until when jumps are not counted (a respawn), and when one was last logged.
    last_own: Option<(u32, [f32; 3])>,
    jump_grace_until: u64,
    jump_logged: u64,
}

/// What happened, for the script runtime to take (`Core::take_script_in`).
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptIn {
    /// A player said HELLO and waits to be let in (FiveM: playerConnecting). `id` is temporary.
    Connecting { id: u16, name: String, endpoint: String, license: Option<String> },
    /// A connecting player will not join: it was refused, left or took too long.
    ConnectingGone { id: u16 },
    /// A player joined (FiveM: playerJoining). `old`: the id it was connecting with.
    Joined { id: u16, name: String, old: Option<u16> },
    /// A player left (FiveM: playerDropped).
    Dropped { id: u16, reason: String },
    /// A player's vimp.asi runs scripts: send it the replicated convars and state, then
    /// `Core::send_resources`.
    ScriptsReady { id: u16 },
    /// TriggerServerEvent from a player's scripts: name and msgpack arguments.
    Event { from: u16, name: String, args: Vec<u8> },
    /// A player set a state bag key (LocalPlayer.state:set(k, v, true)).
    State { from: u16, bag: String, key: String, value: Vec<u8> },
    /// A chat line that is one of the server's own commands (`admin::COMMANDS`): "/ban 3 10 rude".
    Command { from: u16, line: String },
    /// A hit that passed the caps and the PvP rule, for the scripts' weaponDamageEvent (FiveM: cancelable).
    /// Delivered with `Core::deliver_hurt` unless a handler cancelled it.
    WeaponDamage { from: u16, target: u16, damage: u16, weapon: u64 },
    /// Another player entered or left `for_player`'s interest range (FiveM: playerEnteredScope / playerLeftScope).
    PlayerScope { for_player: u16, other: u16, entered: bool },
    /// A player's PvP state changed (passive mode, team): for its state bag, `Player(id).state.pvpPassive` and
    /// `pvpTeam`, so scripts and HUDs can show it (the idea comes from ReVIved-MP's PvP state broadcast).
    PvpState { id: u16, passive: bool, team: u8 },
    /// A player died (its HEALTH node): who killed them (the last player whose hit reached them within
    /// KILL_CREDIT_MS), with what (0: their car), and where the victim and the killer were. For the scripts'
    /// baseevents:onPlayerKilled / onPlayerDied (the idea of a server-side death event comes from Sawgrass).
    Died { victim: u16, killer: Option<u16>, weapon: u64, pos: Option<[f32; 3]>, killer_pos: Option<[f32; 3]> },
}

/// One file each client gets: (resource, path, bytes).
pub type ClientFile = (String, String, Vec<u8>);

/// The client side of a started resource: its files, and which of them are scripts, in order.
#[derive(Debug, Clone, Default)]
pub struct ClientResource {
    pub name: String,
    pub files: Vec<ClientFile>,
    pub scripts: Vec<String>,
    /// Each file's SHA-256, in the order of `files` (made by `Core` when it takes the resource).
    pub hashes: Vec<[u8; 32]>,
}

impl ClientResource {
    fn hashed(mut self) -> ClientResource {
        if self.hashes.len() != self.files.len() {
            self.hashes = self.files.iter().map(|f| vimp_proto::sha256::sha256(&f.2)).collect();
        }
        self
    }
}

/// A resource's client files, then its START, onto a player's reliable lane. A file the player said it keeps
/// (KIND_HELLO_CACHE) goes as its hash only (KIND_FILE_CACHED).
fn push_resource(p: &mut Player, cr: &ClientResource) {
    for (i, (r, path, bytes)) in cr.files.iter().enumerate() {
        let hash = cr.hashes.get(i);
        let body = match hash {
            Some(h) if p.cache.contains(&blob::hash_prefix(h)) => (blob::KIND_FILE_CACHED, blob::file_cached(r, path, h)),
            _ => (blob::KIND_FILE, blob::file(r, path, bytes)),
        };
        for it in blob::split(body.0, &body.1) {
            p.tx.push(it);
        }
    }
    for it in blob::split(blob::KIND_START, &blob::start(&cr.name, &cr.scripts)) {
        p.tx.push(it);
    }
}

struct Entity {
    /// The player whose game drives it; 0: the server keeps it (a vehicle no one could take), still.
    owner: u16,
    kind: u8,
    pose: Option<(u32, Pose)>,
    /// The poses that came since the last tick, older than `pose` (at most FRESH_KEPT): a game sends when its frames
    /// come, not in step with the tick, so two MOVEs often land between two ticks. Each snapshot carries them before
    /// `pose`, so no pose the owner sent is lost on the way (they were: one in five on a perfect network).
    fresh: Vec<(u32, Pose)>,
    /// `pose` came after the last tick (it has not been in a snapshot yet).
    fresh_since_tick: bool,
    /// relay_instant: `pose` already went on to the players who saw the entity when it came (the tick skips it for them).
    relayed: bool,
    seq: u32,
    /// A MOVE from the owner came since it got the entity: `seq` is its own count.
    seq_known: bool,
    nodes: BTreeMap<u8, (u16, Vec<u8>)>,
    /// Vehicles: one more at every hand-over. A MOVE that carries another epoch is from an earlier owner.
    epoch: u16,
    /// Handed over then, and no pose yet from the new owner (HANDOVER_MS).
    handed_at: Option<u64>,
    /// Players it was handed to who sent no pose of it: passed over until someone reports it.
    skipped: Vec<u16>,
    /// Who sits where: seat (-1 the driver) -> (player, since when, said by its VEHICLE node rather than only
    /// asked for).
    seats: BTreeMap<i8, (u16, u64, bool)>,
    /// Seats taken by a jack: seat -> (the player pulled out, until when its VEHICLE node naming that seat is not
    /// taken as sitting there again; JACK_HOLD_MS).
    jacked: BTreeMap<i8, (u16, u64)>,
    /// The server keeps it since then (owner 0).
    kept_since: Option<u64>,
    /// Routing bucket; player entities use the same number as their [`Player::bucket`].
    bucket: i32,
    /// Its owner's MOVEs, rate limited (MOVE_RATE).
    moves: combat::Bucket,
    /// Made by a server script (CreateVehicle): it stays until the script deletes it (or its resource stops), even
    /// with no one near.
    scripted: bool,
    /// A person or car of a population host's game (vimp_population): it goes when its host leaves or stops hosting,
    /// and is never handed to another player.
    npc: bool,
}

impl Entity {
    fn new(owner: u16, kind: u8, nodes: BTreeMap<u8, (u16, Vec<u8>)>) -> Entity {
        Entity {
            owner,
            kind,
            pose: None,
            fresh: Vec::new(),
            fresh_since_tick: false,
            relayed: false,
            seq: 0,
            seq_known: false,
            nodes,
            epoch: 0,
            handed_at: None,
            skipped: Vec::new(),
            seats: BTreeMap::new(),
            jacked: BTreeMap::new(),
            kept_since: None,
            bucket: entities::DEFAULT_BUCKET,
            moves: combat::Bucket::new(MOVE_BURST),
            scripted: false,
            npc: false,
        }
    }
}

/// Who hosts the population: players in `was` keep hosting while no earlier-kept host is within `spacing` of them;
/// then the others, by id, each one with no host within `spacing` in its bucket. `players`: (id, bucket, position).
pub fn population_hosts(players: &[(u16, i32, [f32; 3])], was: &HashSet<u16>, spacing: f32) -> HashSet<u16> {
    let mut order: Vec<&(u16, i32, [f32; 3])> = players.iter().collect();
    order.sort_by_key(|p| (!was.contains(&p.0), p.0));
    let mut hosts: Vec<&(u16, i32, [f32; 3])> = Vec::new();
    for p in order {
        let near = hosts.iter().any(|h| {
            h.1 == p.1 && (h.2[0] - p.2[0]).powi(2) + (h.2[1] - p.2[1]).powi(2) + (h.2[2] - p.2[2]).powi(2) < spacing * spacing
        });
        if !near {
            hosts.push(p);
        }
    }
    hosts.into_iter().map(|h| h.0).collect()
}

/// The entities an observer gets at the crowd rate: none while it sees `near` or fewer; else those past the nearest
/// `near` (ties by id) and farther than CROWD_NEAR_M, an entity already at full rate keeping it until it is
/// CROWD_HYSTERESIS places past the cut. `kept`: (net, squared distance). `was`: the last tick's crowd.
pub fn crowd_tier(kept: &[(u16, f32)], was: &HashSet<u16>, near: usize) -> HashSet<u16> {
    if near == 0 || kept.len() <= near {
        return HashSet::new();
    }
    let mut ranked: Vec<(u16, f32)> = kept.to_vec();
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    ranked
        .iter()
        .enumerate()
        .filter(|&(rank, &(net, d2))| {
            let cut = if was.contains(&net) { near } else { near + CROWD_HYSTERESIS };
            rank >= cut && d2 > CROWD_NEAR_M * CROWD_NEAR_M
        })
        .map(|(_, &(net, _))| net)
        .collect()
}

fn owner_reason(r: u8) -> &'static str {
    match r {
        blob::OWNER_DRIVER => "its new driver",
        blob::OWNER_NEAREST => "its driver got out: the nearest",
        blob::OWNER_LEFT => "its owner left",
        blob::OWNER_SILENT => "the last one sent no pose of it",
        blob::OWNER_DISTANCE => "its owner went far: the nearest",
        _ => "as it is",
    }
}

pub struct Core {
    pub cfg: Config,
    players: BTreeMap<u16, Player>,
    by_addr: HashMap<SocketAddr, u16>,
    entities: BTreeMap<u16, Entity>,
    next_id: u16,
    tick: u32,
    out: Vec<(SocketAddr, Vec<u8>)>,
    /// relay_instant: poses waiting for their batch, by the player they go to, with when it goes; when each player
    /// was last sent a batch; and the soonest batch.
    relay_out: HashMap<u16, (Vec<Moved>, u64)>,
    relay_last: HashMap<u16, u64>,
    relay_due: Option<u64>,
    /// Lines for the console, for the caller to take.
    pub log: Vec<String>,
    /// The client side of the started resources, in start order: their files, then they start.
    client_resources: Vec<ClientResource>,
    script_in: Vec<ScriptIn>,
    /// The time of the datagram or tick being handled.
    now: u64,
    /// The unix time (seconds) when the server's clock was 0: bans end at a date.
    unix_at_zero: u64,
    bans: bans::Bans,
    /// How many events each client may send.
    pub limits: ratelimit::EventLimits,
    kicked: HashMap<SocketAddr, Kicked>,
    /// New players are asked about before they join (see `deferral`).
    ask: bool,
    pending: BTreeMap<u16, deferral::Pending>,
    next_temp: u16,
    /// How long the scripts have to decide about a connecting player.
    pub deferral_timeout_ms: u64,
    /// Who may hurt whom, and each player's passive mode.
    pub pvp: pvp::Pvp,
    /// What became of shots and hits.
    pub combat: combat::CombatStats,
    /// Scripts run: a hit goes to them first (ScriptIn::WeaponDamage) and is delivered by the caller.
    pub script_damage: bool,
    /// The commands the server scripts registered (lower case): a chat line "/name ..." of one of
    /// these is run, not shown.
    script_commands: HashSet<String>,
    /// The combat counters last logged.
    combat_logged: (combat::CombatStats, pvp::PvpStats),
    combat_log_at: u64,
    /// What was relayed against what each client says it drew (`sync`).
    pub sync: sync::Audit,
    /// Weapons on the ground (`drops`).
    pub drops: drops::Drops,
    drops_logged: drops::DropStats,
    drops_log_at: u64,
    /// vimp_client_logs: text for the players' log files (path under client_logs_dir, bytes), for the caller to append.
    client_log_out: Vec<(String, Vec<u8>)>,
    /// vimp_record: rows for the players' recordings (path under records/, text), for the caller to append.
    record_out: Vec<(String, Vec<u8>)>,
    /// Limits on what anyone may make the server do before they are a player (`guard`).
    pub guard: guard::Guard,
    /// MOVEs dropped: past MOVE_RATE, or at no real place.
    pub moves_dropped: u64,
    /// Players' own positions that moved faster than JUMP_SPEED (logged, not refused).
    pub jumps: u64,
    /// When vehicles with no driver were last looked at (VEHICLE_REBALANCE_MS).
    rebalanced_at: u64,
    /// Shared population: the hosts, the role each player was last told, and when they were last looked at.
    pop_hosts: HashSet<u16>,
    pop_told: HashMap<u16, u8>,
    pop_at: u64,
    /// When each player's PvP state was last looked at.
    pvp_told_at: u64,
    /// A secret, random per start (the OS's): a CHALLENGE's salt is made of it, the address and the time, so the
    /// server keeps nothing per address until the answer comes (forged addresses fill no table).
    cookie_secret: [u8; 32],
    /// Addresses that answered a CHALLENGE and are being let in: their player is marked as such.
    proven: HashSet<SocketAddr>,
    /// And the key each signed the CHALLENGE with (identity.rs): its `vimpkey:` identifier.
    proven_key: HashMap<SocketAddr, String>,
    /// vimp_license_from_key: the install's license of a player joining from this address, until it is in.
    license_old: HashMap<SocketAddr, String>,
}

/// vimp_client_logs: the most of a player's log taken in one second (its game sends ~4 KB a second at most).
pub const CLIENT_LOG_RATE: usize = 32 * 1024;

/// A player's name as others see it: no control characters (they broke the chat, the player list and the logs),
/// runs of spaces made one, at most 32 characters; "player" when nothing is left. (Idea from sixm's name rules.)
pub fn clean_name(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| !c.is_control()) {
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
    }
    let out: String = out.trim_end().chars().take(32).collect();
    let out = out.trim_end().to_string();
    if out.is_empty() { "player".into() } else { out }
}

/// A unix time as (year, month, day, hour, minute, second), UTC.
pub fn utc(t: u64) -> (u64, u64, u64, u64, u64, u64) {
    let (days, s) = (t / 86_400, t % 86_400);
    // Howard Hinnant's days-to-civil.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y as u64, m as u64, d as u64, s / 3600, (s / 60) % 60, s % 60)
}

/// A player's name as a piece of a file name: letters, digits, - and _ (others become _), 32 at most.
pub fn file_safe(name: &str) -> String {
    let s: String =
        name.chars().take(32).map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    if s.is_empty() { "player".into() } else { s }
}

impl Core {
    pub fn new(cfg: Config) -> Core {
        let cfg_pvp = cfg.pvp;
        Core {
            cfg,
            players: BTreeMap::new(),
            by_addr: HashMap::new(),
            entities: BTreeMap::new(),
            next_id: 0,
            tick: 0,
            out: Vec::new(),
            relay_out: HashMap::new(),
            relay_last: HashMap::new(),
            relay_due: None,
            log: Vec::new(),
            client_resources: Vec::new(),
            script_in: Vec::new(),
            now: 0,
            unix_at_zero: 0,
            bans: bans::Bans::default(),
            limits: ratelimit::EventLimits::default(),
            kicked: HashMap::new(),
            ask: false,
            pending: BTreeMap::new(),
            next_temp: deferral::TEMP_IDS,
            deferral_timeout_ms: deferral::DEFERRAL_TIMEOUT_MS,
            pvp: pvp::Pvp::new(cfg_pvp),
            combat: combat::CombatStats::default(),
            script_damage: false,
            script_commands: HashSet::new(),
            combat_logged: Default::default(),
            combat_log_at: 0,
            sync: sync::Audit::default(),
            drops: drops::Drops::new(),
            drops_logged: Default::default(),
            drops_log_at: 0,
            client_log_out: Vec::new(),
            record_out: Vec::new(),
            guard: guard::Guard::default(),
            moves_dropped: 0,
            jumps: 0,
            rebalanced_at: 0,
            pop_hosts: HashSet::new(),
            pop_told: HashMap::new(),
            pop_at: 0,
            pvp_told_at: 0,
            cookie_secret: {
                use std::hash::BuildHasher;
                let mut s = [0u8; 32];
                for (i, c) in s.chunks_mut(8).enumerate() {
                    let h = std::collections::hash_map::RandomState::new().hash_one((i, std::time::SystemTime::now()));
                    c.copy_from_slice(&h.to_le_bytes());
                }
                s
            },
            proven: HashSet::new(),
            proven_key: HashMap::new(),
            license_old: HashMap::new(),
        }
    }

    /// Tells the date: the unix time, in seconds, at which the clock passed to on_datagram and step was 0.
    pub fn set_unix_time(&mut self, at_zero: u64) {
        self.unix_at_zero = at_zero;
    }

    pub fn unix_time(&self) -> u64 {
        self.unix_at_zero + self.now / 1000
    }

    pub fn set_bans(&mut self, bans: bans::Bans) {
        self.bans = bans;
    }

    pub fn bans(&self) -> &bans::Bans {
        &self.bans
    }

    /// Puts a player out with `reason` (it is shown on its screen). False: no such player.
    pub fn kick(&mut self, id: u16, reason: &str) -> bool {
        let reason = reason.trim();
        let (short, full) = match reason {
            "" => ("kicked from the server", "Kicked by the server.".to_string()),
            r => ("kicked from the server", format!("Kicked: {r}")),
        };
        self.put_out(id, short, &full, &full)
    }

    /// REFUSE to a player and drop it; `why` is for the log and playerDropped.
    pub fn put_out(&mut self, id: u16, short: &str, full: &str, why: &str) -> bool {
        if id >= deferral::TEMP_IDS {
            return self.refuse_connecting(id, full);
        }
        let Some(p) = self.players.get(&id) else { return false };
        let (to, session) = (p.addr, p.session);
        let refuse = Msg::refuse_with_text(short, full);
        self.out.push((to, refuse.clone()));
        self.kicked.insert(to, Kicked { session, refuse, until: self.now + KICKED_MEMORY_MS });
        self.drop_player(id, why);
        true
    }

    fn banned_refusal(ban: &bans::Ban) -> (String, String) {
        let short = match ban.expires {
            // "banned until 12-11 15:00 UTC": what fits the 32 bytes an older client reads.
            Some(e) => format!("banned until {}", &bans::utc(e)[5..]),
            None => "banned from this server".to_string(),
        };
        (short, format!("Banned ({}): {}", ban.until(), ban.reason))
    }

    /// The name, license and address of a player, joined or still connecting.
    fn known(&self, id: u16) -> Option<(&str, Option<&str>, SocketAddr)> {
        match self.players.get(&id) {
            Some(p) => Some((&p.name, p.license.as_deref(), p.addr)),
            None => self.pending.get(&id).map(|p| (p.name.as_str(), p.license.as_deref(), p.addr)),
        }
    }

    /// The name of a player, joined or still connecting (what `kick` and `ban` take an id of).
    pub fn known_name(&self, id: u16) -> Option<&str> {
        self.known(id).map(|k| k.0)
    }

    /// Everyone in whom a ban just made, put out.
    fn put_out_banned(&mut self, ban: &bans::Ban) {
        let now = self.unix_time();
        let hit: Vec<u16> = self
            .players
            .keys()
            .chain(self.pending.keys())
            .copied()
            .filter(|&id| {
                self.known(id).is_some_and(|(name, license, addr)| {
                    let ids = identifiers_of(addr, name, license, self.players.values().find(|p| p.addr == addr).and_then(|p| p.key_id.as_deref()));
                    ban.active(now) && ids.iter().filter_map(|i| bans::clean_identifier(i)).any(|i| ban.identifiers.contains(&i))
                })
            })
            .collect();
        let (short, full) = Self::banned_refusal(ban);
        for id in hit {
            self.put_out(id, &short, &full, &full);
        }
    }

    /// Bans player `id` for `minutes` (None or 0: permanently) by its license and address, and puts
    /// it out. None: no such player. The Result says whether the list could be saved.
    pub fn ban_player(&mut self, id: u16, minutes: Option<u64>, reason: &str, by: &str) -> Option<(bans::Ban, Result<(), String>)> {
        let (name, license, addr) = self.known(id)?;
        let name = name.to_string();
        let mut ids: Vec<String> = license.iter().map(|l| format!("license:{l}")).collect();
        // Not this computer's own address: that would lock the host out of their own server.
        if !addr.ip().is_loopback() {
            ids.push(format!("ip:{}", addr.ip()));
        }
        if ids.is_empty() {
            ids.push(format!("vimp:{name}"));
        }
        let now = self.unix_time();
        let (ban, saved) = self.bans.add(&ids, &name, reason, by, minutes, now);
        self.log.push(format!("ban #{}: {name} (id {id}) {} by {by}: {}", ban.id, ban.until(), ban.reason));
        // The player named, even when another ban rule would not match it, and whoever else it does.
        let (short, full) = Self::banned_refusal(&ban);
        self.put_out(id, &short, &full, &full);
        self.put_out_banned(&ban);
        Some((ban, saved))
    }

    /// Bans an identifier (`license:..`, `ip:..`, `vimp:..`), and puts out whoever has it.
    pub fn ban_identifier(&mut self, identifier: &str, minutes: Option<u64>, reason: &str, by: &str) -> Option<(bans::Ban, Result<(), String>)> {
        let id = bans::clean_identifier(identifier)?;
        let now = self.unix_time();
        let (ban, saved) = self.bans.add(&[id], "", reason, by, minutes, now);
        self.log.push(format!("ban #{}: {identifier} {} by {by}: {}", ban.id, ban.until(), ban.reason));
        self.put_out_banned(&ban);
        Some((ban, saved))
    }

    /// Lifts ban `#n`, or every ban of an identifier; how many.
    pub fn unban(&mut self, what: &str) -> Result<usize, String> {
        let now = self.unix_time();
        self.bans.remove(what, now)
    }

    /// A line from the server to one player's chat.
    pub fn tell(&mut self, id: u16, line: &str) {
        if let Some(line) = blob::clean_chat(line.as_bytes()) {
            self.chat_to(id, 0, "", &line);
        }
    }

    fn send(&mut self, to: SocketAddr, m: &Msg) {
        self.out.push((to, m.encode()));
    }

    /// The datagrams to send, for the caller to take.
    pub fn take_out(&mut self) -> Vec<(SocketAddr, Vec<u8>)> {
        std::mem::take(&mut self.out)
    }

    /// vimp_client_logs: what came of the players' logs since the last call, (file under client_logs_dir, text to
    /// append), in order.
    pub fn take_client_logs(&mut self) -> Vec<(String, Vec<u8>)> {
        std::mem::take(&mut self.client_log_out)
    }

    /// A player's own position against its last: faster than JUMP_SPEED is counted, and logged at most once a minute.
    fn check_jump(&mut self, id: u16, t: u32, pos: [f32; 3]) {
        let now = self.now;
        let Some(p) = self.players.get_mut(&id) else { return };
        let last = p.last_own.replace((t, pos));
        let Some((lt, lp)) = last else { return };
        let dt = t.wrapping_sub(lt) as i32;
        if dt <= 0 || now < p.jump_grace_until || p.dead {
            return;
        }
        let d = ((pos[0] - lp[0]).powi(2) + (pos[1] - lp[1]).powi(2) + (pos[2] - lp[2]).powi(2)).sqrt();
        let speed = d / (dt as f32 / 1000.0);
        if speed > JUMP_SPEED && d > 50.0 {
            self.jumps += 1;
            if now.saturating_sub(p.jump_logged) >= 60_000 || p.jump_logged == 0 {
                p.jump_logged = now;
                let line = format!("{} (id {id}) jumped {d:.0} m in {dt} ms ({speed:.0} m/s): a script's teleport, or a cheat", p.name);
                self.log.push(line);
            }
        }
    }

    /// vimp_record: rows to append to the players' recordings (file under records/, text).
    pub fn take_records(&mut self) -> Vec<(String, Vec<u8>)> {
        std::mem::take(&mut self.record_out)
    }

    /// vimp_record: a row of player `id`'s own pose, at most every 100 ms; the file and its header first.
    fn record_pose(&mut self, id: u16, t: u32, pose: &Pose) {
        let now = self.now;
        let model = self
            .entities
            .get(&id)
            .and_then(|e| e.nodes.get(&vimp_proto::NODE_APPEARANCE))
            .and_then(|(_, d)| vimp_proto::read_appearance(d))
            .map_or(0, |a| a.0);
        let (y, mo, d, h, mi, s) = utc(self.unix_at_zero + now / 1000);
        let Some(p) = self.players.get_mut(&id) else { return };
        if p.rec_file.is_some() && now.saturating_sub(p.rec_last) < 100 {
            return;
        }
        p.rec_last = now;
        let mut text = String::new();
        let file = match &p.rec_file {
            Some(f) => f.clone(),
            None => {
                let f = format!("{y:04}-{mo:02}-{d:02}/{h:02}-{mi:02}-{s:02}-{}-id{id}.csv", file_safe(&p.name));
                p.rec_file = Some(f.clone());
                text.push_str("t_ms,x,y,z,heading,vx,vy,vz,flags,model\n");
                f
            }
        };
        let [x, y_, z] = pose.pos;
        let [vx, vy, vz] = pose.vel;
        text.push_str(&format!("{t},{x:.3},{y_:.3},{z:.3},{:.4},{vx:.3},{vy:.3},{vz:.3},{},0x{model:016X}\n", pose.heading, pose.flags));
        self.record_out.push((file, text.into_bytes()));
    }

    pub fn player_names(&self) -> Vec<String> {
        self.players.iter().map(|(id, p)| format!("{}#{id}", p.name)).collect()
    }

    /// The client side of every started resource: (resource, its files). Players that run scripts
    /// get them when they say so, and those already in get them now.
    pub fn set_client_resources(&mut self, res: Vec<ClientResource>) {
        self.client_resources = res.into_iter().map(ClientResource::hashed).collect();
        let ids: Vec<u16> = self.players.iter().filter(|(_, p)| p.scripts).map(|(&id, _)| id).collect();
        for id in ids {
            self.send_resources(id);
        }
    }

    /// Every client file of the started resources, each resource followed by its START.
    pub fn send_resources(&mut self, id: u16) {
        let Some(p) = self.players.get_mut(&id) else { return };
        for cr in &self.client_resources {
            push_resource(p, cr);
        }
    }

    /// A resource started (or started again) while the server runs: it takes the place of the
    /// one of the same name, or goes last, and every player that runs scripts gets its files and
    /// START now. Players who join later get this version.
    pub fn start_client_resource(&mut self, cr: ClientResource) {
        let cr = cr.hashed();
        for p in self.players.values_mut().filter(|p| p.scripts) {
            push_resource(p, &cr);
        }
        match self.client_resources.iter_mut().find(|c| c.name == cr.name) {
            Some(c) => *c = cr,
            None => self.client_resources.push(cr),
        }
    }

    /// A resource stopped: players that run scripts get its STOP, and players who join later do
    /// not get it. False if it was not there.
    pub fn stop_client_resource(&mut self, name: &str) -> bool {
        let Some(i) = self.client_resources.iter().position(|c| c.name == name) else { return false };
        self.client_resources.remove(i);
        self.send_blob(-1, blob::KIND_STOP, &blob::stop(name));
        true
    }

    /// The names of the resources clients get, in start order.
    pub fn client_resource_names(&self) -> Vec<String> {
        self.client_resources.iter().map(|c| c.name.clone()).collect()
    }

    /// TriggerClientEvent: to player `target`, or to every player that runs scripts with -1.
    pub fn trigger_client(&mut self, target: i32, name: &str, args: &[u8]) {
        self.send_blob(target, blob::KIND_EVENT, &blob::event(name, args));
    }

    /// TriggerLatentClientEvent: as `trigger_client`, in pieces at `rate` bytes a second (0 or less:
    /// the default). A client that does not put pieces together gets it at once.
    pub fn trigger_client_latent(&mut self, target: i32, name: &str, args: &[u8], rate: i64) {
        let body = Arc::new(blob::event(name, args));
        if body.len() > blob::MAX_BLOB {
            self.say(&format!("latent event {name} not sent: {} bytes, the most is {}", body.len(), blob::MAX_BLOB));
            return;
        }
        let mut full = Vec::new();
        for (&id, p) in self.players.iter_mut() {
            if !p.scripts || (target >= 0 && target != id as i32) {
                continue;
            }
            if !p.latent {
                for it in blob::split(blob::KIND_EVENT, &body) {
                    p.tx.push(it);
                }
            } else if !p.latent_out.push(body.clone(), rate) {
                full.push(id);
            }
        }
        for id in full {
            self.say(&format!("latent event {name} not sent to player {id}: too much is waiting to go to them"));
        }
    }

    /// A blob to player `target` (-1: every player that runs scripts), if it runs scripts.
    pub fn send_blob(&mut self, target: i32, kind: u8, body: &[u8]) {
        for (&id, p) in self.players.iter_mut() {
            if p.scripts && (target < 0 || target == id as i32) {
                for it in blob::split(kind, body) {
                    p.tx.push(it);
                }
            }
        }
    }

    pub fn player_addr(&self, id: u16) -> Option<SocketAddr> {
        self.players.get(&id).map(|p| p.addr)
    }

    /// What goes after a player's `vimpkey:` (its signed key), if it has one.
    pub fn player_key(&self, id: u16) -> Option<&str> {
        self.players.get(&id).and_then(|p| p.key_id.as_deref())
    }

    /// A player's REBIND token (for the tests).
    pub fn player_token(&self, id: u16) -> Option<u64> {
        self.players.get(&id).map(|p| p.token)
    }

    /// What players did that scripts listen to, for the caller to take.
    pub fn take_script_in(&mut self) -> Vec<ScriptIn> {
        std::mem::take(&mut self.script_in)
    }

    pub fn player_name(&self, id: u16) -> Option<&str> {
        self.players.get(&id).map(|p| p.name.as_str())
    }

    /// What goes after `license:` in a player's identifiers (None: its client sent no key).
    /// vimp_license_from_key: the license of the player's install key, from before (`license_old:`).
    pub fn player_license_old(&self, id: u16) -> Option<&str> {
        self.players.get(&id).and_then(|p| p.license_old.as_deref())
    }

    pub fn player_license(&self, id: u16) -> Option<&str> {
        self.players.get(&id).and_then(|p| p.license.as_deref())
    }

    pub fn player_ids(&self) -> Vec<u16> {
        self.players.keys().copied().collect()
    }

    /// A player's last known position (GetEntityCoords(GetPlayerPed(id)) on the server).
    pub fn player_pos(&self, id: u16) -> Option<[f32; 3]> {
        self.entities.get(&id).and_then(|e| e.pose).map(|(_, p)| p.pos)
    }

    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }

    pub fn player_bucket(&self, id: u16) -> Option<i32> {
        self.players.get(&id).map(|p| p.bucket)
    }

    pub fn entity_bucket(&self, net: u16) -> Option<i32> {
        self.entities.get(&net).map(|e| e.bucket)
    }

    pub fn set_player_routing_bucket(&mut self, id: u16, bucket: i32) -> bool {
        let Some(p) = self.players.get_mut(&id) else { return false };
        p.bucket = bucket;
        if let Some(e) = self.entities.get_mut(&id) {
            e.bucket = bucket;
        }
        true
    }

    pub fn set_entity_routing_bucket(&mut self, net: u16, bucket: i32) -> bool {
        let Some(e) = self.entities.get_mut(&net) else { return false };
        e.bucket = bucket;
        if e.kind == ENTITY_PLAYER {
            if let Some(p) = self.players.get_mut(&net) {
                p.bucket = bucket;
            }
        }
        true
    }

    pub fn entity_view(&self, net: u16) -> Option<entities::EntityView> {
        let e = self.entities.get(&net)?;
        Some(entities::EntityView {
            net,
            kind: e.kind,
            owner: e.owner,
            bucket: e.bucket,
            pos: e.pose.map(|(_, p)| p.pos),
        })
    }

    pub fn entity_views(&self) -> Vec<entities::EntityView> {
        self.entities
            .iter()
            .map(|(&net, e)| entities::EntityView {
                net,
                kind: e.kind,
                owner: e.owner,
                bucket: e.bucket,
                pos: e.pose.map(|(_, p)| p.pos),
            })
            .collect()
    }

    /// Network ids are shared by players and entities: a player's entity has its id.
    fn free_id(&mut self) -> u16 {
        loop {
            self.next_id = if self.next_id >= SCRIPT_ID_FIRST - 1 { 1 } else { self.next_id + 1 };
            if !self.entities.contains_key(&self.next_id) && !self.players.contains_key(&self.next_id) {
                return self.next_id;
            }
        }
    }

    /// `now`: the server's clock, in milliseconds (the shared clock).
    pub fn on_datagram(&mut self, from: SocketAddr, b: &[u8], now: u64) {
        self.now = now;
        self.poll(now);
        // The server list and freeroam ask what we are, outside any session.
        if let Some(t) = read_info_request(b) {
            // The answer is bigger than the question: never as often as anyone asks (a forged address).
            if !self.guard.info(from.ip(), now) {
                return;
            }
            let info = ServerInfo {
                t,
                version: VERSION,
                name: self.cfg.name.clone(),
                players: self.players.len().min(255) as u8,
                max: self.cfg.max.min(255) as u8,
                spawn: self.cfg.spawn,
                locked: self.cfg.locked(),
                description: self.cfg.description.clone(),
                tags: self.cfg.tags.clone(),
                gametype: self.cfg.gametype.clone(),
                uptime_s: (now / 1000).min(u32::MAX as u64) as u32,
                pvp: self.pvp.rule.byte(),
            };
            self.out.push((from, info.encode()));
            return;
        }
        // A HELLO from an address that is not a player's: answered within a rate (UDP's source can be forged, and an
        // answer goes to it). The local machine is not limited (test bots, a host's own game).
        if Msg::hello_version(b).is_some() && !self.by_addr.contains_key(&from) && !from.ip().is_loopback() && !self.guard.hello(from.ip(), now) {
            return;
        }
        // A player's router gave it another port: its session moves here, once the old address has gone quiet (so a
        // duplicated or replayed REBIND cannot take a live session). Only with the session's secret token.
        if let Some(token) = vimp_proto::read_rebind(b) {
            return self.on_rebind(from, token, now);
        }
        if let Some(v) = Msg::hello_version(b) {
            if v != VERSION && !self.by_addr.contains_key(&from) {
                let reason = format!("protocol {v}, server speaks {VERSION}: update vimp.asi");
                self.send(from, &Msg::Refuse { reason });
                return;
            }
        }
        let Some(m) = Msg::decode(b) else { return };
        let key = Msg::hello_key(b);
        let id = self.by_addr.get(&from).copied();
        if let Some(p) = id.and_then(|id| self.players.get_mut(&id)) {
            p.last_seen = now;
        }
        // A player put out a moment ago: say it again, in case the first REFUSE was lost.
        if id.is_none() {
            if let Some(k) = self.kicked.get(&from) {
                let again = match &m {
                    Msg::Ping { .. } => true,
                    Msg::Hello { .. } => Msg::hello_session(b) == k.session,
                    _ => false,
                };
                if again {
                    self.out.push((from, k.refuse.clone()));
                    if matches!(m, Msg::Hello { .. }) {
                        return;
                    }
                } else if matches!(m, Msg::Hello { .. }) {
                    self.kicked.remove(&from);
                }
            }
        }
        // Another HELLO of one still connecting, or its goodbye.
        let mut replaced = Vec::new();
        if let (None, Some(waiting)) = (id, self.pending_at(from)) {
            match m {
                Msg::Hello { .. } if self.hello_while_connecting(waiting, Msg::hello_session(b), &mut replaced, now) => return,
                Msg::Bye => return self.cancel_connecting(waiting, "left"),
                _ => {}
            }
        }
        match (m, id) {
            (Msg::Hello { name, .. }, None) => {
                // An empty one is none: a client that sends its session number sends a password field always.
                let pw = Msg::hello_password(b).filter(|p| !p.is_empty());
                let locked = self.cfg.locked();
                // Too many wrong guesses from this address lately: not even looked at.
                if locked {
                    if let Some(secs) = self.guard.password_locked(from.ip(), now) {
                        let why = format!("too many wrong passwords: wait {secs} s");
                        self.send(from, &Msg::Refuse { reason: why });
                        return;
                    }
                }
                if Msg::hello_flags(b) & vimp_proto::HF_CHALLENGE != 0 {
                    // A newer client proves it gets what is sent to its address (and, on a password server, that it
                    // knows the password) before it gets a place: a forged address takes nothing.
                    match self.proof_ok(b, from, now) {
                        None => return self.challenge(from, now),
                        Some(false) if !locked => return self.challenge(from, now),
                        Some(false) => {
                            self.wrong_password(from, &name, now, true);
                            return;
                        }
                        Some(true) => {
                            if self.proven.len() >= 4096 {
                                self.proven.clear();
                                self.proven_key.clear();
                            }
                            self.proven.insert(from);
                            if let Some(k) = self.signed_key(b, from, now) {
                                self.proven_key.insert(from, k);
                            }
                        }
                    }
                } else {
                    // An older vimp.asi: no CHALLENGE, the password (if any) in clear.
                    if self.cfg.require_challenge {
                        self.log.push(format!("refused {from} ({name}): an older client (vimp_require_challenge)"));
                        let full = "Update vimp.asi: this server lets in only games that answer its challenge.";
                        self.out.push((from, Msg::refuse_with_text("update vimp.asi", full)));
                        return;
                    }
                    if locked && pw.as_deref() != self.cfg.password.as_deref() {
                        self.wrong_password(from, &name, now, pw.is_some());
                        return;
                    }
                    if locked && !self.cfg.password_plain {
                        self.log.push(format!("refused {from} ({name}): password in clear (vimp_password_plain off)"));
                        let full = "Update vimp.asi: this server takes no password in clear (vimp_password_plain off).";
                        self.out.push((from, Msg::refuse_with_text("update vimp.asi", full)));
                        return;
                    }
                }
                self.join(from, name, key, Msg::hello_session(b), replaced, now)
            }
            // A late HELLO of an earlier start (one this session replaced): not ours to answer.
            (Msg::Hello { .. }, Some(id))
                if Msg::hello_session(b).is_some_and(|n| self.players[&id].replaced.contains(&n)) =>
            {
                self.log.push(format!("{from}: a late HELLO of an earlier start, ignored"));
            }
            // Another start of the client from the same address (its reliable lanes begin again at 1): what this
            // session sent and was told means nothing to it. A new session, as from a new address.
            // A player who proved its address: a new session needs a new proof (a forged HELLO cannot give one, so it
            // cannot put the player out). Challenged first; without the flag, not taken.
            (Msg::Hello { name, .. }, Some(id))
                if Msg::hello_session(b).is_some_and(|n| self.players[&id].session != Some(n))
                    && self.players[&id].proven
                    && self.proof_ok(b, from, now) != Some(true) =>
            {
                if Msg::hello_flags(b) & vimp_proto::HF_CHALLENGE != 0 && self.proof_ok(b, from, now).is_none() {
                    self.challenge(from, now);
                } else {
                    self.log.push(format!("{from}: a HELLO for a new session of {name}'s address without a valid proof: ignored"));
                }
            }
            (Msg::Hello { name, .. }, Some(id))
                if Msg::hello_session(b).is_some_and(|n| self.players[&id].session != Some(n)) =>
            {
                if self.proof_ok(b, from, now) == Some(true) {
                    self.proven.insert(from);
                    if let Some(k) = self.signed_key(b, from, now) {
                        self.proven_key.insert(from, k);
                    }
                }
                let mut replaced = std::mem::take(&mut self.players.get_mut(&id).unwrap().replaced);
                replaced.extend(self.players[&id].session);
                if replaced.len() > REPLACED_KEPT {
                    replaced.drain(..replaced.len() - REPLACED_KEPT);
                }
                self.drop_player(id, RECONNECTED);
                self.join(from, name, key, Msg::hello_session(b), replaced, now);
            }
            // Our WELCOME was lost, or a repeated HELLO of this start came late: say it again.
            (Msg::Hello { .. }, Some(id)) => self.welcome(from, id, now),
            (Msg::Ping { t }, _) => self.send(from, &Msg::Pong { t, server_ms: now }),
            (Msg::Move { net, seq, t, pose }, Some(id)) => {
                let epoch = Msg::move_epoch(b);
                let Some(e) = self.entities.get_mut(&net) else { return };
                if e.owner != id {
                    return;
                }
                // Not a place, or faster than any game sends: dropped (a flood would be relayed to everyone who sees it).
                if pose.pos.iter().any(|c| c.abs() > MAX_COORD) || !e.moves.take(now, MOVE_RATE, MOVE_BURST) {
                    self.moves_dropped += 1;
                    return;
                }
                // From an earlier time this player had it (an older client sends no epoch: its MOVE stands).
                if epoch.is_some_and(|ep| ep != e.epoch) {
                    return;
                }
                // Late or repeated datagrams are older than what we hold.
                if e.seq_known && seq.wrapping_sub(e.seq) as i32 <= 0 {
                    return;
                }
                let first = e.pose.is_none() && net == id;
                let reported = e.handed_at.take().is_some();
                e.seq = seq;
                e.seq_known = true;
                let instant = self.cfg.relay_instant;
                // The pose it replaces was not in a snapshot yet when it came after the last tick: kept for the next
                // (relay_instant: it already went on as it came).
                if let Some(prev) = e.pose.filter(|_| e.fresh_since_tick && !e.relayed) {
                    e.fresh.push(prev);
                    if e.fresh.len() > FRESH_KEPT {
                        e.fresh.remove(0);
                    }
                }
                e.fresh_since_tick = true;
                e.relayed = instant;
                e.pose = Some((t, pose));

                if reported {
                    e.skipped.clear();
                    let name = self.players[&id].name.clone();
                    self.log.push(format!("vehicle {net}: {name} (id {id}) reports it"));
                }
                if self.cfg.record && net == id {
                    self.record_pose(id, t, &pose);
                }
                if net == id {
                    self.check_jump(id, t, pose.pos);
                }
                if first {
                    let name = self.players[&id].name.clone();
                    self.log.push(format!("{name} (id {id}) first pose {:.1} {:.1} {:.1}", pose.pos[0], pose.pos[1], pose.pos[2]));
                }
                if instant {
                    // On to everyone who sees it (a player who does not yet gets it, with the entity, at the tick):
                    // at once with relay_batch_ms 0, else with the other poses of the next few ms.
                    // Those who get it at the crowd rate have it at their next tick.
                    let to: Vec<u16> = self
                        .players
                        .iter()
                        .filter(|(&i, p)| i != id && p.sees.contains(&net) && !p.crowd.contains(&net))
                        .map(|(&i, _)| i)
                        .collect();
                    let batch = self.cfg.relay_batch_ms;
                    for i in to {
                        let due = self.relay_last.get(&i).map_or(now, |&l| (l + batch).max(now));
                        let q = self.relay_out.entry(i).or_insert_with(|| (Vec::new(), due));
                        q.0.retain(|m| m.net != net);  // an older pose of the same entity still waiting: the newest goes
                        q.0.push(Moved { net, t, pose });
                        self.relay_due = Some(self.relay_due.map_or(q.1, |d| d.min(q.1)));
                    }
                    self.poll(now);
                }
            }
            (Msg::Rel { seq, item }, Some(id)) => {
                let items = self.players.get_mut(&id).unwrap().rx.on_rel(seq, item);
                for it in items {
                    self.on_item(id, it);
                }
            }
            (Msg::Ack { upto, mask }, Some(id)) => self.players.get_mut(&id).unwrap().tx.on_ack_at(upto, mask, now),
            (Msg::Bye, Some(id)) => self.drop_player(id, "left"),
            (Msg::VoiceState { channel, listens }, Some(id)) => {
                let p = self.players.get_mut(&id).unwrap();
                p.voice_channel = channel;
                p.voice_listens = listens.into_iter().filter(|&c| c != 0).collect();
            }
            (Msg::Voice { seq, flags, range, channels, players, data }, Some(id)) => {
                self.voice(id, now, seq, flags, range, &channels, &players, data)
            }
            _ => {}
        }
        if self.cfg.relay_instant {
            self.flush_reliable(now, id);
        }
    }

    /// relay_instant: the poses waiting for their batch go, when it is due. The server's loop calls it every pass
    /// (every datagram and at least every 5 ms); a datagram and the tick call it too.
    pub fn poll(&mut self, now: u64) {
        if self.relay_due.is_some_and(|d| now >= d) {
            self.flush_relay(now);
        }
    }

    fn flush_relay(&mut self, now: u64) {
        let ready: Vec<u16> = self.relay_out.iter().filter(|(_, (_, due))| *due <= now).map(|(&i, _)| i).collect();
        self.relay_last.retain(|i, _| self.players.contains_key(i));
        for i in ready {
            let Some((mut moved, _)) = self.relay_out.remove(&i) else { continue };
            let Some(p) = self.players.get(&i) else { continue };
            self.relay_last.insert(i, now);
            // Still seen and still there (a pose after its entity's GONE would bring it back).
            moved.retain(|m| p.sees.contains(&m.net) && self.entities.contains_key(&m.net));
            let a = p.addr;
            for chunk in moved.chunks(PER_PACKET) {
                let m = Msg::Snapshot { tick: self.tick, moved: chunk.to_vec() };
                self.send(a, &m);
            }
        }
        self.relay_due = self.relay_out.values().map(|(_, d)| *d).min();
    }

    /// relay_instant: the reliable items queued by this datagram (events, nodes, seats) go now, not at the next tick,
    /// and its sender gets its ack now (its resend wait follows the round trip it measures).
    fn flush_reliable(&mut self, now: u64, from: Option<u16>) {
        let mut sends: Vec<(SocketAddr, Msg)> = Vec::new();
        for (&i, p) in self.players.iter_mut() {
            for m in p.tx.due(now, 64) {
                sends.push((p.addr, m));
            }
            if Some(i) == from {
                if let Some(a) = p.rx.take_ack() {
                    sends.push((p.addr, a));
                }
            }
        }
        for (a, m) in sends {
            self.send(a, &m);
        }
    }

    /// A frame of `id`'s voice, to the members of `channels` and those listening to them, to
    /// `players`, and with VF_PROXIMITY to everyone within `range` metres.
    #[allow(clippy::too_many_arguments)]
    fn voice(&mut self, id: u16, now: u64, seq: u16, flags: u8, range: f32, channels: &[i32], players: &[u16], data: Vec<u8>) {
        let p = self.players.get_mut(&id).unwrap();
        let second = now / 1000;
        if p.voice_window.0 != second {
            p.voice_window = (second, 0);
        }
        p.voice_window.1 += 1;
        if p.voice_window.1 > MAX_VOICE_PER_S || data.is_empty() {
            return;
        }
        if p.voice_muted {
            self.voice_ack(id, now, seq, 0, VA_MUTED);
            return;
        }
        let range = range.clamp(0.0, MAX_VOICE_RANGE);
        let here = self.player_pos(id);
        let mut to = Vec::new();
        let mut near_only = Vec::new();
        for (&rid, r) in &self.players {
            if rid == id {
                continue;
            }
            let by_channel = channels.iter().any(|&c| c != 0 && (r.voice_channel == c || r.voice_listens.contains(&c)));
            let dist = match (here, self.player_pos(rid)) {
                (Some(a), Some(b)) if flags & VF_PROXIMITY != 0 => {
                    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
                    Some((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()).filter(|&d| d <= range)
                }
                _ => None,
            };
            if by_channel || players.contains(&rid) {
                to.push(r.addr);
            } else if let Some(d) = dist {
                near_only.push((rid, d));
            }
        }
        // By proximity, each listener hears its nearest MAX_PROXIMITY_TALKERS: a farther talker waits until one of
        // them stops (or comes nearer than the farthest of them).
        for (rid, d) in near_only {
            let r = self.players.get_mut(&rid).unwrap();
            r.voice_heard.retain(|_, h| now.saturating_sub(h.0) <= TALKER_HOLD_MS);
            if !r.voice_heard.contains_key(&id) && r.voice_heard.len() >= MAX_PROXIMITY_TALKERS {
                let far = r.voice_heard.iter().max_by(|a, b| a.1 .1.total_cmp(&b.1 .1)).map(|(&t, h)| (t, h.1));
                match far {
                    Some((t, fd)) if d < fd => {
                        r.voice_heard.remove(&t);
                    }
                    _ => continue,
                }
            }
            r.voice_heard.insert(id, (now, d));
            to.push(r.addr);
        }
        let heard_by = to.len().min(u16::MAX as usize) as u16;
        let m = Msg::VoiceFrom { from: id, seq, range, data }.encode();
        for addr in to {
            self.out.push((addr, m.clone()));
        }
        self.voice_ack(id, now, seq, heard_by, 0);
    }

    /// Tells a speaker that its voice arrives and how many players it went to, four times a second
    /// while it talks: its client shows it, so the speaker knows they are heard.
    fn voice_ack(&mut self, id: u16, now: u64, seq: u16, heard_by: u16, flags: u8) {
        let Some(p) = self.players.get_mut(&id) else { return };
        if now.saturating_sub(p.voice_ack_at) < VOICE_ACK_MS && p.voice_ack_at != 0 {
            return;
        }
        p.voice_ack_at = now;
        let addr = p.addr;
        self.out.push((addr, Msg::VoiceAck { seq, heard_by, flags }.encode()));
    }

    /// Server scripts mute a player's voice for everyone (MumbleSetPlayerMuted).
    pub fn set_voice_muted(&mut self, id: u16, muted: bool) {
        if let Some(p) = self.players.get_mut(&id) {
            p.voice_muted = muted;
        }
    }

    /// WELCOME, repeating the session number of the player's HELLO (an older client sent none: none back).
    fn welcome(&mut self, to: SocketAddr, id: u16, now: u64) {
        let (tick_hz, session) = (self.cfg.tick_hz, self.players.get(&id).and_then(|p| p.session));
        let token = self.players.get(&id).map_or(0, |p| p.token);
        match session {
            Some(n) => self.out.push((to, Msg::welcome_with_token(id, tick_hz, now, n, token))),
            None => self.send(to, &Msg::Welcome { id, tick_hz, server_ms: now }),
        }
    }

    /// True, and the client told, if a ban keeps it out.
    fn refuse_banned(&mut self, from: SocketAddr, name: &str, license: Option<&str>) -> bool {
        let Some(ban) = self.bans.find(&identifiers_of(from, name, license, self.proven_key.get(&from).map(String::as_str)), self.unix_time()) else { return false };
        let (short, full) = Self::banned_refusal(ban);
        self.log.push(format!("refused {from} ({name}): banned (#{})", ban.id));
        self.out.push((from, Msg::refuse_with_text(&short, &full)));
        true
    }

    /// A new client's HELLO, past the password: refused, kept connecting, or in.
    fn join(&mut self, from: SocketAddr, name: String, key: Option<String>, session: Option<u64>, replaced: Vec<u64>, now: u64) {
        let install = key.map(|k| ident::license(&k));
        let (license, old) = match (self.cfg.license_from_key, self.proven_key.get(&from)) {
            (true, Some(k)) => (Some(ident::license_from_key(k)), install),
            _ => (install, None),
        };
        let name = clean_name(&name);
        if self.refuse_banned(from, &name, license.as_deref()) {
            return;
        }
        // A ban by the install's license (from before vimp_license_from_key) holds too.
        if let Some(o) = old.as_deref() {
            if self.refuse_banned(from, &name, Some(o)) {
                return;
            }
        }
        match old {
            Some(o) => self.license_old.insert(from, o),
            None => self.license_old.remove(&from),
        };
        // Not "server full" yet: a resource may keep a queue with deferrals.
        if self.ask {
            return self.hold(from, name, license, session, replaced, now);
        }
        self.enter(from, name, license, session, replaced, None, now);
    }

    /// The player is in (WELCOME), unless the server is full.
    #[allow(clippy::too_many_arguments)]
    fn enter(&mut self, from: SocketAddr, name: String, license: Option<String>, session: Option<u64>, replaced: Vec<u64>, old: Option<u16>, now: u64) {
        // Coming back after a crash or a lost connection: the old session would linger until it times
        // out (TIMEOUT_MS), as a frozen copy that also takes a slot. FiveM drops it at once
        // ("Reconnecting"); so do we. Same install key AND same name, so two games on one PC (one
        // install, two names) do not throw each other out.
        if let Some(lic) = license.as_deref() {
            let ghosts: Vec<u16> = self
                .players
                .iter()
                .filter(|(_, p)| p.addr != from && p.license.as_deref() == Some(lic) && p.name.eq_ignore_ascii_case(&name))
                .map(|(&id, _)| id)
                .collect();
            for id in ghosts {
                self.drop_player(id, RECONNECTED);
            }
        }
        if self.players.len() >= self.cfg.max {
            self.send(from, &Msg::Refuse { reason: "server full".into() });
            return;
        }
        // Two players never share a name (their `vimp:<name>` identifier, the chat, the player list): the second
        // "Ana" is "Ana (2)".
        let name = self.unique_name(name);
        let id = self.free_id();
        self.log.push(format!("join: {name} (id {id}) from {from}"));
        let mut nodes = BTreeMap::new();
        // The name, as a node of the player's entity: whoever sees it gets it with the rest.
        nodes.insert(NODE_IDENTITY, (1, name.as_bytes().to_vec()));
        self.entities.insert(id, Entity::new(id, ENTITY_PLAYER, nodes));
        self.players.insert(
            id,
            Player {
                addr: from,
                name: name.clone(),
                last_seen: now,
                tx: RelSend::default(),
                rx: RelRecv::default(),
                sees: HashSet::new(),
                asm: blob::Asm::default(),
                latent: false,
                latent_out: latent::Outbox::default(),
                latent_in: latent::Inbox::default(),
                scripts: false,
                chat: false,
                said: VecDeque::new(),
                voice_channel: 0,
                voice_listens: HashSet::new(),
                voice_window: (0, 0),
                voice_muted: false,
                voice_ack_at: 0,
                voice_heard: HashMap::new(),
                license,
                vehicles: false,
                session,
                replaced,
                combat: false,
                shots: combat::Bucket::new(combat::SHOT_BURST),
                hits: combat::Bucket::new(combat::HIT_BURST),
                drops: false,
                bucket: entities::DEFAULT_BUCKET,
                dead: false,
                last_hurt: None,
                log_file: None,
                log_window: (0, 0),
                log_dropped: 0,
                crowd: HashSet::new(),
                crowd_sent: HashMap::new(),
                proven: self.proven.remove(&from),
                license_old: self.license_old.remove(&from),
                key_id: self.proven_key.remove(&from),
                cache: HashSet::new(),
                pvp_told: None,
                rec_file: None,
                rec_last: 0,
                last_own: None,
                jump_grace_until: now + JUMP_GRACE_MS,
                jump_logged: 0,
                token: {
                    let mut m = self.cookie_secret.to_vec();
                    m.extend_from_slice(b"token");
                    m.extend_from_slice(&id.to_le_bytes());
                    m.extend_from_slice(&now.to_le_bytes());
                    m.extend_from_slice(&session.unwrap_or(0).to_le_bytes());
                    u64::from_le_bytes(vimp_proto::sha256::sha256(&m)[..8].try_into().unwrap())
                },
            },
        );
        let key = self.pvp_key(id);
        self.pvp.join(&key, now);
        self.say(&format!("{name} joined"));
        self.script_in.push(ScriptIn::Joined { id, name, old });
        self.by_addr.insert(from, id);
        self.welcome(from, id, now);
    }

    fn on_rebind(&mut self, from: SocketAddr, token: u64, now: u64) {
        if self.by_addr.contains_key(&from) || token == 0 {
            return;
        }
        let Some((&id, p)) = self.players.iter().find(|(_, p)| p.token == token) else { return };
        if now.saturating_sub(p.last_seen) < vimp_proto::REBIND_AFTER_MS {
            return;
        }
        let (old, name, license) = (p.addr, p.name.clone(), p.license.clone());
        // A ban on the new address keeps it out, as a HELLO from there would.
        if self.refuse_banned(from, &name, license.as_deref()) {
            self.drop_player(id, "banned (new address)");
            return;
        }
        self.by_addr.remove(&old);
        self.by_addr.insert(from, id);
        let p = self.players.get_mut(&id).unwrap();
        p.addr = from;
        p.last_seen = now;
        self.log.push(format!("{name} (id {id}) moved from {old} to {from} (its router changed port): the session goes on"));
    }

    /// A wrong password (or proof) from `from`: refused, and counted toward its address' lock (`guard`).
    fn wrong_password(&mut self, from: SocketAddr, name: &str, now: u64, given: bool) {
        let why = if given { "wrong password" } else { "this server needs a password" };
        self.log.push(format!("refused {from} ({name}): {why}"));
        if given && self.guard.wrong_password(from.ip(), now) {
            self.log.push(format!(
                "{}: {} wrong passwords: its HELLOs are refused for {} s",
                from.ip(),
                guard::PASSWORD_TRIES,
                guard::PASSWORD_LOCK_MS / 1000
            ));
        }
        self.send(from, &Msg::Refuse { reason: why.into() });
    }

    /// The salt of `from`'s CHALLENGE in time window `w` (CHALLENGE_MS): the secret, the address and the window,
    /// hashed. Nothing is kept: an answer is checked by making the salt again.
    fn salt(&self, from: SocketAddr, w: u64) -> [u8; 16] {
        let mut m = self.cookie_secret.to_vec();
        m.extend_from_slice(from.to_string().as_bytes());
        m.extend_from_slice(&w.to_le_bytes());
        vimp_proto::sha256::sha256(&m)[..16].try_into().unwrap()
    }

    /// Sends `from` a CHALLENGE (20 bytes: never more than the HELLO it answers).
    fn challenge(&mut self, from: SocketAddr, now: u64) {
        let flags = if self.cfg.locked() { vimp_proto::CH_PASSWORD } else { 0 };
        let salt = self.salt(from, now / vimp_proto::CHALLENGE_MS);
        self.out.push((from, vimp_proto::challenge(&salt, flags)));
    }

    /// The `vimpkey:` of HELLO `b` from `from`: its public key's, if it signed this or the last window's salt.
    fn signed_key(&self, b: &[u8], from: SocketAddr, now: u64) -> Option<String> {
        let (pk, sig) = Msg::hello_identity(b)?;
        let w = now / vimp_proto::CHALLENGE_MS;
        [w, w.saturating_sub(1)]
            .iter()
            .any(|&w| vimp_proto::identity::verify(&pk, &self.salt(from, w), &sig))
            .then(|| vimp_proto::identity::key_id(&pk))
    }

    /// Whether HELLO `b` from `from` carries the proof of this or the last window's CHALLENGE, made with the server's
    /// password (an empty one when it has none). None: it carries no proof at all.
    fn proof_ok(&self, b: &[u8], from: SocketAddr, now: u64) -> Option<bool> {
        let raw = Msg::hello_password_raw(b)?;
        if raw.len() != 33 || raw[0] != vimp_proto::PROOF_MARK {
            return None;
        }
        let pw = if self.cfg.locked() { self.cfg.password.as_deref().unwrap_or("") } else { "" };
        let w = now / vimp_proto::CHALLENGE_MS;
        Some([w, w.saturating_sub(1)].iter().any(|&w| vimp_proto::password_proof(&self.salt(from, w), pw)[..] == raw[1..]))
    }

    fn unique_name(&self, name: String) -> String {
        let taken = |n: &str| self.players.values().any(|p| p.name.eq_ignore_ascii_case(n));
        if !taken(&name) {
            return name;
        }
        let base: String = name.chars().take(26).collect();
        (2..).map(|n| format!("{} ({n})", base.trim_end())).find(|n| !taken(n)).unwrap()
    }

    /// Something to every player who sees entity `net`, but its owner.
    fn to_seers(&mut self, net: u16, item: Item) {
        for p in self.players.values_mut() {
            if p.sees.contains(&net) {
                p.tx.push(item.clone());
            }
        }
    }

    fn on_item(&mut self, id: u16, it: Item) {
        // Put out by an earlier item of the same datagram.
        if !self.players.contains_key(&id) {
            return;
        }
        match it {
            Item::Node { net, node, version, data } => {
                let Some(e) = self.entities.get_mut(&net) else { return };
                // A player's name is the server's: it is what HELLO said.
                if e.owner != id || (node == NODE_IDENTITY && e.kind == ENTITY_PLAYER) {
                    return;
                }
                if e.nodes.get(&node).is_some_and(|(v, _)| !newer16(version, *v)) {
                    return;
                }
                // A player's weapon, when it changes (not its aim flag): one console line, for the sync audit's reader.
                let weapon_change = if node == NODE_WEAPON && net == id && e.kind == ENTITY_PLAYER {
                    let was = e.nodes.get(&node).and_then(|(_, d)| sync::read_weapon_node(d)).map(|h| h.weapon);
                    sync::read_weapon_node(&data).map(|h| h.weapon).filter(|w| Some(*w) != was)
                } else {
                    None
                };
                e.nodes.insert(node, (version, data.clone()));
                if let Some(w) = weapon_change {
                    let name = self.players.get(&id).map(|p| p.name.clone()).unwrap_or_default();
                    self.log.push(if w == 0 { format!("weapon: {name} (id {id}) holds nothing") } else { format!("weapon: {name} (id {id}) holds 0x{w:08X}") });
                }
                let player_vehicle = node == NODE_VEHICLE && net == id && e.kind == ENTITY_PLAYER;
                let player_health = node == NODE_HEALTH && net == id && e.kind == ENTITY_PLAYER;
                if player_vehicle {
                    self.on_vehicle_node(id, &data);
                }
                if player_health && data.len() >= 3 {
                    self.on_health_node(id, data[2] != 0);
                }
                self.to_seers(net, Item::Node { net, node, version, data });
            }
            Item::Event { net, t, event, data } => {
                if self.entities.get(&net).is_some_and(|e| e.owner == id) {
                    if event == EVENT_SHOOT && net == id {
                        let taken = self.shot_passes(id, &data);
                        let seers: Vec<u16> =
                            if taken { self.players.iter().filter(|(_, p)| p.sees.contains(&net)).map(|(k, _)| *k).collect() } else { Vec::new() };
                        self.sync.shot(id, taken, seers.into_iter());
                        if !taken {
                            return;
                        }
                    }
                    self.to_seers(net, Item::Event { net, t, event, data });
                }
            }
            // A population host's own people and cars (vimp_population): only a host's, within its limits.
            Item::Claim { local, kind } if kind == ENTITY_PED || kind == ENTITY_TRAFFIC => {
                if self.cfg.population == 0 || !self.pop_hosts.contains(&id) {
                    return;
                }
                let stored = if kind == ENTITY_PED { ENTITY_PED } else { ENTITY_VEHICLE };
                let (max_peds, max_cars) = self.population_limits();
                let have = self.entities.values().filter(|e| e.owner == id && e.npc && e.kind == stored).count();
                if have >= if kind == ENTITY_PED { max_peds } else { max_cars } as usize {
                    return;
                }
                let net = self.free_id();
                let bucket = self.players.get(&id).map(|p| p.bucket).unwrap_or(entities::DEFAULT_BUCKET);
                let mut ent = Entity::new(id, stored, BTreeMap::new());
                ent.bucket = bucket;
                ent.npc = true;
                self.entities.insert(net, ent);
                self.players.get_mut(&id).unwrap().tx.push(Item::Entity { net, owner: id, kind: stored, local });
            }
            Item::Claim { local, kind } => {
                let claimed = self.entities.values().filter(|e| e.owner == id && !e.npc).count() - 1;
                if kind == ENTITY_PLAYER || claimed >= MAX_CLAIMS {
                    return;
                }
                let net = self.free_id();
                let bucket = self.players.get(&id).map(|p| p.bucket).unwrap_or(entities::DEFAULT_BUCKET);
                let mut ent = Entity::new(id, kind, BTreeMap::new());
                ent.bucket = bucket;
                self.entities.insert(net, ent);
                self.players.get_mut(&id).unwrap().tx.push(Item::Entity { net, owner: id, kind, local });
            }
            Item::Gone { net } => {
                if net != id && self.entities.get(&net).is_some_and(|e| e.owner == id) {
                    self.remove_entity(net);
                }
            }
            Item::Blob { kind, more, data } => {
                let Some(p) = self.players.get_mut(&id) else { return };
                let Some((kind, body)) = p.asm.push(kind, more, &data) else { return };
                match kind {
                    blob::KIND_HELLO_SCRIPTS if !p.scripts => {
                        p.scripts = true;
                        // The caller sends the replicated convars and state, then the resources
                        // (send_resources): scripts start with them in place.
                        self.script_in.push(ScriptIn::ScriptsReady { id });
                    }
                    blob::KIND_EVENT => {
                        if let Some((name, args)) = blob::read_event(&body) {
                            let verdict = self.limits.event(id, &name, args.len(), self.now);
                            self.net_event(id, name, args, verdict);
                        }
                    }
                    blob::KIND_HELLO_LATENT if !p.latent => {
                        p.latent = true;
                        self.blob_to(id, blob::KIND_HELLO_LATENT, &[]);
                    }
                    blob::KIND_LATENT => {
                        if let Some((name, args)) = p.latent_in.push(&body).and_then(|b| blob::read_event(&b)) {
                            let verdict = self.limits.latent_event(id, self.now);
                            self.net_event(id, name, args, verdict);
                        }
                    }
                    blob::KIND_HELLO_CHAT if !p.chat => {
                        p.chat = true;
                        let hi = format!("Welcome to {}. Enter to chat.", self.cfg.name);
                        self.chat_to(id, 0, "", &hi);
                    }
                    blob::KIND_CHAT => self.on_chat(id, &body),
                    blob::KIND_HELLO_CACHE => {
                        if let Some(list) = blob::read_hello_cache(&body) {
                            p.cache = list.into_iter().collect();
                        }
                    }
                    // It did not have a file it said it keeps: the file itself, from the resource as it is now.
                    blob::KIND_FILE_WANT => {
                        if let Some((res, path)) = blob::read_file_want(&body) {
                            let file = self
                                .client_resources
                                .iter()
                                .filter(|c| c.name == res)
                                .flat_map(|c| c.files.iter())
                                .find(|f| f.1 == path)
                                .map(|f| blob::file(&f.0, &f.1, &f.2));
                            if let Some(f) = file {
                                self.blob_to(id, blob::KIND_FILE, &f);
                            }
                        }
                    }
                    blob::KIND_HELLO_VEHICLES if !p.vehicles => {
                        p.vehicles = true;
                        self.blob_to(id, blob::KIND_HELLO_VEHICLES, &[]);
                        // What it sees now, as it is (it learns of the others as they come into range).
                        let seen: Vec<u16> = self.players[&id].sees.iter().copied().collect();
                        for net in seen {
                            self.vehicle_state_to(id, net);
                        }
                    }
                    blob::KIND_SEAT_REQUEST if p.vehicles => {
                        if let Some((net, seat, mode)) = blob::read_seat_request_mode(&body) {
                            if mode == blob::SEAT_REQUEST_JACK {
                                self.on_jack_request(id, net, seat);
                            } else {
                                self.on_seat_request(id, net, seat, mode != blob::SEAT_REQUEST_LEAVE);
                            }
                        }
                    }
                    blob::KIND_HELLO_COMBAT if !p.combat => {
                        p.combat = true;
                        let rule = self.pvp.rule.byte();
                        self.blob_to(id, blob::KIND_HELLO_COMBAT, &[rule]);
                    }
                    blob::KIND_HIT if p.combat => {
                        if let Some((target, damage, weapon)) = blob::read_hit(&body) {
                            self.on_hit(id, target, damage, weapon);
                        }
                    }
                    blob::KIND_HELLO_LOGS if p.log_file.is_none() && self.cfg.client_logs => {
                        let (y, mo, d, h, mi, s) = utc(self.unix_at_zero + self.now / 1000);
                        let file = format!("{y:04}-{mo:02}-{d:02}/{h:02}-{mi:02}-{s:02}-{}-id{id}.log", file_safe(&p.name));
                        let head = format!(
                            "# VI:MP client log of {} (id {id}{}), server \"{}\" v{}, from {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC\n",
                            p.name,
                            p.license.as_ref().map(|l| format!(", license:{l}")).unwrap_or_default(),
                            self.cfg.name,
                            env!("CARGO_PKG_VERSION"),
                        );
                        p.log_file = Some(file.clone());
                        let name = p.name.clone();
                        self.client_log_out.push((file.clone(), head.into_bytes()));
                        self.blob_to(id, blob::KIND_HELLO_LOGS, &[]);
                        self.log.push(format!("client log: {name} (id {id}) sends its log to {file}"));
                        self.chat_to(id, 0, "", "This server keeps your game's log (vimp.log) to fix problems. log_upload=0 in vimp.ini stops it.");
                    }
                    blob::KIND_LOG => {
                        let Some(file) = p.log_file.clone() else { return };
                        let second = self.now / 1000;
                        if p.log_window.0 != second {
                            p.log_window = (second, 0);
                        }
                        if p.log_window.1 + body.len() > CLIENT_LOG_RATE {
                            p.log_dropped += body.len();
                            return;
                        }
                        p.log_window.1 += body.len();
                        let mut text = Vec::with_capacity(body.len() + 64);
                        if p.log_dropped > 0 {
                            text.extend_from_slice(format!("# server: {} bytes of this log dropped (over {} a second)\n", p.log_dropped, CLIENT_LOG_RATE).as_bytes());
                            p.log_dropped = 0;
                        }
                        // Text only: control characters other than tab and newline become '?'.
                        text.extend(body.iter().map(|&b| if b < 0x20 && b != b'\n' && b != b'\t' { b'?' } else { b }));
                        self.client_log_out.push((file, text));
                    }
                    blob::KIND_HELLO_DROPS if !p.drops && self.cfg.weapon_drops => {
                        p.drops = true;
                        self.blob_to(id, blob::KIND_HELLO_DROPS, &[]);
                        // What lies on the ground now: a player who joins late sees it too.
                        for d in self.drops.all() {
                            self.blob_to(id, blob::KIND_DROPPED, &blob::dropped(&d));
                        }
                    }
                    blob::KIND_DROP if p.drops => {
                        if let Some((weapon, ammo, pos)) = blob::read_drop(&body) {
                            self.on_drop(id, weapon, ammo, pos);
                        }
                    }
                    blob::KIND_PICKUP if p.drops => {
                        if let Some(drop_id) = blob::read_pickup(&body) {
                            self.on_pickup(id, drop_id);
                        }
                    }
                    blob::KIND_SYNC_REPORT => {
                        if let Some(r) = blob::read_sync_report(&body) {
                            self.on_sync_report(id, &r);
                        }
                    }
                    blob::KIND_STATE => {
                        if let Some((bag, key, value)) = blob::read_state(&body) {
                            self.script_in.push(ScriptIn::State { from: id, bag, key, value });
                        }
                    }
                    _ => {}
                }
            }
            Item::Entity { .. } => {}
        }
    }

    /// The key a player's PvP state is kept by: its license when its HELLO had one, else its name.
    fn pvp_key(&self, id: u16) -> String {
        match self.players.get(&id) {
            Some(p) => match &p.license {
                Some(l) => format!("license:{l}"),
                None => format!("name:{}", p.name.to_ascii_lowercase()),
            },
            None => String::new(),
        }
    }

    /// Every player who takes part in weapon drops (HELLO_DROPS).
    fn drop_players(&self) -> Vec<u16> {
        self.players.iter().filter(|(_, p)| p.drops).map(|(k, _)| *k).collect()
    }

    /// Player `id` dropped a weapon: on the ground for everyone, if `drops` lets it.
    fn on_drop(&mut self, id: u16, weapon: u64, ammo: u16, pos: [f32; 3]) {
        let at = self.player_pos(id);
        match self.drops.drop(id, at, weapon, ammo, pos, self.now) {
            drops::Verdict::Dropped { drop, gone } => {
                let name = self.players.get(&id).map(|p| p.name.clone()).unwrap_or_default();
                self.log.push(format!(
                    "drops: {name} (id {id}) dropped weapon 0x{weapon:X} ({ammo} rounds) at {:.1} {:.1} {:.1}: #{}",
                    pos[0], pos[1], pos[2], drop.id
                ));
                for to in self.drop_players() {
                    for g in &gone {
                        self.blob_to(to, blob::KIND_PICKED, &blob::picked(*g, 0));
                    }
                    self.blob_to(to, blob::KIND_DROPPED, &blob::dropped(&drop));
                }
            }
            drops::Verdict::Refused(why) => self.log.push(format!("drops: a drop by id {id} refused: {why}")),
            drops::Verdict::Picked { .. } => {}
        }
    }

    /// Player `id` asks for weapon `drop_id`: the first near enough gets it, and everyone is told it is gone.
    fn on_pickup(&mut self, id: u16, drop_id: u32) {
        let at = self.player_pos(id);
        match self.drops.pickup(id, at, drop_id, self.now) {
            drops::Verdict::Picked { drop } => {
                let name = self.players.get(&id).map(|p| p.name.clone()).unwrap_or_default();
                self.log.push(format!("drops: {name} (id {id}) picked up #{drop_id} (weapon 0x{:X})", drop.weapon));
                for to in self.drop_players() {
                    self.blob_to(to, blob::KIND_PICKED, &blob::picked(drop_id, id));
                }
            }
            drops::Verdict::Refused(why) => {
                self.log.push(format!("drops: id {id} may not pick up #{drop_id}: {why}"));
                // It may have missed that the weapon went: tell it alone (by 0: gone, not yours).
                if self.drops.all().iter().all(|d| d.id != drop_id) {
                    self.blob_to(id, blob::KIND_PICKED, &blob::picked(drop_id, 0));
                }
            }
            drops::Verdict::Dropped { .. } => {}
        }
    }

    /// Weapons that lay too long go; a line when drops were counted since the last one, at most once a minute.
    fn drops_step(&mut self, now: u64) {
        let old = self.drops.expire(now);
        if !old.is_empty() {
            for to in self.drop_players() {
                for g in &old {
                    self.blob_to(to, blob::KIND_PICKED, &blob::picked(*g, 0));
                }
            }
        }
        if now.saturating_sub(self.drops_log_at) < 60_000 || self.drops_logged == self.drops.stats {
            return;
        }
        self.drops_log_at = now;
        self.drops_logged = self.drops.stats;
        let s = self.drops.stats;
        self.log.push(format!(
            "drops: {} dropped, {} picked up, {} gone by time, {} refused; {} on the ground",
            s.dropped,
            s.picked,
            s.expired,
            s.refused,
            self.drops.len()
        ));
    }

    /// A client's report of what it sent and drew: compared with what was relayed, the differences to the console.
    fn on_sync_report(&mut self, id: u16, r: &blob::SyncReport) {
        // At most one entry per player there is: a longer report is not a client's.
        if r.entries.len() > self.players.len() + 8 {
            return;
        }
        let names: HashMap<u16, String> = self.players.iter().map(|(k, p)| (*k, format!("{} (id {k})", p.name))).collect();
        let held: HashMap<u16, sync::Held> = self
            .players
            .keys()
            .map(|k| {
                let h = self.entities.get(k).and_then(|e| e.nodes.get(&NODE_WEAPON)).and_then(|(_, d)| sync::read_weapon_node(d));
                (*k, h.unwrap_or_default())
            })
            .collect();
        let name = |k: u16| names.get(&k).cloned().unwrap_or_else(|| format!("id {k}"));
        let lines = self.sync.report(id, r, &name, &|k| held.get(&k).copied());
        self.log.extend(lines);
    }

    /// The audit's summary, when it has one.
    fn sync_log(&mut self, now: u64) {
        let names: HashMap<u16, String> = self.players.iter().map(|(k, p)| (*k, p.name.clone())).collect();
        let lines = self.sync.summary(now, &|k| names.get(&k).cloned().unwrap_or_else(|| format!("id {k}")));
        self.log.extend(lines);
    }

    /// A player's own SHOOT: within the caps of `combat` (rate, a finite target near the shooter).
    fn shot_passes(&mut self, id: u16, data: &[u8]) -> bool {
        let from = self.player_pos(id);
        let now = self.now;
        let ok = read_shot(data).is_some_and(|t| combat::shot_ok(t, from))
            && self.players.get_mut(&id).is_some_and(|p| p.shots.take(now, combat::SHOT_RATE, combat::SHOT_BURST));
        if ok {
            self.combat.shots_relayed += 1;
        } else {
            self.combat.shots_dropped += 1;
        }
        ok
    }

    /// A HIT from player `id`: the caps of `combat`, then the PvP rule; then to the scripts' weaponDamageEvent
    /// (when scripts run) or straight to its victim.
    fn on_hit(&mut self, id: u16, target: u16, damage: u16, weapon: u64) {
        let now = self.now;
        let ok = target != id
            && damage > 0
            && self.players.get(&target).is_some_and(|p| p.combat)
            && combat::hit_in_range(self.player_pos(id), self.player_pos(target))
            && self.players.get_mut(&id).is_some_and(|p| p.hits.take(now, combat::HIT_RATE, combat::HIT_BURST));
        if !ok {
            self.combat.hits_dropped += 1;
            return;
        }
        let (a, b) = (self.pvp_key(id), self.pvp_key(target));
        if self.pvp.may_damage(&a, &b, now).is_err() {
            self.combat.hits_dropped += 1;
            return;
        }
        if damage > combat::DAMAGE_CAP {
            self.combat.damage_capped += 1;
        }
        let damage = damage.min(combat::DAMAGE_CAP);
        if self.script_damage {
            self.script_in.push(ScriptIn::WeaponDamage { from: id, target, damage, weapon });
        } else {
            self.deliver_hurt(id, target, damage, weapon);
        }
    }

    /// A hit the scripts let through (or any, with no scripts): to its victim, as KIND_HURT. The shooter may not
    /// go passive for a while (`pvp`).
    pub fn deliver_hurt(&mut self, from: u16, target: u16, damage: u16, weapon: u64) {
        if !self.players.contains_key(&from) || !self.players.get(&target).is_some_and(|p| p.combat) {
            self.combat.hits_dropped += 1;
            return;
        }
        let key = self.pvp_key(from);
        self.pvp.hurt_someone(&key, self.now);
        self.combat.hits_delivered += 1;
        let now = self.now;
        if let Some(p) = self.players.get_mut(&target) {
            p.last_hurt = Some((from, now, weapon));
        }
        self.blob_to(target, blob::KIND_HURT, &blob::hurt(from, damage.min(combat::DAMAGE_CAP), weapon));
    }

    /// A player's HEALTH node: when it says they died, the chat line (`death_messages`) and the console's.
    fn on_health_node(&mut self, id: u16, dead: bool) {
        let now = self.now;
        let Some(p) = self.players.get_mut(&id) else { return };
        let was = std::mem::replace(&mut p.dead, dead);
        if !dead {
            if was {
                p.last_hurt = None;  // alive again: an old hit kills no one
                p.jump_grace_until = now + JUMP_GRACE_MS;  // a respawn moves the player anywhere
            }
            return;
        }
        if was {
            return;
        }
        let victim = p.name.clone();
        let by = p.last_hurt.take().filter(|&(k, at, _)| k != id && now.saturating_sub(at) <= KILL_CREDIT_MS);
        let killer = by.map(|b| b.0).filter(|k| self.players.contains_key(k));
        self.script_in.push(ScriptIn::Died {
            victim: id,
            killer,
            weapon: by.map_or(0, |b| b.2),
            pos: self.player_pos(id),
            killer_pos: killer.and_then(|k| self.player_pos(k)),
        });
        let line = match by.and_then(|(k, _, w)| self.players.get(&k).map(|kp| (kp.name.clone(), w))) {
            Some((killer, 0)) => format!("{killer} ran over {victim}"),
            Some((killer, _)) => format!("{killer} killed {victim}"),
            None => format!("{victim} died"),
        };
        self.log.push(format!("death: {line}"));
        if self.cfg.death_messages {
            self.say(&line);
        }
    }

    /// A hit a weaponDamageEvent handler cancelled.
    pub fn hurt_canceled(&mut self) {
        self.combat.hits_canceled += 1;
    }

    /// A console line when shots or hits were counted since the last one, at most once a minute.
    fn combat_log(&mut self, now: u64) {
        if now.saturating_sub(self.combat_log_at) < 60_000 || self.combat_logged == (self.combat, self.pvp.stats) {
            return;
        }
        self.combat_log_at = now;
        self.combat_logged = (self.combat, self.pvp.stats);
        let (c, p) = (self.combat, self.pvp.stats);
        self.log.push(format!(
            "combat: shots relayed {} dropped {}; hits delivered {} dropped {} cancelled {} capped {} (pvp {}: refused off {}, passive {}, same team {})",
            c.shots_relayed, c.shots_dropped, c.hits_delivered, c.hits_dropped, c.hits_canceled, c.damage_capped,
            self.pvp.rule.name(), p.refused_rule_off, p.refused_passive, p.refused_same_team
        ));
    }

    /// An event a client sent, as its rate limiters judged it.
    fn net_event(&mut self, from: u16, name: String, args: Vec<u8>, verdict: ratelimit::Verdict) {
        match verdict {
            ratelimit::Verdict::Take => self.script_in.push(ScriptIn::Event { from, name, args }),
            ratelimit::Verdict::Ignore => {}
            ratelimit::Verdict::Drop(why) => {
                self.put_out(from, "kicked from the server", &why, &why);
            }
        }
    }

    /// A chat line from player id: cleaned, rate limited, then to every player that shows chat (the
    /// sender too: that is how it sees its line went through).
    fn on_chat(&mut self, id: u16, body: &[u8]) {
        let Some(line) = blob::clean_chat(body) else { return };
        let now = self.now;
        let Some(p) = self.players.get_mut(&id) else { return };
        while p.said.front().is_some_and(|&t| now.saturating_sub(t) >= CHAT_WINDOW_MS) {
            p.said.pop_front();
        }
        if p.said.len() >= CHAT_BURST {
            self.chat_to(id, 0, "", "Slow down: wait a moment before the next line.");
            return;
        }
        p.said.push_back(now);
        let name = p.name.clone();
        self.log.push(format!("chat: {name}: {line}"));
        // "/passive", "/pvp", "/team 2": the server's PvP commands, answered here.
        let key = self.pvp_key(id);
        if let Some(r) = self.pvp.command(&key, &name, &line, now) {
            self.log.push(format!("pvp: {name}: {line} -> {}", r.to_sender));
            self.chat_to(id, 0, "", &r.to_sender);
            if let Some(o) = r.to_others {
                let to: Vec<u16> = self.players.iter().filter(|(&i, p)| i != id && p.chat).map(|(&i, _)| i).collect();
                for i in to {
                    self.chat_to(i, 0, "", &o);
                }
            }
            return;
        }
        // "/kick 3", "/ban ..", "/players": a command of the server's or of a resource, not a line
        // for the others.
        let word = line.strip_prefix('/').and_then(|l| l.split_whitespace().next()).map(str::to_ascii_lowercase);
        if word.is_some_and(|w| admin::COMMANDS.contains(&w.as_str()) || self.script_commands.contains(&w)) {
            self.script_in.push(ScriptIn::Command { from: id, line });
            return;
        }
        let body = blob::chat(id, &name, &line);
        let to: Vec<u16> = self.players.iter().filter(|(_, p)| p.chat).map(|(&i, _)| i).collect();
        for i in to {
            self.blob_to(i, blob::KIND_CHAT, &body);
        }
    }

    /// The commands the server scripts have registered now.
    pub fn set_script_commands(&mut self, names: impl IntoIterator<Item = String>) {
        self.script_commands.clear();
        self.script_commands.extend(names);
    }

    /// A line from the server itself (joins, leaves, the console) to every player that shows chat.
    pub fn say(&mut self, line: &str) {
        let Some(line) = blob::clean_chat(line.as_bytes()) else { return };
        let body = blob::chat(0, "", &line);
        let to: Vec<u16> = self.players.iter().filter(|(_, p)| p.chat).map(|(&i, _)| i).collect();
        for i in to {
            self.blob_to(i, blob::KIND_CHAT, &body);
        }
    }

    fn chat_to(&mut self, id: u16, from: u16, name: &str, line: &str) {
        if self.players.get(&id).is_some_and(|p| p.chat) {
            self.blob_to(id, blob::KIND_CHAT, &blob::chat(from, name, line));
        }
    }

    /// The most people and cars one population host shares.
    fn population_limits(&self) -> (u8, u8) {
        let n = self.cfg.population.min(MAX_POPULATION);
        (n, n.div_ceil(2))
    }

    /// The role a player was last told (blob::POP_*), for the tests and the console.
    pub fn population_role(&self, id: u16) -> u8 {
        self.pop_told.get(&id).copied().unwrap_or(blob::POP_OFF)
    }

    /// Every POP_EVERY_MS: who hosts the population; each player told its role when it changes, and the people and
    /// cars of a player who stopped hosting removed (the new host's game shares its own).
    fn population_step(&mut self, now: u64) {
        if now.saturating_sub(self.pop_at) < POP_EVERY_MS && self.pop_at != 0 {
            return;
        }
        self.pop_at = now.max(1);
        let players: Vec<(u16, i32, [f32; 3])> =
            self.players.iter().filter_map(|(&id, p)| self.player_pos(id).map(|pos| (id, p.bucket, pos))).collect();
        let hosts = if self.cfg.population == 0 { HashSet::new() } else { population_hosts(&players, &self.pop_hosts, POP_SPACING) };
        let stopped: Vec<u16> = self.pop_hosts.difference(&hosts).copied().collect();
        for host in stopped {
            let npcs: Vec<u16> = self.entities.iter().filter(|(_, e)| e.npc && e.owner == host).map(|(&n, _)| n).collect();
            for net in npcs {
                self.remove_entity(net);
            }
        }
        self.pop_hosts = hosts;
        // Left behind: a host's game lets go of what is past its radius, but one that walked or drove off fast (or
        // never said so) would leave people standing still in the others' games.
        let far = f32::from(POP_RADIUS) * 2.0;
        let behind: Vec<u16> = self
            .entities
            .iter()
            .filter(|(_, e)| e.npc)
            .filter(|(_, e)| match (e.pose, self.player_pos(e.owner)) {
                (Some((_, p)), Some(h)) => (p.pos[0] - h[0]).powi(2) + (p.pos[1] - h[1]).powi(2) + (p.pos[2] - h[2]).powi(2) > far * far,
                _ => false,
            })
            .map(|(&n, _)| n)
            .collect();
        for net in behind {
            self.remove_entity(net);
        }
        let (max_peds, max_cars) = self.population_limits();
        self.pop_told.retain(|id, _| players.iter().any(|p| p.0 == *id));
        for (id, _, _) in players {
            let role = if self.cfg.population == 0 {
                blob::POP_OFF
            } else if self.pop_hosts.contains(&id) {
                blob::POP_HOST
            } else {
                blob::POP_GUEST
            };
            let told = self.pop_told.get(&id).copied();
            // Off is said only to a player once told something else (an older server never says it).
            if told == Some(role) || (told.is_none() && role == blob::POP_OFF) {
                continue;
            }
            self.pop_told.insert(id, role);
            let mut body = vec![role, max_peds, max_cars];
            body.extend_from_slice(&POP_RADIUS.to_le_bytes());
            self.blob_to(id, blob::KIND_POPULATION, &body);
        }
    }

    fn blob_to(&mut self, id: u16, kind: u8, body: &[u8]) {
        if let Some(p) = self.players.get_mut(&id) {
            for it in blob::split(kind, body) {
                p.tx.push(it);
            }
        }
    }

    /// A vehicle a server script made (CreateVehicle), with id `net` (SCRIPT_ID_FIRST and up): the server keeps it
    /// still where it was made, everyone near sees it, and the nearest player who takes vehicles drives it
    /// (`rebalance_vehicles`), as a car left behind. The idea comes from gecko-vimp and SixM. False if `net` is not a
    /// script's id or is taken.
    pub fn create_script_vehicle(&mut self, net: u16, model: u64, pos: [f32; 3], heading: f32, bucket: i32) -> bool {
        self.create_script_entity(net, ENTITY_VEHICLE, model, pos, heading, bucket)
    }

    /// A person a server script made (CreatePed): it stands where it was made, everyone near sees it (a copy, as of
    /// a player), and no player's game drives it. Gone with DeleteEntity or its resource.
    pub fn create_script_ped(&mut self, net: u16, model: u64, pos: [f32; 3], heading: f32, bucket: i32) -> bool {
        self.create_script_entity(net, ENTITY_PED, model, pos, heading, bucket)
    }

    /// An object a server script made (CreateObject): it stays where it was made, every game near shows it still.
    pub fn create_script_object(&mut self, net: u16, model: u64, pos: [f32; 3], heading: f32, bucket: i32) -> bool {
        self.create_script_entity(net, vimp_proto::ENTITY_OBJECT, model, pos, heading, bucket)
    }

    fn create_script_entity(&mut self, net: u16, kind: u8, model: u64, pos: [f32; 3], heading: f32, bucket: i32) -> bool {
        if !(SCRIPT_ID_FIRST..deferral::TEMP_IDS).contains(&net) || self.entities.contains_key(&net) || !pos.iter().all(|c| c.is_finite()) {
            return false;
        }
        let mut nodes = BTreeMap::new();
        nodes.insert(vimp_proto::NODE_APPEARANCE, (1, vimp_proto::appearance(model, 0)));
        let mut e = Entity::new(0, kind, nodes);
        e.pose = Some((self.now as u32, Pose { pos, heading, ..Default::default() }));
        e.kept_since = Some(self.now);
        e.scripted = true;
        e.bucket = bucket;
        self.entities.insert(net, e);
        let what = match kind {
            ENTITY_PED => "person",
            vimp_proto::ENTITY_OBJECT => "object",
            _ => "vehicle",
        };
        self.log.push(format!("{what} {net}: made by a script (model 0x{model:016X}) at {:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]));
        true
    }

    /// A script deletes an entity it made. False if it was not a script's.
    pub fn delete_script_entity(&mut self, net: u16) -> bool {
        if !self.entities.get(&net).is_some_and(|e| e.scripted) {
            return false;
        }
        self.remove_entity(net);
        true
    }

    fn remove_entity(&mut self, net: u16) {
        self.entities.remove(&net);
        for p in self.players.values_mut() {
            if p.sees.remove(&net) {
                p.tx.push(Item::Gone { net });
            }
        }
    }

    pub fn drop_player(&mut self, id: u16, why: &str) {
        let key = self.pvp_key(id);
        let Some(p) = self.players.remove(&id) else { return };
        self.pvp.leave(&key, self.now);
        self.by_addr.remove(&p.addr);
        self.limits.forget(id);
        self.sync.forget(id);
        self.drops.forget(id);
        self.log.push(format!("leave: {} (id {id}): {why}", p.name));
        if why != RECONNECTED {
            self.say(&format!("{} {}", p.name, if why == "timed out" { "lost connection" } else { "left" }));
        }
        self.script_in.push(ScriptIn::Dropped { id, reason: why.to_string() });
        // Its seats go free.
        let mut freed = Vec::new();
        for (&net, e) in self.entities.iter_mut() {
            let seats: Vec<i8> = e.seats.iter().filter(|(_, s)| s.0 == id).map(|(&s, _)| s).collect();
            for s in seats {
                e.seats.remove(&s);
                freed.push((net, s));
            }
        }
        for (net, s) in freed {
            self.seat_news(net, s, 0);
        }
        // Its vehicles go to the nearest player who can take them, else the server keeps them where they are,
        // as long as someone could take them later (with only older clients in, they go, as they always did).
        let anyone = self.players.values().any(|p| p.vehicles);
        let owned: Vec<u16> = self.entities.iter().filter(|(_, e)| e.owner == id).map(|(&n, _)| n).collect();
        for net in owned {
            let e = &self.entities[&net];
            match e.pose {
                Some((_, pose)) if e.kind == ENTITY_VEHICLE && !e.npc && (anyone || e.scripted) => {
                    let to = self.nearest_capable(pose.pos, &[]).unwrap_or(0);
                    self.hand_over(net, to, blob::OWNER_LEFT);
                }
                _ => self.remove_entity(net),
            }
        }
    }

    // ---- vehicles: who drives them, who sits where ----------------------------------------------------------

    fn capable(&self, id: u16) -> bool {
        self.players.get(&id).is_some_and(|p| p.vehicles)
    }

    /// The vehicle's owner (0: the server) and its epoch, for the tests and the console.
    pub fn vehicle_owner(&self, net: u16) -> Option<(u16, u16)> {
        self.entities.get(&net).filter(|e| e.kind == ENTITY_VEHICLE).map(|e| (e.owner, e.epoch))
    }

    /// Who sits in a vehicle's seat (asked for or said by their VEHICLE node).
    pub fn seat_holder(&self, net: u16, seat: i8) -> Option<u16> {
        self.entities.get(&net).and_then(|e| e.seats.get(&seat)).map(|s| s.0)
    }

    /// The nearest player within OWNER_REACH of `pos` who takes vehicles, but those in `skip`.
    fn nearest_capable(&self, pos: [f32; 3], skip: &[u16]) -> Option<u16> {
        let mut best: Option<(f32, u16)> = None;
        for (&id, p) in &self.players {
            if !p.vehicles || skip.contains(&id) {
                continue;
            }
            let Some(at) = self.player_pos(id) else { continue };
            let d = (at[0] - pos[0]).powi(2) + (at[1] - pos[1]).powi(2) + (at[2] - pos[2]).powi(2);
            if d <= OWNER_REACH * OWNER_REACH && best.is_none_or(|b| d < b.0) {
                best = Some((d, id));
            }
        }
        best.map(|b| b.1)
    }

    fn who(&self, id: u16) -> String {
        match self.players.get(&id) {
            _ if id == 0 => "the server".into(),
            Some(p) => format!("{} (id {id})", p.name),
            None => format!("id {id} (gone)"),
        }
    }

    /// Vehicle `net` is `to`'s now (0: the server keeps it, still): its epoch goes up, and every player who
    /// takes vehicles and sees it, its old owner and its new one are told (KIND_OWNER). The new owner stops
    /// being sent its poses; the old one starts to (it comes into its range as anyone else's vehicle).
    fn hand_over(&mut self, net: u16, to: u16, reason: u8) {
        let now = self.now;
        let Some(e) = self.entities.get_mut(&net) else { return };
        let from = e.owner;
        e.owner = to;
        e.epoch = e.epoch.wrapping_add(1);
        e.seq_known = false;
        e.handed_at = (to != 0).then_some(now);
        e.kept_since = (to == 0).then_some(now);
        let epoch = e.epoch;
        if let Some(p) = self.players.get_mut(&to) {
            p.sees.remove(&net);
        }
        let line = format!("vehicle {net}: {} -> {} (epoch {epoch}: {})", self.who(from), self.who(to), owner_reason(reason));
        self.log.push(line);
        let body = blob::owner(net, to, epoch, reason);
        let tell: Vec<u16> = self
            .players
            .iter()
            .filter(|(&i, p)| p.vehicles && (p.sees.contains(&net) || i == to || i == from))
            .map(|(&i, _)| i)
            .collect();
        for i in tell {
            self.blob_to(i, blob::KIND_OWNER, &body);
        }
    }

    /// A vehicle's owner and seats, to one player that takes vehicles (it came into its range).
    fn vehicle_state_to(&mut self, id: u16, net: u16) {
        let Some(e) = self.entities.get(&net) else { return };
        if e.kind != ENTITY_VEHICLE {
            return;
        }
        let mut bodies = vec![(blob::KIND_OWNER, blob::owner(net, e.owner, e.epoch, 0))];
        for (&s, &(p, _, _)) in &e.seats {
            bodies.push((blob::KIND_SEAT, blob::seat(net, s, p, blob::SEAT_OK)));
        }
        for (k, b) in bodies {
            self.blob_to(id, k, &b);
        }
    }

    /// Who sits in a seat now (0: free), to every player that takes vehicles and sees the vehicle or owns it,
    /// and to the one in the seat.
    fn seat_news(&mut self, net: u16, seat: i8, player: u16) {
        let owner = self.entities.get(&net).map_or(0, |e| e.owner);
        let body = blob::seat(net, seat, player, blob::SEAT_OK);
        let tell: Vec<u16> = self
            .players
            .iter()
            .filter(|(&i, p)| p.vehicles && (p.sees.contains(&net) || i == owner || i == player))
            .map(|(&i, _)| i)
            .collect();
        for i in tell {
            self.blob_to(i, blob::KIND_SEAT, &body);
        }
    }

    /// A player's VEHICLE node: the seats it held elsewhere go free, the one it names is its, and a driver who
    /// takes vehicles becomes the owner (an older client keeps its own vehicle).
    fn on_vehicle_node(&mut self, id: u16, data: &[u8]) {
        let Some((mut vnet, seat)) = read_vehicle(data) else { return };
        let now = self.now;
        // Just pulled out of that seat by a jack: its game still names it until its ped is out.
        if let Some(e) = self.entities.get_mut(&vnet) {
            e.jacked.retain(|_, j| now < j.1);
            if e.jacked.get(&seat).is_some_and(|j| j.0 == id) {
                vnet = 0;
            }
        }
        let mut news = Vec::new();
        let mut left_driving = Vec::new();
        for (&net, e) in self.entities.iter_mut() {
            let old: Vec<i8> = e.seats.iter().filter(|(&s, h)| h.0 == id && !(net == vnet && s == seat)).map(|(&s, _)| s).collect();
            for s in old {
                e.seats.remove(&s);
                news.push((net, s, 0));
                if s == -1 {
                    left_driving.push(net);
                }
            }
        }
        if vnet != 0 {
            if let Some(e) = self.entities.get_mut(&vnet).filter(|e| e.kind == ENTITY_VEHICLE) {
                let had = e.seats.insert(seat, (id, now, true));
                if had.map(|h| h.0) != Some(id) {
                    news.push((vnet, seat, id));
                }
            }
        }
        for (net, s, p) in news {
            self.seat_news(net, s, p);
        }
        if vnet != 0 && seat == -1 {
            self.driver_takes(vnet, id);
        }
        for net in left_driving {
            self.driver_left(net);
        }
    }

    /// `id` sits at the wheel of `net`: it drives it now, if it takes vehicles and the owner is not an older
    /// client (which keeps its own).
    fn driver_takes(&mut self, net: u16, id: u16) {
        let Some(e) = self.entities.get(&net) else { return };
        if e.kind != ENTITY_VEHICLE || e.owner == id || !self.capable(id) {
            return;
        }
        if self.players.contains_key(&e.owner) && !self.capable(e.owner) {
            return;
        }
        self.hand_over(net, id, blob::OWNER_DRIVER);
    }

    /// No one at the wheel of `net` any more: the nearest player who takes vehicles drives it (simulates and
    /// reports it); with no one within reach it stays with its owner.
    fn driver_left(&mut self, net: u16) {
        let Some(e) = self.entities.get(&net) else { return };
        if e.kind != ENTITY_VEHICLE || e.seats.contains_key(&-1) {
            return;
        }
        if e.owner != 0 && !self.capable(e.owner) {
            return;
        }
        let (owner, Some((_, pose))) = (e.owner, e.pose) else { return };
        if let Some(to) = self.nearest_capable(pose.pos, &[]) {
            if to != owner {
                self.hand_over(net, to, blob::OWNER_NEAREST);
            }
        }
    }

    /// A player asks for (or leaves) a seat: refused if the vehicle is unknown, the player is beyond
    /// SEAT_REACH of it, or someone else holds the seat; else it is theirs (told to all who see the vehicle),
    /// and the driver's seat of a vehicle with no driver makes them its owner.
    fn on_seat_request(&mut self, id: u16, net: u16, seat: i8, take: bool) {
        let now = self.now;
        let refuse = |core: &mut Core, result: u8, holder: u16| {
            let name = core.who(id);
            let why = match result {
                blob::SEAT_TAKEN => "taken",
                blob::SEAT_TOO_FAR => "too far",
                _ => "no such vehicle",
            };
            core.log.push(format!("vehicle {net}: seat {seat} refused to {name}: {why}"));
            core.blob_to(id, blob::KIND_SEAT, &blob::seat(net, seat, holder, result));
        };
        let Some(e) = self.entities.get(&net).filter(|e| e.kind == ENTITY_VEHICLE) else {
            return refuse(self, blob::SEAT_NO_VEHICLE, 0);
        };
        if !take {
            if e.seats.get(&seat).is_some_and(|s| s.0 == id) {
                self.entities.get_mut(&net).unwrap().seats.remove(&seat);
                self.seat_news(net, seat, 0);
                if seat == -1 {
                    self.driver_left(net);
                }
            }
            return;
        }
        let Some((_, vp)) = e.pose else { return refuse(self, blob::SEAT_NO_VEHICLE, 0) };
        let near = self.player_pos(id).is_some_and(|me| {
            (me[0] - vp.pos[0]).powi(2) + (me[1] - vp.pos[1]).powi(2) + (me[2] - vp.pos[2]).powi(2) <= SEAT_REACH * SEAT_REACH
        });
        if !near {
            return refuse(self, blob::SEAT_TOO_FAR, 0);
        }
        if let Some(&(h, since, said)) = e.seats.get(&seat) {
            if h != id && self.players.contains_key(&h) && (said || now.saturating_sub(since) < SEAT_HOLD_MS) {
                return refuse(self, blob::SEAT_TAKEN, h);
            }
        }
        self.entities.get_mut(&net).unwrap().seats.insert(seat, (id, now, false));
        self.seat_news(net, seat, id);
        if seat == -1 {
            self.driver_takes(net, id);
        }
    }

    /// A player asks to take a seat from the player in it (a jack). With vimp_jacking on and the asker within
    /// SEAT_REACH, the seat is theirs: the one pulled out is told (blob::SEAT_JACKED, their game gets their ped out),
    /// everyone who sees the vehicle is told who sits there now, and the wheel makes the asker its owner. A free
    /// seat is simply given. Otherwise it is refused as an ordinary request would be.
    fn on_jack_request(&mut self, id: u16, net: u16, seat: i8) {
        let now = self.now;
        let holder = self.entities.get(&net).filter(|e| e.kind == ENTITY_VEHICLE).and_then(|e| e.seats.get(&seat).copied());
        let victim = match holder {
            Some((h, since, said)) if h != id && self.players.contains_key(&h) && (said || now.saturating_sub(since) < SEAT_HOLD_MS) => h,
            _ => return self.on_seat_request(id, net, seat, true),
        };
        if !self.cfg.jacking {
            let name = self.who(id);
            self.log.push(format!("vehicle {net}: seat {seat} refused to {name}: jacking is off (vimp_jacking)"));
            self.blob_to(id, blob::KIND_SEAT, &blob::seat(net, seat, victim, blob::SEAT_TAKEN));
            return;
        }
        let vp = self.entities.get(&net).and_then(|e| e.pose).map(|p| p.1.pos);
        let near = match (vp, self.player_pos(id)) {
            (Some(v), Some(me)) => (me[0] - v[0]).powi(2) + (me[1] - v[1]).powi(2) + (me[2] - v[2]).powi(2) <= SEAT_REACH * SEAT_REACH,
            _ => false,
        };
        if !near {
            return self.on_seat_request(id, net, seat, true); // refused: too far (or no such vehicle)
        }
        let e = self.entities.get_mut(&net).unwrap();
        e.seats.insert(seat, (id, now, false));
        e.jacked.insert(seat, (victim, now + JACK_HOLD_MS));
        let (a, b) = (self.who(id), self.who(victim));
        self.log.push(format!("vehicle {net}: {a} takes seat {seat} from {b} (a jack)"));
        self.blob_to(victim, blob::KIND_SEAT, &blob::seat(net, seat, id, blob::SEAT_JACKED));
        self.seat_news(net, seat, id);
        if seat == -1 {
            self.driver_takes(net, id);
        }
    }

    /// Each tick: hand-overs no one answered, seats asked for and never sat in, vehicles kept too long.
    /// Vehicles with no driver go to who is near them (`vehicle_owner_choice`): an owner who walked or drove away
    /// from one left it in a game that may no longer draw it, and a vehicle the server kept was never taken again.
    fn rebalance_vehicles(&mut self, now: u64) {
        if now.saturating_sub(self.rebalanced_at) < VEHICLE_REBALANCE_MS {
            return;
        }
        self.rebalanced_at = now;
        let mut moves = Vec::new();
        for (&net, e) in &self.entities {
            if e.kind != ENTITY_VEHICLE || e.npc || e.seats.contains_key(&-1) || e.handed_at.is_some() {
                continue;
            }
            // An older client keeps its own vehicles.
            if e.owner != 0 && !self.capable(e.owner) {
                continue;
            }
            if e.jacked.values().any(|j| now < j.1) {
                continue;
            }
            let Some((_, pose)) = e.pose else { continue };
            let dist = |at: [f32; 3]| ((at[0] - pose.pos[0]).powi(2) + (at[1] - pose.pos[1]).powi(2) + (at[2] - pose.pos[2]).powi(2)).sqrt();
            let owner_dist = (e.owner != 0).then(|| self.player_pos(e.owner)).flatten().map(dist);
            let mut nearest: Option<(u16, f32)> = None;
            for (&id, p) in &self.players {
                // Passed over: it sent no pose of this vehicle when it was handed it.
                if !p.vehicles || p.bucket != e.bucket || e.skipped.contains(&id) {
                    continue;
                }
                let Some(d) = self.player_pos(id).map(dist) else { continue };
                if d <= OWNER_REACH && nearest.is_none_or(|n| d < n.1) {
                    nearest = Some((id, d));
                }
            }
            if let Some(to) = vehicle_owner_choice(owner_dist, nearest).filter(|&to| to != e.owner) {
                // The server keeping it again when no one is near anyway changes nothing anyone sees.
                if !(to == 0 && e.owner == 0) {
                    moves.push((net, to));
                }
            }
        }
        for (net, to) in moves {
            self.hand_over(net, to, blob::OWNER_DISTANCE);
        }
    }

    /// Twice a second: a player's passive mode or team that changed (a command, or the time leaving passive takes)
    /// goes to the scripts (ScriptIn::PvpState).
    fn pvp_step(&mut self, now: u64) {
        if now.saturating_sub(self.pvp_told_at) < 500 {
            return;
        }
        self.pvp_told_at = now;
        let ids: Vec<u16> = self.players.keys().copied().collect();
        for id in ids {
            let key = self.pvp_key(id);
            let state = (!self.pvp.is_active(&key, now) && self.pvp.rule != pvp::Rule::Off, self.pvp.team(&key, now));
            let p = self.players.get_mut(&id).unwrap();
            if p.pvp_told != Some(state) {
                p.pvp_told = Some(state);
                self.script_in.push(ScriptIn::PvpState { id, passive: state.0, team: state.1 });
            }
        }
    }

    fn vehicles_step(&mut self, now: u64) {
        self.rebalance_vehicles(now);
        let late: Vec<u16> = self
            .entities
            .iter()
            .filter(|(_, e)| e.owner != 0 && e.handed_at.is_some_and(|t| now.saturating_sub(t) > HANDOVER_MS))
            .map(|(&n, _)| n)
            .collect();
        for net in late {
            let e = self.entities.get_mut(&net).unwrap();
            let failed = e.owner;
            e.skipped.push(failed);
            let (skip, pos) = (e.skipped.clone(), e.pose.map(|p| p.1.pos));
            let to = pos.and_then(|p| self.nearest_capable(p, &skip)).unwrap_or(0);
            let name = self.who(failed);
            self.log.push(format!("vehicle {net}: {name} sent no pose of it in {HANDOVER_MS} ms"));
            self.hand_over(net, to, blob::OWNER_SILENT);
        }
        let mut stale = Vec::new();
        for (&net, e) in self.entities.iter_mut() {
            let gone: Vec<i8> =
                e.seats.iter().filter(|(_, h)| !h.2 && now.saturating_sub(h.1) > SEAT_HOLD_MS).map(|(&s, _)| s).collect();
            for s in gone {
                e.seats.remove(&s);
                stale.push((net, s));
            }
        }
        for (net, s) in stale {
            self.seat_news(net, s, 0);
        }
        let old: Vec<u16> = self
            .entities
            .iter()
            .filter(|(_, e)| e.owner == 0 && !e.scripted && e.kept_since.is_some_and(|t| now.saturating_sub(t) > KEPT_MS))
            .map(|(&n, _)| n)
            .collect();
        for net in old {
            self.log.push(format!("vehicle {net}: kept {} s with no one taking it: removed", KEPT_MS / 1000));
            self.remove_entity(net);
        }
    }

    /// One tick (`Config::tick_hz`, 20 a second by default): timeouts, who sees what, snapshots, reliable items due, acks.
    pub fn step(&mut self, now: u64) {
        self.now = now;
        self.poll(now);
        self.tick = self.tick.wrapping_add(1);
        let gone: Vec<u16> =
            self.players.iter().filter(|(_, p)| now.saturating_sub(p.last_seen) > TIMEOUT_MS).map(|(&id, _)| id).collect();
        for id in gone {
            self.drop_player(id, "timed out");
        }
        // A game that pings but never acks: everything for it would be kept, and resent, for good.
        let flooded: Vec<u16> = self.players.iter().filter(|(_, p)| p.tx.unacked() > MAX_UNACKED).map(|(&id, _)| id).collect();
        for id in flooded {
            self.put_out(id, "network overflow", "Your game stopped confirming what the server sends.", "network overflow (no acks)");
        }
        self.kicked.retain(|_, k| now < k.until);
        self.connecting_step(now);
        self.vehicles_step(now);
        self.population_step(now);
        self.pvp_step(now);
        self.combat_log(now);
        self.drops_step(now);
        self.sync_log(now);

        let (rin, rout) = (self.cfg.range_in * self.cfg.range_in, self.cfg.range_out * self.cfg.range_out);
        let ids: Vec<u16> = self.players.keys().copied().collect();
        for id in ids {
            let me = self.entities.get(&id).and_then(|e| e.pose).map(|p| p.1);
            let my_bucket = self.players.get(&id).map(|p| p.bucket).unwrap_or(entities::DEFAULT_BUCKET);
            let p = self.players.get_mut(&id).unwrap();
            let mut moved = Vec::new();
            let mut sees = HashSet::new();
            let mut scope_in = Vec::new();
            let mut scope_out = Vec::new();
            // Who it sees, and how far: first, so a crowd can be ranked.
            let mut kept: Vec<(u16, f32)> = Vec::new();
            for (&net, e) in &self.entities {
                let Some((_, pose)) = e.pose else { continue };
                if e.owner == id || e.bucket != my_bucket {
                    continue;
                }
                // A player with no pose yet sees everyone; then within range, with hysteresis.
                let keep = me.is_none_or(|me| me.dist2(&pose) <= if p.sees.contains(&net) { rout } else { rin });
                if keep {
                    kept.push((net, me.map(|m| m.dist2(&pose)).unwrap_or(0.0)));
                }
            }
            let crowd = crowd_tier(&kept, &p.crowd, self.cfg.crowd_near);
            for &(net, dist_sq) in &kept {
                let e = &self.entities[&net];
                let Some((t, pose)) = e.pose else { continue };
                sees.insert(net);
                let lod_skip = p.sees.contains(&net) && entities::pose_lod_skip(self.tick as u64, net, dist_sq);
                // relay_instant: this tick's newest pose already reached the players who saw the entity (not those
                // that had it at the crowd rate: it was not relayed to them).
                let relayed = e.relayed && e.fresh_since_tick && p.sees.contains(&net) && !p.crowd.contains(&net);
                // At the crowd rate: at most every CROWD_INTERVAL_MS, or at once when its flags change.
                let slow = crowd.contains(&net) && p.sees.contains(&net);
                let crowd_skip = slow
                    && p.crowd_sent.get(&net).is_some_and(|&(at, fl)| now.saturating_sub(at) < CROWD_INTERVAL_MS && fl == pose.flags);
                // The poses that came since the last tick before the newest, oldest first (the receiver puts each in
                // time order and ignores a repeat; an older client does the same). At the crowd rate, the newest only.
                if !relayed && !lod_skip && !crowd_skip {
                    if !slow {
                        for &(ft, fpose) in &e.fresh {
                            moved.push(Moved { net, t: ft, pose: fpose });
                        }
                    }
                    moved.push(Moved { net, t, pose });
                    if slow {
                        p.crowd_sent.insert(net, (now, pose.flags));
                    }
                }
                if !p.sees.contains(&net) {
                    if e.kind == ENTITY_PLAYER && net != id {
                        scope_in.push(net);
                    }
                    // Coming into range: the entity and everything known of it, in that order.
                    p.tx.push(Item::Entity { net, owner: e.owner, kind: e.kind, local: 0 });
                    for (&node, (version, data)) in &e.nodes {
                        p.tx.push(Item::Node { net, node, version: *version, data: data.clone() });
                    }
                    if p.vehicles && e.kind == ENTITY_VEHICLE {
                        let mut bodies = vec![(blob::KIND_OWNER, blob::owner(net, e.owner, e.epoch, 0))];
                        for (&s, &(h, _, _)) in &e.seats {
                            bodies.push((blob::KIND_SEAT, blob::seat(net, s, h, blob::SEAT_OK)));
                        }
                        for (k, b) in bodies {
                            for it in blob::split(k, &b) {
                                p.tx.push(it);
                            }
                        }
                    }
                }
            }
            for &net in p.sees.difference(&sees) {
                p.tx.push(Item::Gone { net });
                if self.entities.get(&net).is_some_and(|e| e.kind == ENTITY_PLAYER) {
                    scope_out.push(net);
                }
            }
            p.crowd_sent.retain(|n, _| crowd.contains(n));
            p.crowd = crowd;
            p.sees = sees;
            for other in scope_in {
                self.script_in.push(ScriptIn::PlayerScope { for_player: id, other, entered: true });
            }
            for other in scope_out {
                self.script_in.push(ScriptIn::PlayerScope { for_player: id, other, entered: false });
            }
            // The next pieces of its latent events, behind what is already waiting.
            for piece in p.latent_out.pump(now, p.tx.unacked()) {
                for it in blob::split(blob::KIND_LATENT, &piece) {
                    p.tx.push(it);
                }
            }
            let addr = p.addr;
            let mut out: Vec<Msg> = Vec::new();
            if moved.is_empty() {
                out.push(Msg::Snapshot { tick: self.tick, moved: vec![] });
            }
            for chunk in moved.chunks(PER_PACKET) {
                out.push(Msg::Snapshot { tick: self.tick, moved: chunk.to_vec() });
            }
            out.extend(p.tx.due(now, 64));
            out.extend(p.rx.take_ack());
            for m in out {
                self.send(addr, &m);
            }
        }
        // Every player had this tick's poses: the next snapshot starts from the newest again.
        for e in self.entities.values_mut() {
            e.fresh.clear();
            e.fresh_since_tick = false;
            e.relayed = false;
        }
    }
}
