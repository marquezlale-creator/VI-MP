//! Discord Rich Presence while `vimp play --wait` runs the game: "In a VI:MP server, with 4 other players, for
//! 12 minutes" on the player's Discord profile. Discord's desktop app takes it over its local IPC (the pipe
//! `\\.\pipe\discord-ipc-N` on Windows, a socket of that name on Linux and macOS): frames of an opcode, a length and
//! JSON. Nothing goes over the Internet from here; Discord shows it to the player's friends.
//!
//! What it shows comes from the game's status file (gamestatus.rs): the state, and what the server's scripts asked
//! for with FiveM's natives (`SetRichPresence`, `SetDiscordAppId`, `SetDiscordRichPresenceAsset`...). A Discord
//! application id is needed: the server's (SetDiscordAppId), else `discord_app_id` in config.ini; with neither,
//! nothing is shown. `discord=0` in config.ini turns it off whatever the server asks. The server's address is shown
//! only with `discord_show_server=1`. (Ideas from Kerosene's and gecko-vimp's Discord status.)

use crate::gamestatus::GameStatus;
use std::io::{self, Read, Write};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

pub const OP_HANDSHAKE: u32 = 0;
pub const OP_FRAME: u32 = 1;

/// How often a missing Discord is looked for again.
const RETRY: Duration = Duration::from_secs(15);

pub fn frame(op: u32, json: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + json.len());
    v.extend_from_slice(&op.to_le_bytes());
    v.extend_from_slice(&(json.len() as u32).to_le_bytes());
    v.extend_from_slice(json.as_bytes());
    v
}

pub fn read_frame(r: &mut impl Read) -> io::Result<(u32, String)> {
    let mut head = [0u8; 8];
    r.read_exact(&mut head)?;
    let op = u32::from_le_bytes(head[..4].try_into().unwrap());
    let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
    if len > 64 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too long"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok((op, String::from_utf8_lossy(&body).into_owned()))
}

/// A Discord application id: digits only (a snowflake).
pub fn valid_app(id: &str) -> bool {
    (15..=21).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Activity {
    pub details: String,
    pub state: String,
    pub start_s: u64,
    pub large_image: String,
    pub large_text: String,
    pub small_image: String,
    pub small_text: String,
    pub buttons: Vec<(String, String)>,
}

/// The settings from config.ini.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub off: bool,
    pub app: String,
    pub show_server: bool,
}

/// The application to use and what to show for `st` (None: show nothing), `start_s` being when the player joined.
pub fn wanted(st: Option<&GameStatus>, cfg: &Settings, start_s: u64) -> Option<(String, Activity)> {
    if cfg.off {
        return None;
    }
    let st = st?;
    let rp = |k: &str| st.presence.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    let server_app = rp("app").filter(|a| valid_app(a));
    let app = server_app.map(str::to_string).or_else(|| valid_app(cfg.app.trim()).then(|| cfg.app.trim().to_string()))?;
    let (details, state) = match st.state.as_str() {
        "connected" => (
            rp("text").unwrap_or("In a VI:MP server").to_string(),
            match st.players {
                0 => "Alone on the server".to_string(),
                1 => "With 1 other player".to_string(),
                n => format!("With {n} other players"),
            },
        ),
        "connecting" | "waiting" => ("Joining a VI:MP server".to_string(), "Connecting".to_string()),
        _ => return None,
    };
    let mut a = Activity { details, state, start_s, ..Default::default() };
    // The default images belong to the default application; a server's own application brings its own.
    a.large_image = rp("asset").map(str::to_string).unwrap_or_else(|| if server_app.is_none() { "vimp".into() } else { String::new() });
    a.large_text = rp("asset_text").map(str::to_string).unwrap_or_else(|| if cfg.show_server { st.server.clone() } else { "VI:MP".into() });
    a.small_image = rp("small").unwrap_or("").to_string();
    a.small_text = rp("small_text").unwrap_or("").to_string();
    for k in ["button1", "button2"] {
        if let Some((label, url)) = rp(k).and_then(|v| v.split_once('\t')) {
            if (url.starts_with("https://") || url.starts_with("http://")) && !label.trim().is_empty() {
                a.buttons.push((label.trim().to_string(), url.trim().to_string()));
            }
        }
    }
    Some((app, a))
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

/// Discord takes 2 to 128 characters in a text.
fn text(s: &str) -> String {
    let mut t: String = s.chars().take(128).collect();
    while t.chars().count() < 2 {
        t.push(' ');
    }
    jstr(&t)
}

pub fn handshake_json(app: &str) -> String {
    format!("{{\"v\":1,\"client_id\":{}}}", jstr(app))
}

pub fn set_activity_json(pid: u32, a: Option<&Activity>, nonce: u64) -> String {
    let act = match a {
        None => String::new(),
        Some(a) => {
            let mut f = vec![format!("\"details\":{}", text(&a.details)), format!("\"state\":{}", text(&a.state))];
            if a.start_s > 0 {
                f.push(format!("\"timestamps\":{{\"start\":{}}}", a.start_s));
            }
            let mut assets = Vec::new();
            for (k, v) in [("large_image", &a.large_image), ("large_text", &a.large_text), ("small_image", &a.small_image), ("small_text", &a.small_text)] {
                if !v.is_empty() {
                    assets.push(format!("{}:{}", jstr(k), if k.ends_with("text") { text(v) } else { jstr(v) }));
                }
            }
            if !assets.is_empty() {
                f.push(format!("\"assets\":{{{}}}", assets.join(",")));
            }
            if !a.buttons.is_empty() {
                let b: Vec<String> = a.buttons.iter().take(2).map(|(l, u)| format!("{{\"label\":{},\"url\":{}}}", jstr(&l.chars().take(32).collect::<String>()), jstr(u))).collect();
                f.push(format!("\"buttons\":[{}]", b.join(",")));
            }
            format!(",\"activity\":{{{}}}", f.join(","))
        }
    };
    format!("{{\"cmd\":\"SET_ACTIVITY\",\"args\":{{\"pid\":{pid}{act}}},\"nonce\":\"{nonce}\"}}")
}

pub trait Pipe: Read + Write + Send {}
impl<T: Read + Write + Send> Pipe for T {}

/// Discord's IPC, the first of discord-ipc-0..9 that answers.
fn connect() -> Option<Box<dyn Pipe>> {
    #[cfg(windows)]
    {
        for i in 0..10 {
            if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(format!(r"\\.\pipe\discord-ipc-{i}")) {
                return Some(Box::new(f));
            }
        }
        None
    }
    #[cfg(unix)]
    {
        let dir = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"].iter().find_map(std::env::var_os).map(std::path::PathBuf::from).unwrap_or_else(|| "/tmp".into());
        connect_in(&dir)
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

#[cfg(unix)]
fn connect_in(dir: &std::path::Path) -> Option<Box<dyn Pipe>> {
    for i in 0..10 {
        if let Ok(s) = std::os::unix::net::UnixStream::connect(dir.join(format!("discord-ipc-{i}"))) {
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            return Some(Box::new(s));
        }
    }
    None
}

/// Says hello as `app` and waits for READY.
fn open(mut p: Box<dyn Pipe>, app: &str) -> io::Result<Box<dyn Pipe>> {
    p.write_all(&frame(OP_HANDSHAKE, &handshake_json(app)))?;
    let (op, body) = read_frame(&mut p)?;
    if op != OP_FRAME || !body.contains("\"READY\"") {
        return Err(io::Error::other(format!("Discord did not accept the application: {body}")));
    }
    Ok(p)
}

fn send(p: &mut Box<dyn Pipe>, a: Option<&Activity>, nonce: u64) -> io::Result<()> {
    p.write_all(&frame(OP_FRAME, &set_activity_json(std::process::id(), a, nonce)))?;
    let (_, body) = read_frame(p)?;
    if body.contains("\"evt\":\"ERROR\"") {
        return Err(io::Error::other(format!("Discord refused the status: {body}")));
    }
    Ok(())
}

/// The status in Discord, kept on a thread of its own (Discord may be slow, closed, or started later).
pub struct Presence {
    tx: Sender<Option<(String, Activity)>>,
    last: Option<Option<(String, Activity)>>,
}

impl Presence {
    pub fn start(log: fn(&str)) -> Presence {
        let (tx, rx) = channel::<Option<(String, Activity)>>();
        let run = move || {
            let mut want: Option<(String, Activity)> = None;
            let mut conn: Option<(String, Box<dyn Pipe>)> = None;
            let mut tried: Option<Instant> = None;
            let mut nonce = 0u64;
            let mut dirty = false;
            loop {
                match rx.recv_timeout(RETRY) {
                    Ok(w) => {
                        want = w;
                        dirty = true;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if !dirty {
                    continue;
                }
                let Some((app, act)) = &want else {
                    if let Some((_, p)) = conn.as_mut() {
                        nonce += 1;
                        if send(p, None, nonce).is_err() {
                            conn = None;
                        }
                    }
                    dirty = false;
                    continue;
                };
                if conn.as_ref().is_some_and(|(a, _)| a != app) {
                    conn = None; // another application: say hello again
                }
                if conn.is_none() {
                    if tried.is_some_and(|t| t.elapsed() < RETRY) {
                        continue;
                    }
                    tried = Some(Instant::now());
                    match connect().map(|p| open(p, app)) {
                        Some(Ok(p)) => {
                            log("discord: showing the game's status");
                            conn = Some((app.clone(), p));
                        }
                        Some(Err(e)) => {
                            log(&format!("discord: {e}"));
                            continue;
                        }
                        None => continue, // Discord is not running: look again later
                    }
                }
                let (_, p) = conn.as_mut().unwrap();
                nonce += 1;
                match send(p, Some(act), nonce) {
                    Ok(()) => dirty = false,
                    Err(e) => {
                        log(&format!("discord: {e}"));
                        conn = None;
                    }
                }
            }
        };
        let _ = std::thread::Builder::new().name("discord".into()).spawn(run);
        Presence { tx, last: None }
    }

    /// What to show now; sent on only when it changed.
    pub fn set(&mut self, w: Option<(String, Activity)>) {
        if self.last.as_ref() != Some(&w) {
            self.last = Some(w.clone());
            let _ = self.tx.send(w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(players: u32) -> GameStatus {
        GameStatus { state: "connected".into(), server: "203.0.113.5:7788".into(), id: 3, players, ..Default::default() }
    }
    const APP: &str = "1234567890123456789";

    #[test]
    fn nothing_without_an_application_or_when_off() {
        let st = connected(2);
        assert_eq!(wanted(Some(&st), &Settings::default(), 0), None, "no application id anywhere");
        let cfg = Settings { app: APP.into(), ..Default::default() };
        assert!(wanted(Some(&st), &cfg, 0).is_some());
        assert_eq!(wanted(Some(&st), &Settings { off: true, ..cfg.clone() }, 0), None, "discord=0 wins");
        assert_eq!(wanted(None, &cfg, 0), None, "the game is not running");
        let lost = GameStatus { state: "lost".into(), ..st };
        assert_eq!(wanted(Some(&lost), &cfg, 0), None);
    }

    #[test]
    fn what_the_server_asks_for_is_shown_and_the_address_only_when_allowed() {
        let mut st = connected(4);
        let cfg = Settings { app: APP.into(), ..Default::default() };
        let (app, a) = wanted(Some(&st), &cfg, 1_700_000_000).unwrap();
        assert_eq!((app.as_str(), a.details.as_str(), a.state.as_str()), (APP, "In a VI:MP server", "With 4 other players"));
        assert_eq!((a.large_image.as_str(), a.large_text.as_str()), ("vimp", "VI:MP"), "no address by default");
        let shown = wanted(Some(&st), &Settings { show_server: true, ..cfg.clone() }, 0).unwrap().1;
        assert_eq!(shown.large_text, "203.0.113.5:7788");
        st.presence.insert("app".into(), "999999999999999999".into());
        st.presence.insert("text".into(), "Racing at the docks".into());
        st.presence.insert("button1".into(), "Join our Discord\thttps://discord.gg/example".into());
        st.presence.insert("button2".into(), "Bad\tjavascript:alert(1)".into());
        let (app, a) = wanted(Some(&st), &cfg, 0).unwrap();
        assert_eq!((app.as_str(), a.details.as_str(), a.large_image.as_str()), ("999999999999999999", "Racing at the docks", ""));
        assert_eq!(a.buttons, vec![("Join our Discord".to_string(), "https://discord.gg/example".to_string())]);
        st.presence.insert("app".into(), "not-a-number".into());
        assert_eq!(wanted(Some(&st), &cfg, 0).unwrap().0, APP, "a bad id from the server falls back");
    }

    #[test]
    fn the_frames_are_what_discord_reads() {
        let f = frame(OP_HANDSHAKE, &handshake_json(APP));
        assert_eq!(&f[..4], &[0, 0, 0, 0]);
        assert_eq!(read_frame(&mut &f[..]).unwrap(), (0, format!("{{\"v\":1,\"client_id\":\"{APP}\"}}")));
        let a = Activity { details: "x".into(), state: "In \"quotes\"".into(), start_s: 5, large_image: "vimp".into(), ..Default::default() };
        let j = set_activity_json(42, Some(&a), 7);
        assert_eq!(
            j,
            r#"{"cmd":"SET_ACTIVITY","args":{"pid":42,"activity":{"details":"x ","state":"In \"quotes\"","timestamps":{"start":5},"assets":{"large_image":"vimp"}}},"nonce":"7"}"#
        );
        assert_eq!(set_activity_json(42, None, 8), r#"{"cmd":"SET_ACTIVITY","args":{"pid":42},"nonce":"8"}"#);
        let long = [0u8, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f];
        assert!(read_frame(&mut &long[..]).is_err(), "a huge length is refused");
    }

    #[cfg(unix)]
    #[test]
    fn talks_to_a_discord_on_the_socket() {
        let dir = std::env::temp_dir().join(format!("vimp-discord-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.join("discord-ipc-0")).unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (op, hello) = read_frame(&mut s).unwrap();
            s.write_all(&frame(1, r#"{"cmd":"DISPATCH","evt":"READY","data":{}}"#)).unwrap();
            let (op2, set) = read_frame(&mut s).unwrap();
            s.write_all(&frame(1, r#"{"cmd":"SET_ACTIVITY","evt":null,"data":{}}"#)).unwrap();
            (op, hello, op2, set)
        });
        let mut p = open(connect_in(&dir).unwrap(), APP).unwrap();
        let a = Activity { details: "In a VI:MP server".into(), state: "Alone on the server".into(), ..Default::default() };
        send(&mut p, Some(&a), 1).unwrap();
        let (op, hello, op2, set) = server.join().unwrap();
        assert_eq!((op, op2), (OP_HANDSHAKE, OP_FRAME));
        assert!(hello.contains(APP) && set.contains("\"details\":\"In a VI:MP server\""), "{hello} {set}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
