//! vimp-bot: fake players for testing VI:MP on one PC.
//!
//! Each bot is a client with its own UDP socket that speaks the real
//! protocol. By default the bots wait for the first player whose name does
//! not start with the bot prefix, then walk in circles around where that
//! player stood when found (`--center x,y,z` sets the place instead).
//! `--wander` makes them walk a figure eight and stop now and then, so
//! walking, stopping and turning are all seen. `--activities` makes them do
//! what players do, in turn: walk and jump, sprint, shoot, drive their own
//! car (activities.rs).

mod activities;
mod audit;

use vimp_proto::blob;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use vimp_proto::client::Client;
use vimp_proto::{
    appearance, health, rec, weapon, Pose, DEFAULT_PORT, EVENT_JUMP, F_JUMP, NODE_APPEARANCE, NODE_HEALTH, NODE_IDENTITY,
    NODE_WEAPON,
};

/// a_m_m_aa_bigshot_beachpop_mixed_high_00 (gta6-coop's default; Jason and
/// Lucia can't have a second copy).
const DEFAULT_MODEL: u64 = 0x32ED_CFD0_1740_03E8;
const SEND_HZ: u64 = 20;

struct Cfg {
    server: SocketAddr,
    /// --server room:<code>@<introducer>: the room, and the introducer that knows the server's address.
    room: Option<(String, SocketAddr)>,
    /// --relay: with a room, go through the introducer's relay even if punching would work (to test it).
    relay: bool,
    count: usize,
    prefix: String,
    radius: f32,
    speed: f32,
    center: Option<[f32; 3]>,
    model: u64,
    wander: bool,
    seconds: Option<u64>,
    /// Ghost mode: replay this player's poses `delay` seconds later.
    ghost: Option<String>,
    delay: f32,
    offset: [f32; 2],
    /// Replay mode: one bot that plays a client's recording (record=1, vimp-rec-<name>.csv), in a loop.
    replay: Option<String>,
    /// --names Ana,Mateo: the bots' names (the rest get prefix + number).
    names: Vec<String>,
    /// --showcase: the bots show what the name tags can show (health going down and up, a pistol, aiming), and chat.
    showcase: bool,
    /// --scripts: say HELLO_SCRIPTS and print what scripts send; --event name:hex sends a script
    /// event (msgpack arguments in hex, e.g. 9105 for (5)) once in.
    scripts: bool,
    events: Vec<(String, Vec<u8>)>,
    /// --activities: walk and jump, sprint, shoot, drive a car (activities.rs); --car-model and --gun pick the
    /// car's model and the pistol.
    activities: bool,
    /// --degrees: send headings in degrees, as the bot always did; this game build reads radians (a car's
    /// copy spun round when it turned), so radians are the default now.
    degrees: bool,
    car_model: u64,
    gun: u64,
    /// --latent name:bytes[:rate]: once in, send that script event as a latent one, with one string of that
    /// many bytes as its argument.
    latents: Vec<(String, usize, i64)>,
    /// --drops: weapons on the ground (blobs 20-24): the bots take turns dropping --gun every 15 s where they
    /// walk, and ask for any other's drop they pass within 4 m of.
    drops: bool,
    /// --audit SECONDS: one bot that stands still and grades what the server sends it (audit.rs); exit 1 on FAIL.
    audit: Option<u64>,
}

fn usage() -> ! {
    eprintln!(
        "vimp-bot [--server 127.0.0.1:{DEFAULT_PORT} | room:<code>@<introducer> [--relay]] [--count 3] [--prefix bot] [--radius 5] [--speed 1.4]\n\
         \x20        [--center x,y,z] [--model 0x32EDCFD0174003E8] [--wander] [--seconds N] [--names Ana,Mateo] [--showcase]\n\
         \x20        [--activities [--car-model 0xAB8A9425D879B1C4] [--gun 0x362C337E]]   (walk, jump, sprint, shoot, drive)\n\
         \x20        [--degrees]   (headings in degrees, as before; radians by default, as the game reads them)\n\
         \x20        [--scripts] [--event name:hex] [--latent name:bytes[:rate]]\n\
         \x20        [--drops [--gun 0x362C337E]]   (drop a weapon every 15 s, pick up the others')\n\
         \x20        [--audit SECONDS]   (one bot grades the server's sync: OK/WARN/FAIL, exit 1 on FAIL)\n\
         \x20        [--ghost <player name> [--delay 3] [--offset 1.5,0]]   (one bot that repeats that player)
\n                  [--replay vimp-rec-<name>.csv [--offset 1.5,0]]   (one bot that plays a recording, in a loop)"
    );
    std::process::exit(2)
}

fn cfg() -> Cfg {
    let mut c = Cfg {
        server: format!("127.0.0.1:{DEFAULT_PORT}").parse().unwrap(),
        room: None,
        relay: false,
        count: 3,
        prefix: "bot".into(),
        radius: 5.0,
        speed: 1.4,
        center: None,
        model: DEFAULT_MODEL,
        wander: false,
        seconds: None,
        ghost: None,
        delay: 3.0,
        offset: [1.5, 0.0],
        replay: None,
        names: Vec::new(),
        showcase: false,
        scripts: false,
        events: Vec::new(),
        activities: false,
        degrees: false,
        car_model: 0xAB8A_9425_D879_B1C4,
        gun: 0x362C_337E,
        latents: Vec::new(),
        drops: false,
        audit: None,
    };
    let mut a = std::env::args().skip(1);
    while let Some(k) = a.next() {
        if k == "--showcase" {
            c.showcase = true;
            continue;
        }
        if k == "--wander" {
            c.wander = true;
            continue;
        }
        if k == "--scripts" {
            c.scripts = true;
            continue;
        }
        if k == "--activities" {
            c.activities = true;
            continue;
        }
        if k == "--drops" {
            c.drops = true;
            continue;
        }
        if k == "--relay" {
            c.relay = true;
            continue;
        }
        if k == "--degrees" {
            c.degrees = true;
            continue;
        }
        let v = a.next().unwrap_or_else(|| usage());
        match k.as_str() {
            "--server" => match vimp_proto::rendezvous::parse_room_address(&v) {
                Some((room, intro)) => {
                    c.room = Some((room, intro.to_socket_addrs().ok().and_then(|mut i| i.find(|a| a.is_ipv4())).unwrap_or_else(|| usage())))
                }
                None => c.server = v.to_socket_addrs().ok().and_then(|mut i| i.next()).unwrap_or_else(|| usage()),
            },
            "--count" => c.count = v.parse().unwrap_or_else(|_| usage()),
            "--prefix" => c.prefix = v,
            "--names" => c.names = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            "--radius" => c.radius = v.parse().unwrap_or_else(|_| usage()),
            "--speed" => c.speed = v.parse().unwrap_or_else(|_| usage()),
            "--replay" => {
                c.replay = Some(v);
                c.count = 1;
            }
            "--ghost" => {
                c.ghost = Some(v);
                c.count = 1;
            }
            "--delay" => c.delay = v.parse().unwrap_or_else(|_| usage()),
            "--offset" => {
                let p: Vec<f32> = v.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                if p.len() != 2 {
                    usage()
                }
                c.offset = [p[0], p[1]];
            }
            "--event" => {
                let (name, hex) = v.rsplit_once(':').unwrap_or((v.as_str(), ""));
                let bytes: Option<Vec<u8>> =
                    (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect();
                c.events.push((name.to_string(), bytes.unwrap_or_else(|| usage())));
                c.scripts = true;
            }
            "--latent" => {
                let p: Vec<&str> = v.rsplitn(3, ':').collect();
                // name:bytes or name:bytes:rate; a name may have colons of its own.
                let (name, bytes, rate) = match p.as_slice() {
                    [rate, bytes, name] if bytes.parse::<usize>().is_ok() => (name.to_string(), *bytes, rate.parse().ok()),
                    _ => {
                        let (name, bytes) = v.rsplit_once(':').unwrap_or_else(|| usage());
                        (name.to_string(), bytes, Some(0))
                    }
                };
                c.latents.push((name, bytes.parse().unwrap_or_else(|_| usage()), rate.unwrap_or_else(|| usage())));
                c.scripts = true;
            }
            "--seconds" => c.seconds = Some(v.parse().unwrap_or_else(|_| usage())),
            "--audit" => c.audit = Some(v.parse().unwrap_or_else(|_| usage())),
            "--car-model" => {
                c.car_model = u64::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or_else(|_| usage())
            }
            "--gun" => c.gun = u64::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or_else(|_| usage()),
            "--model" => {
                c.model = u64::from_str_radix(v.trim_start_matches("0x"), 16).unwrap_or_else(|_| usage())
            }
            "--center" => {
                let p: Vec<f32> = v.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                if p.len() != 3 {
                    usage()
                }
                c.center = Some([p[0], p[1], p[2]]);
            }
            _ => usage(),
        }
    }
    c
}

/// Event arguments for FiveM: a msgpack array of one string of `n` bytes.
fn one_string(n: usize) -> Vec<u8> {
    let mut v = vec![0x91, 0xdb];
    v.extend_from_slice(&(n as u32).to_be_bytes());
    v.resize(v.len() + n, b'x');
    v
}

/// Where a bot is `t` seconds into its walk around `c`.
fn place(c: [f32; 3], radius: f32, speed: f32, phase: f32, t: f32, wander: bool) -> [f32; 3] {
    let w = speed / radius.max(0.5);
    let a = phase + w * t;
    if wander {
        // Figure eight; stands still 3 s out of every 15, then goes on from where it stood (the time walked
        // leaves the stops out: counting them made the bot jump 3 s of path ahead when it set off again).
        let cycle = t % 15.0;
        let walked = t - 3.0 * (t / 15.0).floor() - (cycle - 12.0).max(0.0);
        let a = phase + w * walked;
        [c[0] + radius * a.sin(), c[1] + radius * a.sin() * a.cos(), c[2]]
    } else {
        [c[0] + radius * a.cos(), c[1] + radius * a.sin(), c[2]]
    }
}

struct Bot {
    sock: UdpSocket,
    cl: Client,
    phase: f32,
    prev: Option<[f32; 3]>,
    model_set: bool,
    latent_sent: bool,
    shown: (i16, bool, u64, bool),
    last_show: u64,
    /// The showcase turn this bot last chatted in.
    said: usize,
    /// --activities: what this bot is doing, once there is a centre.
    acts: Option<activities::Acts>,
    /// --drops: what lies on the ground (id -> place, who dropped it), what this bot asked for, its last drop turn.
    ground: std::collections::BTreeMap<u32, ([f32; 3], u16)>,
    asked: std::collections::BTreeSet<u32>,
    drop_turn: u64,
}

/// The gait flags a client sends (bits 0-1: 1 walk, 2 run, 3 sprint).
fn gait(vel: [f32; 3]) -> u8 {
    let speed = (vel[0] * vel[0] + vel[1] * vel[1]).sqrt();
    if speed < 0.3 { 0 } else if speed < 2.2 { 1 } else if speed < 4.5 { 2 } else { 3 }
}

/// --audit: joins, stands still for `secs` after WELCOME, prints the report; the exit code is 1 on any FAIL.
/// A bot's socket; with --server room:..., the introducer is asked from it first (it sets the server's address).
fn bot_socket(c: &mut Cfg) -> UdpSocket {
    let sock = UdpSocket::bind("0.0.0.0:0").expect("socket");
    if let Some((room, intro)) = c.room.clone() {
        match vimp_proto::rendezvous::meet(&sock, intro, &room, Duration::from_secs(5), c.relay) {
            Ok((a, relayed)) => {
                if a != c.server {
                    println!("room {room}: {} {a}", if relayed { "through the introducer's relay at" } else { "the server is at" });
                }
                c.server = a;
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    sock
}

fn run_audit(c: &mut Cfg, secs: u64) -> i32 {
    let sock = bot_socket(c);
    sock.set_nonblocking(true).expect("nonblocking");
    let mut cl = Client::new(&format!("{}-audit", c.prefix));
    let mut audit = audit::Audit::default();
    let start = Instant::now();
    let ms = || start.elapsed().as_millis() as u64;
    let mut buf = [0u8; 2048];
    let mut joined: Option<u64> = None;
    println!("audit: joining {} for {secs} s...", c.server);
    loop {
        let now = ms();
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            if from == c.server {
                audit.on_datagram(&buf[..n], ms());
                cl.on_datagram(&buf[..n], ms());
            }
        }
        if let Some(why) = &cl.refused {
            println!("audit: refused: {why}");
            return 1;
        }
        if cl.id.is_some() && joined.is_none() {
            joined = Some(now);
            println!("audit: in as id {}", cl.id.unwrap());
        }
        if joined.is_none() && now > 15_000 {
            println!("audit: no WELCOME in 15 s");
            return 1;
        }
        if joined.is_some_and(|j| now - j >= secs * 1000) {
            let _ = sock.send_to(&cl.bye(), c.server);
            let report = audit.report();
            print!("{}", audit::table(&report));
            let worst = audit::Audit::worst(&report);
            println!("audit: {}", worst.word());
            return if worst == audit::Verdict::Fail { 1 } else { 0 };
        }
        for d in cl.tick(now) {
            let _ = sock.send_to(&d, c.server);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn main() {
    let mut c = cfg();
    if let Some(secs) = c.audit {
        std::process::exit(run_audit(&mut c, secs));
    }
    let recording = c.replay.as_deref().map(|path| {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
            eprintln!("cannot read {path}: {e}");
            std::process::exit(1)
        });
        let (rows, model) = rec::parse(&text);
        if rows.is_empty() {
            eprintln!("{path}: no rows");
            std::process::exit(1)
        }
        if let Some(m) = model {
            c.model = m;
        }
        println!("replay: {} rows, {:.1} s, model 0x{:016X}", rows.len(), rows.last().unwrap().0 as f32 / 1000.0, c.model);
        rows
    });
    let socks: Vec<UdpSocket> = (0..c.count).map(|_| bot_socket(&mut c)).collect();
    let mut bots: Vec<Bot> = socks
        .into_iter()
        .enumerate()
        .map(|(i, sock)| {
            sock.set_nonblocking(true).expect("nonblocking");
            let phase = i as f32 * std::f32::consts::TAU / c.count.max(1) as f32;
            let name = c.names.get(i).cloned().unwrap_or_else(|| format!("{}{}", c.prefix, i + 1));
            Bot {
                sock,
                cl: {
                    let mut cl = Client::new(&name);
                    // A bot's install key is of its name: the same bot is the same `license:` every run.
                    cl.key = Some(format!("bot{}", name.bytes().map(|b| format!("{b:02x}")).collect::<String>()).chars().chain("0".repeat(16).chars()).take(64).collect());
                    cl
                },
                phase,
                prev: None,
                model_set: false,
                latent_sent: false,
                shown: (i16::MIN, false, u64::MAX, false),
                last_show: 0,
                said: usize::MAX,
                acts: None,
                ground: Default::default(),
                asked: Default::default(),
                drop_turn: u64::MAX,
            }
        })
        .collect();
    let start = Instant::now();
    let ms = || start.elapsed().as_millis() as u64;
    let mut center = c.center;
    let mut walk_start: Option<u64> = None;
    let mut replay_start: Option<u64> = None;
    let mut last_flags = 0u8;
    let mut ghost_net: Option<u16> = None;
    let period = Duration::from_millis(1000 / SEND_HZ);
    let mut next_send = Instant::now();
    let mut next_status = 0u64;
    let mut buf = [0u8; 1500];
    println!("{} bot(s) -> {}", c.count, c.server);
    loop {
        let now = ms();
        if c.seconds.is_some_and(|s| now / 1000 >= s) {
            for b in bots.iter_mut() {
                let _ = b.sock.send_to(&b.cl.bye(), c.server);
            }
            println!("done: bye sent");
            return;
        }
        let n_bots = bots.len();
        if c.activities && now >= next_status {
            next_status = now + 10_000;
            let mut by: Vec<(String, usize)> = Vec::new();
            for b in &bots {
                if let Some(a) = &b.acts {
                    let k = format!("{:?}", a.stage()).to_lowercase();
                    match by.iter_mut().find(|e| e.0 == k) {
                        Some(e) => e.1 += 1,
                        None => by.push((k, 1)),
                    }
                }
            }
            if !by.is_empty() {
                println!("activities: {}", by.iter().map(|(k, n)| format!("{n} {k}")).collect::<Vec<_>>().join(", "));
            }
        }
        for (bi, b) in bots.iter_mut().enumerate() {
            while let Ok((n, _)) = b.sock.recv_from(&mut buf) {
                let had = b.cl.id;
                let said = b.cl.connecting.clone();
                // The moment it came, not the loop's: a PONG read late makes the shared clock late.
                b.cl.on_datagram(&buf[..n], ms());
                if b.cl.connecting != said {
                    if let Some(t) = &b.cl.connecting {
                        println!("{}: connecting: {}", b.cl.name, t.replace('\n', " | "));
                    }
                }
                if had.is_none() {
                    if let Some(id) = b.cl.id {
                        println!("{}: welcome, id {id}", b.cl.name);
                    }
                }
            }
            if let Some(r) = &b.cl.refused {
                eprintln!("{}: refused: {r}", b.cl.name);
                std::process::exit(1)
            }
            b.cl.events.clear();
            let Some(id) = b.cl.id else {
                for d in b.cl.tick(now) {
                    let _ = b.sock.send_to(&d, c.server);
                }
                continue;
            };
            if !b.model_set {
                b.cl.set_node(id, NODE_APPEARANCE, appearance(c.model, 0));
                b.model_set = true;
                if c.scripts {
                    b.cl.hello_latent();
                    b.cl.send_blob(blob::KIND_HELLO_SCRIPTS, &[]);
                    for (name, args) in &c.events {
                        b.cl.send_blob(blob::KIND_EVENT, &blob::event(name, args));
                    }
                }
                if c.drops {
                    b.cl.send_blob(blob::KIND_HELLO_DROPS, &[]);
                }
            }
            // Latent events wait for the server to say it puts them together.
            if b.cl.latent && !b.latent_sent {
                b.latent_sent = true;
                for (name, bytes, rate) in &c.latents {
                    b.cl.latent_event(name, &one_string(*bytes), *rate);
                    println!("{}: latent event {name}, {bytes} bytes", b.cl.name);
                }
            }
            for (kind, body) in std::mem::take(&mut b.cl.blobs) {
                let hex = |x: &[u8]| x.iter().take(48).map(|v| format!("{v:02x}")).collect::<String>();
                match kind {
                    blob::KIND_EVENT => {
                        if let Some((n, a)) = blob::read_event(&body) {
                            println!("{}: event {n} ({} bytes) {}", b.cl.name, a.len(), hex(&a));
                        }
                    }
                    blob::KIND_FILE => {
                        if let Some((r, p, x)) = blob::read_file(&body) {
                            println!("{}: file {r}/{p} ({} bytes)", b.cl.name, x.len());
                        }
                    }
                    blob::KIND_START => {
                        if let Some((r, s)) = blob::read_start(&body) {
                            println!("{}: start {r}: {}", b.cl.name, s.join(", "));
                        }
                    }
                    blob::KIND_STOP => {
                        if let Some(r) = blob::read_stop(&body) {
                            println!("{}: stop {r}", b.cl.name);
                        }
                    }
                    blob::KIND_STATE => {
                        if let Some((bag, k, v)) = blob::read_state(&body) {
                            println!("{}: state {bag}.{k} = {}", b.cl.name, hex(&v));
                        }
                    }
                    blob::KIND_CONVAR => {
                        if let Some((n, v)) = blob::read_convar(&body) {
                            println!("{}: convar {n} = {v}", b.cl.name);
                        }
                    }
                    blob::KIND_HELLO_DROPS => println!("{}: the server keeps weapons on the ground", b.cl.name),
                    blob::KIND_DROPPED => {
                        if let Some(d) = blob::read_dropped(&body) {
                            println!(
                                "{}: DROPPED #{} weapon 0x{:08X} by {} at {:.1} {:.1} {:.1}",
                                b.cl.name, d.id, d.weapon, d.by, d.pos[0], d.pos[1], d.pos[2]
                            );
                            b.ground.insert(d.id, (d.pos, d.by));
                        }
                    }
                    blob::KIND_PICKED => {
                        if let Some((d, by)) = blob::read_picked(&body) {
                            let who = if by == 0 { "gone".to_string() } else if Some(by) == b.cl.id { "us".to_string() } else { format!("player {by}") };
                            println!("{}: PICKED #{d} -> {who}", b.cl.name);
                            b.ground.remove(&d);
                        }
                    }
                    k => println!("{}: blob kind {k}, {} bytes", b.cl.name, body.len()),
                }
            }
            if let (true, Some(at)) = (c.drops, b.prev) {
                // Turns of 15 s: bot (turn % count) drops the gun where it is.
                let turn = now / 15_000;
                if turn > 0 && turn as usize % n_bots == bi && b.drop_turn != turn {
                    b.drop_turn = turn;
                    b.cl.send_blob(blob::KIND_DROP, &blob::drop(c.gun, 0, at));
                    println!("{}: DROP 0x{:08X} at {:.1} {:.1} {:.1}", b.cl.name, c.gun, at[0], at[1], at[2]);
                }
                let me = b.cl.id;
                let near: Vec<u32> = b
                    .ground
                    .iter()
                    .filter(|(k, (p, by))| {
                        Some(*by) != me && !b.asked.contains(k) && (p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2) <= 3.5 * 3.5
                    })
                    .map(|(k, _)| *k)
                    .collect();
                for k in near {
                    b.asked.insert(k);
                    b.cl.send_blob(blob::KIND_PICKUP, &blob::pickup(k));
                    println!("{}: PICKUP #{k}", b.cl.name);
                }
            }
            if c.showcase && now - b.last_show >= 250 {
                b.last_show = now;
                let k = (b.phase / std::f32::consts::TAU * c.count.max(1) as f32).round() as usize % 3;
                let t = now / 1000;
                // 0: health goes down to 20 and back up, then down for good for 4 s; 1: a pistol, aiming half the
                // time; 2: unhurt.
                let want: (i16, bool, u64, bool) = match k {
                    0 => {
                        let s = (t % 30) as i16;
                        if s >= 26 {
                            (0, true, 0, false)
                        } else {
                            (164 - (if s < 13 { s } else { 26 - s }) * 11, false, 0, false)
                        }
                    }
                    1 => (120, false, 0x362C_337E, t % 8 >= 4),
                    _ => (164, false, 0, false),
                };
                if want.0 != b.shown.0 || want.1 != b.shown.1 {
                    b.cl.set_node(id, NODE_HEALTH, health(want.0, want.1));
                }
                if want.2 != b.shown.2 || want.3 != b.shown.3 {
                    b.cl.set_node(id, NODE_WEAPON, weapon(want.2, want.3));
                }
                b.shown = want;
                // And a chat line now and then, the bots taking turns (one every 6 s).
                const LINES: [&str; 6] = [
                    "anyone up for a race at the port?",
                    "on my way, two minutes",
                    "¿alguien me lleva? estoy sin auto",
                    "careful, Mateo has a pistol",
                    "meet at the beach, near the pier",
                    "gg, that was close",
                ];
                let turn = (t / 6) as usize;
                if t % 6 == 3 && turn % c.count.max(1) == k % c.count.max(1) && b.said != turn {
                    b.said = turn;
                    b.cl.send_blob(blob::KIND_CHAT, LINES[turn % LINES.len()].as_bytes());
                }
            }
            let name_of = |cl: &Client, net: u16| {
                cl.remotes.get(&net).and_then(|r| r.nodes.get(&NODE_IDENTITY)).map(|n| String::from_utf8_lossy(&n.1).into_owned())
            };
            if let Some(rows) = &recording {
                let rs = *replay_start.get_or_insert(now);
                let len = rows.last().unwrap().0.max(1);
                // A loop, with a 1 s pause on the last pose.
                let at = (now - rs) % (len + 1000);
                let i = rows.partition_point(|(t, _)| *t <= at).saturating_sub(1);
                let mut q = rows[i].1;
                q.pos[0] += c.offset[0];
                q.pos[1] += c.offset[1];
                if q.flags & F_JUMP != 0 && last_flags & F_JUMP == 0 {
                    b.cl.event(id, EVENT_JUMP, vec![], now);
                }
                last_flags = q.flags;
                b.cl.send_move(id, q, now);
            } else if let Some(want) = &c.ghost {
                if ghost_net.is_none() {
                    ghost_net = b.cl.remotes.keys().copied().find(|&n| name_of(&b.cl, n).as_deref() == Some(want.as_str()));
                    if let Some(n) = ghost_net {
                        println!("ghost of {want} (net {n}), {:.1} s behind", c.delay);
                    }
                }
                let show = b.cl.server_now(now).map(|t| t.wrapping_sub((c.delay * 1000.0) as u32));
                let p = ghost_net.and_then(|n| b.cl.remotes.get(&n)).zip(show).and_then(|(r, t)| r.timeline.at(t));
                if let Some(mut q) = p {
                    q.pos[0] += c.offset[0];
                    q.pos[1] += c.offset[1];
                    b.cl.send_move(id, q, now);
                }
            } else {
                if center.is_none() {
                    // Beside the first player who is not a bot.
                    let human = b.cl.remotes.iter().find(|(&n, r)| {
                        !r.timeline.is_empty() && name_of(&b.cl, n).is_some_and(|s| !s.starts_with(&c.prefix) && !c.names.contains(&s))
                    });
                    if let Some((&n, r)) = human {
                        let p = r.timeline.at(r.timeline.last_t().unwrap()).unwrap();
                        println!("following {} (net {n}): circles around {:.1} {:.1} {:.1}", name_of(&b.cl, n).unwrap(), p.pos[0], p.pos[1], p.pos[2]);
                        center = Some(if c.activities { p.pos } else { [p.pos[0] + c.radius + 2.0, p.pos[1], p.pos[2]] });
                    }
                }
                if let (Some(ctr), true) = (center, c.activities) {
                    let (cm, gun, deg) = (c.car_model, c.gun, c.degrees);
                    b.acts.get_or_insert_with(|| activities::Acts::new(bi, n_bots, ctr, now, cm, gun, deg)).step(&mut b.cl, id, now);
                } else if let Some(ctr) = center {
                    let ws = *walk_start.get_or_insert(now);
                    let t = (now - ws) as f32 / 1000.0;
                    let p = place(ctr, c.radius, c.speed, b.phase, t, c.wander);
                    let dt = 1.0 / SEND_HZ as f32;
                    let vel = b.prev.map_or([0.0; 3], |q| [(p[0] - q[0]) / dt, (p[1] - q[1]) / dt, 0.0]);
                    b.prev = Some(p);
                    // GTA heading: 0 = north (+y), counter-clockwise; radians, as this game build reads it
                    // (--degrees: degrees, as the bot sent before).
                    let heading = if vel[0].abs() + vel[1].abs() > 0.01 {
                        let r = (-vel[0]).atan2(vel[1]);
                        if c.degrees { r.to_degrees().rem_euclid(360.0) } else { r }
                    } else {
                        0.0
                    };
                    b.cl.send_move(id, Pose { pos: p, heading, vel, flags: gait(vel), rot: [0.0; 2] }, now);
                }
            }
            for d in b.cl.tick(now) {
                let _ = b.sock.send_to(&d, c.server);
            }
        }
        // A steady 20 a second: the next send is due a period after the last one was, not a period after this
        // round of work ended (that made it slower than 20 Hz, the slower the more bots).
        next_send += period;
        let left = next_send.saturating_duration_since(Instant::now());
        if left.is_zero() {
            next_send = Instant::now();
        } else {
            std::thread::sleep(left);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::place;

    /// --wander stops 3 s in every 15 and sets off again from where it stood: no step jumps.
    #[test]
    fn wander_never_jumps() {
        let (c, r, v) = ([0.0, 0.0, 0.0], 5.0, 1.4);
        let mut prev = place(c, r, v, 0.3, 0.0, true);
        for k in 1..=1200 {
            let p = place(c, r, v, 0.3, k as f32 * 0.05, true);
            let d = ((p[0] - prev[0]).powi(2) + (p[1] - prev[1]).powi(2)).sqrt();
            assert!(d < v * 0.05 * 1.6, "step {k}: {d:.2} m");
            prev = p;
        }
    }
}
