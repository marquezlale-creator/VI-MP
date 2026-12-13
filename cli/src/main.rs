//! `vimp`: everything around the game for VI:MP, from a terminal or from a launcher.
//!
//! - `vimp servers`: the saved servers, each asked who it is (INFO), with players and ping.
//! - `vimp install` / `remove` / `status`: the client (ViceHook.dll, vimp.asi, vimp.ini) in the game layer's mods
//!   folder. The layer is larp (or a fork of it), VIctory (Raptor...) or Darner, found in the folder config `larp`
//!   names, or a custom command (runtime.rs).
//! - `vimp play [server]`: installs (only for as long as the game runs: modguard.rs), then starts the layer with the graphics asked for and the server, name and
//!   mode (freeroam by default) for the client. A launcher passes its own graphics as LARP_* variables
//!   (they are kept) or as flags; `vimp` adds the multiplayer part.
//! - `vimp host` / `bots`: vimp-server and vimp-bot, beside vimp.exe.
//! - `vimp update`: the latest release from GitHub, put beside vimp.exe (update.rs). The window checks on
//!   opening (config `auto_update`: auto, notify or off; `update_channel`: stable or beta).
//!
//! Settings are in config.ini (`vimp config` says where). Std only.

#[cfg(windows)]
mod audio;
mod client_digest;
mod hostcfg;
mod ini;
mod masterlist;
mod modguard;
mod runtime;
mod update;
#[cfg(windows)]
mod nui;
mod gamestatus;
// Used by `vimp play --wait`, which runs on Windows; its tests run everywhere.
#[cfg_attr(not(windows), allow(dead_code))]
mod discord;
#[cfg(windows)]
mod window;

use std::collections::BTreeMap;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use ini::Ini;
use runtime::{Family, Runtime};
use vimp_proto::{info_request, ServerInfo, DEFAULT_PORT, VERSION};

const USAGE: &str = "\
vimp: VI:MP for larp, its forks, VIctory and Darner (GTA VI multiplayer)

  vimp                                   the window: servers on this PC, the network and saved ones
  vimp servers [--json] [--timeout ms]   saved servers, with name, players, ping, tags; --best: the one to join now
  vimp servers add <name> <host[:port]|code>
  vimp code <ip[:port]>|<code>          a join code for an address (7ZK3M-9QD2H), or the address of one
  vimp servers remove <name>
  vimp info <host[:port]> [--json]       ask one server
  vimp install [--larp DIR]              copy ViceHook.dll, vimp.asi (and vimp.ini once) into the layer's mods,
                                         until `vimp remove` or the end of the next game `vimp play` starts
  vimp remove  [--larp DIR]              take them out (and put back what `vimp play` set aside)
  vimp status  [--larp DIR] [--json]     is VI:MP installed there, and up to date?
  (--larp DIR: the game layer's folder or program: larp, a larp fork, VIctory or Darner; --runtime
   auto|larp|victory|darner|custom picks one: `vimp config runtime ...`; custom also needs runtime_command,
   with {game} for the game exe, and runtime_mods)
  vimp play [server] [options]           install, then start the game connected; when it closes, the client
                                         comes out of the layer's mods again (a game opened without VI:MP
                                         then runs without it)
  vimp host [--lan] [--port 7788] [--name N] [--spawn x,y,z[,h]] [--max 32] [--password P] [--cfg FILE]
                                         run vimp-server here (--cfg: a server.cfg, e.g. the window's Host server one)
  vimp bots [vimp-bot options]           run vimp-bot here (test players)
  vimp config [key [value]]              show or change config.ini ([vimp] section)
  vimp update [--check] [--force] [--beta|--stable]
                                         install the latest release from GitHub over this one (--check: only
                                         say if there is one; --beta: pre-releases too, for this run). The
                                         window checks when it opens: `vimp config auto_update auto|notify|off`
                                         (default auto), `vimp config update_channel stable|beta` (default stable)

play options:
  server               a saved name, host or host:port (default: config server, else 127.0.0.1:7788)
  --larp DIR           the layer's folder (bin\\larp.exe, victory.exe...)  --game EXE   game_scarlett_master.exe
  --runtime F          auto (default), larp, victory, darner or custom
  --name NAME          your name over your head (default: config name, else this PC's name)
  --password P         the server's password, for a locked server
  --freeroam | --story freeroam (default): the client turns the story off and starts you where the
                       server says; story: your save as it is
  --resolution WxH     e.g. 2560x1440 or 4k      --fps N        frame rate cap
  --upscaler off|dlss|fsr|dittosr                --quality native|quality|balanced|performance|...
  --fg off|2x|3x|4x    frame generation          --fg-gen dlss|fsr|mvfg|ditto
  --controls mnk|pad   --console x|s             --data DIR --cache DIR   the layer's save and cache folders
  --save               freeroam starting from your save (default in freeroam: no save game, a data
                       folder of VI:MP's own, <larp>\\vimp\\<name>\\data or, for VIctory and Darner,
                       %LOCALAPPDATA%\\ViMP\\<layer>\\<name>\\data, made once from the layer's without the
                       saves; settings and profile kept, the game's autosaves there cleared on every
                       start, your story is never touched)
  --set KEY=VALUE      any variable for the game (LARP_PERF_OVERLAY=1...)
  --vimp key=value     any client setting of vimp.ini for this start (debug=0, tags=0...)
  --log FILE           the layer's output (default: <folder>\\vimp-play-<name>.log; -2, -3... if in use)
  --wait               stay until the game ends (a launcher can then stop it by stopping vimp)
  --no-install         start without copying the client (nor taking it out after)
  --no-skip-intro      keep the game's startup logos and intro movies (default: skipped with the game's
                       -skipToIIS, larp and its forks; `vimp config skip_intro off` keeps them every time)
  --dry-run            print what would start, start nothing
  -- ARGS              more arguments for the layer's `run` (e.g. --stream-budget 4096); a second `--`
                       starts the game's own
Ray tracing: larp always uses the host's on NVIDIA; there is no switch.
The graphics options are larp's and Darner's (LARP_*, DARNER_*); VIctory forks take their own with --set.
";

/// A config value that turns something off: off, 0, false or no.
fn is_off(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "false" | "no")
}

fn fail(msg: impl AsRef<str>) -> ExitCode {
    eprintln!("vimp: {}", msg.as_ref());
    ExitCode::from(1)
}

// ---- where things are ---------------------------------------------------------------------------

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."))
}

/// config.ini: VIMP_CONFIG, else beside vimp.exe if one is there (a portable copy), else %APPDATA%\VI:MP.
fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("VIMP_CONFIG") {
        return PathBuf::from(p);
    }
    let beside = exe_dir().join("config.ini");
    if beside.exists() {
        return beside;
    }
    match std::env::var_os("APPDATA") {
        Some(a) => PathBuf::from(a).join("ViMP").join("config.ini"),
        None => beside,
    }
}

/// The server the window hosts: server.cfg (and its resources folder) in a `server` folder beside config.ini.
fn host_cfg_path() -> PathBuf {
    config_path().parent().map(Path::to_path_buf).unwrap_or_else(exe_dir).join("server").join("server.cfg")
}

struct Ctx {
    cfg: Ini,
    cfg_path: PathBuf,
}

impl Ctx {
    fn load() -> Ctx {
        let cfg_path = config_path();
        Ctx { cfg: Ini::load(&cfg_path), cfg_path }
    }

    fn get(&self, key: &str) -> Option<String> {
        self.cfg.get("vimp", key)
    }

    fn save(&self) -> Result<(), String> {
        self.cfg.save(&self.cfg_path).map_err(|e| format!("cannot write {}: {e}", self.cfg_path.display()))
    }

    /// The first file that exists: the config's key, then each candidate.
    fn find(&self, key: &str, candidates: &[PathBuf]) -> Option<PathBuf> {
        if let Some(p) = self.get(key) {
            let p = PathBuf::from(p);
            return p.exists().then_some(p);
        }
        candidates.iter().find(|p| p.exists()).cloned()
    }

    /// vimp.asi: beside vimp.exe (a release), or the repo's build (vimp.exe in target\release).
    fn asi(&self) -> Option<PathBuf> {
        let d = exe_dir();
        self.find("asi", &[d.join("vimp.asi"), d.join("mods").join("vimp.asi"), d.join(r"..\..\build\client\Release\vimp.asi")])
    }

    fn vicehook(&self) -> Option<PathBuf> {
        let d = exe_dir();
        self.find(
            "vicehook",
            &[d.join("ViceHook.dll"), d.join("mods").join("ViceHook.dll"), d.join(r"..\..\..\vicehook\build\Release\ViceHook.dll")],
        )
    }

    fn ini_example(&self) -> Option<PathBuf> {
        let d = exe_dir();
        [d.join("vimp.ini.example"), d.join(r"..\..\client\vimp.ini.example")].into_iter().find(|p| p.exists())
    }

    /// ViceHook's loader (xinput1_4.dll), for a layer with no mods loader of its own: in `loader\` beside
    /// vimp.exe (a release), or ViceHook's build.
    fn loader(&self) -> Option<PathBuf> {
        let d = exe_dir();
        self.find(
            "loader",
            &[
                d.join("loader").join("xinput1_4.dll"),
                d.join(r"..\..\..\vicehook\build\Release\xinput1_4.dll"),
                d.join(r"..\..\..\vicehook\build\loader\Release\xinput1_4.dll"),
            ],
        )
    }

    /// The game layer: --larp (a folder or a program), the config's `larp`, else VIMP_LARP; its family from
    /// --runtime, the config's `runtime`, else found in the folder.
    fn runtime(&self, given: Option<String>, family: Option<String>) -> Result<Runtime, String> {
        let want = Family::parse(&family.or_else(|| self.get("runtime")).unwrap_or_default())?;
        let p = given
            .or_else(|| self.get("larp"))
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("VIMP_LARP").map(PathBuf::from).filter(|p| p.exists()));
        let p = match (p, want) {
            (Some(p), _) => p,
            (None, Some(Family::Custom)) => exe_dir(),
            (None, _) => return Err("no game folder: pass --larp DIR or run `vimp config larp DIR` (larp, VIctory or Darner)".into()),
        };
        Runtime::open(&p, want, self.get("runtime_command"), self.get("runtime_mods"))
    }
}

/// Whether `p` is a game layer's folder or program VI:MP knows (any family).
fn is_layer(p: &Path) -> bool {
    runtime::detect(p, None).is_ok()
}

// ---- install ------------------------------------------------------------------------------------

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

#[derive(PartialEq, Debug)]
enum Copied {
    Same,
    Copied,
    /// It differs, but a running game holds the old one: that one stays.
    InUse,
}

fn copy_if_changed(from: &Path, to: &Path) -> Result<Copied, String> {
    if to.exists() && same_file(from, to) {
        return Ok(Copied::Same);
    }
    match std::fs::copy(from, to) {
        Ok(_) => Ok(Copied::Copied),
        Err(e) if to.exists() && (e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32)) => {
            Ok(Copied::InUse)
        }
        Err(e) => Err(format!("cannot copy {} to {}: {e}", from.display(), to.display())),
    }
}

/// One file of the client and what install() did with it.
#[derive(PartialEq, Debug)]
enum Part {
    /// The one in larp\mods is the same as ours.
    Same,
    /// It was missing or another version: ours is there now.
    Copied,
    /// It is another version, but a running game holds it: the old one stays.
    InUse,
    /// We have none to copy; the one already in larp\mods stays.
    Kept,
}

/// The client files: ViceHook.dll first (vimp.asi needs it), then vimp.asi.
fn client_files(ctx: &Ctx) -> [(&'static str, Option<PathBuf>); 2] {
    [("ViceHook.dll", ctx.vicehook()), ("vimp.asi", ctx.asi())]
}

/// The name of ViceHook's loader, beside the layer's program.
const LOADER: &str = "xinput1_4.dll";

/// Where the loader goes: beside the layer's program (Windows takes that copy of xinput1_4.dll first).
fn loader_path(rt: &Runtime) -> PathBuf {
    rt.exe.parent().map(Path::to_path_buf).unwrap_or_default().join(LOADER)
}

/// Whether `p` is ViceHook's loader (and not some other xinput1_4.dll, such as a layer's own proxy).
/// The loader keeps its strings as UTF-16 (wide Windows paths), so both encodings are checked.
fn is_our_loader(p: &Path) -> bool {
    runtime::file_has(p, "ViceHookLoader") || runtime::file_has(p, "ViceHook.dll")
}

/// The files of the client for this layer: ViceHook.dll and vimp.asi in its mods folder, and ViceHook's loader
/// beside its program when it has no mods loader of its own.
fn client_targets(ctx: &Ctx, rt: &Runtime) -> Vec<(&'static str, Option<PathBuf>, PathBuf)> {
    let mut v: Vec<(&'static str, Option<PathBuf>, PathBuf)> =
        client_files(ctx).into_iter().map(|(name, src)| (name, src, rt.mods.join(name))).collect();
    if rt.loader {
        v.push((LOADER, ctx.loader(), loader_path(rt)));
    }
    v
}

/// What the client in the layer's mods looks like, without changing anything: one word per file for people
/// (`ready`, `missing`, `other version`, `not from this release`, `installed`), and whether Connect can fix.
fn client_state(ctx: &Ctx, rt: &Runtime) -> Vec<(&'static str, &'static str, bool)> {
    let release = exe_dir();
    client_targets(ctx, rt)
        .into_iter()
        .map(|(name, src, dst)| {
            let bad_source = |s: &Path| {
                client_digest::tracked_key(name).is_some_and(|key| !client_digest::matches(&release, key, s))
            };
            match (src, dst.is_file()) {
                (Some(s), true) if bad_source(&s) => (name, "not from this release", false),
                (Some(s), true) if same_file(&s, &dst) => (name, "ready", true),
                (Some(_), true) => (name, "other version", true),
                (Some(s), false) if bad_source(&s) => (name, "not from this release", false),
                (Some(_), false) => (name, "missing", true),
                (None, true) => (name, "installed", true),
                (None, false) => (name, "missing", false),
            }
        })
        .collect()
}

fn missing_source(name: &str) -> String {
    match name {
        "ViceHook.dll" => "ViceHook.dll is missing: VI:MP brings it beside vimp.exe (it is in the zip). Put it back \
                           there, or point `vimp config vicehook <file>` at one"
            .into(),
        LOADER => "xinput1_4.dll (ViceHook's loader) is missing: this game layer loads no mods by itself, and VI:MP \
                   brings the loader in loader\\ beside vimp.exe. Put it back there, or point `vimp config loader <file>` \
                   at one (ViceHook's ViceHookLoader target)"
            .into(),
        _ => "vimp.asi is missing: VI:MP brings it beside vimp.exe (it is in the zip). Put it back there, or point \
              `vimp config asi <file>` at one"
            .into(),
    }
}

/// Puts ViceHook.dll and vimp.asi into the layer's mods when they are missing or another version (and vimp.ini
/// once), and ViceHook's loader beside its program if it needs one. With `strict` (before starting the game), a
/// running game that holds an old copy is an error: the new game would load the old one.
fn install_parts(ctx: &Ctx, rt: &Runtime, strict: bool) -> Result<Vec<(&'static str, Part)>, String> {
    // Refuse a foreign loader before copying anything, so a refused install leaves the layer as it was.
    let lp = loader_path(rt);
    if rt.loader && lp.is_file() && !is_our_loader(&lp) {
        return Err(format!(
            "{} is not ViceHook's loader (another mod's?): VI:MP needs its own there to load ViceHook. Move that \
             one away, then connect again",
            lp.display()
        ));
    }
    let mods = rt.mods.clone();
    let release = exe_dir();
    std::fs::create_dir_all(&mods).map_err(|e| format!("cannot make {}: {e}", mods.display()))?;
    let mut parts = Vec::new();
    for (name, src, dst) in client_targets(ctx, rt) {
        let part = match src {
            Some(src) => {
                if let Some(key) = client_digest::tracked_key(name) {
                    client_digest::verify_source(&release, key, &src)?;
                }
                match copy_if_changed(&src, &dst) {
                Ok(Copied::Same) => Part::Same,
                Ok(Copied::Copied) => Part::Copied,
                Ok(Copied::InUse) => Part::InUse,
                Err(_) if !dst.exists() || std::fs::metadata(&dst).is_ok_and(|m| m.permissions().readonly()) => {
                    return Err(format!(
                        "cannot put {name} in {}: Windows refused (a read-only file or a protected folder?). Copy it \
                         there yourself from {}",
                        dst.parent().unwrap_or(&mods).display(),
                        src.display()
                    ))
                }
                Err(e) => return Err(e),
                }
            }
            None if dst.is_file() => Part::Kept,
            None => return Err(missing_source(name)),
        };
        if strict && part == Part::InUse {
            return Err(format!(
                "a game that is still open holds an older {name} in {}: close it, then connect again",
                mods.display()
            ));
        }
        parts.push((name, part));
    }
    let ini = mods.join("vimp.ini");
    if !ini.exists() {
        if let Some(ex) = ctx.ini_example() {
            std::fs::copy(&ex, &ini).map_err(|e| format!("cannot copy vimp.ini: {e}"))?;
        }
    }
    Ok(parts)
}

/// install_parts() as lines for people.
fn install(ctx: &Ctx, rt: &Runtime, strict: bool) -> Result<Vec<String>, String> {
    Ok(install_parts(ctx, rt, strict)?
        .into_iter()
        .map(|(name, part)| match part {
            Part::Same => format!("{name}: up to date"),
            Part::Copied => format!("{name}: installed"),
            Part::InUse => format!("{name}: a running game holds it; the installed one stays"),
            Part::Kept => format!("{name}: none beside vimp.exe; the one in mods stays"),
        })
        .collect())
}

// ---- the client only while VI:MP plays (modguard.rs) ----------------------------------------------

/// The manifest of what `vimp play` put in a layer's mods: beside config.ini.
fn mods_guard() -> modguard::Guard {
    modguard::Guard::new(config_path().parent().map(Path::to_path_buf).unwrap_or_else(exe_dir).join("mods-installed.txt"))
}

/// The files `vimp play` puts in for this layer, each with whether what is there now under its name is ours.
/// vimp.asi is always ours; ViceHook's loader is ours when it is ViceHook's (a foreign one is refused before
/// anything); ViceHook.dll is ours when it came with a vimp.asi of an install the manifest does not list (an
/// older VI:MP, or `vimp install`), else it is another mod's and is kept aside until the game ends.
fn client_wants(ctx: &Ctx, rt: &Runtime, guard: &modguard::Guard) -> Vec<modguard::Want> {
    let asi = rt.mods.join("vimp.asi");
    let old_install = asi.is_file() && !guard.records(&asi);
    client_targets(ctx, rt)
        .into_iter()
        .map(|(name, _, dst)| {
            let existing_is_ours = match name {
                "vimp.asi" => true,
                LOADER => is_our_loader(&dst),
                _ => old_install,
            };
            modguard::Want { dst, existing_is_ours }
        })
        .collect()
}

/// Takes out what a VI:MP game that is gone left in (vimp.exe closed early, crashed, the PC restarted...).
fn mods_cleanup() -> Vec<String> {
    match mods_guard().cleanup(&modguard::alive) {
        Ok(r) => r.lines(),
        Err(e) => vec![e],
    }
}

/// Ctrl+C or a closed console while `vimp play` holds the client and the guard does not yet: take it out.
#[cfg(windows)]
mod ctrl {
    use super::modguard::{self, Session};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;

    static OWNER: OnceLock<(std::path::PathBuf, Session)> = OnceLock::new();
    static ARMED: AtomicBool = AtomicBool::new(false);

    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }

    unsafe extern "system" fn on_ctrl(_: u32) -> i32 {
        if ARMED.swap(false, Ordering::SeqCst) {
            if let Some((manifest, me)) = OWNER.get() {
                let _ = modguard::Guard::new(manifest.clone()).release(*me, &modguard::alive);
            }
        }
        0 // then Windows' own handling: the process ends
    }

    pub fn arm(manifest: std::path::PathBuf, me: Session) {
        let _ = OWNER.set((manifest, me));
        ARMED.store(true, Ordering::SeqCst);
        // SAFETY: registers a handler that only reads statics set above.
        unsafe {
            SetConsoleCtrlHandler(Some(on_ctrl), 1);
        }
    }

    pub fn disarm() {
        ARMED.store(false, Ordering::SeqCst);
    }
}

/// `vimp mods-guard <pid> <created> <since> [game exe name]`: started detached by `vimp play`. Waits until the
/// layer's process and what it started are gone, then takes the client out unless another VI:MP game still
/// plays. Writes what it did to mods-guard.log beside the manifest.
fn cmd_mods_guard(a: &mut Args) -> ExitCode {
    let num = |s: Option<String>| s.and_then(|v| v.parse::<u64>().ok());
    let (Some(pid), Some(created), Some(since)) = (num(a.next()), num(a.next()), num(a.next())) else {
        return fail("mods-guard: <pid> <created> <since> [game]");
    };
    let game = a.next();
    let guard = mods_guard();
    let me = modguard::Session::this_process();
    let log = |line: String| {
        use std::io::Write;
        let path = guard.manifest.with_file_name("mods-guard.log");
        // Kept short: a new file once it passes 64 KB.
        let fresh = std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024);
        let f = std::fs::OpenOptions::new().create(true).append(!fresh).write(true).truncate(fresh).open(&path);
        if let Ok(mut f) = f {
            let _ = writeln!(f, "{} [{}] {line}", now_ms() / 1000, me.pid);
        }
    };
    log(format!("following pid {pid}{}", game.as_deref().map(|g| format!(" and {g}")).unwrap_or_default()));
    modguard::wait_for_tree(modguard::Session { pid: pid as u32, created }, game.as_deref(), since);
    log("the game is gone".into());
    // A game that just closed may hold its files for a moment: a few tries.
    let mut r = guard.release(me, &modguard::alive);
    for _ in 0..10 {
        match &r {
            Ok(x) if !x.held.is_empty() => {
                std::thread::sleep(Duration::from_secs(1));
                r = guard.cleanup(&modguard::alive);
            }
            _ => break,
        }
    }
    match r {
        Ok(x) if x.is_empty() => log("nothing to take out (another VI:MP game still plays?)".into()),
        Ok(x) => x.lines().into_iter().for_each(log),
        Err(e) => log(e),
    }
    ExitCode::SUCCESS
}

/// Starts the guard for the game `game` (the layer's process), detached so it outlives this vimp.exe, its
/// console and a launcher that waits on it. Returns its session.
#[cfg(windows)]
fn start_mods_guard(game: modguard::Session, since: u64, game_name: Option<&str>) -> Result<modguard::Session, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut c = Command::new(me);
    c.arg("mods-guard").arg(game.pid.to_string()).arg(game.created.to_string()).arg(since.to_string());
    if let Some(g) = game_name {
        c.arg(g);
    }
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).current_dir(exe_dir());
    let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    c.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
    let child = c.spawn().or_else(|_| {
        c.creation_flags(flags);
        c.spawn()
    });
    child.map(|ch| modguard::Session::of(ch.id())).map_err(|e| e.to_string())
}

fn cmd_install(ctx: &Ctx, a: &mut Args) -> ExitCode {
    let rt = match ctx.runtime(a.opt("--larp"), a.opt("--runtime")) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    a.done();
    match install(ctx, &rt, false) {
        Ok(notes) => {
            println!("VI:MP in {} ({})", rt.mods.display(), rt.label());
            notes.iter().for_each(|n| println!("  {n}"));
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn cmd_remove(ctx: &Ctx, a: &mut Args) -> ExitCode {
    let rt = match ctx.runtime(a.opt("--larp"), a.opt("--runtime")) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    a.done();
    // What `vimp play` put in comes out first, and what it set aside goes back (that one stays).
    let restored = match mods_guard().take_out_all() {
        Ok(r) => {
            r.lines().iter().for_each(|l| println!("{l}"));
            if !r.held.is_empty() {
                return fail("a game that is still open holds the client: close it, then remove again");
            }
            r.restored
        }
        Err(e) => return fail(e),
    };
    let mut files: Vec<PathBuf> = ["ViceHook.dll", "vimp.asi", "vimp.ini"].iter().map(|f| rt.mods.join(f)).collect();
    files.retain(|f| !restored.contains(f));
    // The loader only if it is ours (another mod may have put an xinput1_4.dll there).
    if is_our_loader(&loader_path(&rt)) {
        files.push(loader_path(&rt));
    }
    for p in files {
        if p.exists() {
            if let Err(e) = std::fs::remove_file(&p) {
                return fail(format!("cannot remove {}: {e} (is the game running?)", p.display()));
            }
            println!("removed {}", p.display());
        }
    }
    ExitCode::SUCCESS
}

fn cmd_status(ctx: &Ctx, a: &mut Args) -> ExitCode {
    let json = a.flag("--json");
    let rt = match ctx.runtime(a.opt("--larp"), a.opt("--runtime")) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    a.done();
    let mods = rt.mods.clone();
    let state = |src: Option<PathBuf>, name: &str| -> &'static str {
        let dst = mods.join(name);
        match (src, dst.exists()) {
            (_, false) => "missing",
            (Some(s), true) if same_file(&s, &dst) => "current",
            (Some(_), true) => "old",
            (None, true) => "installed",
        }
    };
    let (asi, vh) = (state(ctx.asi(), "vimp.asi"), state(ctx.vicehook(), "ViceHook.dll"));
    let loader = if !rt.loader {
        "not needed"
    } else {
        let lp = loader_path(&rt);
        match (ctx.loader(), lp.exists()) {
            (_, false) => "missing",
            (_, true) if !is_our_loader(&lp) => "foreign",
            (Some(s), true) if same_file(&s, &lp) => "current",
            (Some(_), true) => "old",
            (None, true) => "installed",
        }
    };
    let installed = asi != "missing" && vh != "missing" && (loader == "not needed" || loader != "missing" && loader != "foreign");
    if json {
        println!(
            "{{\"larp\":{},\"runtime\":\"{}\",\"mods\":{},\"installed\":{installed},\"vimp_asi\":\"{asi}\",\"vicehook\":\"{vh}\",\"loader\":\"{loader}\",\"ini\":{}}}",
            jstr(&rt.root.display().to_string()),
            rt.family.word(),
            jstr(&mods.display().to_string()),
            mods.join("vimp.ini").exists()
        );
    } else {
        println!("{} ({}): vimp.asi {asi}, ViceHook.dll {vh}", mods.display(), rt.label());
        if rt.loader {
            println!("{}: ViceHook's loader {loader}", loader_path(&rt).display());
        }
        match gamestatus::read(&mods, now_ms()) {
            Some((st, true)) => println!("game: {}", gamestatus::line(&st)),
            Some((st, false)) => println!("game: not running (last: {})", gamestatus::line(&st)),
            None => {}
        }
        if let Ok(game) = game_exe(ctx, &rt, None) {
            match runtime::game_build_warning(&game) {
                Some(w) => println!("warning: {w}"),
                None if runtime::pe_timestamp(&game).is_some() => println!("{}: game build 1.0.2.1", game.display()),
                None => {}
            }
        }
    }
    if installed {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    }
}

// ---- servers ------------------------------------------------------------------------------------

fn resolve(addr: &str) -> Option<SocketAddr> {
    // A join code ("7ZK3M-9QD2H") is an address.
    if let Some(a) = vimp_proto::joincode::decode(addr) {
        return Some(SocketAddr::V4(a));
    }
    let a = if addr.contains(':') { addr.to_string() } else { format!("{addr}:{DEFAULT_PORT}") };
    a.to_socket_addrs().ok()?.find(|s| s.is_ipv4())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Asks every address at once; the answers that come within `timeout`, with their round trip.
fn ask(addrs: &[SocketAddr], timeout: Duration) -> BTreeMap<SocketAddr, (ServerInfo, u64)> {
    let mut got = BTreeMap::new();
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return got };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(20)));
    let start = Instant::now();
    let mut next_send = start;
    let mut buf = [0u8; 512];
    while start.elapsed() < timeout && got.len() < addrs.len() {
        // Ask again every 300 ms, in case a datagram was lost.
        if Instant::now() >= next_send {
            for a in addrs.iter().filter(|a| !got.contains_key(*a)) {
                let _ = sock.send_to(&info_request(now_ms()), a);
            }
            next_send += Duration::from_millis(300);
        }
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            if let Some(info) = ServerInfo::decode(&buf[..n]) {
                let rtt = now_ms().saturating_sub(info.t);
                got.entry(from).or_insert((info, rtt));
            }
        }
    }
    got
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

fn info_json(label: &str, addr: &str, r: Option<&(ServerInfo, u64)>) -> String {
    match r {
        Some((i, rtt)) => format!(
            "{{\"label\":{},\"address\":{},\"online\":true,\"name\":{},\"players\":{},\"max\":{},\"ping_ms\":{rtt},\"compatible\":{},\"locked\":{},\"description\":{},\"tags\":[{}],\"gametype\":{},\"uptime_s\":{},\"pvp\":{}}}",
            jstr(label),
            jstr(addr),
            jstr(&i.name),
            i.players,
            i.max,
            i.version == VERSION,
            i.locked,
            jstr(&i.description),
            i.tags.iter().map(|t| jstr(t)).collect::<Vec<_>>().join(","),
            jstr(&i.gametype),
            i.uptime_s,
            match i.pvp { 0 => "\"off\"", 1 => "\"opt-in\"", 2 => "\"on\"", 3 => "\"teams\"", _ => "null" }
        ),
        None => format!("{{\"label\":{},\"address\":{},\"online\":false}}", jstr(label), jstr(addr)),
    }
}

fn info_line(label: &str, addr: &str, r: Option<&(ServerInfo, u64)>) -> String {
    match r {
        Some((i, rtt)) => format!(
            "{label:<16} {addr:<22} {:<20} {:>2}/{:<3} {rtt:>4} ms{}{}{}",
            i.name,
            i.players,
            i.max,
            if i.locked { "  [password]" } else { "" },
            if i.tags.is_empty() { String::new() } else { format!("  [{}]", i.tags.join(", ")) },
            if i.version == VERSION { "" } else { "  (other protocol version)" }
        ),
        None => format!("{label:<16} {addr:<22} (no answer)"),
    }
}

/// Quick join (the idea comes from ReVIved-MP's launcher): of the servers that answered, one of this version, with no
/// password and a free place; the lowest ping, and of those within 30 ms of it, the fullest (people to play with).
fn quick_join<'a>(answers: &[(&'a str, &ServerInfo, u64)]) -> Option<&'a str> {
    let open: Vec<&(&str, &ServerInfo, u64)> =
        answers.iter().filter(|(_, i, _)| i.version == VERSION && !i.locked && i.players < i.max).collect();
    let lowest = open.iter().map(|a| a.2).min()?;
    open.iter().filter(|a| a.2 <= lowest + 30).max_by_key(|a| (a.1.players, std::cmp::Reverse(a.2))).map(|a| a.0)
}

#[cfg(test)]
mod quick_join_tests {
    use super::*;

    #[test]
    fn the_nearest_open_server_with_people_wins() {
        let s = |players: u8, max: u8, locked: bool, version: u16| ServerInfo { version, players, max, locked, ..Default::default() };
        let (far_full, near_empty, near_busy, locked, full, old) =
            (s(30, 64, false, VERSION), s(0, 32, false, VERSION), s(12, 32, false, VERSION), s(5, 32, true, VERSION), s(32, 32, false, VERSION), s(9, 32, false, 1));
        let answers = vec![("far", &far_full, 140), ("empty", &near_empty, 20), ("busy", &near_busy, 35), ("pw", &locked, 5), ("full", &full, 5), ("old", &old, 5)];
        assert_eq!(quick_join(&answers), Some("busy"), "within 30 ms of the lowest ping, the one with people");
        assert_eq!(quick_join(&answers[..1]), Some("far"));
        assert_eq!(quick_join(&answers[3..]), None, "locked, full or another version: none");
    }
}

fn saved_servers(ctx: &Ctx) -> Vec<(String, String)> {
    let mut list = ctx.cfg.pairs("servers");
    if list.is_empty() {
        list.push(("Local".into(), format!("127.0.0.1:{DEFAULT_PORT}")));
    }
    list
}

fn cmd_servers(ctx: &mut Ctx, a: &mut Args) -> ExitCode {
    match a.peek().as_deref() {
        Some("add") => {
            a.next();
            let (Some(name), Some(addr)) = (a.next(), a.next()) else { return fail("usage: vimp servers add <name> <host[:port]>") };
            a.done();
            let addr = if addr.contains(':') { addr } else { format!("{addr}:{DEFAULT_PORT}") };
            ctx.cfg.set("servers", &name, &addr);
            if let Err(e) = ctx.save() {
                return fail(e);
            }
            println!("saved {name} = {addr}");
            return ExitCode::SUCCESS;
        }
        Some("remove") => {
            a.next();
            let Some(name) = a.next() else { return fail("usage: vimp servers remove <name>") };
            a.done();
            if !ctx.cfg.remove("servers", &name) {
                return fail(format!("no saved server {name}"));
            }
            if let Err(e) = ctx.save() {
                return fail(e);
            }
            println!("removed {name}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let json = a.flag("--json");
    let best = a.flag("--best");
    let timeout = Duration::from_millis(a.opt("--timeout").and_then(|t| t.parse().ok()).unwrap_or(1200));
    a.done();
    let list = saved_servers(ctx);
    let addrs: Vec<Option<SocketAddr>> = list.iter().map(|(_, v)| resolve(v)).collect();
    let got = ask(&addrs.iter().flatten().copied().collect::<Vec<_>>(), timeout);
    // --best: the one to join now (quick join): its saved name, or exit 1 when none fits.
    if best {
        let answers: Vec<(&str, &ServerInfo, u64)> = list
            .iter()
            .zip(&addrs)
            .filter_map(|((label, _), sa)| sa.and_then(|s| got.get(&s)).map(|(i, rtt)| (label.as_str(), i, *rtt)))
            .collect();
        return match quick_join(&answers) {
            Some(label) => {
                println!("{label}");
                ExitCode::SUCCESS
            }
            None => fail("no saved server is up, open, not full and of this version"),
        };
    }
    let rows: Vec<String> = list
        .iter()
        .zip(&addrs)
        .map(|((label, addr), sa)| {
            let r = sa.and_then(|s| got.get(&s));
            if json {
                info_json(label, addr, r)
            } else {
                info_line(label, addr, r)
            }
        })
        .collect();
    if json {
        println!("[{}]", rows.join(","));
    } else {
        rows.iter().for_each(|r| println!("{r}"));
    }
    ExitCode::SUCCESS
}

fn cmd_info(a: &mut Args) -> ExitCode {
    let json = a.flag("--json");
    let Some(addr) = a.next() else { return fail("usage: vimp info <host[:port]>") };
    a.done();
    let Some(sa) = resolve(&addr) else { return fail(format!("cannot resolve {addr}")) };
    let got = ask(&[sa], Duration::from_millis(1500));
    let r = got.get(&sa);
    if json {
        println!("{}", info_json(&addr, &addr, r));
    } else {
        println!("{}", info_line(&addr, &addr, r));
        if let Some((ServerInfo { spawn: Some(s), .. }, _)) = r {
            println!("freeroam spawn: {:.1}, {:.1}, {:.1} (heading {:.0})", s[0], s[1], s[2], s[3]);
        }
    }
    if r.is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(4)
    }
}

// ---- play ---------------------------------------------------------------------------------------

/// The server's address from a saved name, host or host:port.
fn server_address(ctx: &Ctx, given: Option<String>) -> String {
    let s = given.or_else(|| ctx.get("server")).unwrap_or_else(|| format!("127.0.0.1:{DEFAULT_PORT}"));
    if let Some((_, v)) = ctx.cfg.pairs("servers").into_iter().find(|(k, _)| k.eq_ignore_ascii_case(&s)) {
        return v;
    }
    if let Some(a) = vimp_proto::joincode::decode(&s) {
        return a.to_string();
    }
    if s.contains(':') {
        s
    } else {
        format!("{s}:{DEFAULT_PORT}")
    }
}

/// The game exe: --game, the config's, the one the layer knows (larp's game-dir.txt, Raptor's game-path.txt).
fn game_exe(ctx: &Ctx, rt: &Runtime, given: Option<String>) -> Result<PathBuf, String> {
    if let Some(g) = given.or_else(|| ctx.get("game")) {
        let p = PathBuf::from(g);
        return if p.is_file() { Ok(p) } else { Err(format!("{} not found", p.display())) };
    }
    if let Some(p) = rt.known_game() {
        Ok(p)
    } else if let Some(g) = std::env::var_os("VIMP_GAME").map(PathBuf::from).filter(|p| p.is_file()) {
        Ok(g)
    } else {
        Err("game_scarlett_master.exe not found: pass --game EXE or `vimp config game EXE`".into())
    }
}

// Last guesses come from the environment: VIMP_LARP (the larp folder), VIMP_GAME (the game executable) and
// VIMP_STREAMLINE (the folder of NVIDIA Streamline's 64-bit binaries, for DLSS).

fn quote(s: &str) -> String {
    format!("\"{s}\"")
}

fn cmd_play(ctx: &Ctx, a: &mut Args) -> ExitCode {
    // The flags, by the layers' common names (RESOLUTION...); each becomes the layer's own variable below.
    let mut flags: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| flags.push((k.to_string(), v));
    let mut set: Vec<(String, String)> = Vec::new();
    let rt = match ctx.runtime(a.opt("--larp"), a.opt("--runtime")) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let game = a.opt("--game");
    let name = a.opt("--name").or_else(|| ctx.get("name")).or_else(|| std::env::var("COMPUTERNAME").ok());
    let story = a.flag("--story");
    let freeroam = a.flag("--freeroam") || !story;
    let console = a.opt("--console").unwrap_or_else(|| ctx.get("console").unwrap_or_else(|| "x".into()));
    // One log per player: a second game on this PC must not fight the first one for it.
    let log = a.opt("--log").map(PathBuf::from).unwrap_or_else(|| rt.root.join(format!("vimp-play-{}.log", file_word(name.as_deref()))));
    let wait = a.flag("--wait");
    let dry = a.flag("--dry-run");
    let no_install = a.flag("--no-install");
    let keep_save = a.flag("--save");
    let fresh = a.flag("--fresh") || (freeroam && !keep_save);
    if let Some(v) = a.opt("--resolution") {
        put("RESOLUTION", v);
    }
    if let Some(v) = a.opt("--fps") {
        put("FRAME_RATE", v);
    }
    let upscaler = a.opt("--upscaler");
    if let Some(v) = &upscaler {
        put("UPSCALER", v.clone());
    }
    if let Some(v) = a.opt("--quality") {
        put("UPSCALER_SCALE", v);
    }
    let fg = a.opt("--fg");
    let fg_gen = a.opt("--fg-gen");
    match fg.as_deref() {
        Some("off") => put("FRAME_GENERATION", String::new()),
        Some(v) => {
            put("FRAME_GENERATION", v.to_string());
            put("FRAME_GENERATOR", fg_gen.clone().unwrap_or_else(|| "dlss".into()));
        }
        None => {}
    }
    if let Some(v) = a.opt("--controls") {
        put("PROMPTS", if v == "mnk" { "keys".into() } else { "xbox".into() });
        put("CONTROLS", v);
    }
    if let Some(v) = a.opt("--data") {
        put("DATA_DIR", v);
    }
    if let Some(v) = a.opt("--cache") {
        put("CACHE_DIR", v);
    }
    let mut vimp: Vec<(String, String)> = Vec::new();
    while let Some(kv) = a.opt("--set") {
        match kv.split_once('=') {
            Some((k, v)) => set.push((k.trim().to_string(), v.trim().to_string())),
            None => return fail(format!("--set {kv}: KEY=VALUE")),
        }
    }
    while let Some(kv) = a.opt("--vimp") {
        match kv.split_once('=') {
            Some((k, v)) => vimp.push((format!("VIMP_{}", k.trim().to_uppercase()), v.trim().to_string())),
            None => return fail(format!("--vimp {kv}: key=value")),
        }
    }
    if let Some(p) = a.opt("--password") {
        vimp.push(("VIMP_PASSWORD".into(), p));
    }
    // The game's own -skipToIIS (larp passes what follows `--` to the game): on unless --no-skip-intro or
    // `vimp config skip_intro off`. Only larp and its forks are known to pass it on.
    let skip_intro = !a.flag("--no-skip-intro") && ctx.get("skip_intro").is_none_or(|v| !is_off(&v));
    let mut extra = a.rest_after_dashes();
    if skip_intro && rt.family == Family::Larp {
        extra = runtime::with_skip_intro(extra);
    }
    let server = server_address(ctx, a.next());
    a.done();

    let game = match game_exe(ctx, &rt, game) {
        Ok(g) => g,
        Err(e) => return fail(e),
    };
    if let Some(w) = runtime::game_build_warning(&game) {
        eprintln!("warning: {w}");
    }

    // The environment: what we were given (a launcher's LARP_*), then the flags, then VI:MP's. The common names
    // (DATA_DIR...) become the layer's (LARP_DATA_DIR, DARNER_DATA_DIR, VICTORY_DATA_DIR); a flag the layer has
    // no variable for is said and left out.
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let inherited = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    // VI:MP's graphics defaults, except for a fork that keeps its own (VODKA's settings.ini).
    let mut defaults: Vec<(&str, String)> = if rt.keeps_own_graphics() {
        Vec::new()
    } else {
        vec![
            ("RESOLUTION", "2560x1440".into()),
            ("UPSCALER", "off".into()),
            ("CONTROLS", "mnk".into()),
            ("PROMPTS", "keys".into()),
        ]
    };
    if let Some(d) = rt.default_data() {
        defaults.insert(0, ("DATA_DIR", d.display().to_string()));
    }
    if let Some(c) = rt.default_cache() {
        defaults.push(("CACHE_DIR", c.display().to_string()));
    }
    for (k, v) in defaults {
        if let Some(var) = rt.var(k) {
            if inherited(&var).is_none() {
                env.insert(var, v);
            }
        }
    }
    env.insert("NO_COLOR".into(), "1".into());
    let mut ignored = Vec::new();
    for (k, v) in flags {
        match rt.var(&k) {
            Some(var) => {
                env.insert(var, v);
            }
            None => ignored.push(k.to_ascii_lowercase()),
        }
    }
    if !ignored.is_empty() {
        println!(
            "  {} has no switch for {}: left out (pass the layer's own with --set)",
            rt.label(),
            ignored.join(", ")
        );
    }
    for (k, v) in set {
        env.insert(k, v);
    }
    if fresh {
        let data_var = rt.var("DATA_DIR");
        let from = data_var.as_ref().and_then(|v| env.get(v).cloned().or_else(|| inherited(v))).unwrap_or_default();
        match data_var {
            Some(var) if !from.is_empty() => {
                let to = rt.vimp_data(&file_word(name.as_deref()));
                if !dry {
                    if let Err(e) = fresh_data(Path::new(&from), &to) {
                        return fail(e);
                    }
                }
                env.insert(var, to.display().to_string());
            }
            // A custom layer: we do not know where it keeps its saves, so it plays from them.
            _ => println!("  {}: no data folder VI:MP knows, so freeroam starts from your save", rt.label()),
        }
    }
    let get = |k: &str, env: &BTreeMap<String, String>| env.get(k).cloned().or_else(|| inherited(k)).unwrap_or_default();
    let var = |k: &str| rt.var(k).unwrap_or_default();
    if rt.family.has_graphics() {
        let bin = rt.exe.parent().map(Path::to_path_buf).unwrap_or_default();
        let wants_dlss = get(&var("UPSCALER"), &env) == "dlss"
            || (!get(&var("FRAME_GENERATION"), &env).is_empty() && get(&var("FRAME_GENERATOR"), &env) == "dlss");
        if get(&var("DLSS_PATH"), &env).is_empty() {
            let own = bin.join("dlss");
            if own.is_dir() && std::fs::read_dir(&own).map(|mut d| d.next().is_some()).unwrap_or(false) {
                env.insert(var("DLSS_PATH"), own.display().to_string());
            } else if let Some(sl) = std::env::var("VIMP_STREAMLINE").ok().filter(|p| wants_dlss && Path::new(p).is_dir()) {
                env.insert(var("DLSS_PATH"), sl);
            }
        }
    }
    if rt.family == Family::Larp
        && get("LARP_CONTROLS", &env) == "mnk"
        && get("LARP_CONTROLS_INI", &env).is_empty()
        && rt.root.join("controls.ini").is_file()
    {
        env.insert("LARP_CONTROLS_INI".into(), rt.root.join("controls.ini").display().to_string());
    }
    env.insert("VIMP_SERVER".into(), server.clone());
    if let Some(n) = &name {
        env.insert("VIMP_NAME".into(), n.clone());
    }
    env.insert("VIMP_FREEROAM".into(), if freeroam { "1" } else { "0" }.into());
    // vimp.asi starts this vimp.exe (`vimp nui`) to show resource pages.
    if let Ok(me) = std::env::current_exe() {
        env.insert("VIMP_NUI_HOST".into(), me.display().to_string());
    }
    for (k, v) in vimp {
        env.insert(k, v);
    }

    let (larp_exe, args) = rt.command_line(&game, &console, &extra);
    let what = rt.family.word();

    println!(
        "server {server} as {} ({})",
        name.as_deref().unwrap_or("?"),
        if !freeroam { "story" } else if fresh { "freeroam, no save game" } else { "freeroam from your save" }
    );
    if dry {
        for (k, v) in &env {
            println!("  {k}={}", if k == "VIMP_PASSWORD" && !v.is_empty() { "***" } else { v });
        }
        println!("{} {args} > {}", quote(&larp_exe.display().to_string()), quote(&log.display().to_string()));
        return ExitCode::SUCCESS;
    }
    // The client goes in for this game only: listed (and what another mod had under its names set aside)
    // before it is copied, taken out by the guard once the game closes, or below if it does not start.
    let guard = mods_guard();
    let me = modguard::Session::this_process();
    let owned = !no_install;
    let give_back = |why: &str| {
        if owned {
            #[cfg(windows)]
            ctrl::disarm();
            match guard.release(me, &modguard::alive) {
                Ok(r) => r.lines().iter().for_each(|l| println!("  {l}")),
                Err(e) => println!("  {why}, and the client stays in the mods: {e}"),
            }
        }
    };
    if owned {
        match guard.prepare(&client_wants(ctx, &rt, &guard), me, &modguard::alive) {
            Ok(r) => r.lines().iter().for_each(|l| println!("  left by an earlier game: {l}")),
            Err(e) => return fail(e),
        }
        #[cfg(windows)]
        ctrl::arm(guard.manifest.clone(), me);
        match install(ctx, &rt, true) {
            Ok(notes) => notes.iter().for_each(|n| println!("  {n}")),
            Err(e) => {
                give_back("not started");
                return fail(e);
            }
        }
    } else {
        mods_cleanup().iter().for_each(|l| println!("  left by an earlier game: {l}"));
    }
    if let Some(sa) = resolve(&server) {
        match ask(&[sa], Duration::from_millis(800)).get(&sa) {
            Some((i, rtt)) => println!("  {}: {}/{} players, {rtt} ms", i.name, i.players, i.max),
            None => println!("  {server} does not answer yet; the game keeps trying"),
        }
    }

    // larp's output: the log, opened here so that one another game holds gives way to the next free name.
    let (out, log) = match open_log(&log) {
        Ok(o) => o,
        Err(e) => {
            give_back("not started");
            return fail(e);
        }
    };
    let err = match out.try_clone() {
        Ok(e) => e,
        Err(e) => {
            give_back("not started");
            return fail(format!("cannot use {}: {e}", log.display()));
        }
    };
    // Our own stdout/stderr may be a pipe a caller reads to the end: the game must not inherit it, or the
    // caller waits until the game closes.
    no_inherit_std();
    // The layer itself, not through cmd.exe: the pid is its own, and we can see it start.
    let mut c = Command::new(&larp_exe);
    c.current_dir(larp_exe.parent().filter(|d| d.is_dir()).unwrap_or(&rt.root)).stdin(Stdio::null()).stdout(out).stderr(err);
    for (k, v) in &env {
        if v.is_empty() {
            c.env_remove(k);
        } else {
            c.env(k, v);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.raw_arg(&args);
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // Detached: the game outlives this terminal, unless --wait (then stopping vimp stops it).
        let flags = CREATE_NO_WINDOW | if wait { 0 } else { CREATE_NEW_PROCESS_GROUP };
        c.creation_flags(flags | if wait { 0 } else { CREATE_BREAKAWAY_FROM_JOB });
        let child = c.spawn().or_else(|_| {
            c.creation_flags(flags);
            c.spawn()
        });
        let mut child = match child {
            Ok(ch) => ch,
            Err(e) => {
                give_back("not started");
                return fail(format!("cannot start {}: {e}", larp_exe.display()));
            }
        };
        // From here the guard follows the layer (and the game it starts) and takes the client out after.
        let game_name = game.file_name().map(|n| n.to_string_lossy().to_string());
        let layer = modguard::Session::of(child.id());
        let mut guarded = !owned;
        if owned {
            match start_mods_guard(layer, me.created, game_name.as_deref()) {
                Ok(g) => match guard.hand_over(me, g) {
                    Ok(()) => {
                        ctrl::disarm();
                        guarded = true;
                        // It runs with no window: say what it is and where it writes, so it is not a mystery
                        // in Task Manager (docs/SECURITY.md).
                        println!(
                            "  vimp mods-guard (pid {}) takes the client out of the mods when the game closes, then exits; log: {}",
                            g.pid,
                            guard.manifest.with_file_name("mods-guard.log").display()
                        );
                    }
                    Err(e) => println!("  {e}"),
                },
                Err(e) => println!("  cannot start the guard that takes the client out after the game: {e}"),
            }
        }
        // Without a guard (Windows refused it), this vimp.exe does its work: with --wait below, else it says so.
        let fallback = |code: ExitCode| {
            if !guarded {
                if wait {
                    modguard::wait_for_tree(layer, game_name.as_deref(), me.created);
                    give_back("the game ended");
                } else {
                    println!("  the client stays in {} until the next `vimp play` or `vimp remove`", rt.mods.display());
                }
            }
            code
        };
        // larp stays while the game runs: one that fails within STARTUP did not start it.
        let start = Instant::now();
        while start.elapsed() < STARTUP {
            match child.try_wait() {
                // Ended well: it handed the game on (larp normally stays while the game runs; not a failure).
                Ok(Some(st)) if st.success() => {
                    println!("{what} handed the game on and ended, log {}", log.display());
                    return fallback(ExitCode::SUCCESS);
                }
                Ok(Some(st)) => {
                    let tail = log_tail(&log, 6);
                    // Nothing runs, so the guard ends at once and takes the client out (or we do).
                    return fallback(fail(format!(
                        "{what} stopped at once ({st}): the game did not start. Its log: {}{}",
                        log.display(),
                        if tail.is_empty() { String::new() } else { format!("\n  {}", tail.join("\n  ")) }
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return fallback(fail(format!("cannot watch {what}: {e}"))),
            }
        }
        println!("started {} (pid {}), log {}", rt.label(), child.id(), log.display());
        if wait {
            // While it runs: each change of the game's state (gamestatus.rs), as it says it, and the player's
            // Discord status (discord.rs; nothing without an application id, off with discord=0).
            let mut said = String::new();
            let dcfg = discord::Settings {
                off: ctx.get("discord").is_some_and(|v| is_off(&v)),
                app: ctx.get("discord_app_id").unwrap_or_default(),
                show_server: ctx.get("discord_show_server").is_some_and(|v| !is_off(&v) && !v.trim().is_empty()),
            };
            let mut presence = (!dcfg.off).then(|| discord::Presence::start(|l| println!("{l}")));
            let mut joined_s = 0u64;
            let code = loop {
                match child.try_wait() {
                    Ok(Some(s)) => break ExitCode::from(s.code().unwrap_or(1).clamp(0, 255) as u8),
                    Ok(None) => {}
                    Err(e) => break fail(e.to_string()),
                }
                let fresh = gamestatus::read(&rt.mods, now_ms()).filter(|r| r.1).map(|r| r.0);
                if let Some(st) = &fresh {
                    let l = gamestatus::line(st);
                    if l != said {
                        println!("game: {l}");
                        said = l;
                    }
                }
                if let Some(p) = presence.as_mut() {
                    match fresh.as_ref().map(|s| s.state.as_str()) {
                        Some("connected") if joined_s == 0 => joined_s = now_ms() / 1000,
                        Some("connected") => {}
                        _ => joined_s = 0,
                    }
                    p.set(discord::wanted(fresh.as_ref(), &dcfg, joined_s));
                }
                std::thread::sleep(Duration::from_millis(500));
            };
            return fallback(code);
        }
        fallback(ExitCode::SUCCESS)
    }
    #[cfg(not(windows))]
    {
        let _ = (c, wait, args, what, give_back);
        fail("vimp play runs on Windows only")
    }
}

/// How long a larp that started the game has run at least (it stays until the game closes).
const STARTUP: Duration = Duration::from_secs(3);

/// A player's name as a file or folder name: letters, digits, - and _ ("player" if nothing is left).
fn file_word(name: Option<&str>) -> String {
    let w: String = name.unwrap_or("").chars().filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect();
    if w.is_empty() { "player".into() } else { w }
}

/// Opens `path` for writing, for this process alone (others may read it); if another process has it,
/// the same name with -2, -3... before the extension.
fn open_log(path: &Path) -> Result<(std::fs::File, PathBuf), String> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "vimp-play".into());
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut first_err = None;
    for n in 1..=9 {
        let p = if n == 1 { path.to_path_buf() } else { path.with_file_name(format!("{stem}-{n}{ext}")) };
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            o.share_mode(1); // FILE_SHARE_READ
        }
        match o.open(&p) {
            Ok(f) => return Ok((f, p)),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(format!("cannot write {} (nor -2 to -9): {}", path.display(), first_err.map(|e| e.to_string()).unwrap_or_default()))
}

/// The last `n` non-empty lines of a file.
fn log_tail(path: &Path, n: usize) -> Vec<String> {
    let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
    let lines: Vec<String> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).map(str::to_string).collect();
    lines[lines.len().saturating_sub(n)..].to_vec()
}

/// A data folder with no save game: a copy of `from` without the save slots (SARC*) and temp files, made once.
/// The profile (and the legal screens it accepted) and the settings stay, so the game goes straight to a new game.
/// The game autosaves into this folder while it runs (a SARC* slot in the middle of the prologue), and the next
/// start would load that save instead of a new game: every start clears the save slots again.
fn fresh_data(from: &Path, to: &Path) -> Result<(), String> {
    let mark = to.with_extension("made");
    if mark.exists() {
        let n = clear_saves(to).map_err(|e| format!("cannot clear the saves in {}: {e}", to.display()))?;
        if n > 0 {
            println!("  cleared {n} autosave(s) from {}", to.display());
        }
        return Ok(());
    }
    if !from.is_dir() {
        return Err(format!("no data folder to start from ({})", from.display()));
    }
    fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("SARC") || name.eq_ignore_ascii_case("temp") || name.ends_with(".inuse") {
                continue;
            }
            if e.file_type()?.is_dir() {
                copy(&e.path(), &to.join(&name))?;
            } else {
                std::fs::copy(e.path(), to.join(&name))?;
            }
        }
        Ok(())
    }
    copy(from, to).map_err(|e| format!("cannot copy {} to {}: {e}", from.display(), to.display()))?;
    std::fs::write(&mark, from.display().to_string()).map_err(|e| e.to_string())?;
    println!("  made {} (no save game) from {}", to.display(), from.display());
    Ok(())
}

/// Removes the save slots (SARC*) and lock files (*.inuse) under `dir`, VI:MP's own data folder; returns how
/// many save slots went.
fn clear_saves(dir: &Path) -> std::io::Result<usize> {
    let mut n = 0;
    if !dir.is_dir() {
        return Ok(0);
    }
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().to_string();
        let is_dir = e.file_type()?.is_dir();
        if name.starts_with("SARC") {
            if is_dir {
                std::fs::remove_dir_all(e.path())?;
            } else {
                std::fs::remove_file(e.path())?;
            }
            n += 1;
        } else if !is_dir && name.ends_with(".inuse") {
            std::fs::remove_file(e.path())?;
        } else if is_dir {
            n += clear_saves(&e.path())?;
        }
    }
    Ok(n)
}

#[cfg(windows)]
fn no_inherit_std() {
    extern "system" {
        fn GetStdHandle(n: u32) -> isize;
        fn SetHandleInformation(h: isize, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    for n in [-10i32 as u32, -11i32 as u32, -12i32 as u32] {
        // SAFETY: plain Win32 calls on this process's own standard handles.
        unsafe {
            let h = GetStdHandle(n);
            if h != 0 && h != -1 {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(not(windows))]
fn no_inherit_std() {}

// ---- host and bots ------------------------------------------------------------------------------

fn run_beside(exe: &str, args: &[String]) -> ExitCode {
    let path = exe_dir().join(exe);
    if !path.is_file() {
        return fail(format!("{} not found beside vimp.exe", path.display()));
    }
    match Command::new(&path).args(args).status() {
        Ok(s) => ExitCode::from(s.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(e) => fail(format!("cannot start {exe}: {e}")),
    }
}

fn cmd_host(a: &mut Args) -> ExitCode {
    let lan = a.flag("--lan");
    let port = a.opt("--port");
    let bind = a.opt("--bind");
    let has_cfg = a.0.iter().any(|x| x == "--cfg" || x.starts_with("--cfg="));
    let mut args = Vec::new();
    // With a server.cfg its endpoint_add_udp says where, unless asked here.
    if !has_cfg || lan || port.is_some() || bind.is_some() {
        let port = port.unwrap_or_else(|| DEFAULT_PORT.to_string());
        args.push("--bind".to_string());
        args.push(bind.unwrap_or_else(|| format!("{}:{port}", if lan { "0.0.0.0" } else { "127.0.0.1" })));
    }
    for k in ["--name", "--spawn", "--max", "--range", "--password", "--cfg", "--resources"] {
        if let Some(v) = a.opt(k) {
            args.push(k.into());
            args.push(v);
        }
    }
    a.done();
    run_beside("vimp-server.exe", &args)
}

// ---- update -------------------------------------------------------------------------------------

fn cmd_update(ctx: &Ctx, a: &mut Args) -> ExitCode {
    let check = a.flag("--check");
    let force = a.flag("--force");
    let channel = if a.flag("--beta") {
        "beta"
    } else if a.flag("--stable") {
        "stable"
    } else {
        update::channel(a.opt("--channel").or_else(|| ctx.get("update_channel")))
    };
    a.done();
    let dir = exe_dir();
    let cur = update::current();
    if update::dev_build(&dir) && !force {
        return fail(format!(
            "this vimp.exe was built from the repo ({}), so it does not update itself (--force installs the release over it)",
            dir.display()
        ));
    }
    println!("VI:MP {cur}: asking GitHub ({}) for the latest {channel} release...", update::REPO);
    let rel = match update::latest(channel) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    if !update::newer(&rel.tag, &cur) && !force {
        println!("{} is the latest {channel} release: up to date.", rel.tag);
        return ExitCode::SUCCESS;
    }
    if check {
        let how = if channel == "beta" { "vimp update --beta" } else { "vimp update" };
        println!("{} is out{}: {}\nRun `{how}` to install it.", rel.tag, if rel.prerelease { " (beta)" } else { "" }, rel.page);
        return ExitCode::SUCCESS;
    }
    let mut shown = 0;
    let done = update::update(&rel, &dir, |s| println!("{s}"), |d, t| {
        let pct = if t > 0 { d * 100 / t } else { 0 };
        if pct >= shown + 10 || d == t {
            shown = pct;
            println!("  {pct}%  {:.1} of {:.1} MB", d as f64 / 1e6, t as f64 / 1e6);
        }
    });
    match done {
        Ok(done) => {
            println!("Updated to {} in {}: {} replaced, {} new.", rel.tag, dir.display(), done.replaced.len(), done.added.len());
            if !done.kept.is_empty() {
                println!("Yours, kept as they are: {}", done.kept.join(", "));
            }
            // The new client goes into the layer's mods with the next `vimp play` (it is only there while
            // VI:MP plays), not now.
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

// ---- config -------------------------------------------------------------------------------------

fn cmd_config(ctx: &mut Ctx, a: &mut Args) -> ExitCode {
    let (key, value) = (a.next(), a.next());
    a.done();
    match (key, value) {
        (None, _) => {
            println!("{}", ctx.cfg_path.display());
            for (k, v) in ctx.cfg.pairs("vimp") {
                println!("  {k}={v}");
            }
            for (k, v) in ctx.cfg.pairs("servers") {
                println!("  server {k}={v}");
            }
            println!("found: vimp.asi {:?}, ViceHook.dll {:?}", ctx.asi(), ctx.vicehook());
            ExitCode::SUCCESS
        }
        (Some(k), None) => {
            println!("{}", ctx.get(&k).unwrap_or_default());
            ExitCode::SUCCESS
        }
        (Some(k), Some(v)) => {
            if v.is_empty() {
                ctx.cfg.remove("vimp", &k);
            } else {
                ctx.cfg.set("vimp", &k, &v);
            }
            match ctx.save() {
                Ok(()) => {
                    println!("{k}={v}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
    }
}

// ---- arguments ----------------------------------------------------------------------------------

struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, f: &str) -> bool {
        match self.0.iter().position(|a| a == f) {
            Some(i) if !self.after_dashes(i) => {
                self.0.remove(i);
                true
            }
            _ => false,
        }
    }

    fn after_dashes(&self, i: usize) -> bool {
        self.0.iter().position(|a| a == "--").is_some_and(|d| d < i)
    }

    /// `--key value` or `--key=value`; the first one, taken out.
    fn opt(&mut self, k: &str) -> Option<String> {
        let eq = format!("{k}=");
        let i = self.0.iter().position(|a| a == k || a.starts_with(&eq))?;
        if self.after_dashes(i) {
            return None;
        }
        let a = self.0.remove(i);
        if let Some(v) = a.strip_prefix(&eq) {
            return Some(v.to_string());
        }
        (i < self.0.len()).then(|| self.0.remove(i))
    }

    fn rest_after_dashes(&mut self) -> Vec<String> {
        match self.0.iter().position(|a| a == "--") {
            Some(d) => {
                let rest = self.0.split_off(d + 1);
                self.0.pop();
                rest
            }
            None => Vec::new(),
        }
    }

    fn peek(&self) -> Option<String> {
        self.0.first().cloned()
    }

    /// The next positional argument.
    fn next(&mut self) -> Option<String> {
        let i = self.0.iter().position(|a| !a.starts_with("--"))?;
        Some(self.0.remove(i))
    }

    /// Anything left is a mistake.
    fn done(&self) {
        if let Some(a) = self.0.first() {
            eprintln!("vimp: unknown argument {a}\n\n{USAGE}");
            std::process::exit(2);
        }
    }
}

#[cfg(windows)]
fn open_window(from_explorer: bool) -> ExitCode {
    match window::run(from_explorer) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

#[cfg(not(windows))]
fn open_window(_: bool) -> ExitCode {
    print!("{USAGE}");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    // What a past update moved aside (vimp.exe.old...) can go now that it is not running.
    if !update::dev_build(&exe_dir()) {
        update::clean_old(&exe_dir());
    }
    let mut a = Args(std::env::args().skip(1).collect());
    let Some(cmd) = (!a.0.is_empty()).then(|| a.0.remove(0)) else {
        // No command: the window (a double click in Explorer lands here).
        return open_window(true);
    };
    let mut ctx = Ctx::load();
    match cmd.as_str() {
        "servers" | "list" => cmd_servers(&mut ctx, &mut a),
        "info" => cmd_info(&mut a),
        "install" => cmd_install(&ctx, &mut a),
        "remove" | "uninstall" => cmd_remove(&ctx, &mut a),
        "status" => cmd_status(&ctx, &mut a),
        // For the project's owners: a release key pair (update.rs RELEASE_KEY), and signing SHA256SUMS.txt with it.
        "release-key" => {
            a.done();
            let mut seed = [0u8; 32];
            let file = std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut seed));
            if file.is_err() {
                // Windows: two random keys of the standard library's hasher make 32 unpredictable bytes.
                use std::hash::{BuildHasher, RandomState};
                for (i, c) in seed.chunks_mut(8).enumerate() {
                    c.copy_from_slice(&RandomState::new().hash_one((i, std::time::SystemTime::now())).to_le_bytes());
                }
            }
            let (pk, _) = vimp_proto::identity::sign_bytes(&seed, b"");
            let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
            println!("secret (the RELEASE_SIGNING_KEY secret; keep it nowhere else): {}", hex(&seed));
            println!("public (RELEASE_KEY in cli/src/update.rs):                       {}", hex(&pk));
            ExitCode::SUCCESS
        }
        "sign-file" => {
            let Some(file) = a.next() else { return fail("usage: vimp sign-file <file>   (the key in RELEASE_SIGNING_KEY)") };
            a.done();
            let Some(seed) = std::env::var("RELEASE_SIGNING_KEY").ok().and_then(|k| update::unhex32(&k)) else {
                return fail("RELEASE_SIGNING_KEY is not 64 hex digits");
            };
            let bytes = match std::fs::read(&file) {
                Ok(b) => b,
                Err(e) => return fail(format!("{file}: {e}")),
            };
            let (pk, sig) = vimp_proto::identity::sign_bytes(&seed, &bytes);
            let hex: String = sig.iter().map(|x| format!("{x:02x}")).collect();
            if let Err(e) = std::fs::write(format!("{file}.sig"), format!("{hex}\n")) {
                return fail(e.to_string());
            }
            let pkh: String = pk.iter().map(|x| format!("{x:02x}")).collect();
            if !update::RELEASE_KEY.is_empty() && update::RELEASE_KEY != pkh {
                return fail("RELEASE_SIGNING_KEY is not the key whose public half is RELEASE_KEY");
            }
            println!("signed {file} ({file}.sig), public key {pkh}");
            ExitCode::SUCCESS
        }
        // A join code for an address (and the address of a code): what a host reads out to friends.
        "code" => {
            let Some(x) = a.next() else { return fail("usage: vimp code <ip[:port]> | <code>") };
            a.done();
            if let Some(addr) = vimp_proto::joincode::decode(&x) {
                println!("{addr}");
                return ExitCode::SUCCESS;
            }
            match resolve(&x) {
                Some(SocketAddr::V4(v4)) => {
                    println!("{}", vimp_proto::joincode::encode(v4));
                    ExitCode::SUCCESS
                }
                _ => fail(format!("{x}: not an IPv4 address (a join code holds one)")),
            }
        }
        "play" | "connect" => cmd_play(&ctx, &mut a),
        // Started by `vimp play` to take the client out after the game; not for people.
        "mods-guard" => cmd_mods_guard(&mut a),
        "host" => cmd_host(&mut a),
        "bots" => run_beside("vimp-bot.exe", &a.0.clone()),
        "config" => cmd_config(&mut ctx, &mut a),
        "update" | "upgrade" => cmd_update(&ctx, &mut a),
        // Started by vimp.asi for resource pages (cli/src/nui.rs); not for people.
        #[cfg(windows)]
        "nui" => match nui::run(&a.0) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        },
        "window" | "ui" => {
            a.done();
            open_window(false)
        }
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprint!("vimp: unknown command {cmd}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_our_loader_by_its_wide_strings() {
        let dir = std::env::temp_dir().join(format!("vimp-loader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ours = dir.join("ours.dll");
        let wide: Vec<u8> = "\\ViceHook.dll".encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(&ours, [b"MZ\0\0".as_slice(), &wide].concat()).unwrap();
        assert!(is_our_loader(&ours));
        let other = dir.join("other.dll");
        std::fs::write(&other, b"MZ some other xinput proxy").unwrap();
        assert!(!is_our_loader(&other));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn play_logs_are_per_player_and_skip_one_in_use() {
        assert_eq!(file_word(Some("Lucía R. [x]")), "LucíaRx");
        assert_eq!(file_word(Some("..\\")), "player");
        assert_eq!(file_word(None), "player");
        let dir = std::env::temp_dir().join(format!("vimp-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let base = dir.join("vimp-play-Ana.log");
        let (held, p1) = open_log(&base).unwrap();
        assert_eq!(p1, base);
        let (_f2, p2) = open_log(&base).unwrap();
        assert_eq!(p2, dir.join("vimp-play-Ana-2.log"), "the first is in use");
        drop(held);
        let (_f3, p3) = open_log(&base).unwrap();
        assert_eq!(p3, base, "free again");
        std::fs::write(dir.join("t.log"), "a\n\nb\nc\n").unwrap();
        assert_eq!(log_tail(&dir.join("t.log"), 2), vec!["b", "c"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_puts_vicehook_in_when_missing_or_different() {
        let root = std::env::temp_dir().join(format!("vimp-install-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (src, larp) = (root.join("src"), root.join("larp"));
        std::fs::create_dir_all(larp.join("bin")).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(larp.join("bin").join("larp.exe"), b"LARP_NO_MODS").unwrap();
        std::fs::write(src.join("ViceHook.dll"), b"vicehook 2").unwrap();
        std::fs::write(src.join("vimp.asi"), b"vimp").unwrap();
        let cfg = format!("[vimp]\nvicehook={}\nasi={}\n", src.join("ViceHook.dll").display(), src.join("vimp.asi").display());
        let ctx = Ctx { cfg: Ini::parse(&cfg), cfg_path: PathBuf::new() };
        let mods = larp.join("mods");
        let larp = Runtime::open(&larp, None, None, None).unwrap();
        assert!(!larp.loader);

        assert_eq!(client_state(&ctx, &larp)[0], ("ViceHook.dll", "missing", true));
        let parts = install_parts(&ctx, &larp, true).unwrap();
        assert_eq!(parts, vec![("ViceHook.dll", Part::Copied), ("vimp.asi", Part::Copied)]);
        assert_eq!(std::fs::read(mods.join("ViceHook.dll")).unwrap(), b"vicehook 2");
        assert_eq!(install_parts(&ctx, &larp, true).unwrap()[0], ("ViceHook.dll", Part::Same));

        // Another version in mods: replaced.
        std::fs::write(mods.join("ViceHook.dll"), b"vicehook 1").unwrap();
        assert_eq!(client_state(&ctx, &larp)[0], ("ViceHook.dll", "other version", true));
        assert_eq!(install_parts(&ctx, &larp, true).unwrap()[0], ("ViceHook.dll", Part::Copied));
        assert_eq!(client_state(&ctx, &larp)[0], ("ViceHook.dll", "ready", true));

        // None beside vimp.exe: the installed one stays; with none at all, a clear error.
        std::fs::remove_file(src.join("ViceHook.dll")).unwrap();
        assert_eq!(install_parts(&ctx, &larp, true).unwrap()[0], ("ViceHook.dll", Part::Kept));
        std::fs::remove_file(mods.join("ViceHook.dll")).unwrap();
        assert_eq!(client_state(&ctx, &larp)[0], ("ViceHook.dll", "missing", false));
        assert!(install_parts(&ctx, &larp, true).unwrap_err().starts_with("ViceHook.dll is missing"));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn args(s: &str) -> Args {
        Args(s.split_whitespace().map(str::to_string).collect())
    }

    #[test]
    fn options_flags_and_passthrough() {
        let mut a = args("Home --name=Alex --fg 2x --wait -- --stream-budget 4096 --wait");
        assert_eq!(a.rest_after_dashes(), vec!["--stream-budget", "4096", "--wait"]);
        assert!(a.flag("--wait"));
        assert_eq!(a.opt("--name").as_deref(), Some("Alex"));
        assert_eq!(a.opt("--fg").as_deref(), Some("2x"));
        assert_eq!(a.next().as_deref(), Some("Home"));
        assert!(a.0.is_empty());
    }

    #[test]
    fn server_names_resolve_from_the_list() {
        let ctx = Ctx { cfg: Ini::parse("[vimp]\nserver=Home\n[servers]\nHome=10.0.0.5:7788\n"), cfg_path: PathBuf::new() };
        assert_eq!(server_address(&ctx, None), "10.0.0.5:7788");
        assert_eq!(server_address(&ctx, Some("home".into())), "10.0.0.5:7788");
        assert_eq!(server_address(&ctx, Some("1.2.3.4".into())), "1.2.3.4:7788");
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(jstr("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }

    #[test]
    fn fresh_data_drops_the_autosaves_on_every_start() {
        let root = std::env::temp_dir().join(format!("vimp-fresh-{}-{}", std::process::id(), now_ms()));
        let (from, to) = (root.join("larp-data"), root.join("vimp").join("p").join("data"));
        let slots = |d: &Path| d.join("ID").join("saves").join("0009").join("user");
        std::fs::create_dir_all(slots(&from).join("SARC0001~aa")).unwrap();
        std::fs::write(slots(&from).join("Player~bb"), "profile").unwrap();
        std::fs::write(from.join("settings.ini"), "s").unwrap();

        fresh_data(&from, &to).unwrap();
        assert!(slots(&to).join("Player~bb").is_file());
        assert!(!slots(&to).join("SARC0001~aa").exists());

        // The game autosaves while it runs; the next start must not load that.
        std::fs::create_dir_all(slots(&to).join("SARC0015~cc")).unwrap();
        std::fs::write(slots(&to).join("SARC0015~cc").join("x"), "save").unwrap();
        std::fs::write(slots(&to).join("SARC0016~dd"), "save").unwrap();
        std::fs::write(to.join("data.inuse"), "1").unwrap();
        fresh_data(&from, &to).unwrap();
        assert!(!slots(&to).join("SARC0015~cc").exists());
        assert!(!slots(&to).join("SARC0016~dd").exists());
        assert!(!to.join("data.inuse").exists());
        assert!(slots(&to).join("Player~bb").is_file());
        assert!(to.join("settings.ini").is_file());
        // larp's own data keeps its saves.
        assert!(slots(&from).join("SARC0001~aa").is_dir());
        assert_eq!(clear_saves(&to).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
