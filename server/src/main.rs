//! vimp-server: the dedicated VI:MP server (protocol 2).
//!
//! The logic is in lib.rs (no socket, so the tests can drive it over a simulated network);
//! this is the UDP socket, the clock and the console around it.
//!
//! Std only, one thread, no game: runs on the host's PC or on a VPS.

use std::net::UdpSocket;
use std::time::{Duration, Instant};

use vimp_proto::{DEFAULT_PORT, MAX_RANGE, MAX_TICK_HZ, MIN_RANGE, MIN_TICK_HZ, VERSION};
use vimp_server::resources::{self, ServerCfg};
use vimp_proto::blob;
use vimp_server::manager::{self, Manager};
use vimp_server::script::{Out, Runtime};
use vimp_server::bans::Bans;
use vimp_server::{admin, entities, ClientResource, Config, Core, ScriptIn};

/// The resources' server side: the Lua runtime, and what starts and stops resources in it.
struct Scripts {
    rt: Runtime,
    mgr: Manager,
}

const STATS_EVERY: Duration = Duration::from_secs(10);
/// How long TempBanPlayer bans for.
const TEMP_BAN_MINUTES: u64 = 10;

fn usage() -> ! {
    eprintln!(
        "vimp-server [--bind 127.0.0.1:{DEFAULT_PORT}] [--max 32] [--range 300] [--hz 20] [--name VI:MP] [--spawn x,y,z[,heading]]
                     [--password P] [--cfg server.cfg] [--resources dir]
         --range: metres within which players see each other ({MIN_RANGE} to {MAX_RANGE}; cfg: vimp_range).
         --hz: snapshots a second ({MIN_TICK_HZ} to {MAX_TICK_HZ}; cfg: vimp_tick_hz). Clients send 20 a second.
         --bind 0.0.0.0:{DEFAULT_PORT} accepts players from other PCs (open the UDP port in the firewall).
         --name: what the server list shows. --spawn: where freeroam players start.
         --password: players must give it to join (the server list shows the server as locked).
         --cfg: a FiveM-style server.cfg (ensure/start, set/setr/sets, exec, sv_hostname, sv_maxclients,
         sv_password, endpoint_add_udp, and VI:MP's vimp_spawn, vimp_pvp, vimp_jacking, vimp_weapon_drops, vimp_relay, vimp_relay_batch_ms, vimp_death_messages, vimp_password_plain, vimp_require_challenge, vimp_record, vimp_crowd_near, vimp_population, vimp_license_from_key, vimp_client_logs and vimp_resources); resources come from
         --resources, else vimp_resources, else the resources folder next to it. Flags win over the cfg.
         Public list: off by default; set sv_master 1 in the cfg to send a heartbeat to the masterlist
         (sv_masterUrl changes where to). sv_upnp 1: the home router forwards the port (UPnP).
         sv_introducer host[:port]: players reach a server with no open port through that introducer (room:<code>).
         Console: start/stop/restart/ensure <resource>, refresh (set vimp_autoreload 1 in the cfg to
         restart a resource when its files change), say <text>, resmon, quit, kick <id> [reason], ban <id|identifier>
         [minutes] [reason], unban <identifier|#n>, banlist (bans.json beside the cfg), the ACE commands and
         RegisterCommand's."
    );
    std::process::exit(2)
}

struct Opts {
    cfg_path: Option<String>,
    cfg: Option<ServerCfg>,
    resources: Option<String>,
    /// The masterlist's URL, when sv_master 1 publishes the server.
    master: Option<String>,
    /// sv_upnp 1: forward the port on the home router (`vimp_server::upnp`).
    upnp: bool,
    /// sv_introducer host[:port]: keep a room there for players behind no open port (`vimp_server::introducer`).
    introducer: Option<String>,
}

fn parse_spawn(s: &str) -> Option<[f32; 4]> {
    let n: Vec<f32> = s.split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    if n.len() < 3 || n.len() > 4 || n.iter().any(|v| !v.is_finite()) {
        return None;
    }
    Some([n[0], n[1], n[2], n.get(3).copied().unwrap_or(0.0)])
}

fn config() -> (String, Config, Opts) {
    let mut o = Opts { cfg_path: None, cfg: None, resources: None, master: None, upnp: false, introducer: None };
    let mut bind: Option<String> = None;
    let mut c = Config::default();
    let (mut name, mut max, mut spawn, mut password) = (None, None, None, None);
    let (mut range, mut hz): (Option<f32>, Option<u16>) = (None, None);
    let mut a = std::env::args().skip(1);
    while let Some(k) = a.next() {
        let mut v = || a.next().unwrap_or_else(|| usage());
        match k.as_str() {
            "--bind" => bind = Some(v()),
            "--cfg" => o.cfg_path = Some(v()),
            "--resources" => o.resources = Some(v()),
            "--max" => max = Some(v().parse().unwrap_or_else(|_| usage())),
            "--range" => range = Some(v().parse().unwrap_or_else(|_| usage())),
            "--hz" => hz = Some(v().parse().unwrap_or_else(|_| usage())),
            "--name" => name = Some(v()),
            "--password" => password = Some(v()),
            "--spawn" => spawn = Some(parse_spawn(&v()).unwrap_or_else(|| usage())),
            _ => usage(),
        }
    }
    if o.cfg_path.is_none() {
        // Nothing is created: only say where the settings are, so a host does not wonder why they do nothing.
        let found = ["server.cfg"].iter().any(|f| std::path::Path::new(f).is_file());
        if found {
            log("server.cfg found here but not used: start with --cfg server.cfg to load it");
        } else {
            log("no --cfg and no server.cfg: running with defaults. Copy server.cfg.example (next to vimp-server) to server.cfg, edit it and start with --cfg server.cfg");
        }
    }
    // server.cfg first, then the flags over it.
    if let Some(p) = &o.cfg_path {
        match ServerCfg::load(std::path::Path::new(p)) {
            Ok(cfg) => {
                if let Some(n) = cfg.var("sv_hostname").filter(|n| !n.trim().is_empty()) {
                    c.name = n.to_string();
                }
                // What the server list shows besides the name (FXServer's `sets sv_projectDesc`, `sets tags`).
                c.description = cfg.var("sv_projectDesc").map(|d| d.trim().to_string()).unwrap_or_default();
                c.tags = cfg.var("tags").map(|t| t.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
                c.gametype = cfg.var("gametype").map(|g| g.trim().to_string()).unwrap_or_default();
                if let Some(m) = cfg.var("sv_maxclients") {
                    match m.trim().parse::<usize>() {
                        Ok(m) if m > 0 => c.max = m,
                        _ => log(&format!("server.cfg: sv_maxclients {m} is not a number above 0: keeping {}", c.max)),
                    }
                }
                if let Some(pw) = cfg.var("sv_password").filter(|p| !p.is_empty()) {
                    c.password = Some(pw.to_string());
                }
                if let Some(r) = cfg.var("vimp_pvp").filter(|s| !s.trim().is_empty()) {
                    match vimp_server::pvp::Rule::parse(r) {
                        Some(rule) => c.pvp = rule,
                        None => log(&format!("server.cfg: vimp_pvp {r} is not off, opt-in, on or teams: keeping {}", c.pvp.name())),
                    }
                }
                if let Some(r) = cfg.var("vimp_relay").filter(|s| !s.trim().is_empty()) {
                    match r.trim().to_ascii_lowercase().as_str() {
                        "instant" => c.relay_instant = true,
                        "tick" => c.relay_instant = false,
                        _ => log(&format!("server.cfg: vimp_relay {r} is not instant or tick: keeping {}", if c.relay_instant { "instant" } else { "tick" })),
                    }
                }
                if let Some(d) = cfg.var("vimp_death_messages").filter(|s| !s.trim().is_empty()) {
                    match d.trim().to_ascii_lowercase().as_str() {
                        "on" | "1" | "true" => c.death_messages = true,
                        "off" | "0" | "false" => c.death_messages = false,
                        _ => log(&format!("server.cfg: vimp_death_messages {d} is not on or off: keeping {}", if c.death_messages { "on" } else { "off" })),
                    }
                }
                if let Some(d) = cfg.var("vimp_record").filter(|s| !s.trim().is_empty()) {
                    c.record = matches!(d.trim().to_ascii_lowercase().as_str(), "on" | "1" | "true");
                }
                if let Some(d) = cfg.var("vimp_require_challenge").filter(|s| !s.trim().is_empty()) {
                    match d.trim().to_ascii_lowercase().as_str() {
                        "on" | "1" | "true" => c.require_challenge = true,
                        "off" | "0" | "false" => c.require_challenge = false,
                        _ => log(&format!("server.cfg: vimp_require_challenge {d} is not on or off: keeping {}", if c.require_challenge { "on" } else { "off" })),
                    }
                }
                if let Some(v) = cfg.var("vimp_license_from_key").filter(|s| !s.trim().is_empty()) {
                    c.license_from_key = matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on");
                }
                if let Some(n) = cfg.var("vimp_population").filter(|s| !s.trim().is_empty()) {
                    match n.trim().parse::<u8>() {
                        Ok(v) if v <= vimp_server::MAX_POPULATION => c.population = v,
                        _ => log(&format!("server.cfg: vimp_population {n} is not 0 to {}: a world with players only", vimp_server::MAX_POPULATION)),
                    }
                }
                if let Some(n) = cfg.var("vimp_crowd_near").filter(|s| !s.trim().is_empty()) {
                    match n.trim().parse::<usize>() {
                        Ok(v) if v <= 1000 => c.crowd_near = v,
                        _ => log(&format!("server.cfg: vimp_crowd_near {n} is not 0 to 1000: keeping {}", c.crowd_near)),
                    }
                }
                if let Some(d) = cfg.var("vimp_password_plain").filter(|s| !s.trim().is_empty()) {
                    match d.trim().to_ascii_lowercase().as_str() {
                        "on" | "1" | "true" => c.password_plain = true,
                        "off" | "0" | "false" => c.password_plain = false,
                        _ => log(&format!("server.cfg: vimp_password_plain {d} is not on or off: keeping {}", if c.password_plain { "on" } else { "off" })),
                    }
                }
                if let Some(b) = cfg.var("vimp_relay_batch_ms").filter(|s| !s.trim().is_empty()) {
                    match b.trim().parse::<u64>() {
                        Ok(ms) if ms <= 50 => c.relay_batch_ms = ms,
                        _ => log(&format!("server.cfg: vimp_relay_batch_ms {b} is not 0 to 50: keeping {}", c.relay_batch_ms)),
                    }
                }
                if let Some(j) = cfg.var("vimp_jacking").filter(|s| !s.trim().is_empty()) {
                    match j.trim().to_ascii_lowercase().as_str() {
                        "on" | "1" | "true" | "yes" => c.jacking = true,
                        "off" | "0" | "false" | "no" => c.jacking = false,
                        _ => log(&format!("server.cfg: vimp_jacking {j} is not on or off: keeping {}", if c.jacking { "on" } else { "off" })),
                    }
                }
                if let Some(d) = cfg.var("vimp_client_logs").filter(|s| !s.trim().is_empty()) {
                    match d.trim().to_ascii_lowercase().as_str() {
                        "on" | "1" | "true" | "yes" => c.client_logs = true,
                        "off" | "0" | "false" | "no" => c.client_logs = false,
                        _ => log(&format!("server.cfg: vimp_client_logs {d} is not on or off: keeping {}", if c.client_logs { "on" } else { "off" })),
                    }
                }
                if let Some(d) = cfg.var("vimp_client_logs_dir").filter(|s| !s.trim().is_empty()) {
                    c.client_logs_dir = d.trim().to_string();
                }
                for (key, slot) in [("vimp_client_log_max_mb", &mut c.client_log_max_mb), ("vimp_client_logs_total_mb", &mut c.client_logs_total_mb)] {
                    if let Some(v) = cfg.var(key).filter(|s| !s.trim().is_empty()) {
                        match v.trim().parse::<u64>() {
                            Ok(n) if n >= 1 => *slot = n,
                            _ => log(&format!("server.cfg: {key} {v} is not a number of MB: keeping {slot}")),
                        }
                    }
                }
                if let Some(d) = cfg.var("vimp_weapon_drops").filter(|s| !s.trim().is_empty()) {
                    match d.trim().to_ascii_lowercase().as_str() {
                        "on" | "1" | "true" | "yes" => c.weapon_drops = true,
                        "off" | "0" | "false" | "no" => c.weapon_drops = false,
                        _ => log(&format!(
                            "server.cfg: vimp_weapon_drops {d} is not on or off: keeping {}",
                            if c.weapon_drops { "on" } else { "off" }
                        )),
                    }
                }
                if let Some(s) = cfg.var("vimp_spawn").filter(|s| !s.trim().is_empty()) {
                    match parse_spawn(s) {
                        Some(sp) => c.spawn = Some(sp),
                        None => log(&format!("server.cfg: vimp_spawn {s} is not x,y,z[,heading]")),
                    }
                }
                if let Some(r) = cfg.var("vimp_range").filter(|s| !s.trim().is_empty()) {
                    match r.trim().parse::<f32>() {
                        Ok(r) if range.is_none() => range = Some(r),
                        Ok(_) => {}
                        Err(_) => log(&format!("server.cfg: vimp_range {r} is not a number of metres")),
                    }
                }
                if let Some(h) = cfg.var("vimp_tick_hz").filter(|s| !s.trim().is_empty()) {
                    match h.trim().parse::<u16>() {
                        Ok(h) if hz.is_none() => hz = Some(h),
                        Ok(_) => {}
                        Err(_) => log(&format!("server.cfg: vimp_tick_hz {h} is not a whole number")),
                    }
                }
                if bind.is_none() {
                    // FXServer's endpoint_add_udp "0.0.0.0:30120": the UDP one is ours; TCP is the same port.
                    bind = cfg.endpoints.first().cloned();
                }
                // Off unless the owner asks: a private server must not show up in the Public tab by accident.
                match cfg.var("sv_master").map(str::trim) {
                    Some("1") | Some("true") => {
                        let url = cfg.var("sv_masterUrl").map(str::trim).filter(|u| !u.is_empty());
                        match url {
                            Some(u) if !vimp_server::master::valid_url(u) => {
                                log(&format!("server.cfg: sv_masterUrl {u} is not an http(s) URL: not publishing"))
                            }
                            u => o.master = Some(u.unwrap_or(vimp_server::master::DEFAULT_URL).to_string()),
                        }
                    }
                    None | Some("") | Some("0") | Some("false") => {}
                    Some(v) => log(&format!("server.cfg: sv_master {v} is not 0 or 1: not publishing")),
                }
                match cfg.var("sv_upnp").map(str::trim) {
                    Some("1") | Some("true") | Some("on") => o.upnp = true,
                    None | Some("") | Some("0") | Some("false") | Some("off") => {}
                    Some(v) => log(&format!("server.cfg: sv_upnp {v} is not 0 or 1: no port forwarding")),
                }
                if let Some(i) = cfg.var("sv_introducer").map(str::trim).filter(|i| !i.is_empty() && *i != "0") {
                    o.introducer = Some(i.to_string());
                }
                if o.resources.is_none() {
                    o.resources = cfg.var("vimp_resources").filter(|r| !r.trim().is_empty()).map(str::to_string);
                }
                o.cfg = Some(cfg);
            }
            Err(e) => log(&format!("server.cfg: {e}")),
        }
    }
    if let Some(n) = name {
        c.name = n;
    }
    if let Some(m) = max {
        c.max = m;
    }
    if let Some(s) = spawn {
        c.spawn = Some(s);
    }
    if let Some(p) = password {
        c.password = Some(p).filter(|p| !p.is_empty());
    }
    if let Some(r) = range {
        if c.set_range(r) != r {
            log(&format!("range {r} m is outside {MIN_RANGE} to {MAX_RANGE}: using {} m", c.range_in));
        }
    }
    if let Some(h) = hz {
        if c.set_tick_hz(h) != h {
            log(&format!("tick rate {h} Hz is outside {MIN_TICK_HZ} to {MAX_TICK_HZ}: using {} Hz", c.tick_hz));
        }
    }
    (bind.unwrap_or_else(|| format!("127.0.0.1:{DEFAULT_PORT}")), c, o)
}

/// Reads the resources server.cfg starts, and starts their server scripts; the client side goes to
/// `core`. None: no --cfg.
fn load_resources(o: &Opts, core: &mut Core, public: &mut Vec<(String, String)>) -> Option<Scripts> {
    let (Some(cfg_path), Some(cfg)) = (&o.cfg_path, &o.cfg) else { return None };
    let cfg_path = std::path::Path::new(cfg_path);
    // The access lists' lines (add_ace, add_principal...) run as console commands once the runtime is up.
    let is_ace = |l: &str| l.split_whitespace().next().is_some_and(vimp_server::ace::Acl::is_command);
    for l in cfg.ignored.iter().filter(|l| !is_ace(l)) {
        log(&format!("server.cfg: ignored: {l}"));
    }
    *public = cfg.info.iter().filter_map(|k| cfg.convars.get(k).map(|v| (k.clone(), v.0.clone()))).collect();
    let root = match &o.resources {
        Some(r) => std::path::PathBuf::from(r),
        None => cfg_path.parent().unwrap_or(std::path::Path::new(".")).join("resources"),
    };
    let mut loaded = resources::load(cfg, &root);
    for l in &loaded.log {
        log(l);
    }
    let mut client: Vec<ClientResource> = Vec::new();
    let mut problems = Vec::new();
    for r in &loaded.resources {
        client.push(manager::client_resource(r, &mut problems));
    }
    for l in &problems {
        log(l);
    }
    let bytes: usize = client.iter().flat_map(|c| c.files.iter()).map(|f| f.2.len()).sum();
    log(&format!(
        "{} resource(s), {} convar(s); client files: {:.1} KB",
        loaded.resources.len(),
        loaded.convars.len(),
        bytes as f64 / 1024.0
    ));
    core.set_client_resources(client);
    // rateLimiter_<name>_rate and _burst of server.cfg (FiveM's convars).
    for (name, value) in &loaded.convars {
        core.limits.set_convar(name, &value.0);
    }
    // vimp_deferral_timeout: the seconds playerConnecting has to decide.
    if let Some(s) = loaded.convars.get("vimp_deferral_timeout").and_then(|v| v.0.trim().parse::<u64>().ok()) {
        core.deferral_timeout_ms = s.max(1).saturating_mul(1000);
    }
    // vimp_world_mode: empty (default) or local — drives replicated players_only and empty_world on clients.
    if let Some(mode) = loaded.convars.get("vimp_world_mode") {
        let (po, ew) = entities::world_mode_convars(&mode.0);
        loaded.convars.insert("players_only".into(), (po.into(), true));
        loaded.convars.insert("empty_world".into(), (ew.into(), true));
    }
    // With scripts running, a new player waits for their playerConnecting, and a hit for weaponDamageEvent.
    core.ask_before_joining(true);
    core.script_damage = true;
    let mut rt = Runtime::new(loaded.convars.clone());
    // Server KVP (SetResourceKvp...) in kvp/<resource>.json beside server.cfg.
    rt.set_kvp_dir(cfg_path.parent().unwrap_or(std::path::Path::new(".")).join("kvp"));
    // The resources' database (MySQL.*, exports.oxmysql): SQLite in vimp_sql beside server.cfg ("off": none).
    let sql = cfg.var("vimp_sql").map(str::trim).unwrap_or("vimp.sqlite3").to_string();
    if !sql.is_empty() && !sql.eq_ignore_ascii_case("off") {
        let path = cfg_path.parent().unwrap_or(std::path::Path::new(".")).join(&sql);
        log(&format!("database: SQLite in {} (MySQL.*, exports.oxmysql; vimp_sql changes it)", path.display()));
        if cfg.var("mysql_connection_string").is_some_and(|s| !s.trim().is_empty()) {
            log("database: mysql_connection_string is not used: VI:MP keeps the resources' data in SQLite (vimp_sql)");
        }
        rt.set_db_path(path);
    }
    let mut started = Vec::new();
    let mut s = Scripts { rt, mgr: Manager::new(root.clone(), Vec::new()) };
    for l in cfg.ignored.iter().filter(|l| is_ace(l)) {
        s.rt.command(l, 0);
    }
    handle_out(&mut s, core);
    for r in loaded.resources {
        match s.rt.start(&r) {
            Ok(()) => {
                log(&format!("started {}", r.name));
                started.push(r);
            }
            Err(e) => log(&format!("cannot start {e}")),
        }
        handle_out(&mut s, core);
    }
    s.mgr = Manager::new(root, started);
    Some(s)
}

/// What scripts asked for: to the console, to clients; resources to start or stop.
fn handle_out(s: &mut Scripts, core: &mut Core) {
    // A resource that restarts another from its onResourceStart could go on forever.
    for _ in 0..16 {
        let mut manage = Vec::new();
        for o in s.rt.take_out() {
            match o {
                Out::Print(t) => log(&t),
                Out::ClientEvent { target, name, args } => core.trigger_client(target, &name, &args),
                Out::LatentClientEvent { target, name, args, rate } => core.trigger_client_latent(target, &name, &args, rate),
                Out::State { bag, key, value } => core.send_blob(-1, blob::KIND_STATE, &blob::state(&bag, &key, &value)),
                Out::Convar { name, value } => core.send_blob(-1, blob::KIND_CONVAR, &blob::convar(&name, &value)),
                Out::Connect { id, verdict } => core.connecting(id, verdict),
                Out::Chat { target, line } => match u16::try_from(target) {
                    Ok(id) => core.tell(id, &line),
                    Err(_) => core.say(&line),
                },
                Out::RateLimit { name, value } => {
                    core.limits.set_convar(&name, &value);
                }
                Out::Drop { id, reason } => {
                    let shown = if reason.trim().is_empty() { "Kicked by the server." } else { reason.trim() };
                    core.put_out(id, "kicked from the server", shown, &format!("dropped: {reason}"));
                }
                Out::Admin { words, by, src, allowed } => {
                    let lines = match allowed {
                        true => admin::run(core, &words, &by),
                        false => vec![format!("Access denied for command {}.", words[0].to_ascii_lowercase())],
                    };
                    for line in lines {
                        log(&line);
                        if src != 0 {
                            core.tell(src, &line);
                        }
                    }
                }
                Out::TempBan { id, reason, by } => {
                    if let Some((_, Err(e))) = core.ban_player(id, Some(TEMP_BAN_MINUTES), &reason, &by) {
                        log(&e);
                    }
                }
                Out::VoiceMuted { id, muted } => core.set_voice_muted(id, muted),
                Out::PlayerBucket { id, bucket } => {
                    if !core.set_player_routing_bucket(id, bucket) {
                        log(&format!("SetPlayerRoutingBucket: no player {id}"));
                    }
                }
                Out::CreateVehicle { net, model, pos, heading, kind } => {
                    let (made, what) = match kind {
                        vimp_proto::ENTITY_PED => (core.create_script_ped(net, model, pos, heading, 0), "CreatePed"),
                        vimp_proto::ENTITY_OBJECT => (core.create_script_object(net, model, pos, heading, 0), "CreateObject"),
                        _ => (core.create_script_vehicle(net, model, pos, heading, 0), "CreateVehicle"),
                    };
                    if !made {
                        log(&format!("{what}: id {net} could not be made"));
                    }
                }
                Out::DeleteEntity { net } => {
                    core.delete_script_entity(net);
                }
                Out::EntityBucket { net, bucket } => {
                    if !core.set_entity_routing_bucket(net, bucket) {
                        log(&format!("SetEntityRoutingBucket: no entity {net}"));
                    }
                }
                Out::Resource { verb, name } => manage.push((verb, name)),
            }
        }
        if manage.is_empty() {
            return;
        }
        for (verb, name) in manage {
            for l in s.mgr.run(&mut s.rt, core, &verb, name.as_deref()) {
                log(&l);
            }
        }
    }
    log("resource commands keep asking for more: the rest is dropped");
    for o in s.rt.take_out() {
        if let Out::Print(t) = o {
            log(&t);
        }
    }
}

/// What players did, to the scripts.
fn handle_in(scripts: Option<&mut Scripts>, core: &mut Core) {
    let ins = core.take_script_in();
    let Some(s) = scripts else {
        for i in ins {
            match i {
                ScriptIn::ScriptsReady { id } => core.send_resources(id),
                // With no scripts there are no access lists: no player may.
                ScriptIn::Command { from, .. } => core.tell(from, "Access denied: this server has no admins."),
                ScriptIn::WeaponDamage { from, target, damage, weapon } => core.deliver_hurt(from, target, damage, weapon),
                _ => {}
            }
        }
        return;
    };
    for i in ins {
        let rt = &mut s.rt;
        match i {
            ScriptIn::Connecting { id, name, endpoint, license } => rt.player_connecting(id, &name, &endpoint, license.as_deref()),
            ScriptIn::ConnectingGone { id } => rt.connecting_gone(id),
            ScriptIn::Joined { id, name, old } => {
                let ep = core.player_addr(id).map(|a| a.to_string()).unwrap_or_default();
                let lic = core.player_license(id).map(str::to_string);
                rt.player_joined_from(old, id, &name, &ep, lic.as_deref());
                rt.set_player_key(id, core.player_key(id).map(str::to_string));
                rt.set_player_license_old(id, core.player_license_old(id).map(str::to_string));
            }
            ScriptIn::Dropped { id, reason } => rt.player_dropped(id, &reason),
            ScriptIn::ScriptsReady { id } => {
                let t = id as i32;
                for (n, v) in rt.replicated_convars() {
                    core.send_blob(t, blob::KIND_CONVAR, &blob::convar(&n, &v));
                }
                for (bag, key, value) in rt.replicated_state() {
                    core.send_blob(t, blob::KIND_STATE, &blob::state(&bag, &key, &value));
                }
                core.send_resources(id);
            }
            ScriptIn::Event { from, name, args } => rt.net_event(from, &name, &args),
            ScriptIn::State { from, bag, key, value } => rt.client_state(from, &bag, &key, value),
            ScriptIn::Command { from, line } => {
                rt.command(&line, from);
            }
            ScriptIn::WeaponDamage { from, target, damage, weapon } => {
                if rt.weapon_damage_event(from, target, damage, weapon) {
                    core.hurt_canceled();
                } else {
                    core.deliver_hurt(from, target, damage, weapon);
                }
            }
            ScriptIn::PlayerScope { for_player, other, entered } => rt.player_scope(for_player, other, entered),
            ScriptIn::Died { victim, killer, weapon, pos, killer_pos } => rt.player_died(victim, killer, weapon, pos, killer_pos),
            ScriptIn::PvpState { id, passive, team } => {
                rt.set_player_state(id, "pvpPassive", vec![if passive { 0xc3 } else { 0xc2 }]);
                rt.set_player_state(id, "pvpTeam", vec![team.min(127)]);
            }
        }
        handle_out(s, core);
    }
}

/// vimp_client_logs: appends the players' logs to their files, within the size limits.
struct ClientLogs {
    dir: std::path::PathBuf,
    max_file: u64,
    max_total: u64,
    total: u64,
    sizes: std::collections::HashMap<String, u64>,
    full_said: bool,
}

impl ClientLogs {
    fn new(dir: std::path::PathBuf, max_file: u64, max_total: u64) -> Self {
        fn walk(d: &std::path::Path) -> u64 {
            std::fs::read_dir(d)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| match e.file_type() {
                            Ok(t) if t.is_dir() => walk(&e.path()),
                            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
                            Err(_) => 0,
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        let total = walk(&dir);
        ClientLogs { dir, max_file, max_total, total, sizes: Default::default(), full_said: false }
    }

    /// Appends `text` to `file`; a console line when something went wrong or a limit was reached (once).
    fn append(&mut self, file: &str, text: &[u8]) -> Option<String> {
        use std::io::Write;
        if self.total + text.len() as u64 > self.max_total {
            if !self.full_said {
                self.full_said = true;
                return Some(format!("client logs: {} holds {} MB, vimp_client_logs_total_mb: no more is written", self.dir.display(), self.total >> 20));
            }
            return None;
        }
        let size = self.sizes.entry(file.to_string()).or_insert(0);
        if *size >= self.max_file {
            return None;
        }
        let path = self.dir.join(file);
        if let Some(d) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(d) {
                return Some(format!("client logs: cannot make {}: {e}", d.display()));
            }
        }
        let mut f = match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            Ok(f) => f,
            Err(e) => return Some(format!("client logs: cannot open {}: {e}", path.display())),
        };
        let mut out = text.to_vec();
        if *size + out.len() as u64 >= self.max_file {
            out.extend_from_slice(b"\n# server: this file reached vimp_client_log_max_mb; the rest of this visit is not kept\n");
        }
        if let Err(e) = f.write_all(&out) {
            return Some(format!("client logs: cannot write {}: {e}", path.display()));
        }
        *size += out.len() as u64;
        self.total += out.len() as u64;
        None
    }
}

fn log(s: &str) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    println!("[{:02}:{:02}:{:02}] {s}", (t / 3600) % 24, (t / 60) % 60, t % 60);
}

fn main() {
    let (bind, cfg, opts) = config();
    let sock = UdpSocket::bind(&bind).unwrap_or_else(|e| {
        eprintln!("cannot bind {bind}: {e}");
        std::process::exit(1)
    });
    sock.set_read_timeout(Some(Duration::from_millis(5))).expect("read timeout");
    log(&format!(
        "VI:MP server \"{}\" v{} on {bind} (protocol {VERSION}, {} Hz, range {} m, max {}{})",
        cfg.name,
        env!("CARGO_PKG_VERSION"),
        cfg.tick_hz,
        cfg.range_in,
        cfg.max,
        if cfg.password.is_some() { ", password" } else { "" }
    ));
    log(&format!(
        "pvp: rule {} (vimp_pvp); hits capped at {} damage, {}/s, {} m; /passive, /pvp, /pvp status{}",
        cfg.pvp.name(),
        vimp_server::combat::DAMAGE_CAP,
        vimp_server::combat::HIT_RATE,
        vimp_server::combat::HIT_RANGE_M,
        if cfg.pvp == vimp_server::pvp::Rule::Teams { ", /team N" } else { "" }
    ));
    let start = Instant::now();
    let ms = || start.elapsed().as_millis() as u64;
    let cfg_max = cfg.max;
    let server_name = cfg.name.clone();
    let locked = cfg.password.is_some();
    let port = bind.parse::<std::net::SocketAddr>().map(|a| a.port()).unwrap_or(DEFAULT_PORT);
    let tick_hz = cfg.tick_hz;
    // vimp_client_logs: the players' log files, beside server.cfg unless the path is absolute.
    let mut client_logs = cfg.client_logs.then(|| {
        let base = opts.cfg_path.as_ref().and_then(|p| std::path::Path::new(p).parent().map(|d| d.to_path_buf())).unwrap_or_default();
        let w = ClientLogs::new(base.join(&cfg.client_logs_dir), cfg.client_log_max_mb << 20, cfg.client_logs_total_mb << 20);
        log(&format!(
            "client logs: on: players' games send their log to {} ({} MB a file, {} MB in all; {} MB there now)",
            w.dir.display(),
            cfg.client_log_max_mb,
            cfg.client_logs_total_mb,
            w.total >> 20
        ));
        w
    });
    // vimp_record: the players' paths, beside server.cfg (records/), 20 MB a file and 2 GB in all at most.
    let mut records = cfg.record.then(|| {
        let base = opts.cfg_path.as_ref().and_then(|p| std::path::Path::new(p).parent().map(|d| d.to_path_buf())).unwrap_or_default();
        let w = ClientLogs::new(base.join("records"), 20 << 20, 2000 << 20);
        log(&format!("records: on: every player's path, 10 rows a second, to {} (vimp-bot --replay plays one)", w.dir.display()));
        w
    });
    let mut core = Core::new(cfg);
    core.set_unix_time(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs());
    // bans.json beside server.cfg. One that cannot be read stops the server: an empty list written
    // over it would lose every ban.
    if let Some(p) = &opts.cfg_path {
        let path = std::path::Path::new(p).parent().unwrap_or(std::path::Path::new(".")).join("bans.json");
        match Bans::load(&path) {
            Ok(b) => core.set_bans(b),
            Err(e) => {
                log(&format!("bans: {e}"));
                std::process::exit(1)
            }
        }
    }
    let max = cfg_max;
    let mut public: Vec<(String, String)> = Vec::new();
    let mut rt = load_resources(&opts, &mut core, &mut public);
    // FXServer's info.json, players.json and dynamic.json, on the TCP port of the same number.
    let http = match vimp_server::http::Http::bind(&bind) {
        Ok(h) => Some(h),
        Err(e) => {
            log(&format!("http: cannot listen on tcp {bind}: {e} (no info.json)"));
            None
        }
    };
    // The server's own key (server.key beside server.cfg): it signs masterlist heartbeats and holds the introducer room.
    let key_path = opts.cfg_path.as_deref().map(std::path::Path::new).and_then(|p| p.parent()).unwrap_or(std::path::Path::new(".")).join("server.key");
    let server_key = if opts.master.is_some() || opts.introducer.is_some() { vimp_server::master::server_key(&key_path) } else { None };
    let mut introducer = match (&opts.introducer, server_key) {
        (None, _) => None,
        (Some(i), None) => {
            log(&format!("introducer: cannot read or write {}: no room at {i}", key_path.display()));
            None
        }
        (Some(i), Some(k)) => {
            let with_port = if i.contains(':') { i.clone() } else { format!("{i}:{}", vimp_proto::rendezvous::DEFAULT_PORT) };
            match std::net::ToSocketAddrs::to_socket_addrs(&with_port).ok().and_then(|mut a| a.find(|a| a.is_ipv4() == sock.local_addr().map(|l| l.is_ipv4()).unwrap_or(true))) {
                Some(addr) => {
                    log(&format!("introducer: keeping room {} at {addr}", vimp_proto::rendezvous::room_of(&vimp_proto::identity::sign_bytes(&k, b"").0)));
                    Some(vimp_server::introducer::HostLink::new(addr, k))
                }
                None => {
                    log(&format!("introducer: cannot resolve {with_port}: no room"));
                    None
                }
            }
        }
    };
    let mut master = match &opts.master {
        Some(url) => {
            if bind.starts_with("127.") || bind.starts_with("localhost") {
                log(&format!("masterlist: sv_master 1, but the server listens on {bind} only: players elsewhere cannot join (bind 0.0.0.0)"));
            }
            log(&format!("masterlist: publishing to {url} every {} s", vimp_server::master::INTERVAL.as_secs()));
            let mut m = vimp_server::master::Master::new(url, Instant::now());
            m.key = server_key;
            match &m.key {
                Some(k) => {
                    let pk = vimp_proto::identity::sign_bytes(k, b"").0;
                    let hex: String = pk.iter().map(|x| format!("{x:02x}")).collect();
                    log(&format!("masterlist: heartbeats signed with the key in {} (public {hex})", key_path.display()))
                }
                None => log(&format!("masterlist: cannot read or write {}: heartbeats unsigned", key_path.display())),
            }
            Some(m)
        }
        None => {
            log("masterlist: off (set sv_master 1 in server.cfg to be listed)");
            None
        }
    };
    // sv_upnp 1: the home router forwards the port to us (a thread of its own; its lines come to the console).
    let (upnp_tx, upnp_rx) = std::sync::mpsc::channel::<String>();
    if opts.upnp {
        if bind.starts_with("127.") || bind.starts_with("localhost") {
            log(&format!("upnp: sv_upnp 1, but the server listens on {bind} only: bind 0.0.0.0 for players elsewhere"));
        } else {
            log(&format!("upnp: asking the router to forward port {port}..."));
            vimp_server::upnp::spawn(port, upnp_tx);
        }
    }
    // The console: lines typed into the server's window run as commands (RegisterCommand, source 0).
    let (con_tx, con_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut line = String::new();
        while std::io::stdin().read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
            let _ = con_tx.send(std::mem::take(&mut line));
        }
    });
    let period = Duration::from_micros(1_000_000 / tick_hz.max(1) as u64);
    let mut next_tick = Instant::now() + period;
    let mut next_stats = Instant::now() + STATS_EVERY;
    let (mut pkts_in, mut pkts_out, mut bytes_out) = (0u64, 0u64, 0u64);
    // How long each tick took (scripts, then the core), for the stats line: p50, p99 and the worst against the budget.
    let mut tick_us: Vec<u64> = Vec::new();
    let mut buf = [0u8; 1500];
    loop {
        match sock.recv_from(&mut buf) {
            // The introducer's datagrams (VR...): our room's state, and players to punch toward.
            Ok((n, from)) if introducer.as_ref().is_some_and(|l| l.introducer == from) && vimp_proto::rendezvous::is_rdv(&buf[..n]) => {
                let r = introducer.as_mut().unwrap().on_packet(&buf[..n]);
                for (to, b) in r.send {
                    let _ = sock.send_to(&b, to);
                }
                if let Some(l) = r.log {
                    log(&l);
                }
                // A relayed player's game datagram: to the core as from its own address.
                if let Some((from, payload)) = r.relayed {
                    pkts_in += 1;
                    core.on_datagram(from, &payload, ms());
                }
            }
            Ok((n, from)) => {
                pkts_in += 1;
                core.on_datagram(from, &buf[..n], ms());
            }
            // Timeouts, and on Windows the ICMP "port unreachable" of an earlier send
            // (WSAECONNRESET): the peer is gone, the timeout drops it.
            Err(_) => {}
        }
        handle_in(rt.as_mut(), &mut core);
        if let Some(h) = &http {
            h.poll(|| vimp_server::http::Info {
                version: env!("CARGO_PKG_VERSION").to_string(),
                max,
                players: core.player_ids().into_iter().map(|id| (id, core.player_name(id).unwrap_or("").to_string())).collect(),
                resources: rt.as_ref().map(|s| s.rt.resource_names()).unwrap_or_default(),
                vars: public.clone(),
            });
        }
        while let Ok(line) = con_rx.try_recv() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            // "quit": KVP to the disk (at most 2 s), then out. Closing the window loses at most the last second.
            if line == "quit" || line == "exit" {
                if let Some(s) = rt.as_mut() {
                    if !s.rt.flush_kvp(Duration::from_secs(2)) {
                        log("kvp: still writing after 2 s; quitting anyway");
                    }
                    handle_out(s, &mut core);
                }
                log("quit");
                std::process::exit(0);
            }
            // "resmon": each resource's memory and time in Lua since the last resmon.
            if line == "resmon" {
                match rt.as_ref() {
                    Some(s) => s.rt.resmon().iter().for_each(|l| log(l)),
                    None => log("resmon: no resources (start with --cfg)"),
                }
                continue;
            }
            // "say <text>": a chat line from the server to every player.
            if let Some(text) = line.strip_prefix("say ") {
                core.say(text);
                log(&format!("chat: (server): {}", text.trim()));
                continue;
            }
            let Some(s) = rt.as_mut() else {
                let words = resources::words(line);
                if words.first().is_some_and(|w| admin::COMMANDS.contains(&w.to_ascii_lowercase().as_str())) {
                    for l in admin::run(&mut core, &words, "console") {
                        log(&l);
                    }
                } else {
                    log(&format!("unknown command: {line} (resource commands need --cfg)"));
                }
                continue;
            };
            if !s.rt.command(line, 0) {
                log(&format!("unknown command: {line}"));
            }
            handle_out(s, &mut core);
        }
        let now = Instant::now();
        if let Some(l) = introducer.as_mut() {
            let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            if let Some(b) = l.poll(now, unix) {
                let _ = sock.send_to(&b, l.introducer);
            }
        }
        if let Some(m) = master.as_mut() {
            let line = m.poll(now, || vimp_server::master::Heartbeat {
                name: server_name.clone(),
                port,
                players: core.player_ids().len(),
                max_players: max,
                version: env!("CARGO_PKG_VERSION").to_string(),
                locked,
            });
            if let Some(l) = line {
                log(&l);
            }
        }
        if let Some(s) = rt.as_mut() {
            let lines = s.mgr.poll(&mut s.rt, &mut core, now);
            for l in &lines {
                log(l);
            }
            if !lines.is_empty() {
                handle_out(s, &mut core);
            }
        }
        if now >= next_tick {
            let tick_start = Instant::now();
            if let Some(s) = rt.as_mut() {
                for id in core.player_ids() {
                    s.rt.set_player_pos(id, core.player_pos(id));
                }
                s.rt.sync_entities(core.entity_views());
                s.rt.tick();
                handle_out(s, &mut core);
                core.set_script_commands(s.rt.command_names());
            }
            core.step(ms());
            tick_us.push(tick_start.elapsed().as_micros() as u64);
            next_tick += period;
            if next_tick < now {
                next_tick = now + period;
            }
        }
        core.poll(ms());
        for (to, b) in core.take_out() {
            // To a relayed player: through the introducer.
            let (to, b) = match introducer.as_ref().and_then(|l| l.wrap(to, &b).map(|w| (l.introducer, w))) {
                Some(w) => w,
                None => (to, b),
            };
            if sock.send_to(&b, to).is_ok() {
                pkts_out += 1;
                bytes_out += b.len() as u64;
            }
        }
        let recs = core.take_records();
        if let Some(w) = records.as_mut() {
            for (file, text) in recs {
                if let Some(l) = w.append(&file, &text) {
                    log(&l);
                }
            }
        }
        let logs = core.take_client_logs();
        if let Some(w) = client_logs.as_mut() {
            for (file, text) in logs {
                if let Some(l) = w.append(&file, &text) {
                    log(&l);
                }
            }
        }
        for line in core.log.drain(..) {
            log(&line);
        }
        while let Ok(line) = upnp_rx.try_recv() {
            log(&line);
        }
        if now >= next_stats {
            let secs = STATS_EVERY.as_secs_f64();
            let names = core.player_names();
            log(&format!(
                "{} player(s) [{}], {} entities | in {:.0} pkt/s | out {:.0} pkt/s, {:.1} KB/s",
                names.len(),
                names.join(", "),
                core.entity_count(),
                pkts_in as f64 / secs,
                pkts_out as f64 / secs,
                bytes_out as f64 / secs / 1024.0
            ));
            // What was turned away since the server started (only once something was).
            let g = core.guard.stats;
            if g.info_dropped + g.hello_dropped + g.password_locked + core.moves_dropped + core.jumps > 0 {
                log(&format!(
                    "turned away so far: {} INFO and {} HELLO past their rate, {} HELLO while locked for wrong passwords, {} MOVE (too fast or nowhere); {} jump(s) over {} m/s logged",
                    g.info_dropped, g.hello_dropped, g.password_locked, core.moves_dropped, core.jumps, vimp_server::JUMP_SPEED
                ));
            }
            if !tick_us.is_empty() {
                tick_us.sort_unstable();
                let pct = |p: f64| tick_us[((tick_us.len() - 1) as f64 * p).round() as usize] as f64 / 1000.0;
                let budget = period.as_secs_f64() * 1000.0;
                let (p50, p99, max) = (pct(0.5), pct(0.99), *tick_us.last().unwrap() as f64 / 1000.0);
                let warn = if p99 > budget * 0.7 { " (over 70 % of the budget: a heavy resource? type resmon)" } else { "" };
                log(&format!("tick: p50 {p50:.2} ms, p99 {p99:.2} ms, worst {max:.2} ms of {budget:.0} ms{warn}"));
                tick_us.clear();
            }
            (pkts_in, pkts_out, bytes_out) = (0, 0, 0);
            next_stats = now + STATS_EVERY;
        }
    }
}

#[cfg(test)]
mod client_logs_tests {
    use super::ClientLogs;

    #[test]
    fn appends_per_file_and_keeps_to_the_limits() {
        let dir = std::env::temp_dir().join(format!("vimp-client-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut w = ClientLogs::new(dir.clone(), 100, 250);
        assert_eq!(w.total, 0);
        assert!(w.append("2026-12-12/10-00-00-Ana-id1.log", b"# head\n").is_none());
        assert!(w.append("2026-12-12/10-00-00-Ana-id1.log", b"one\n").is_none());
        assert!(w.append("2026-12-12/10-00-05-Bruno-id2.log", b"two\n").is_none());
        let a = std::fs::read_to_string(dir.join("2026-12-12/10-00-00-Ana-id1.log")).unwrap();
        assert_eq!(a, "# head\none\n");
        // A file stops at its size, and says so once.
        assert!(w.append("2026-12-12/10-00-00-Ana-id1.log", &[b'x'; 120]).is_none());
        assert!(w.append("2026-12-12/10-00-00-Ana-id1.log", b"more\n").is_none());
        let a = std::fs::read_to_string(dir.join("2026-12-12/10-00-00-Ana-id1.log")).unwrap();
        assert!(a.ends_with("the rest of this visit is not kept\n") && !a.contains("more"), "{a}");
        // The folder stops at its total, said once on the console; the count was read back on a new start.
        let w2 = ClientLogs::new(dir.clone(), 100, 250);
        assert_eq!(w2.total, w.total);
        let said = w.append("2026-12-12/10-00-05-Bruno-id2.log", &[b'y'; 90]);
        assert!(said.is_some_and(|l| l.contains("vimp_client_logs_total_mb")));
        assert!(w.append("2026-12-12/10-00-05-Bruno-id2.log", &[b'y'; 90]).is_none());
        assert_eq!(std::fs::read_to_string(dir.join("2026-12-12/10-00-05-Bruno-id2.log")).unwrap(), "two\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
