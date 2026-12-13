//! The server's script runtime: one Lua 5.4 state per started resource (as FiveM does), each with
//! the FiveM API of `prelude.lua` on top of the host functions here. Values cross between
//! resources, and to and from clients, as msgpack.
//!
//! The runtime knows nothing of sockets: main.rs feeds it what players did (`ScriptIn`) and the
//! players' names and positions, and takes what scripts asked for (`Out`).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use mlua::{Function, Lua, MultiValue, Value};

use crate::ace::{self, Acl};
use crate::admin;
use crate::deferral::{Connect, Deferrals};
use crate::entities::{self, EntityView};
use crate::kvp::Kvp;
use crate::luaval;
use crate::resources::{Manifest, Resource, Val};

const PRELUDE: &str = include_str!("prelude.lua");
/// The second layer of the FiveM API (ACE, raw state bags, exports as events, metadata...).
const PRELUDE_COMPAT: &str = include_str!("prelude_compat.lua");

/// What scripts asked the server to do, for main.rs to take.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    /// A line for the console.
    Print(String),
    /// TriggerClientEvent: to a player, or every player with -1.
    ClientEvent { target: i32, name: String, args: Vec<u8> },
    /// TriggerLatentClientEvent: as ClientEvent, in pieces at `rate` bytes a second (0: the default).
    LatentClientEvent { target: i32, name: String, args: Vec<u8>, rate: i64 },
    /// A replicated state bag key changed (value packed; nil packs as 0xc0).
    State { bag: String, key: String, value: Vec<u8> },
    /// A replicated convar changed.
    Convar { name: String, value: String },
    /// DropPlayer.
    Drop { id: u16, reason: String },
    /// kick, ban, unban or banlist (`admin`), by the console (src 0), a player or a resource.
    Admin { words: Vec<String>, by: String, src: u16, allowed: bool },
    /// A line for the chat of a player, or of every player with -1.
    Chat { target: i32, line: String },
    /// What playerConnecting's handlers say of connecting player `id`.
    Connect { id: u16, verdict: Connect },
    /// SetConvar of a `rateLimiter_...` one.
    RateLimit { name: String, value: String },
    /// TempBanPlayer.
    TempBan { id: u16, reason: String, by: String },
    /// MumbleSetPlayerMuted: the player's voice reaches no one (or does again).
    VoiceMuted { id: u16, muted: bool },
    /// SetPlayerRoutingBucket.
    PlayerBucket { id: u16, bucket: i32 },
    /// SetEntityRoutingBucket (network id).
    EntityBucket { net: u16, bucket: i32 },
    /// CreateVehicle, CreatePed or CreateObject on the server: an entity of `kind` (ENTITY_VEHICLE, ENTITY_PED or
    /// ENTITY_OBJECT) with this (script) network id, model key, place and heading.
    CreateVehicle { net: u16, model: u64, pos: [f32; 3], heading: f32, kind: u8 },
    /// DeleteEntity of an entity a script made (or its resource stopped).
    DeleteEntity { net: u16 },
    /// `start`, `stop`, `restart`, `ensure` or `refresh` (`name` is None for refresh), already
    /// allowed by the access lists. main.rs runs it once the script that asked has returned: a
    /// resource may restart itself with ExecuteCommand, so its Lua state cannot be closed mid-call.
    Resource { verb: String, name: Option<String> },
}

/// The console commands that start and stop resources (FXServer's), allowed by `command.<verb>`.
pub const RESOURCE_COMMANDS: &[&str] = &["start", "stop", "restart", "ensure", "refresh"];

#[derive(Default, Clone)]
pub struct PlayerInfo {
    pub name: String,
    pub pos: Option<[f32; 3]>,
    pub endpoint: String,
    pub license: Option<String>,
    /// What goes after `vimpkey:` (its signed key), set after it joined.
    pub key: Option<String>,
    /// vimp_license_from_key: the install key's license, as `license_old:`.
    pub license_old: Option<String>,
}

struct Connecting {
    info: PlayerInfo,
    deferrals: Deferrals,
    /// playerConnecting has run: from here each change is acted on at once.
    ran: bool,
}

impl Host {
    /// A player, joined or still connecting.
    fn who(&self, id: u16) -> Option<&PlayerInfo> {
        self.players.get(&id).or_else(|| self.connecting.get(&id).map(|c| &c.info))
    }

    /// Passes on where a connection stands; one that is decided is closed.
    fn decide(&mut self, id: u16, verdict: Connect) {
        if !matches!(verdict, Connect::Wait(_)) {
            self.connecting.remove(&id);
        }
        self.out.push(Out::Connect { id, verdict });
    }

    /// A call on `deferrals` (or setKickReason) from `resource`. One for a connection that is
    /// already decided does nothing, as in FiveM.
    fn deferral(&mut self, resource: &str, id: u16, op: &str, text: &str) {
        let Some(c) = self.connecting.get_mut(&id) else { return };
        match op {
            "defer" => c.deferrals.defer(resource),
            "update" => c.deferrals.update(resource, text),
            "done" => c.deferrals.done(resource),
            "reject" => c.deferrals.reject(resource, text),
            "reason" => return c.deferrals.set_kick_reason(text),
            "card" => {
                if !text.is_empty() {
                    c.deferrals.update(resource, text);
                }
                if !self.card_warned {
                    self.card_warned = true;
                    self.out.push(Out::Print(format!("[{resource}] presentCard: VI:MP shows no cards, only their text, and never calls the callback")));
                }
                if text.is_empty() {
                    return;
                }
                let Some(c) = self.connecting.get(&id) else { return };
                if c.ran {
                    let v = c.deferrals.state();
                    self.decide(id, v);
                }
                return;
            }
            _ => return,
        }
        if c.ran {
            let v = c.deferrals.state();
            self.decide(id, v);
        }
    }
}

struct Vm {
    name: String,
    dir: PathBuf,
    lua: Lua,
    manifest: Manifest,
}

/// FiveM's metadata of a manifest: `key 'v'` is an entry of `key`; `keys { 'a', 'b' }` (a table
/// under a name that ends in s) is two entries of `key`.
fn metadata(m: &Manifest, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in &m.directives {
        let hit = match v {
            Val::Str(_) => k == key,
            Val::List(_) => k.strip_suffix('s').unwrap_or(k) == key || k == key,
        };
        if hit {
            out.extend(v.strings());
        }
    }
    out
}

#[derive(Default)]
struct Host {
    /// name -> (value, replicated)
    convars: HashMap<String, (String, bool)>,
    players: BTreeMap<u16, PlayerInfo>,
    /// Players still connecting, by their temporary id: GetPlayerName and the identifiers answer
    /// for them, GetPlayers does not list them.
    connecting: HashMap<u16, Connecting>,
    /// presentCard was told of once.
    card_warned: bool,
    /// bag -> key -> (packed value, replicated)
    states: HashMap<String, HashMap<String, (Vec<u8>, bool)>>,
    /// command -> (resource, restricted)
    commands: HashMap<String, (String, bool)>,
    /// The access entries RegisterCommand added: (resource, principal, object), taken away when
    /// the resource stops. Entries that were there before (server.cfg's) are not listed.
    command_aces: Vec<(String, String, String)>,
    out: Vec<Out>,
    acl: Acl,
    /// CancelEvent: one flag per event being dispatched, and the flag of the last one that ended.
    cancel: Vec<bool>,
    was_canceled: bool,
    entities: entities::ScriptEntities,
    /// SetResourceKvp and the rest on the server (`kvp`), and when they were last handed to the disk.
    kvp: Kvp,
    kvp_flushed: Option<Instant>,
    /// The resources' database (`db`, oxmysql's surface); None: off.
    db: Option<crate::db::Db>,
    /// Entities server scripts made (CreateVehicle), by network id: the resource that made each.
    made: BTreeMap<u16, String>,
    next_made: u16,
}

/// Server KVP is written at most this often (and when a resource stops, and on `quit`).
pub const KVP_FLUSH_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

pub struct Runtime {
    host: Arc<Mutex<Host>>,
    vms: Arc<Mutex<Vec<Vm>>>,
    start: Instant,
}

fn lerr(e: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(e.to_string())
}

/// GTA's string hash (joaat), lowercased first as the game does.
pub fn joaat(s: &str) -> u32 {
    let mut h: u32 = 0;
    for b in s.to_ascii_lowercase().bytes() {
        h = h.wrapping_add(b as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// FiveM's console colours (^0-^9) out.
fn strip_colors(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '^' && it.peek().is_some_and(|d| d.is_ascii_digit()) {
            it.next();
            continue;
        }
        out.push(c);
    }
    out
}

/// vimp_script_instruction_limit: the most Lua instructions one call from the server into a resource (an event, a
/// tick of its threads, a command, an export) may run before it is stopped with an error. About a quarter of a
/// second; a resource that needs longer must Wait. 0: no limit.
pub const DEFAULT_INSTRUCTION_LIMIT: u64 = 50_000_000;
/// vimp_script_memory_mb: the most memory one resource's Lua may hold. 0: no limit.
pub const DEFAULT_SCRIPT_MEMORY_MB: u64 = 256;
/// The watchdog looks every this many instructions.
const WATCH_STEP: u32 = 1000;

/// The watchdog of one resource's Lua: the instructions run since the server last called into it. Kept in the
/// Lua state's app data, so every entry (`entered`) finds it.
#[derive(Clone)]
struct Budget {
    used: Arc<AtomicU64>,
    limit: u64,
    /// For `resmon`: microseconds spent in this resource's Lua, and calls into it.
    spent_us: Arc<AtomicU64>,
    calls: Arc<AtomicU64>,
}

impl Budget {
    fn tripped(&self) -> bool {
        self.limit > 0 && self.used.load(Ordering::Relaxed) > self.limit
    }
}

/// Puts the watchdog on a new Lua state (ideas from SixM, sixm and Sawgrass: a resource with `while true do end`
/// froze the whole server, and with it every player). The hook is global, so the coroutines CreateThread makes are
/// watched too. Past the limit it raises an error in resource code; in the prelude it lets go until the next
/// look, so the scheduler and the event dispatcher are never cut in half. The count stays past the limit until the
/// call ends, so a `pcall` in a loop cannot swallow it for good.
fn install_watchdog(lua: &Lua, limit: u64, memory_mb: u64) -> mlua::Result<()> {
    if memory_mb > 0 {
        lua.set_memory_limit((memory_mb as usize).saturating_mul(1 << 20))?;
    }
    let used = Arc::new(AtomicU64::new(0));
    lua.set_app_data(Budget { used: used.clone(), limit, spent_us: Arc::default(), calls: Arc::default() });
    if limit == 0 {
        return Ok(());
    }
    let step = (WATCH_STEP as u64).min(limit).max(1);
    lua.set_global_hook(mlua::HookTriggers::new().every_nth_instruction(step as u32), move |_, debug| {
        let n = used.fetch_add(step, Ordering::Relaxed) + step;
        if n <= limit {
            return Ok(mlua::VmState::Continue);
        }
        if debug.source().source.as_deref().is_some_and(|s| s.starts_with("@vimp/")) {
            return Ok(mlua::VmState::Continue);
        }
        Err(mlua::Error::runtime(format!(
            "ran {n} instructions without a Wait (vimp_script_instruction_limit {limit}): stopped"
        )))
    })
}

/// Runs `f`, a call from the server into `lua`, with a fresh instruction budget; the caller's count comes back after
/// (an export calls into another resource, which may call back).
fn entered<R>(lua: &Lua, f: impl FnOnce() -> R) -> R {
    let budget = lua.app_data_ref::<Budget>().map(|b| b.clone());
    let prev = budget.as_ref().map(|b| b.used.swap(0, Ordering::Relaxed));
    let start = Instant::now();
    let r = f();
    if let (Some(b), Some(p)) = (budget, prev) {
        b.used.store(p, Ordering::Relaxed);
        b.spent_us.fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        b.calls.fetch_add(1, Ordering::Relaxed);
    }
    r
}

/// A convar as a whole number, or `default` when it is unset or not a number.
fn convar_u64(convars: &HashMap<String, (String, bool)>, name: &str, default: u64) -> u64 {
    convars.get(name).and_then(|(v, _)| v.trim().parse().ok()).unwrap_or(default)
}

impl Runtime {
    pub fn new(convars: HashMap<String, (String, bool)>) -> Runtime {
        let host = Host { convars, ..Default::default() };
        Runtime { host: Arc::new(Mutex::new(host)), vms: Arc::new(Mutex::new(Vec::new())), start: Instant::now() }
    }

    fn lua_of(vms: &Arc<Mutex<Vec<Vm>>>, res: &str) -> Option<Lua> {
        vms.lock().unwrap().iter().find(|v| v.name == res).map(|v| v.lua.clone())
    }

    fn all_luas(vms: &Arc<Mutex<Vec<Vm>>>) -> Vec<(String, Lua)> {
        vms.lock().unwrap().iter().map(|v| (v.name.clone(), v.lua.clone())).collect()
    }

    /// Calls global `f` with `args` in every resource; errors go to the console.
    fn broadcast(host: &Arc<Mutex<Host>>, vms: &Arc<Mutex<Vec<Vm>>>, f: &str, args: impl Fn(&Lua) -> mlua::Result<MultiValue>) {
        for (name, lua) in Self::all_luas(vms) {
            let r = entered(&lua, || -> mlua::Result<()> {
                let func: Function = lua.globals().get(f)?;
                func.call::<()>(args(&lua)?)
            });
            if let Err(e) = r {
                host.lock().unwrap().out.push(Out::Print(format!("[{name}] error: {e}")));
            }
        }
    }

    fn dispatch(host: &Arc<Mutex<Host>>, vms: &Arc<Mutex<Vec<Vm>>>, name: &str, args: &[u8], src: Option<u16>, net: bool, invoker: Option<&str>) {
        host.lock().unwrap().cancel.push(false);
        Self::dispatch_inner(host, vms, name, args, src, net, invoker);
        let mut h = host.lock().unwrap();
        h.was_canceled = h.cancel.pop().unwrap_or(false);
    }

    fn dispatch_inner(host: &Arc<Mutex<Host>>, vms: &Arc<Mutex<Vec<Vm>>>, name: &str, args: &[u8], src: Option<u16>, net: bool, invoker: Option<&str>) {
        Self::broadcast(host, vms, "__vimp_dispatch", |lua| {
            Ok(MultiValue::from_iter([
                Value::String(lua.create_string(name)?),
                Value::String(lua.create_string(args)?),
                src.map(|s| Value::Integer(s as i64)).unwrap_or(Value::Nil),
                Value::Boolean(net),
                match invoker {
                    Some(i) => Value::String(lua.create_string(i)?),
                    None => Value::Nil,
                },
            ]))
        });
    }

    fn set_state(host: &Arc<Mutex<Host>>, vms: &Arc<Mutex<Vec<Vm>>>, bag: &str, key: &str, value: Vec<u8>, replicated: bool) {
        {
            let mut h = host.lock().unwrap();
            if value == [0xc0] {
                if let Some(b) = h.states.get_mut(bag) {
                    b.remove(key);
                }
            } else {
                h.states.entry(bag.to_string()).or_default().insert(key.to_string(), (value.clone(), replicated));
            }
            if replicated {
                h.out.push(Out::State { bag: bag.to_string(), key: key.to_string(), value: value.clone() });
            }
        }
        Self::broadcast(host, vms, "__vimp_statechange", |lua| {
            Ok(MultiValue::from_iter([
                Value::String(lua.create_string(bag)?),
                Value::String(lua.create_string(key)?),
                Value::String(lua.create_string(&value)?),
                Value::Boolean(replicated),
            ]))
        });
    }

    /// The host functions one resource's prelude builds on.
    fn host_table(&self, lua: &Lua, res: &str) -> mlua::Result<mlua::Table> {
        let t = lua.create_table()?;
        let host = self.host.clone();
        let vms = self.vms.clone();
        let start = self.start;
        let res = res.to_string();

        let r = res.clone();
        t.set("resource_name", lua.create_function(move |_, ()| Ok(r.clone()))?)?;
        t.set("is_server", lua.create_function(|_, ()| Ok(true))?)?;
        let h = host.clone();
        t.set(
            "resource_op",
            lua.create_function(move |_, (verb, name): (String, String)| {
                if !matches!(verb.as_str(), "start" | "stop") || name.trim().is_empty() {
                    return Ok(false);
                }
                h.lock().unwrap().out.push(Out::Resource { verb, name: Some(name.trim().to_string()) });
                Ok(true)
            })?,
        )?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "create_vehicle",
            lua.create_function(move |_, (model, x, y, z, heading, kind): (Value, f32, f32, f32, f32, Option<u8>)| {
                let kind = match kind {
                    Some(k) if k == vimp_proto::ENTITY_PED || k == vimp_proto::ENTITY_OBJECT => k,
                    _ => vimp_proto::ENTITY_VEHICLE,
                };
                let model = match model {
                    Value::String(s) => vimp_proto::model::model_key(&s.to_string_lossy()),
                    Value::Integer(i) => i as u64,
                    Value::Number(n) => n as i64 as u64,
                    _ => return Ok(0),
                };
                let mut h = h.lock().unwrap();
                // A free script id (SCRIPT_ID_FIRST..TEMP_IDS), given at once.
                let span = crate::deferral::TEMP_IDS - crate::SCRIPT_ID_FIRST;
                let mut net = None;
                for _ in 0..span {
                    h.next_made = if h.next_made < crate::SCRIPT_ID_FIRST || h.next_made >= crate::deferral::TEMP_IDS - 1 {
                        crate::SCRIPT_ID_FIRST
                    } else {
                        h.next_made + 1
                    };
                    if !h.made.contains_key(&h.next_made) {
                        net = Some(h.next_made);
                        break;
                    }
                }
                let Some(net) = net else { return Ok(0) };
                h.made.insert(net, r.clone());
                h.out.push(Out::CreateVehicle { net, model, pos: [x, y, z], heading, kind });
                Ok(net as i64)
            })?,
        )?;
        let h = host.clone();
        t.set(
            "delete_made",
            lua.create_function(move |_, net: u16| {
                let mut h = h.lock().unwrap();
                if h.made.remove(&net).is_some() {
                    h.out.push(Out::DeleteEntity { net });
                }
                Ok(())
            })?,
        )?;
        t.set("model_key", lua.create_function(|_, name: String| Ok(vimp_proto::model::model_key(&name) as i64))?)?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "db_submit",
            lua.create_function(move |_, (mode, what, params): (String, Value, Value)| {
                let Some(mode) = crate::db::Mode::parse(&mode) else { return Ok((None, Some(format!("no such query kind {mode}")))) };
                let stmts = match db_stmts(mode, &what, &params) {
                    Ok(s) => s,
                    Err(e) => return Ok((None, Some(e))),
                };
                let mut h = h.lock().unwrap();
                let Some(db) = h.db.as_mut() else { return Ok((None, Some("this server has no database (vimp_sql off)".into()))) };
                Ok(match db.submit(&r, mode, stmts) {
                    Ok(id) => (Some(id as i64), None),
                    Err(e) => (None, Some(e)),
                })
            })?,
        )?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "kvp_get",
            lua.create_function(move |_, k: String| Ok(h.lock().unwrap().kvp.get(&r, &k)))?,
        )?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "kvp_set",
            lua.create_function(move |_, (k, v): (String, Option<String>)| {
                h.lock().unwrap().kvp.set(&r, &k, v.as_deref()).map_err(lerr)
            })?,
        )?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "kvp_find",
            lua.create_function(move |_, prefix: String| Ok(h.lock().unwrap().kvp.keys(&r, &prefix)))?,
        )?;
        t.set(
            "watchdog_tripped",
            lua.create_function(|lua, ()| Ok(lua.app_data_ref::<Budget>().is_some_and(|b| b.tripped())))?,
        )?;
        t.set("now", lua.create_function(move |_, ()| Ok(start.elapsed().as_millis() as i64))?)?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "print",
            lua.create_function(move |_, s: String| {
                h.lock().unwrap().out.push(Out::Print(format!("[{r}] {}", strip_colors(&s))));
                Ok(())
            })?,
        )?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "error",
            lua.create_function(move |_, s: String| {
                h.lock().unwrap().out.push(Out::Print(format!("[{r}] error: {}", strip_colors(&s))));
                Ok(())
            })?,
        )?;
        let (h, v, r) = (host.clone(), vms.clone(), res.clone());
        t.set(
            "trigger_local",
            lua.create_function(move |_, (name, args): (String, mlua::LuaString)| {
                Self::dispatch(&h, &v, &name, &args.as_bytes(), None, false, Some(&r));
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set(
            "trigger_client",
            lua.create_function(move |lua, (name, target, args): (String, String, mlua::LuaString)| {
                let target: i32 = target.trim().parse().unwrap_or(0);
                if target != 0 {
                    // The chat is VI:MP's own, not a resource: what a script says to it with
                    // FiveM's chat:addMessage is shown there. The event is sent too.
                    let said = match name.as_str() {
                        "chat:addMessage" => chat_lines(lua, &args.as_bytes()),
                        _ => Vec::new(),
                    };
                    let mut h = h.lock().unwrap();
                    h.out.extend(said.into_iter().map(|line| Out::Chat { target, line }));
                    h.out.push(Out::ClientEvent { target, name, args: args.as_bytes().to_vec() });
                }
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set(
            "trigger_client_latent",
            lua.create_function(move |_, (name, target, args, rate): (String, String, mlua::LuaString, f64)| {
                let target: i32 = target.trim().parse().unwrap_or(0);
                if target != 0 {
                    let rate = rate.clamp(0.0, u32::MAX as f64) as i64;
                    h.lock().unwrap().out.push(Out::LatentClientEvent { target, name, args: args.as_bytes().to_vec(), rate });
                }
                Ok(())
            })?,
        )?;
        let (v, r) = (vms.clone(), res.clone());
        t.set(
            "call_export",
            lua.create_function(move |lua, (target, fname, args): (String, String, mlua::LuaString)| {
                let other = Self::lua_of(&v, &target).ok_or_else(|| lerr(format!("no such resource {target}")))?;
                let f: Function = other.globals().get("__vimp_export")?;
                let packed: mlua::LuaString =
                    entered(&other, || f.call((fname, other.create_string(&*args.as_bytes())?, r.clone())))?;
                lua.create_string(&*packed.as_bytes())
            })?,
        )?;
        let v = vms.clone();
        t.set(
            "call_ref",
            lua.create_function(move |lua, (reference, args): (String, mlua::LuaString)| {
                let (target, id) = reference.rsplit_once(':').ok_or_else(|| lerr("bad function reference"))?;
                let other = Self::lua_of(&v, target).ok_or_else(|| lerr(format!("no such resource {target}")))?;
                let f: Function = other.globals().get("__vimp_callref")?;
                let packed: mlua::LuaString =
                    entered(&other, || f.call((id.to_string(), other.create_string(&*args.as_bytes())?)))?;
                lua.create_string(&*packed.as_bytes())
            })?,
        )?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "register_command",
            lua.create_function(move |_, (name, restricted): (String, bool)| {
                let mut h = h.lock().unwrap();
                // FiveM: the resource may always use its own command; everyone may unless restricted.
                let object = format!("command.{name}");
                let mut principals = vec![format!("resource.{r}")];
                if !restricted {
                    principals.push(ace::EVERYONE.to_string());
                }
                for p in principals {
                    if h.acl.add_ace(&p, &object, true) {
                        h.command_aces.push((r.clone(), p, object.clone()));
                    }
                }
                h.commands.insert(name, (r.clone(), restricted));
                Ok(())
            })?,
        )?;
        let (h, v, r) = (host.clone(), vms.clone(), res.clone());
        t.set(
            "execute",
            lua.create_function(move |_, line: String| {
                // ExecuteCommand from a script runs as the resource (FiveM: principal resource.<name>).
                Self::run_command(&h, &v, &line, 0, Some(&format!("resource.{r}")));
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set(
            "ace_check",
            lua.create_function(move |_, (principal, object): (String, String)| Ok(h.lock().unwrap().acl.check(&principal, &object)))?,
        )?;
        let h = host.clone();
        t.set(
            "ace_player",
            lua.create_function(move |_, (id, object): (u16, String)| {
                let h = h.lock().unwrap();
                Ok(h.acl.check_any(&Self::principals(&h, id), &object))
            })?,
        )?;
        let h = host.clone();
        t.set(
            "cancel_event",
            lua.create_function(move |_, ()| {
                if let Some(c) = h.lock().unwrap().cancel.last_mut() {
                    *c = true;
                }
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set("was_canceled", lua.create_function(move |_, ()| Ok(h.lock().unwrap().was_canceled))?)?;
        let v = vms.clone();
        t.set(
            "manifest",
            lua.create_function(move |_, (r, key): (String, String)| {
                Ok(v.lock().unwrap().iter().find(|x| x.name == r).map(|x| metadata(&x.manifest, &key)))
            })?,
        )?;
        let h = host.clone();
        t.set(
            "commands",
            lua.create_function(move |_, ()| {
                let h = h.lock().unwrap();
                let mut v: Vec<(String, String)> = h.commands.iter().map(|(n, (r, _))| (n.clone(), r.clone())).collect();
                v.sort();
                Ok(v.into_iter().map(|(n, r)| vec![n, r]).collect::<Vec<_>>())
            })?,
        )?;
        let h = host.clone();
        t.set(
            "state_keys",
            lua.create_function(move |_, bag: String| {
                let mut v: Vec<String> = h.lock().unwrap().states.get(&bag).map(|b| b.keys().cloned().collect()).unwrap_or_default();
                v.sort();
                Ok(v)
            })?,
        )?;
        let h = host.clone();
        t.set(
            "get_convar",
            lua.create_function(move |_, name: String| Ok(h.lock().unwrap().convars.get(&name).map(|c| c.0.clone())))?,
        )?;
        let (h, vc) = (host.clone(), vms.clone());
        t.set(
            "set_convar",
            lua.create_function(move |_, (name, value, rep): (String, String, bool)| {
                {
                    let mut h = h.lock().unwrap();
                    h.convars.insert(name.clone(), (value.clone(), rep));
                    if name.starts_with("rateLimiter_") {
                        h.out.push(Out::RateLimit { name: name.clone(), value: value.clone() });
                    }
                    if rep {
                        h.out.push(Out::Convar { name: name.clone(), value });
                    }
                }
                // AddConvarChangeListener, in every resource.
                Self::broadcast(&h, &vc, "__vimp_convar", |lua| Ok(MultiValue::from_iter([Value::String(lua.create_string(&name)?)])));
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set(
            "state_get",
            lua.create_function(move |lua, (bag, key): (String, String)| {
                let v = h.lock().unwrap().states.get(&bag).and_then(|b| b.get(&key)).map(|x| x.0.clone());
                v.map(|b| lua.create_string(&b)).transpose()
            })?,
        )?;
        let (h, v) = (host.clone(), vms.clone());
        t.set(
            "state_set",
            lua.create_function(move |_, (bag, key, value, rep): (String, String, mlua::LuaString, bool)| {
                Self::set_state(&h, &v, &bag, &key, value.as_bytes().to_vec(), rep);
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set("players", lua.create_function(move |_, ()| Ok(h.lock().unwrap().players.keys().copied().collect::<Vec<u16>>()))?)?;
        let h = host.clone();
        t.set(
            "player_name",
            lua.create_function(move |_, id: u16| Ok(h.lock().unwrap().who(id).map(|p| p.name.clone())))?,
        )?;
        let h = host.clone();
        t.set(
            "player_pos",
            lua.create_function(move |_, id: u16| Ok(h.lock().unwrap().players.get(&id).and_then(|p| p.pos).map(|p| p.to_vec())))?,
        )?;
        let h = host.clone();
        t.set(
            "player_endpoint",
            lua.create_function(move |_, id: u16| Ok(h.lock().unwrap().who(id).map(|p| p.endpoint.clone())))?,
        )?;
        let h = host.clone();
        t.set(
            "voice_mute",
            lua.create_function(move |_, (id, muted): (u16, bool)| {
                h.lock().unwrap().out.push(Out::VoiceMuted { id, muted });
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set(
            "player_license",
            lua.create_function(move |_, id: u16| Ok(h.lock().unwrap().who(id).and_then(|p| p.license.clone())))?,
        )?;
        let h = host.clone();
        let h2 = host.clone();
        t.set(
            "player_license_old",
            lua.create_function(move |_, id: u16| Ok(h2.lock().unwrap().who(id).and_then(|p| p.license_old.clone())))?,
        )?;
        t.set(
            "player_key",
            lua.create_function(move |_, id: u16| Ok(h.lock().unwrap().who(id).and_then(|p| p.key.clone())))?,
        )?;
        let h = host.clone();
        t.set(
            "drop_player",
            lua.create_function(move |_, (id, reason): (u16, String)| {
                h.lock().unwrap().out.push(Out::Drop { id, reason });
                Ok(())
            })?,
        )?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "deferral",
            lua.create_function(move |_, (id, op, text): (u16, String, String)| {
                h.lock().unwrap().deferral(&r, id, &op, &text);
                Ok(())
            })?,
        )?;
        let (h, r) = (host.clone(), res.clone());
        t.set(
            "temp_ban",
            lua.create_function(move |_, (id, reason): (u16, String)| {
                h.lock().unwrap().out.push(Out::TempBan { id, reason, by: format!("resource {r}") });
                Ok(())
            })?,
        )?;
        let v = vms.clone();
        t.set(
            "load_file",
            lua.create_function(move |lua, (r, path): (String, String)| {
                let dir = v.lock().unwrap().iter().find(|x| x.name == r).map(|x| x.dir.clone());
                let Some(dir) = dir else { return Ok(None) };
                if path.contains("..") {
                    return Ok(None);
                }
                Ok(std::fs::read(dir.join(path)).ok().map(|b| lua.create_string(&b)).transpose()?)
            })?,
        )?;
        let v = vms.clone();
        t.set(
            "resource_state",
            lua.create_function(move |_, r: String| {
                Ok(if v.lock().unwrap().iter().any(|x| x.name == r) { "started" } else { "missing" })
            })?,
        )?;
        let v = vms.clone();
        t.set(
            "resource_path",
            lua.create_function(move |_, r: String| {
                Ok(v.lock().unwrap().iter().find(|x| x.name == r).map(|x| x.dir.to_string_lossy().to_string()))
            })?,
        )?;
        let v = vms.clone();
        t.set("resources", lua.create_function(move |_, ()| Ok(v.lock().unwrap().iter().map(|x| x.name.clone()).collect::<Vec<_>>()))?)?;
        t.set("joaat", lua.create_function(|_, s: String| Ok(joaat(&s) as i32 as i64))?)?;
        t.set("my_server_id", lua.create_function(|_, ()| Ok(0))?)?;
        let h = host.clone();
        t.set(
            "entity_exists",
            lua.create_function(move |_, net: u16| Ok(h.lock().unwrap().entities.get(net).is_some()))?,
        )?;
        let h = host.clone();
        t.set(
            "entity_pos",
            lua.create_function(move |_, net: u16| Ok(h.lock().unwrap().entities.get(net).and_then(|e| e.pos).map(|p| p.to_vec())))?,
        )?;
        let h = host.clone();
        t.set(
            "entity_bucket",
            lua.create_function(move |_, net: u16| Ok(h.lock().unwrap().entities.get(net).map(|e| e.bucket).unwrap_or(entities::DEFAULT_BUCKET)))?,
        )?;
        let h = host.clone();
        t.set(
            "player_routing_bucket",
            lua.create_function(move |_, id: u16| {
                Ok(h.lock()
                    .unwrap()
                    .entities
                    .get(id)
                    .map(|e| e.bucket)
                    .unwrap_or(entities::DEFAULT_BUCKET))
            })?,
        )?;
        let h = host.clone();
        t.set(
            "set_player_bucket",
            lua.create_function(move |_, (id, bucket): (u16, i32)| {
                h.lock().unwrap().out.push(Out::PlayerBucket { id, bucket });
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set(
            "set_entity_bucket",
            lua.create_function(move |_, (net, bucket): (u16, i32)| {
                h.lock().unwrap().out.push(Out::EntityBucket { net, bucket });
                Ok(())
            })?,
        )?;
        let h = host.clone();
        t.set(
            "entity_owner",
            lua.create_function(move |_, net: u16| Ok(h.lock().unwrap().entities.get(net).map(|e| e.owner as i64)))?,
        )?;
        let h = host.clone();
        t.set(
            "entity_kind",
            lua.create_function(move |_, net: u16| Ok(h.lock().unwrap().entities.get(net).map(|e| e.kind as i64).unwrap_or(0)))?,
        )?;
        let h = host.clone();
        t.set(
            "entity_nets",
            lua.create_function(move |_, ()| Ok(h.lock().unwrap().entities.nets().collect::<Vec<u16>>()))?,
        )?;
        Ok(t)
    }

    /// Starts a resource: a new Lua state, the prelude, then its server scripts in order.
    /// JS scripts are skipped (no JS runtime), with a line in the console.
    pub fn start(&mut self, r: &Resource) -> Result<(), String> {
        // FiveM: onResourceStarting in every running resource first; one that cancels it keeps it from starting.
        Self::dispatch(&self.host, &self.vms, "onResourceStarting", &luaval_args(&r.name), None, false, Some(&r.name));
        if self.host.lock().unwrap().was_canceled {
            return Err(format!("{}: a script cancelled its start (onResourceStarting)", r.name));
        }
        // FiveM gives scripts `debug` (tracebacks); mlua leaves it out of the safe set.
        let lua = unsafe { Lua::unsafe_new_with(mlua::StdLib::ALL_SAFE | mlua::StdLib::DEBUG, mlua::LuaOptions::default()) };
        // Known before its prelude runs: the second layer reads the manifest.
        self.vms.lock().unwrap().push(Vm { name: r.name.clone(), dir: r.dir.clone(), lua: lua.clone(), manifest: r.manifest.clone() });
        let (limit, memory_mb) = {
            let h = self.host.lock().unwrap();
            (
                convar_u64(&h.convars, "vimp_script_instruction_limit", DEFAULT_INSTRUCTION_LIMIT),
                convar_u64(&h.convars, "vimp_script_memory_mb", DEFAULT_SCRIPT_MEMORY_MB),
            )
        };
        let setup = (|| -> mlua::Result<()> {
            install_watchdog(&lua, limit, memory_mb)?;
            luaval::install(&lua)?;
            let host = self.host_table(&lua, &r.name)?;
            lua.globals().set("__host", host.clone())?;
            lua.load(PRELUDE).set_name("@vimp/prelude.lua").exec()?;
            // The prelude takes `__host` away; the second layer gets it again, and takes it away too.
            lua.globals().set("__host", host)?;
            lua.load(PRELUDE_COMPAT).set_name("@vimp/prelude_compat.lua").exec()
        })();
        if let Err(e) = setup {
            self.vms.lock().unwrap().retain(|v| v.name != r.name);
            return Err(format!("{}: prelude: {e}", r.name));
        }
        for f in r.server_files() {
            // oxmysql's library: the server's own database gives MySQL.* already (unless a real oxmysql runs).
            if f == "@oxmysql/lib/MySQL.lua" && self.host.lock().unwrap().db.is_some() && !self.is_started("oxmysql") {
                continue;
            }
            if f.ends_with(".js") {
                self.print(format!("[{}] {f}: JS scripts are not supported yet, skipped", r.name));
                continue;
            }
            let path = r.dir.join(&f);
            let src = match std::fs::read(&path) {
                Ok(s) => s,
                Err(e) => {
                    self.print(format!("[{}] {f}: {e}", r.name));
                    continue;
                }
            };
            // A script runs as a thread, so its top level may Wait (FiveM allows it).
            let run = entered(&lua, || -> mlua::Result<()> {
                // Through the prelude: FiveM's `hash` literals become numbers first.
                let loader: Function = lua.globals().get("__vimp_load")?;
                let (chunk, err): (Option<Function>, Option<String>) =
                    loader.call((lua.create_string(&src)?, format!("@{}/{f}", r.name)))?;
                let chunk = chunk.ok_or_else(|| lerr(err.unwrap_or_default()))?;
                let ct: Function = lua.globals().get("CreateThread")?;
                ct.call::<()>(chunk)
            });
            if let Err(e) = run {
                self.print(format!("[{}] {f}: {e}", r.name));
            }
        }
        let name = r.name.clone();
        let args = luaval_args(&name);
        Self::dispatch(&self.host, &self.vms, "onResourceStart", &args, None, false, Some(&name));
        Self::dispatch(&self.host, &self.vms, "onServerResourceStart", &args, None, false, Some(&name));
        Ok(())
    }

    fn print(&self, s: String) {
        self.host.lock().unwrap().out.push(Out::Print(s));
    }

    pub fn is_started(&self, name: &str) -> bool {
        self.vms.lock().unwrap().iter().any(|v| v.name == name)
    }

    /// Stops a started resource, as FXServer does: onResourceStop and onServerResourceStop run in
    /// every resource (the stopping one too), then its Lua state is closed, which takes its event
    /// handlers, threads, timers and exports with it, and its commands go. State bags and convars
    /// stay: they belong to the server, not to a resource. False if it was not started.
    pub fn stop(&mut self, name: &str) -> bool {
        if !self.is_started(name) {
            return false;
        }
        let args = luaval_args(name);
        Self::dispatch(&self.host, &self.vms, "onResourceStop", &args, None, false, Some(name));
        Self::dispatch(&self.host, &self.vms, "onServerResourceStop", &args, None, false, Some(name));
        let vm = {
            let mut v = self.vms.lock().unwrap();
            let i = v.iter().position(|v| v.name == name);
            i.map(|i| v.remove(i))
        };
        {
            let mut h = self.host.lock().unwrap();
            h.kvp.unload(name);
            // What it made goes with it (the idea comes from SixM).
            let mine: Vec<u16> = h.made.iter().filter(|(_, r)| r.as_str() == name).map(|(&n, _)| n).collect();
            for net in mine {
                h.made.remove(&net);
                h.out.push(Out::DeleteEntity { net });
            }
            h.commands.retain(|_, (r, _)| r != name);
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut h.command_aces).into_iter().partition(|(r, _, _)| r == name);
            h.command_aces = rest;
            for (_, p, o) in mine {
                h.acl.remove_ace(&p, &o, true);
            }
        }
        // A connection it was still deferring cannot be decided any more.
        {
            let mut h = self.host.lock().unwrap();
            let held: Vec<u16> = h.connecting.iter().filter(|(_, c)| c.deferrals.waits_for(name)).map(|(&id, _)| id).collect();
            for id in held {
                h.decide(id, Connect::Deny(format!("{name} stopped while you were connecting: try again")));
            }
        }
        // The last handle: the state closes here (a script that is running holds its own until it returns).
        drop(vm);
        true
    }

    /// A convar's value.
    pub fn convar(&self, name: &str) -> Option<String> {
        self.host.lock().unwrap().convars.get(name).map(|c| c.0.clone())
    }

    /// A convar a manifest declares (convar_category), if nothing set it yet.
    pub fn default_convar(&mut self, name: &str, value: &str) {
        self.host.lock().unwrap().convars.entry(name.to_string()).or_insert((value.to_string(), false));
    }

    /// What a player is for the access lists: `player.<id>` and `identifier.<each identifier>`.
    fn principals(h: &Host, id: u16) -> Vec<String> {
        let mut v = vec![format!("player.{id}")];
        if let Some(p) = h.who(id) {
            v.push(format!("identifier.vimp:{}", p.name));
            if let Ok(a) = p.endpoint.parse::<std::net::SocketAddr>() {
                v.push(format!("identifier.ip:{}", a.ip()));
            }
            if let Some(l) = &p.license {
                v.push(format!("identifier.license:{l}"));
            }
            if let Some(k) = &p.key {
                v.push(format!("identifier.vimpkey:{k}"));
            }
        }
        v
    }

    /// A command line (from the console, source 0, or a player). True if it is a known command.
    /// `as_principal`: who runs it when it is not the console or a player (a resource's ExecuteCommand).
    fn run_command(host: &Arc<Mutex<Host>>, vms: &Arc<Mutex<Vec<Vm>>>, line: &str, src: u16, as_principal: Option<&str>) -> bool {
        let line = line.trim().trim_start_matches('/');
        let words = crate::resources::words(line);
        let Some(cmd) = words.first().map(|w| w.to_ascii_lowercase()) else { return false };
        if RESOURCE_COMMANDS.contains(&cmd.as_str()) {
            let mut h = host.lock().unwrap();
            let who = match (as_principal, src) {
                (Some(p), _) => vec![p.to_string()],
                (None, 0) => vec![ace::CONSOLE.to_string()],
                (None, id) => Self::principals(&h, id),
            };
            if !h.acl.check_any(&who, &format!("command.{cmd}")) {
                h.out.push(Out::Print(format!("Access denied for command {cmd}.")));
            } else if cmd != "refresh" && words.len() < 2 {
                h.out.push(Out::Print(format!("usage: {cmd} <resource>")));
            } else {
                h.out.push(Out::Resource { verb: cmd, name: words.get(1).cloned() });
            }
            return true;
        }
        let builtin = Acl::is_command(&cmd);
        let owner = host.lock().unwrap().commands.get(&cmd).cloned();
        // The server's own kick and ban, unless a resource has a command of that name.
        let admin = owner.is_none() && admin::COMMANDS.contains(&cmd.as_str());
        if owner.is_none() && !builtin && !admin {
            return false;
        }
        {
            let mut h = host.lock().unwrap();
            let who = match (as_principal, src) {
                (Some(p), _) => vec![p.to_string()],
                (None, 0) => vec![ace::CONSOLE.to_string()],
                (None, id) => Self::principals(&h, id),
            };
            let allowed = h.acl.check_any(&who, &format!("command.{cmd}"));
            if admin {
                let by = match (as_principal, src) {
                    (Some(p), _) => p.replacen("resource.", "resource ", 1),
                    (None, 0) => "console".to_string(),
                    (None, id) => h.players.get(&id).map_or_else(|| format!("player {id}"), |p| p.name.clone()),
                };
                h.out.push(Out::Admin { words, by, src, allowed });
                return true;
            }
            if !allowed {
                let denied = format!("Access denied for command {cmd}.");
                if src != 0 && as_principal.is_none() {
                    h.out.push(Out::Chat { target: src.into(), line: denied.clone() });
                }
                h.out.push(Out::Print(denied));
                return true;
            }
            if builtin {
                match h.acl.command(&words) {
                    Ok(lines) => h.out.extend(lines.into_iter().map(Out::Print)),
                    Err(e) => h.out.push(Out::Print(e)),
                }
                return true;
            }
        }
        let Some((res, _)) = owner else { return true };
        if let Some(lua) = Self::lua_of(vms, &res) {
            let r = entered(&lua, || -> mlua::Result<()> {
                let f: Function = lua.globals().get("__vimp_command")?;
                f.call::<()>((cmd.clone(), src as i64, line.to_string()))
            });
            if let Err(e) = r {
                host.lock().unwrap().out.push(Out::Print(format!("[{res}] error: {e}")));
            }
        }
        true
    }

    pub fn command(&mut self, line: &str, src: u16) -> bool {
        Self::run_command(&self.host, &self.vms, line, src, None)
    }

    /// A player said HELLO (FiveM: playerConnecting, source its temporary id): runs the handlers
    /// and says what they decided, or that they are still at it (Out::Connect).
    pub fn player_connecting(&mut self, id: u16, name: &str, endpoint: &str, license: Option<&str>) {
        {
            let mut h = self.host.lock().unwrap();
            let info = PlayerInfo { name: name.to_string(), pos: None, endpoint: endpoint.to_string(), license: license.map(str::to_string), key: None, license_old: None };
            h.connecting.insert(id, Connecting { info, deferrals: Deferrals::default(), ran: false });
            h.cancel.push(false);
        }
        Self::broadcast(&self.host, &self.vms, "__vimp_connecting", |lua| {
            Ok(MultiValue::from_iter([Value::String(lua.create_string(name)?), Value::Integer(id.into())]))
        });
        let mut h = self.host.lock().unwrap();
        let canceled = h.cancel.pop().unwrap_or(false);
        let Some(c) = h.connecting.get_mut(&id) else { return };
        c.ran = true;
        let verdict = c.deferrals.after_event(canceled);
        h.decide(id, verdict);
    }

    /// A connecting player will not join.
    pub fn connecting_gone(&mut self, id: u16) {
        self.host.lock().unwrap().connecting.remove(&id);
    }

    pub fn player_joined(&mut self, id: u16, name: &str, endpoint: &str, license: Option<&str>) {
        self.player_joined_from(None, id, name, endpoint, license)
    }

    /// `old`: the temporary id it was connecting with.
    pub fn player_joined_from(&mut self, old: Option<u16>, id: u16, name: &str, endpoint: &str, license: Option<&str>) {
        self.host
            .lock()
            .unwrap()
            .players
            .insert(id, PlayerInfo { name: name.to_string(), pos: None, endpoint: endpoint.to_string(), license: license.map(str::to_string), key: None, license_old: None });
        // FiveM: playerJoining, source the new id, argument the old (temporary) one.
        Self::dispatch(&self.host, &self.vms, "playerJoining", &luaval_args(&old.unwrap_or(id).to_string()), Some(id), false, None);
    }

    pub fn player_dropped(&mut self, id: u16, reason: &str) {
        Self::dispatch(&self.host, &self.vms, "playerDropped", &luaval_args(reason), Some(id), false, None);
        let mut h = self.host.lock().unwrap();
        h.players.remove(&id);
        h.states.remove(&format!("player:{id}"));
    }

    pub fn set_player_pos(&mut self, id: u16, pos: Option<[f32; 3]>) {
        if let Some(p) = self.host.lock().unwrap().players.get_mut(&id) {
            p.pos = pos;
        }
    }

    /// TriggerServerEvent from a player: only handlers of RegisterNetEvent'd names run.
    pub fn net_event(&mut self, from: u16, name: &str, args: &[u8]) {
        Self::dispatch(&self.host, &self.vms, name, args, Some(from), true, None);
    }

    /// A player's hit on another (FiveM: weaponDamageEvent, source the attacker, arguments the sender and a table
    /// of what we know of it: hitGlobalId(s), weaponType, weaponDamage, willKill false). True: a handler called
    /// CancelEvent, and the hit is not delivered.
    pub fn weapon_damage_event(&mut self, from: u16, target: u16, damage: u16, weapon: u64) -> bool {
        let args = weapon_damage_args(from, target, damage, weapon);
        Self::dispatch(&self.host, &self.vms, "weaponDamageEvent", &args, Some(from), false, None);
        self.host.lock().unwrap().was_canceled
    }

    /// A player died: FiveM's baseevents, on the server, with `source` the victim. Killed by a player:
    /// `baseevents:onPlayerKilled(killerId, { weaponhash, killertype, killerinveh, killervehseat, killervehname,
    /// killerpos })`; else `baseevents:onPlayerDied(killerType, { x, y, z })` with killerType -1. Off with
    /// `vimp_baseevents 0`, and while a resource named `baseevents` runs (its client scripts send the same).
    pub fn player_died(&mut self, victim: u16, killer: Option<u16>, weapon: u64, pos: Option<[f32; 3]>, killer_pos: Option<[f32; 3]>) {
        let on = self.convar("vimp_baseevents").is_none_or(|v| v.trim() != "0" && !v.trim().eq_ignore_ascii_case("false"));
        if !on || self.is_started("baseevents") {
            return;
        }
        let (name, args) = match killer {
            Some(k) => ("baseevents:onPlayerKilled", killed_args(k, weapon, killer_pos.unwrap_or_default())),
            None => ("baseevents:onPlayerDied", died_args(pos.unwrap_or_default())),
        };
        Self::dispatch(&self.host, &self.vms, name, &args, Some(victim), false, None);
    }

    /// Sets a key of a player's state bag from the server (replicated), msgpack `value`: what the server knows of
    /// the player for scripts (`pvpPassive`, `pvpTeam`).
    pub fn set_player_state(&mut self, id: u16, key: &str, value: Vec<u8>) {
        Self::set_state(&self.host, &self.vms, &format!("player:{id}"), key, value, true);
    }

    /// A player's signed key (`vimpkey:`), once it joined: its identifiers and ACE principals have it.
    pub fn set_player_key(&mut self, id: u16, key: Option<String>) {
        if let Some(p) = self.host.lock().unwrap().players.get_mut(&id) {
            p.key = key;
        }
    }

    /// vimp_license_from_key: the player's install-key license, given to scripts as `license_old:`.
    pub fn set_player_license_old(&mut self, id: u16, old: Option<String>) {
        if let Some(p) = self.host.lock().unwrap().players.get_mut(&id) {
            p.license_old = old;
        }
    }

    /// FiveM: playerEnteredScope / playerLeftScope (the player that entered or left, then who they are scoped for).
    pub fn player_scope(&mut self, for_player: u16, other: u16, entered: bool) {
        let name = if entered { "playerEnteredScope" } else { "playerLeftScope" };
        let args = luaval_two_u16(other, for_player);
        Self::dispatch(&self.host, &self.vms, name, &args, None, false, None);
    }

    pub fn sync_entities(&mut self, rows: Vec<EntityView>) {
        self.host.lock().unwrap().entities.replace(rows);
    }

    /// A player set a key of its own state bag (LocalPlayer.state:set(k, v, true)). Only its own bag.
    pub fn client_state(&mut self, from: u16, bag: &str, key: &str, value: Vec<u8>) {
        if bag == format!("player:{from}") {
            Self::set_state(&self.host, &self.vms, bag, key, value, true);
        }
    }

    /// The replicated state of every bag, for a player that just started its scripts.
    pub fn replicated_state(&self) -> Vec<(String, String, Vec<u8>)> {
        let h = self.host.lock().unwrap();
        let mut v = Vec::new();
        for (bag, keys) in &h.states {
            for (k, (val, rep)) in keys {
                if *rep {
                    v.push((bag.clone(), k.clone(), val.clone()));
                }
            }
        }
        v
    }

    pub fn replicated_convars(&self) -> Vec<(String, String)> {
        self.host.lock().unwrap().convars.iter().filter(|(_, v)| v.1).map(|(k, v)| (k.clone(), v.0.clone())).collect()
    }

    /// Wakes the threads that are due, in every resource; hands the database's answers to who asked; at most once a
    /// second, hands changed KVP to the disk.
    pub fn tick(&mut self) {
        let answers = self.host.lock().unwrap().db.as_mut().map(|d| d.poll()).unwrap_or_default();
        self.deliver_db(answers);
        Self::broadcast(&self.host, &self.vms, "__vimp_tick", |_| Ok(MultiValue::new()));
        let mut h = self.host.lock().unwrap();
        if h.kvp_flushed.is_none_or(|t| t.elapsed() >= KVP_FLUSH_EVERY) {
            h.kvp_flushed = Some(Instant::now());
            h.kvp.flush();
            let errors = h.kvp.take_errors();
            h.out.extend(errors.into_iter().map(Out::Print));
        }
    }

    /// `resmon` in the console: each resource's Lua memory, the time spent in it and the calls into it since the last
    /// resmon (or its start), heaviest first. (The idea of a resource monitor comes from Sawgrass and FiveM's resmon.)
    pub fn resmon(&self) -> Vec<String> {
        let mut rows: Vec<(String, usize, u64, u64)> = Self::all_luas(&self.vms)
            .into_iter()
            .map(|(name, lua)| {
                let (us, calls) = lua
                    .app_data_ref::<Budget>()
                    .map(|b| (b.spent_us.swap(0, Ordering::Relaxed), b.calls.swap(0, Ordering::Relaxed)))
                    .unwrap_or((0, 0));
                (name, lua.used_memory(), us, calls)
            })
            .collect();
        rows.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        let mut out = vec![format!("{:<24} {:>10} {:>10} {:>8}", "resource", "memory", "time", "calls")];
        for (name, mem, us, calls) in rows {
            out.push(format!("{name:<24} {:>8.1} KB {:>7.1} ms {calls:>8}", mem as f64 / 1024.0, us as f64 / 1000.0));
        }
        out
    }

    /// The resources' database in `path` (`vimp_sql`, beside server.cfg): `MySQL.*` and `exports.oxmysql` use it.
    pub fn set_db_path(&mut self, path: PathBuf) {
        self.host.lock().unwrap().db = Some(crate::db::Db::new(path));
    }

    /// Waits for the database's answers (tests).
    pub fn db_settle(&mut self) {
        let answers = self.host.lock().unwrap().db.as_mut().map(|d| d.wait(std::time::Duration::from_secs(10))).unwrap_or_default();
        self.deliver_db(answers);
    }

    /// The database's answers to the resources that asked (a stopped resource's are dropped).
    fn deliver_db(&mut self, answers: Vec<crate::db::Answer>) {
        for (id, res, result) in answers {
            let Some(lua) = Self::lua_of(&self.vms, &res) else { continue };
            let r = entered(&lua, || -> mlua::Result<()> {
                let f: Function = lua.globals().get("__vimp_db_reply")?;
                match result {
                    Ok(o) => f.call::<()>((id as i64, true, outcome_to_lua(&lua, o)?)),
                    Err(e) => f.call::<()>((id as i64, false, e)),
                }
            });
            if let Err(e) = r {
                self.print(format!("[{res}] error: {e}"));
            }
        }
    }

    /// Keeps server KVP in `dir` (`kvp` beside server.cfg). Without it, server KVP lasts until the server stops.
    pub fn set_kvp_dir(&mut self, dir: PathBuf) {
        self.host.lock().unwrap().kvp = Kvp::new(Some(dir));
    }

    /// FiveM: onResourceListRefresh, after `refresh` looked at the resources folder again.
    pub fn resource_list_refreshed(&mut self) {
        Self::dispatch(&self.host, &self.vms, "onResourceListRefresh", &[0x90], None, false, None);
    }

    /// Writes every changed KVP and waits for it, at most `limit` (the server quitting). False if it took longer.
    pub fn flush_kvp(&mut self, limit: std::time::Duration) -> bool {
        let mut h = self.host.lock().unwrap();
        let ok = h.kvp.flush_wait(limit);
        let errors = h.kvp.take_errors();
        h.out.extend(errors.into_iter().map(Out::Print));
        ok
    }

    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.host.lock().unwrap().out)
    }

    pub fn resource_names(&self) -> Vec<String> {
        self.vms.lock().unwrap().iter().map(|v| v.name.clone()).collect()
    }

    /// The commands the server scripts have registered (lower case).
    pub fn command_names(&self) -> Vec<String> {
        self.host.lock().unwrap().commands.keys().cloned().collect()
    }
}

/// The lines of a `chat:addMessage` argument list: a string, or a table with `args` (the author
/// first, when there is more than one). Colours and templates are left out.
fn chat_lines(lua: &Lua, packed: &[u8]) -> Vec<String> {
    let Ok(args) = luaval::unpack_args(lua, packed) else { return Vec::new() };
    let text = |v: Value| lua.coerce_string(v).ok().flatten().map(|s| s.to_string_lossy().to_string());
    let line = match args.into_iter().next() {
        Some(Value::Table(t)) => {
            let Ok(list) = t.get::<mlua::Table>("args") else { return Vec::new() };
            let mut words: Vec<String> = list.sequence_values::<Value>().filter_map(|v| v.ok().and_then(text)).collect();
            if words.len() > 1 {
                let author = words.remove(0);
                format!("{author}: {}", words.join(" "))
            } else {
                words.join(" ")
            }
        }
        Some(v) => text(v).unwrap_or_default(),
        None => return Vec::new(),
    };
    line.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect()
}

/// One string argument, packed as an argument list.
/// msgpack of [sender, {damageType = 3, hitGlobalId = target, hitGlobalIds = {target}, weaponDamage = damage,
/// weaponType = weapon, willKill = false}]: FiveM's weaponDamageEvent arguments, with the fields VI:MP has.
/// A Lua value as a database parameter: nil, booleans (1/0), numbers, strings (blobs when not UTF-8).
fn db_value(v: &Value) -> Result<crate::db::Value, String> {
    use crate::db::Value as V;
    Ok(match v {
        Value::Nil => V::Null,
        Value::Boolean(b) => V::Int(*b as i64),
        Value::Integer(i) => V::Int(*i),
        Value::Number(n) => V::Real(*n),
        Value::String(s) => match s.to_str() {
            Ok(t) => V::Text(t.to_string()),
            Err(_) => V::Blob(s.as_bytes().to_vec()),
        },
        Value::LightUserData(_) => V::Null,  // json.null
        other => return Err(format!("a {} as a query parameter (json.encode a table first)", other.type_name())),
    })
}

/// A query's parameters: in order (`?`), and by name.
type DbParams = (Vec<crate::db::Value>, Vec<(String, crate::db::Value)>);

/// A parameters table: its list part in order (`?`), its string keys by name (`@name`, `:name`).
fn db_params(v: &Value) -> Result<DbParams, String> {
    let mut list = Vec::new();
    let mut named = Vec::new();
    if let Value::Table(t) = v {
        for i in 1..=t.raw_len() {
            list.push(db_value(&t.raw_get::<Value>(i).map_err(|e| e.to_string())?)?);
        }
        for pair in t.pairs::<Value, Value>() {
            let (k, val) = pair.map_err(|e| e.to_string())?;
            if let Value::String(k) = k {
                named.push((k.to_string_lossy(), db_value(&val)?));
            }
        }
    }
    Ok((list, named))
}

/// The statements of a call: one, or (a transaction) a list of SQL strings sharing `params`, or of tables
/// `{ query = sql, values = params }` (also `parameters`, or `{ sql, params }`).
fn db_stmts(mode: crate::db::Mode, what: &Value, params: &Value) -> Result<Vec<crate::db::Stmt>, String> {
    use crate::db::Stmt;
    let stmt = |sql: String, p: &Value| -> Result<Stmt, String> {
        let (list, named) = db_params(p)?;
        Ok(Stmt { sql, list, named })
    };
    match (mode, what) {
        (crate::db::Mode::Transaction, Value::Table(t)) => {
            let mut out = Vec::new();
            for i in 1..=t.raw_len() {
                match t.raw_get::<Value>(i).map_err(|e| e.to_string())? {
                    Value::String(s) => out.push(stmt(s.to_string_lossy(), params)?),
                    Value::Table(q) => {
                        let sql: Option<String> = q.get("query").ok().flatten().or_else(|| q.raw_get(1).ok().flatten());
                        let p: Value = [q.get::<Value>("values"), q.get::<Value>("parameters"), q.raw_get::<Value>(2)]
                            .into_iter()
                            .filter_map(|v| v.ok())
                            .find(|v| !v.is_nil())
                            .unwrap_or(Value::Nil);
                        out.push(stmt(sql.ok_or("a transaction query with no SQL")?, &p)?);
                    }
                    _ => return Err("a transaction takes a list of queries".into()),
                }
            }
            Ok(out)
        }
        (_, Value::String(s)) => Ok(vec![stmt(s.to_string_lossy(), params)?]),
        _ => Err("a query must be a string".into()),
    }
}

fn db_lua(lua: &Lua, v: crate::db::Value) -> mlua::Result<Value> {
    use crate::db::Value as V;
    Ok(match v {
        V::Null => Value::Nil,
        V::Int(i) => Value::Integer(i),
        V::Real(r) => Value::Number(r),
        V::Text(t) => Value::String(lua.create_string(&t)?),
        V::Blob(b) => Value::String(lua.create_string(&b)?),
    })
}

fn db_row(lua: &Lua, row: crate::db::Row) -> mlua::Result<mlua::Table> {
    let t = lua.create_table()?;
    for (k, v) in row {
        t.set(k, db_lua(lua, v)?)?;
    }
    Ok(t)
}

/// A database answer as oxmysql gives it to Lua.
fn outcome_to_lua(lua: &Lua, o: crate::db::Outcome) -> mlua::Result<Value> {
    use crate::db::Outcome as O;
    Ok(match o {
        O::Rows(rows) => {
            let t = lua.create_table()?;
            for (i, r) in rows.into_iter().enumerate() {
                t.raw_set(i + 1, db_row(lua, r)?)?;
            }
            Value::Table(t)
        }
        O::Changed { affected, insert_id } => {
            let t = lua.create_table()?;
            t.set("affectedRows", affected as i64)?;
            t.set("insertId", insert_id)?;
            t.set("changedRows", affected as i64)?;
            Value::Table(t)
        }
        O::Row(Some(r)) => Value::Table(db_row(lua, r)?),
        O::Row(None) => Value::Nil,
        O::Scalar(v) => db_lua(lua, v)?,
        O::Insert(id) => Value::Integer(id),
        O::Affected(n) => Value::Integer(n as i64),
        O::Done(b) => Value::Boolean(b),
    })
}

/// msgpack, by hand: a positive integer.
fn mp_uint(v: u64, out: &mut Vec<u8>) {
    if v < 128 {
        out.push(v as u8);
    } else if v <= u16::MAX as u64 {
        out.push(0xcd);
        out.extend_from_slice(&(v as u16).to_be_bytes());
    } else if v <= u32::MAX as u64 {
        out.push(0xce);
        out.extend_from_slice(&(v as u32).to_be_bytes());
    } else {
        out.push(0xcf);
        out.extend_from_slice(&v.to_be_bytes());
    }
}

/// msgpack: a short string (under 32 bytes).
fn mp_str(s: &str, out: &mut Vec<u8>) {
    debug_assert!(s.len() < 32);
    out.push(0xa0 | s.len() as u8);
    out.extend_from_slice(s.as_bytes());
}

/// msgpack: a position as Lua's { x, y, z } array of floats.
fn mp_pos(p: [f32; 3], out: &mut Vec<u8>) {
    out.push(0x93);
    for c in p {
        out.push(0xcb);
        out.extend_from_slice(&(c as f64).to_be_bytes());
    }
}

/// baseevents:onPlayerKilled's arguments: the killer's id and what FiveM's baseevents tells of the kill.
fn killed_args(killer: u16, weapon: u64, killer_pos: [f32; 3]) -> Vec<u8> {
    let mut v = vec![0x92];
    mp_uint(killer as u64, &mut v);
    v.push(0x86);
    mp_str("weaponhash", &mut v);
    mp_uint(weapon, &mut v);
    mp_str("killertype", &mut v);
    mp_uint(1, &mut v);  // a player
    mp_str("killerinveh", &mut v);
    v.push(if weapon == 0 { 0xc3 } else { 0xc2 });  // no weapon: their car
    mp_str("killervehseat", &mut v);
    mp_uint(0, &mut v);
    mp_str("killervehname", &mut v);
    mp_str("", &mut v);
    mp_str("killerpos", &mut v);
    mp_pos(killer_pos, &mut v);
    v
}

/// baseevents:onPlayerDied's arguments: killer type -1 (no player) and where the victim died.
fn died_args(pos: [f32; 3]) -> Vec<u8> {
    let mut v = vec![0x92, 0xff];
    mp_pos(pos, &mut v);
    v
}

fn weapon_damage_args(from: u16, target: u16, damage: u16, weapon: u64) -> Vec<u8> {
    fn uint(v: u64, out: &mut Vec<u8>) {
        if v < 128 {
            out.push(v as u8);
        } else if v <= u16::MAX as u64 {
            out.push(0xcd);
            out.extend_from_slice(&(v as u16).to_be_bytes());
        } else if v <= u32::MAX as u64 {
            out.push(0xce);
            out.extend_from_slice(&(v as u32).to_be_bytes());
        } else {
            out.push(0xcf);
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
    fn key(k: &str, out: &mut Vec<u8>) {
        out.push(0xa0 | k.len() as u8);
        out.extend_from_slice(k.as_bytes());
    }
    let mut v = vec![0x92];
    uint(from as u64, &mut v);
    v.push(0x86);
    key("damageType", &mut v);
    uint(3, &mut v);
    key("hitGlobalId", &mut v);
    uint(target as u64, &mut v);
    key("hitGlobalIds", &mut v);
    v.push(0x91);
    uint(target as u64, &mut v);
    key("weaponDamage", &mut v);
    uint(damage as u64, &mut v);
    key("weaponType", &mut v);
    uint(weapon, &mut v);
    key("willKill", &mut v);
    v.push(0xc2);
    v
}

fn luaval_args(s: &str) -> Vec<u8> {
    let mut v = vec![0x91];
    let b = s.as_bytes();
    if b.len() < 32 {
        v.push(0xa0 | b.len() as u8);
    } else {
        v.push(0xda);
        v.extend_from_slice(&(b.len() as u16).to_be_bytes());
    }
    v.extend_from_slice(b);
    v
}

fn luaval_two_u16(a: u16, b: u16) -> Vec<u8> {
    let mut v = vec![0x92, 0xcd];
    v.extend_from_slice(&a.to_be_bytes());
    v.push(0xcd);
    v.extend_from_slice(&b.to_be_bytes());
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::parse_manifest;

    fn res(root: &std::path::Path, name: &str, files: &[(&str, &str)]) -> Resource {
        let dir = root.join(name);
        for (p, s) in files {
            let f = dir.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, s).unwrap();
        }
        let m = std::fs::read_to_string(dir.join("fxmanifest.lua")).unwrap();
        Resource { name: name.into(), dir, manifest: parse_manifest(&m) }
    }

    fn prints(rt: &mut Runtime) -> Vec<String> {
        rt.take_out()
            .into_iter()
            .filter_map(|o| if let Out::Print(s) = o { Some(s) } else { None })
            .collect()
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-script-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn chat_add_message_from_a_script_reaches_the_chat() {
        let root = tmp("chat");
        let r = res(
            &root,
            "talk",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 'server.lua'\n"),
                (
                    "server.lua",
                    r#"
                    TriggerClientEvent('chat:addMessage', -1, { color = { 1, 2, 3 }, args = { 'server', 'hi', 5 } })
                    TriggerClientEvent('chat:addMessage', 7, 'just text')
                    TriggerClientEvent('chat:addMessage', 7, { args = { "one\ntwo" } })
                    TriggerClientEvent('chat:addMessage', 7, { color = { 1, 2, 3 } })
                    "#,
                ),
            ],
        );
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        rt.tick();
        let said: Vec<(i32, String)> = rt
            .take_out()
            .into_iter()
            .filter_map(|o| if let Out::Chat { target, line } = o { Some((target, line)) } else { None })
            .collect();
        let want = [(-1, "server: hi 5"), (7, "just text"), (7, "one"), (7, "two")];
        assert_eq!(said, want.map(|(t, l)| (t, l.to_string())));
    }

    #[test]
    fn the_watchdog_stops_runaway_scripts_and_the_server_goes_on() {
        let root = tmp("watchdog");
        let spin = res(
            &root,
            "spin",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                (
                    "s.lua",
                    r#"
                    RegisterNetEvent('spin', function() while true do end end)
                    RegisterNetEvent('swallow', function()
                        while true do pcall(function() while true do end end) end
                    end)
                    RegisterNetEvent('hog', function()
                        local t = {}
                        for i = 1, 1e9 do t[i] = string.rep('x', 4096) .. i end
                    end)
                    RegisterNetEvent('ping', function() print('pong') end)
                    exports('forever', function() while true do end end)
                    CreateThread(function()
                        -- Long, but it waits between pieces: never stopped.
                        for _ = 1, 4 do
                            for _ = 1, 300000 do end
                            Wait(0)
                        end
                        print('patient thread done')
                        Wait(0)
                        while true do end
                    end)
                    "#,
                ),
            ],
        );
        let caller = res(
            &root,
            "caller",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                (
                    "s.lua",
                    r#"
                    RegisterNetEvent('call', function()
                        local ok, err = pcall(function() return exports.spin:forever() end)
                        print('export ok=' .. tostring(ok) .. ' ' .. tostring(err):sub(1, 60))
                    end)
                    "#,
                ),
            ],
        );
        let convars = HashMap::from([
            ("vimp_script_instruction_limit".to_string(), ("1000000".to_string(), false)),
            ("vimp_script_memory_mb".to_string(), ("16".to_string(), false)),
        ]);
        let mut rt = Runtime::new(convars);
        rt.start(&spin).unwrap();
        rt.start(&caller).unwrap();
        prints(&mut rt);
        let stopped = |p: &[String]| p.iter().any(|l| l.contains("without a Wait"));

        rt.net_event(1, "spin", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(stopped(&p), "an endless handler is stopped: {p:#?}");

        rt.net_event(1, "swallow", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(stopped(&p), "a pcall in a loop does not swallow it: {p:#?}");

        rt.net_event(1, "hog", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("memory")), "the memory cap holds: {p:#?}");

        rt.net_event(1, "call", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("export ok=false")), "an endless export fails for its caller: {p:#?}");

        // The thread waits between pieces, then spins: the patient part ends, the spin is stopped.
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            rt.tick();
        }
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("patient thread done")), "{p:#?}");
        assert!(stopped(&p), "an endless thread is stopped: {p:#?}");

        // And the resource still answers.
        rt.net_event(1, "ping", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("pong")), "{p:#?}");
    }

    #[test]
    fn server_kvp_is_kept_across_restarts_and_found_by_prefix() {
        let root = tmp("kvp");
        let r = res(
            &root,
            "bank",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                (
                    "s.lua",
                    r#"
                    RegisterNetEvent('save', function()
                        SetResourceKvp('money:ana', 'lots')
                        SetResourceKvpInt('money:eva', 42.9)
                        SetResourceKvpFloat('rate', 1.5)
                        SetResourceKvp('other', 'x')
                        DeleteResourceKvp('other')
                    end)
                    RegisterNetEvent('load', function()
                        local found = {}
                        local h = StartFindKvp('money:')
                        repeat
                            local k = FindKvp(h)
                            if k then found[#found + 1] = k end
                        until not k
                        EndFindKvp(h)
                        print(('kvp %s %d %.1f %s [%s]'):format(GetResourceKvpString('money:ana'), GetResourceKvpInt('money:eva'),
                            GetResourceKvpFloat('rate'), tostring(GetResourceKvpString('other')), table.concat(found, ',')))
                    end)
                    RegisterNetEvent('huge', function()
                        local ok, err = pcall(SetResourceKvp, 'huge', string.rep('x', 2 * 1024 * 1024))
                        print('huge ok=' .. tostring(ok))
                    end)
                    "#,
                ),
            ],
        );
        let dir = root.join("kvp");
        let mut rt = Runtime::new(HashMap::new());
        rt.set_kvp_dir(dir.clone());
        rt.start(&r).unwrap();
        rt.net_event(1, "save", &luaval_args(""));
        rt.net_event(1, "huge", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("huge ok=false")), "{p:#?}");
        assert!(rt.flush_kvp(std::time::Duration::from_secs(5)));
        assert!(dir.join("bank.json").exists());
        drop(rt);

        let mut rt = Runtime::new(HashMap::new());
        rt.set_kvp_dir(dir);
        rt.start(&r).unwrap();
        rt.net_event(1, "load", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("kvp lots 42 1.5 nil [money:ana,money:eva]")), "{p:#?}");
    }

    #[test]
    fn deaths_reach_the_scripts_as_baseevents() {
        let root = tmp("baseevents");
        let r = res(
            &root,
            "killfeed",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                (
                    "s.lua",
                    r#"
                    RegisterNetEvent('baseevents:onPlayerKilled', function(killer, d)
                        print(('killed %s by %s weapon %s inveh %s at %.1f,%.1f,%.1f type %s'):format(source, killer, d.weaponhash,
                            tostring(d.killerinveh), d.killerpos[1], d.killerpos[2], d.killerpos[3], d.killertype))
                    end)
                    RegisterNetEvent('baseevents:onPlayerDied', function(ktype, at)
                        print(('died %s type %s at %.1f,%.1f,%.1f'):format(source, ktype, at[1], at[2], at[3]))
                    end)
                    "#,
                ),
            ],
        );
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        prints(&mut rt);
        rt.player_died(5, Some(3), 0x1B06_D571, Some([1.0, 2.0, 3.0]), Some([10.5, -2.0, 30.0]));
        rt.player_died(5, Some(3), 0, None, Some([0.0, 0.0, 0.0]));
        rt.player_died(6, None, 0, Some([-1.5, 2.5, 7.0]), None);
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("killed 5 by 3 weapon 453432689 inveh false at 10.5,-2.0,30.0 type 1")), "{p:#?}");
        assert!(p.iter().any(|l| l.contains("killed 5 by 3 weapon 0 inveh true")), "run over: {p:#?}");
        assert!(p.iter().any(|l| l.contains("died 6 type -1 at -1.5,2.5,7.0")), "{p:#?}");

        // Off by convar, and while a resource named baseevents runs.
        let off = HashMap::from([("vimp_baseevents".to_string(), ("0".to_string(), false))]);
        let mut rt = Runtime::new(off);
        rt.start(&r).unwrap();
        prints(&mut rt);
        rt.player_died(6, None, 0, Some([0.0; 3]), None);
        assert!(!prints(&mut rt).iter().any(|l| l.contains("died")));
        let be = res(&root, "baseevents", &[("fxmanifest.lua", "fx_version 'cerulean'\n")]);
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        rt.start(&be).unwrap();
        prints(&mut rt);
        rt.player_died(6, None, 0, Some([0.0; 3]), None);
        assert!(!prints(&mut rt).iter().any(|l| l.contains("died")));
    }

    #[test]
    fn the_server_sets_what_it_knows_of_a_player_in_its_state_bag() {
        let root = tmp("pvpstate");
        let r = res(
            &root,
            "hud",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                (
                    "s.lua",
                    "AddStateBagChangeHandler('pvpPassive', nil, function(bag, key, value) print(bag .. ' ' .. key .. ' ' .. tostring(value) .. ' team ' .. tostring(Player(5).state.pvpTeam)) end)\n",
                ),
            ],
        );
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        prints(&mut rt);
        rt.set_player_state(5, "pvpTeam", vec![3]);
        rt.set_player_state(5, "pvpPassive", vec![0xc3]);
        rt.tick();
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("player:5 pvpPassive true team 3")), "{p:#?}");
        assert!(rt.replicated_state().iter().any(|(b, k, v)| b == "player:5" && k == "pvpPassive" && v == &[0xc3]));
    }

    #[test]
    fn resources_use_the_database_as_they_use_oxmysql() {
        let root = tmp("oxmysql");
        let r = res(
            &root,
            "bank",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_scripts { '@oxmysql/lib/MySQL.lua', 's.lua' }\n"),
                (
                    "s.lua",
                    r#"
                    CreateThread(function()
                        MySQL.query.await('CREATE TABLE users (id INTEGER PRIMARY KEY, identifier TEXT, money INTEGER)')
                        local id = MySQL.insert.await('INSERT INTO users (identifier, money) VALUES (?, ?)', { 'license:ana', 100 })
                        MySQL.insert.await('INSERT INTO users (identifier, money) VALUES (@id, @money)', { ['@id'] = 'license:eva', ['@money'] = 7 })
                        local changed = MySQL.update.await('UPDATE users SET money = money + ? WHERE identifier = ?', { 50, 'license:ana' })
                        local money = MySQL.scalar.await('SELECT money FROM users WHERE id = ?', { id })
                        local row = MySQL.single.await('SELECT identifier, money FROM users WHERE money < 10')
                        local all = MySQL.query.await('SELECT * FROM users ORDER BY id')
                        print(('db id=%s changed=%s money=%s single=%s/%s rows=%d'):format(id, changed, money, row.identifier, row.money, #all))
                        local ok = MySQL.transaction.await({ { query = 'UPDATE users SET money = 0 WHERE id = ?', values = { 1 } }, 'INSERT INTO nope VALUES (1)' })
                        print('transaction ' .. tostring(ok) .. ' money ' .. MySQL.scalar.await('SELECT money FROM users WHERE id = 1'))
                    end)
                    RegisterNetEvent('legacy', function()
                        exports.oxmysql:scalar('SELECT COUNT(*) FROM users', {}, function(n) print('exports count ' .. n) end)
                        MySQL.Async.fetchAll('SELECT identifier FROM users WHERE id = @id', { ['@id'] = 2 }, function(rows) print('async ' .. rows[1].identifier) end)
                        MySQL.query('SELEC broken', function(r) print('broken gave ' .. tostring(r)) end)
                        MySQL.transaction({ 'INSERT INTO nope VALUES (1)' }, function(ok) print('callback transaction ' .. tostring(ok)) end)
                    end)
                    "#,
                ),
            ],
        );
        let mut rt = Runtime::new(HashMap::new());
        rt.set_db_path(":memory:".into());
        rt.start(&r).unwrap();
        // Each await is a round trip to the database thread: settle, then wake the thread, a few times.
        for _ in 0..20 {
            rt.db_settle();
            rt.tick();
        }
        let p = prints(&mut rt);
        assert!(!p.iter().any(|l| l.contains("MySQL.lua")), "the library line is skipped: {p:#?}");
        assert!(p.iter().any(|l| l.contains("db id=1 changed=1 money=150 single=license:eva/7 rows=2")), "{p:#?}");
        assert!(p.iter().any(|l| l.contains("transaction") && l.contains("money 150")), "a failed transaction changes nothing: {p:#?}");
        rt.net_event(1, "legacy", &luaval_args(""));
        for _ in 0..5 {
            rt.db_settle();
            rt.tick();
        }
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("exports count 2")), "{p:#?}");
        assert!(p.iter().any(|l| l.contains("async license:eva")), "{p:#?}");
        assert!(p.iter().any(|l| l.contains("[oxmysql]") && l.contains("syntax")), "an error is printed: {p:#?}");
        assert!(p.iter().any(|l| l.contains("broken gave nil")), "{p:#?}");
        assert!(p.iter().any(|l| l.contains("callback transaction false")), "{p:#?}");
    }

    #[test]
    fn resmon_shows_each_resources_memory_and_time() {
        let root = tmp("resmon");
        let heavy = res(&root, "heavy", &[("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"), ("s.lua", "big = {}\nfor i = 1, 200000 do big[i] = i end\nRegisterNetEvent('work', function() local x = 0 for i = 1, 2000000 do x = x + i end end)\n")]);
        let light = res(&root, "light", &[("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"), ("s.lua", "-- nothing\n")]);
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&heavy).unwrap();
        rt.start(&light).unwrap();
        rt.net_event(1, "work", &luaval_args(""));
        let lines = rt.resmon();
        assert!(lines[0].starts_with("resource"), "{lines:#?}");
        assert!(lines[1].starts_with("heavy"), "the heaviest first: {lines:#?}");
        assert!(lines.iter().any(|l| l.starts_with("light")));
        // The time counts since the last resmon.
        let again = rt.resmon();
        assert!(again[1].contains(" 0.0 ms") || again[2].contains(" 0.0 ms"), "{again:#?}");
    }

    #[test]
    fn scripts_know_who_drives_an_entity_and_its_type() {
        let root = tmp("owner");
        let r = res(&root, "own", &[("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"), ("s.lua", "RegisterNetEvent('ask', function() print(('owners %d %d %d types %d %d %d'):format(NetworkGetEntityOwner(10), NetworkGetEntityOwner(11), NetworkGetEntityOwner(99), GetEntityType(3), GetEntityType(10), GetEntityType(99))) end)\n")]);
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        rt.sync_entities(vec![
            EntityView { net: 3, kind: 1, owner: 3, bucket: 0, pos: None },
            EntityView { net: 10, kind: 2, owner: 3, bucket: 0, pos: None },
            EntityView { net: 11, kind: 2, owner: 0, bucket: 0, pos: None },
        ]);
        prints(&mut rt);
        rt.net_event(1, "ask", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("owners 3 -1 -1 types 1 2 0")), "{p:#?}");
    }

    #[test]
    fn a_signed_key_is_an_identifier_and_an_ace_principal() {
        let root = tmp("vimpkey");
        let r = res(&root, "ids", &[("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"), ("s.lua", "RegisterNetEvent('ids', function() print('ids ' .. table.concat(GetPlayerIdentifiers(source), ' ') .. ' admin ' .. tostring(IsPlayerAceAllowed(source, 'command.ban'))) end)\n")]);
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        rt.player_joined(4, "Ana", "10.0.0.4:1", Some("aa"));
        rt.set_player_key(4, Some("0123456789abcdef0123456789abcdef01234567".into()));
        assert!(rt.command("add_ace identifier.vimpkey:0123456789abcdef0123456789abcdef01234567 command.ban allow", 0));
        prints(&mut rt);
        rt.net_event(4, "ids", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("vimpkey:0123456789abcdef0123456789abcdef01234567") && l.contains("admin true")), "{p:#?}");
    }

    #[test]
    fn server_scripts_make_vehicles_and_their_resource_takes_them_away() {
        let root = tmp("mkveh");
        let r = res(&root, "cars", &[("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"), ("s.lua", "local a = CreateVehicle('adder', 1.0, 2.0, 3.0, 90.0)\nlocal b = CreateVehicle(0x32EDCFD0174003E8, vector3(4.0, 5.0, 6.0), 0.0)\nprint('made ' .. a .. ' ' .. b .. ' key ' .. string.format('%x', GetModelKey('a_m_m_aa_bigshot_beachpop_mixed_high_00')))\nRegisterNetEvent('rm', function() DeleteEntity(a) end)\n")]);
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        let out = rt.take_out();
        let made: Vec<(u16, u64, [f32; 3])> = out.iter().filter_map(|o| if let Out::CreateVehicle { net, model, pos, .. } = o { Some((*net, *model, *pos)) } else { None }).collect();
        assert_eq!(made.len(), 2);
        assert!(made.iter().all(|m| m.0 >= crate::SCRIPT_ID_FIRST));
        assert_eq!(made[0].1, vimp_proto::model::model_key("adder"));
        assert_eq!((made[1].1, made[1].2), (0x32ED_CFD0_1740_03E8, [4.0, 5.0, 6.0]));
        assert!(out.iter().any(|o| matches!(o, Out::Print(p) if p.contains(&format!("made {} {}", made[0].0, made[1].0)) && p.contains("key 32edcfd0174003e8"))), "{out:?}");
        rt.net_event(1, "rm", &luaval_args(""));
        assert!(rt.take_out().iter().any(|o| matches!(o, Out::DeleteEntity { net } if *net == made[0].0)));
        rt.stop("cars");
        let gone: Vec<u16> = rt.take_out().iter().filter_map(|o| if let Out::DeleteEntity { net } = o { Some(*net) } else { None }).collect();
        assert_eq!(gone, vec![made[1].0], "what is left goes with the resource");
    }

    #[test]
    fn server_scripts_make_people_and_objects() {
        let root = tmp("mkped");
        let r = res(&root, "npcs", &[("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"), ("s.lua", "local p = CreatePed(4, 'a_m_m_aa_bigshot_beachpop_mixed_high_00', vector3(1.0, 2.0, 3.0), 45.0)\nlocal o = CreateObject('prop_bench_01a', 7.0, 8.0, 9.0, true, true, false)\nRegisterNetEvent('rm', function() DeletePed(p) end)\n")]);
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        let out = rt.take_out();
        let made: Vec<(u16, [f32; 3], f32, u8)> =
            out.iter().filter_map(|o| if let Out::CreateVehicle { net, pos, heading, kind, .. } = o { Some((*net, *pos, *heading, *kind)) } else { None }).collect();
        assert_eq!(made.len(), 2, "{out:?}");
        assert_eq!((made[0].1, made[0].2, made[0].3), ([1.0, 2.0, 3.0], 45.0, vimp_proto::ENTITY_PED));
        assert_eq!((made[1].1, made[1].3), ([7.0, 8.0, 9.0], vimp_proto::ENTITY_OBJECT), "CreateObject");
        rt.net_event(1, "rm", &luaval_args(""));
        assert!(rt.take_out().iter().any(|o| matches!(o, Out::DeleteEntity { net } if *net == made[0].0)));
    }

    #[test]
    fn the_watchdog_can_be_turned_off() {
        let root = tmp("watchdog-off");
        let r = res(
            &root,
            "long",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                ("s.lua", "RegisterNetEvent('go', function() for _ = 1, 3000000 do end print('finished') end)\n"),
            ],
        );
        let convars = HashMap::from([("vimp_script_instruction_limit".to_string(), ("0".to_string(), false))]);
        let mut rt = Runtime::new(convars);
        rt.start(&r).unwrap();
        prints(&mut rt);
        rt.net_event(1, "go", &luaval_args(""));
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("finished")), "{p:#?}");
    }

    #[test]
    fn weapon_damage_event_sees_the_hit_and_can_cancel_it() {
        let root = tmp("wd");
        let r = res(
            &root,
            "guard",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                (
                    "s.lua",
                    r#"
                    AddEventHandler('weaponDamageEvent', function(sender, data)
                        print(('hit by %s (source %s) on %s for %s with %s, kill %s, ids %s'):format(sender, source, data.hitGlobalId,
                            data.weaponDamage, data.weaponType, tostring(data.willKill), #data.hitGlobalIds))
                        if data.weaponDamage > 100 then CancelEvent() end
                    end)
                    "#,
                ),
            ],
        );
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        prints(&mut rt);
        assert!(!rt.weapon_damage_event(3, 5, 40, 0x1B06_D571), "a handler that does not cancel");
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("hit by 3 (source 3) on 5 for 40 with 453432689, kill false, ids 1")), "{p:#?}");
        assert!(rt.weapon_damage_event(3, 5, 120, 0), "cancelled by the handler");
        assert!(!rt.weapon_damage_event(3, 5, 10, 0xFFFF_FFFF_0000_0001), "the next one is not");
        let p = prints(&mut rt);
        assert!(p.iter().any(|l| l.contains("for 10 with")), "{p:#?}");
    }

    #[test]
    fn events_threads_exports_state_and_commands() {
        let root = tmp("a");
        let a = res(
            &root,
            "a",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 'server.lua'\n"),
                (
                    "server.lua",
                    r#"
                    exports('sum', function(x, y) return x + y, GetInvokingResource() end)
                    exports('call', function(cb) return cb(20) end)
                    RegisterNetEvent('a:hi', function(v, t)
                        print(('net from %s: %s %s %s'):format(source, tostring(v), t.k, #(v - vector3(0, 0, 0)) ))
                        TriggerClientEvent('a:back', source, 'ok', { 1, 2, 3 })
                        TriggerLatentClientEvent('a:slow', source, 5000, 'ok')
                    end)
                    AddEventHandler('local:only', function() print('local ran, source ' .. tostring(source)) end)
                    AddEventHandler('playerJoining', function() print('joining ' .. source .. ' ' .. GetPlayerName(source)) end)
                    CreateThread(function()
                        Wait(100)
                        print('after wait, convar ' .. GetConvar('x', 'none') .. ' ' .. GetConvarInt('n', 0))
                    end)
                    RegisterCommand('hello', function(src, args, raw) print('cmd ' .. src .. ' ' .. args[1] .. ' ' .. raw) end, false)
                    AddStateBagChangeHandler('radio', nil, function(bag, key, value) print('state ' .. bag .. ' ' .. key .. ' ' .. tostring(value)) end)
                    "#,
                ),
            ],
        );
        let b = res(
            &root,
            "b",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_scripts { 'b.lua', 'mute.js' }\n"),
                ("mute.js", "RegisterCommand('x', () => {})"),
                (
                    "b.lua",
                    r#"
                    local s, inv = exports.a:sum(2, 3)
                    print('sum ' .. s .. ' from ' .. tostring(inv))
                    print('callback ' .. exports['a']:call(function(x) return x * 2 end))
                    TriggerEvent('local:only')
                    local p = Player(7).state
                    p:set('radio', 30, true)
                    p.proximity = { index = 2, distance = 7.0 }
                    print('read back ' .. p.radio .. ' ' .. p.proximity.distance .. ' ' .. tostring(p.nothing))
                    print(json.encode({ a = 1, b = { 1, 2 } }), json.decode('{"x":[1,2,{"y":true}]}').x[3].y)
                    print(GetHashKey('adder'), `adder`, '`not`')
                    "#,
                ),
            ],
        );
        let mut conv = HashMap::new();
        conv.insert("x".to_string(), ("yes".to_string(), true));
        conv.insert("n".to_string(), ("42".to_string(), false));
        let mut rt = Runtime::new(conv);
        rt.start(&a).unwrap();
        rt.start(&b).unwrap();
        rt.player_joined(7, "Ana", "127.0.0.1:1", Some("00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff"));
        let ev = {
            let lua = Lua::new();
            luaval::install(&lua).unwrap();
            lua.load(PRELUDE_TEST_VEC).exec().unwrap();
            let v: mlua::LuaString = lua.load("return msgpack.pack_args(vector3(3, 4, 0), { k = 'v' })").eval().unwrap();
            v.as_bytes().to_vec()
        };
        rt.net_event(7, "a:hi", &ev);
        rt.net_event(7, "local:only", &luaval_args("x")); // not a net event: ignored
        assert!(rt.command("hello world", 0));
        assert!(!rt.command("nobody", 0));
        let out = rt.take_out();
        let p: Vec<String> = out.iter().filter_map(|o| if let Out::Print(s) = o { Some(s.clone()) } else { None }).collect();
        let has = |s: &str| p.iter().any(|x| x.contains(s));
        assert!(has("[b] sum 5 from b"), "{p:#?}");
        assert!(has("[b] callback 40"), "{p:#?}");
        assert!(has("[a] local ran, source nil"), "{p:#?}");
        assert!(has("[a] state player:7 radio 30"), "{p:#?}");
        assert!(has("[b] read back 30 7.0 nil"), "{p:#?}");
        assert!(has(r#"{"x":[1,2,{"y":true}]}"#) == false);
        assert!(has("true"), "{p:#?}");
        assert!(has("JS scripts are not supported"), "{p:#?}");
        assert!(has("[a] joining 7 Ana"), "{p:#?}");
        assert!(has("[a] net from 7: vec3(3.000000, 4.000000, 0.000000) v 5.0"), "{p:#?}");
        assert!(has("[a] cmd 0 world hello world"), "{p:#?}");
        assert!(!p.iter().any(|x| x.contains("local ran") && x.contains("source 7")), "{p:#?}");
        assert!(out.iter().any(|o| matches!(o, Out::ClientEvent { target: 7, name, .. } if name == "a:back")));
        assert!(out.iter().any(|o| matches!(o, Out::LatentClientEvent { target: 7, name, rate: 5000, .. } if name == "a:slow")));
        assert!(out.iter().any(|o| matches!(o, Out::State { bag, key, .. } if bag == "player:7" && key == "radio")));
        // The thread waits 100 ms.
        rt.tick();
        assert!(!prints(&mut rt).iter().any(|s| s.contains("after wait")));
        std::thread::sleep(std::time::Duration::from_millis(120));
        rt.tick();
        assert!(prints(&mut rt).iter().any(|s| s.contains("[a] after wait, convar yes 42")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compat_layer_ace_exports_as_events_metadata_and_state() {
        let root = tmp("compat");
        let a = res(
            &root,
            "bridge",
            &[
                (
                    "fxmanifest.lua",
                    "fx_version 'cerulean'\ngame 'gta5'\nauthor 'me'\nserver_scripts { 'server.lua' }\nserver_export 'Greet'\n",
                ),
                (
                    "server.lua",
                    r#"
                    -- A bridge: answers another resource's export through FiveM's export event.
                    AddEventHandler('__cfx_export_es_extended_getSharedObject', function(setCB)
                        setCB(function(x) return 'ESX', x end)
                    end)
                    function Greet(n) return 'hello ' .. n end
                    exports('double', function(x) return x * 2 end)
                    RegisterCommand('kick', function(src, args) print('kick by ' .. src .. ' of ' .. tostring(args[1])) end, true)
                    RegisterCommand('hello', function(src) print('hello from ' .. src) end, false)
                    AddEventHandler('compra', function() CancelEvent() end)
                    AddConvarChangeListener('voice_*', function(name) print('convar changed ' .. name .. ' = ' .. GetConvar(name, '')) end)
                    "#,
                ),
            ],
        );
        let b = res(
            &root,
            "consumer",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 'b.lua'\n"),
                (
                    "b.lua",
                    r#"
                    print('bridge', exports.es_extended:getSharedObject(5))
                    print('manifest export', exports.bridge:Greet('ana'), exports['bridge']:double(4))
                    local got
                    TriggerEvent('__cfx_export_bridge_double', function(f) got = f end)
                    print('by event', got(21))
                    print('missing', pcall(function() return exports.bridge:nothing() end))
                    print('meta', GetNumResourceMetadata('bridge', 'server_script'), GetResourceMetadata('bridge', 'server_script', 0),
                        GetResourceMetadata('bridge', 'author', 0), GetResourceMetadata('bridge', 'game', 0), GetResourceMetadata('bridge', 'nothing', 0))
                    TriggerEvent('compra')
                    print('canceled', WasEventCanceled())
                    TriggerEvent('otra')
                    print('canceled after', WasEventCanceled())
                    local t = SetTimeout(10, function() print('timer must not run') end)
                    ClearTimeout(t)
                    SetTimeout(10, function() print('timer ran') end)
                    local st = Player(7).state
                    st:set('local_only', 1)
                    st:set('shared', 2, true)
                    st.direct = 3
                    print('state', st.local_only, st.shared, st.direct, StateBagHasKey('player:7', 'shared'), GetStateBagValue('player:7', 'direct'),
                        table.concat(GetStateBagKeys('player:7'), ','))
                    print('same object', Player(Player(7)).state.shared)
                    -- CfxLua: FiveM's syntax, and vectors under its names.
                    local n = 1
                    n += 2 /* a C comment */
                    local cfg = { zone = { radius = 5 } }
                    local zone, none in cfg
                    local v = vec3(3.0, 4.0, 0.0)
                    print('cfxlua', n, cfg?.zone?.radius, cfg?.other?.radius, zone.radius, none, `adder` == GetHashKey('adder'), #v, v.x + v.y, type(v))
                    local back, q = table.unpack(msgpack.unpack(msgpack.pack({ v, quat(1.0, 0.0, 0.0, 0.0), vector2(1.0, 2.0) })))
                    print('vectors', type(back), back == v, back.xy == vector2(3.0, 4.0), type(q), q.w, json.encode({ p = v }), type(GetEntityCoords(7)))
                    SetConvarReplicated('voice_x', 'yes')
                    SetConvar('other_thing', '1')
                    RegisterCommand('acl', function(src)
                        print('acl', src, IsPlayerAceAllowed(src, 'command.kick'), IsPlayerAceAllowed(src, 'vip.sala'), IsAceAllowed('vip.sala'),
                            IsPrincipalAceAllowed('group.admin', 'command.kick'), GetPlayerIdentifierByType(src, 'vimp'), DoesPlayerExist(src), DoesPlayerExist(99))
                        print('ids', GetPlayerIdentifierByType(src, 'license'), GetPlayerIdentifier(src, 0), GetNumPlayerIdentifiers(src), GetGameName(), IsVimp())
                    end, false)
                    local n = 0
                    for _, c in ipairs(GetRegisteredCommands()) do if c.resource == 'bridge' then n = n + 1 end end
                    print('commands of bridge', n)
                    ExecuteCommand('kick from-resource')
                    "#,
                ),
            ],
        );
        let mut rt = Runtime::new(HashMap::new());
        // As server.cfg would: before the resources start.
        assert!(rt.command("add_ace group.admin command allow", 0));
        assert!(rt.command("add_ace group.admin vip allow", 0));
        assert!(rt.command("add_principal identifier.vimp:Ana group.admin", 0));
        rt.start(&a).unwrap();
        rt.start(&b).unwrap();
        rt.player_joined(7, "Ana", "127.0.0.1:1", Some("00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff"));
        rt.player_joined(8, "Eva", "127.0.0.1:2", None);
        assert!(rt.command("kick eva", 0)); // the console may
        assert!(rt.command("kick eva", 7)); // Ana is an admin
        assert!(rt.command("kick ana", 8)); // Eva is not: known command, denied
        assert!(rt.command("hello", 8)); // not restricted
        let acl7 = rt.command("acl", 7);
        if !acl7 {
            panic!("{:#?}", rt.take_out());
        }
        assert!(rt.command("acl", 8));
        assert!(rt.command("test_ace identifier.vimp:Eva command.kick", 0));
        assert!(rt.command("add_ace x y allow", 8)); // a player without the right cannot change the lists
        assert!(rt.command("test_ace x y", 0));
        std::thread::sleep(std::time::Duration::from_millis(30));
        rt.tick();
        let out = rt.take_out();
        let p: Vec<String> = out.iter().filter_map(|o| if let Out::Print(s) = o { Some(s.clone()) } else { None }).collect();
        let has = |s: &str| p.iter().any(|x| x.contains(s));
        assert!(has("[consumer] bridge ESX 5"), "{p:#?}");
        assert!(has("[consumer] manifest export hello ana 8"), "{p:#?}");
        assert!(has("[consumer] by event 42"), "{p:#?}");
        assert!(has("[consumer] missing false") && has("No such export nothing in resource bridge"), "{p:#?}");
        assert!(has("[consumer] meta 1 server.lua me gta5 nil"), "{p:#?}");
        assert!(has("[consumer] canceled true"), "{p:#?}");
        assert!(has("[consumer] canceled after false"), "{p:#?}");
        assert!(has("[consumer] timer ran") && !has("timer must not run"), "{p:#?}");
        assert!(has("[consumer] state 1 2 3 true 3 direct,local_only,shared"), "{p:#?}");
        assert!(has("[consumer] same object 2"), "{p:#?}");
        assert!(has("[consumer] cfxlua 3 5 nil 5 nil true 5.0 7.0 vector3"), "{p:#?}");
        assert!(has(r#"[consumer] vectors vector3 true true quat 1.0 {"p":{"x":3,"y":4,"z":0}} vector3"#), "{p:#?}");
        assert!(has("[consumer] ids license:00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff license:00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff 4 fivem true"), "{p:#?}");
        assert!(has("[consumer] ids nil vimp:Eva 2 fivem true"), "{p:#?}");
        assert!(has("[bridge] convar changed voice_x = yes") && !has("convar changed other_thing"), "{p:#?}");
        assert!(has("[consumer] commands of bridge 2"), "{p:#?}");
        // A resource's ExecuteCommand runs as the resource: it may not use another's restricted command.
        assert!(!has("kick by 0 of from-resource"), "{p:#?}");
        assert!(has("[bridge] kick by 0 of eva"), "{p:#?}");
        assert!(has("[bridge] kick by 7 of eva"), "{p:#?}");
        assert!(!has("kick by 8"), "{p:#?}");
        assert!(has("Access denied for command kick."), "{p:#?}");
        assert!(has("[bridge] hello from 8"), "{p:#?}");
        assert!(has("[consumer] acl 7 true true true true vimp:Ana true false"), "{p:#?}");
        assert!(has("[consumer] acl 8 false false false true vimp:Eva true false"), "{p:#?}");
        assert!(has("identifier.vimp:Eva -> command.kick = false"), "{p:#?}");
        assert!(has("Access denied for command add_ace.") && has("x -> y = false"), "{p:#?}");
        // Only what was set as replicated goes to the clients: `shared` and, on the server, `direct`.
        let sent: Vec<&str> = out.iter().filter_map(|o| if let Out::State { key, .. } = o { Some(key.as_str()) } else { None }).collect();
        assert_eq!(sent, vec!["shared", "direct"]);
        assert!(out.iter().any(|o| matches!(o, Out::Convar { name, .. } if name == "voice_x")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn kick_and_ban_need_their_ace_and_tempbanplayer_asks_for_a_ban() {
        let root = tmp("admin");
        let r = res(
            &root,
            "mod",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                ("s.lua", "RegisterCommand('out', function(src) TempBanPlayer(src, 'cheating') end)"),
            ],
        );
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&r).unwrap();
        rt.player_joined(7, "Ana", "10.0.0.7:1000", None);
        rt.player_joined(8, "Eva", "10.0.0.8:1000", None);
        assert!(rt.command("add_ace identifier.ip:10.0.0.7 command.ban allow", 0));
        rt.take_out();
        let admin = |rt: &mut Runtime| {
            rt.take_out()
                .into_iter()
                .find_map(|o| if let Out::Admin { by, src, allowed, .. } = o { Some((by, src, allowed)) } else { None })
        };
        assert!(rt.command("/ban 8 5 x", 7));
        assert_eq!(admin(&mut rt), Some(("Ana".into(), 7, true)));
        assert!(rt.command("ban 7", 8));
        assert_eq!(admin(&mut rt), Some(("Eva".into(), 8, false)));
        assert!(rt.command("banlist", 0));
        assert_eq!(admin(&mut rt), Some(("console".into(), 0, true)));
        assert!(rt.command("out", 8));
        assert!(rt.take_out().contains(&Out::TempBan { id: 8, reason: "cheating".into(), by: "resource mod".into() }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stop_runs_the_stop_handlers_and_takes_handlers_commands_and_exports_away() {
        let root = tmp("stop");
        let a = res(
            &root,
            "a",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                (
                    "s.lua",
                    r#"
                    print('a started')
                    RegisterNetEvent('a:ping', function() print('a got ping') end)
                    RegisterCommand('acmd', function() print('acmd ran') end, false)
                    exports('hi', function() return 'hi' end)
                    AddEventHandler('onResourceStop', function(r) if r == GetCurrentResourceName() then print('a stopping') end end)
                    CreateThread(function() while true do Wait(0) print('a thread') end end)
                    "#,
                ),
            ],
        );
        let b = res(
            &root,
            "b",
            &[
                ("fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n"),
                (
                    "s.lua",
                    r#"
                    AddEventHandler('onResourceStop', function(r) print('b saw ' .. r .. ' stop') end)
                    AddEventHandler('onServerResourceStop', function(r) print('b saw server ' .. r .. ' stop') end)
                    RegisterCommand('callhi', function() print('hi says', pcall(function() return exports.a:hi() end)) end, false)
                    "#,
                ),
            ],
        );
        let mut rt = Runtime::new(HashMap::new());
        rt.start(&a).unwrap();
        rt.start(&b).unwrap();
        rt.net_event(1, "a:ping", &[0x90]);
        assert!(rt.command("acmd", 0));
        rt.tick();
        let p = prints(&mut rt);
        assert!(p.iter().any(|s| s == "[a] a started") && p.iter().any(|s| s == "[a] a got ping") && p.iter().any(|s| s == "[a] a thread"), "{p:#?}");
        assert!(rt.stop("a"));
        assert!(!rt.stop("a"));
        let p = prints(&mut rt);
        assert!(p.iter().any(|s| s == "[a] a stopping"), "{p:#?}");
        assert!(p.iter().any(|s| s == "[b] b saw a stop") && p.iter().any(|s| s == "[b] b saw server a stop"), "{p:#?}");
        // Nothing of a is left: its handler, its command, its thread, its export.
        rt.net_event(1, "a:ping", &[0x90]);
        assert!(!rt.command("acmd", 0));
        rt.tick();
        assert!(rt.command("callhi", 0));
        let p = prints(&mut rt);
        assert!(!p.iter().any(|s| s.contains("a got ping") || s.contains("acmd ran") || s.contains("a thread")), "{p:#?}");
        assert!(p.iter().any(|s| s.starts_with("[b] hi says false")), "{p:#?}");
        assert!(rt.command("test_ace builtin.everyone command.acmd", 0));
        assert!(prints(&mut rt).iter().any(|s| s == "builtin.everyone -> command.acmd = false"));
        // Started again, it runs from the top in a new state.
        rt.start(&a).unwrap();
        rt.net_event(1, "a:ping", &[0x90]);
        let p = prints(&mut rt);
        assert_eq!(p.iter().filter(|s| *s == "[a] a got ping").count(), 1, "{p:#?}");
        assert!(p.iter().any(|s| s == "[a] a started"), "{p:#?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    const PRELUDE_TEST_VEC: &str = "function vector3(x,y,z) return setmetatable({x,y,z}, {__vimp_vec=3}) end";

    #[test]
    fn joaat_matches_the_game() {
        assert_eq!(joaat("adder"), 0xB779A091);
        assert_eq!(joaat("ADDER"), 0xB779A091);
    }
}
