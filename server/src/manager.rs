//! Starting, stopping and restarting resources while the server runs: FXServer's console commands
//! `start`, `stop`, `restart`, `ensure` and `refresh`, and, with `vimp_autoreload 1`, a restart of
//! a started resource when one of its files changes.
//!
//! Starting reads the resource's folder and manifest from disk, so a restart picks up every change:
//! its server scripts run in a new Lua state, and every player that runs scripts gets a STOP, then
//! the new files and a START. Players who join later get the new version.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::resources::{self, Resource};
use crate::script::Runtime;
use crate::{ClientResource, Core};

/// The convar that turns on restarting resources whose files change ("1", "true", "on" or "yes").
pub const AUTORELOAD_CONVAR: &str = "vimp_autoreload";
/// How often the started resources' folders are looked at when autoreload is on.
const POLL_EVERY: Duration = Duration::from_millis(150);
/// How long a resource's files must stay unchanged before it restarts (one save often writes
/// several files, or one file twice).
pub const SETTLE: Duration = Duration::from_millis(300);

pub struct Manager {
    root: PathBuf,
    /// The started resources, in start order (dependencies first).
    started: Vec<Resource>,
    /// Resource folders under `root` by name, as the last scan found them.
    known: BTreeMap<String, PathBuf>,
    watch: Watch,
}

#[derive(Default)]
struct Watch {
    on: bool,
    next_poll: Option<Instant>,
    /// resource -> (fingerprint of its files, when they last changed if it has not restarted since)
    seen: HashMap<String, (u64, Option<Instant>)>,
}

/// The name of the file that says a resource's `ui_page` to the client (client/nui.cpp).
pub const UI_PAGE_FILE: &str = "__vimp_ui_page";

/// Why a file must not go to the players' games, if it must not: a program or a script Windows runs, or an archive
/// (nothing a resource page or script needs; a game is no place to drop one), or more than a blob carries. (The idea
/// of a download policy comes from Sawgrass.)
pub fn refused_client_file(path: &str, bytes: &[u8]) -> Option<&'static str> {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    const RUNS: &[&str] = &["exe", "dll", "asi", "sys", "scr", "com", "bat", "cmd", "ps1", "vbs", "msi", "jar", "lnk"];
    const PACKED: &[&str] = &["zip", "rar", "7z", "cab", "rpf"];
    if RUNS.contains(&ext.as_str()) || (bytes.len() > 64 && bytes.starts_with(b"MZ")) {
        Some("a program")
    } else if PACKED.contains(&ext.as_str()) || bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"Rar!") || bytes.starts_with(b"7z\xBC\xAF") {
        Some("an archive")
    } else if bytes.len() > vimp_proto::blob::MAX_BLOB - 4096 {
        Some("too big for the game (4 MB a file)")
    } else {
        None
    }
}

/// The client side of a resource, read from disk: its files, and which of them are Lua scripts.
/// Files that cannot be read, and files `refused_client_file` keeps from the games, go to `log` and are left out.
pub fn client_resource(r: &Resource, log: &mut Vec<String>) -> ClientResource {
    let mut files = Vec::new();
    for f in r.client_files() {
        match std::fs::read(r.dir.join(&f)) {
            Ok(b) => match refused_client_file(&f, &b) {
                Some(why) => log.push(format!("resource {}: {f} is {why}: not sent to players", r.name)),
                None => files.push((r.name.clone(), f, b)),
            },
            Err(e) => log.push(format!("resource {}: {f}: {e}", r.name)),
        }
    }
    // The client does not get the manifest: its `ui_page` (the resource's NUI page) goes as a file of its own,
    // UI_PAGE_FILE, holding the page's path. An older client keeps it as a file no script asks for.
    if let Some(page) = r.manifest.first("ui_page") {
        files.push((r.name.clone(), UI_PAGE_FILE.to_string(), page.into_bytes()));
    }
    let scripts = r.client_scripts().into_iter().filter(|s| s.ends_with(".lua")).collect();
    ClientResource { name: r.name.clone(), files, scripts, hashes: Vec::new() }
}

/// Every resource folder under `root` (a folder with a manifest), by name; `[category]` folders
/// are looked into, as FiveM does.
pub fn scan(root: &Path) -> BTreeMap<String, PathBuf> {
    fn walk(dir: &Path, out: &mut BTreeMap<String, PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().filter(|e| e.path().is_dir()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if name.starts_with('[') && name.ends_with(']') {
                walk(&p, out);
            } else if p.join("fxmanifest.lua").is_file() || p.join("__resource.lua").is_file() {
                out.entry(name).or_insert(p);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

/// A number that changes when any file under `dir` is added, removed, resized or written.
/// Folders whose name starts with a dot (.git) and node_modules are left out.
pub fn fingerprint(dir: &Path) -> u64 {
    fn walk(root: &Path, dir: &Path, h: &mut std::collections::hash_map::DefaultHasher) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name();
            let n = name.to_string_lossy();
            let p = e.path();
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                if !n.starts_with('.') && n != "node_modules" {
                    walk(root, &p, h);
                }
                continue;
            }
            p.strip_prefix(root).unwrap_or(&p).hash(h);
            md.len().hash(h);
            if let Ok(t) = md.modified() {
                t.hash(h);
            }
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    walk(dir, dir, &mut h);
    h.finish()
}

fn depends_on(r: &Resource, name: &str) -> bool {
    r.manifest.dependencies().iter().any(|d| d == name)
}

impl Manager {
    /// `started`: what server.cfg started (already running in the runtime and sent to clients).
    pub fn new(root: PathBuf, started: Vec<Resource>) -> Manager {
        let known = scan(&root);
        Manager { root, started, known, watch: Watch::default() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_started(&self, name: &str) -> bool {
        self.started.iter().any(|r| r.name == name)
    }

    /// The started resources' names, in start order.
    pub fn started(&self) -> Vec<String> {
        self.started.iter().map(|r| r.name.clone()).collect()
    }

    /// Runs `start`, `stop`, `restart`, `ensure` or `refresh` (what `Out::Resource` asks for).
    /// The lines for the console. What the scripts asked for meanwhile stays in `rt` for the caller.
    pub fn run(&mut self, rt: &mut Runtime, core: &mut Core, verb: &str, name: Option<&str>) -> Vec<String> {
        let mut log = Vec::new();
        match (verb, name) {
            ("refresh", _) => {
                self.refresh(&mut log);
                rt.resource_list_refreshed();
            }
            ("start", Some(n)) if self.is_started(n) => log.push(format!("{n} is already started")),
            ("start", Some(n)) => {
                self.start(rt, core, n, &mut Vec::new(), &mut log);
            }
            ("stop", Some(n)) => {
                if self.stop(rt, core, n, &mut log).is_empty() {
                    log.push(format!("{n} is not started"));
                }
            }
            ("restart", Some(n)) if !self.is_started(n) => log.push(format!("{n} is not started: use start or ensure")),
            ("restart" | "ensure", Some(n)) if self.is_started(n) => self.restart(rt, core, n, &mut log),
            ("ensure", Some(n)) => {
                self.start(rt, core, n, &mut Vec::new(), &mut log);
            }
            _ => log.push(format!("usage: {verb} <resource>")),
        }
        log
    }

    fn find(&mut self, name: &str) -> Option<PathBuf> {
        if let Some(d) = self.known.get(name).filter(|d| d.join("fxmanifest.lua").is_file() || d.join("__resource.lua").is_file()) {
            return Some(d.clone());
        }
        let d = resources::find_resource(&self.root, name)?;
        self.known.insert(name.to_string(), d.clone());
        Some(d)
    }

    /// Starts `name` and, first, the dependencies that are not started. True if it runs.
    fn start(&mut self, rt: &mut Runtime, core: &mut Core, name: &str, stack: &mut Vec<String>, log: &mut Vec<String>) -> bool {
        if self.is_started(name) {
            return true;
        }
        if stack.iter().any(|s| s == name) {
            log.push(format!("resource {name}: circular dependency ({} -> {name})", stack.join(" -> ")));
            return false;
        }
        let Some(dir) = self.find(name) else {
            log.push(format!("resource {name}: not found in {}", self.root.display()));
            return false;
        };
        let r = match Resource::load(name, &dir) {
            Ok(r) => r,
            Err(e) => {
                log.push(format!("resource {e}"));
                return false;
            }
        };
        stack.push(name.to_string());
        for d in r.manifest.dependencies() {
            // `/onesync`, `/server:1234`: server features, not resources.
            if d.starts_with('/') {
                continue;
            }
            if !self.start(rt, core, &d, stack, log) {
                log.push(format!("cannot start {name}: its dependency {d} did not start"));
                stack.pop();
                return false;
            }
        }
        stack.pop();
        for (k, def) in r.declared_convars() {
            rt.default_convar(&k, &def);
        }
        for f in r.server_files().iter().chain(r.client_files().iter()) {
            if !f.starts_with('@') && !r.dir.join(f).is_file() {
                log.push(format!("resource {name}: missing file {f}"));
            }
        }
        if let Err(e) = rt.start(&r) {
            log.push(format!("cannot start {e}"));
            return false;
        }
        let cr = client_resource(&r, log);
        let bytes: usize = cr.files.iter().map(|f| f.2.len()).sum();
        core.start_client_resource(cr);
        log.push(format!(
            "started {name} ({} server script(s), {} client file(s), {:.1} KB)",
            r.server_files().len(),
            r.client_files().len(),
            bytes as f64 / 1024.0
        ));
        self.started.push(r);
        true
    }

    /// Stops `name` and, first, the started resources that depend on it (latest first). The
    /// names stopped, in order; empty if it was not started.
    fn stop(&mut self, rt: &mut Runtime, core: &mut Core, name: &str, log: &mut Vec<String>) -> Vec<String> {
        if !self.is_started(name) {
            return Vec::new();
        }
        let mut stopped = Vec::new();
        let dependents: Vec<String> =
            self.started.iter().rev().filter(|r| r.name != name && depends_on(r, name)).map(|r| r.name.clone()).collect();
        for d in dependents {
            stopped.extend(self.stop(rt, core, &d, log));
        }
        rt.stop(name);
        core.stop_client_resource(name);
        self.started.retain(|r| r.name != name);
        self.watch.seen.remove(name);
        log.push(format!("stopped {name}"));
        stopped.push(name.to_string());
        stopped
    }

    /// Stops `name` (and what depends on it), reads it from disk again and starts it, then starts
    /// again the dependents that stopped with it.
    fn restart(&mut self, rt: &mut Runtime, core: &mut Core, name: &str, log: &mut Vec<String>) {
        let stopped = self.stop(rt, core, name, log);
        for n in stopped.iter().rev() {
            self.start(rt, core, n, &mut Vec::new(), log);
        }
    }

    fn refresh(&mut self, log: &mut Vec<String>) {
        let found = scan(&self.root);
        let new: Vec<&String> = found.keys().filter(|k| !self.known.contains_key(*k)).collect();
        log.push(format!(
            "refresh: {} resource(s) in {}{}",
            found.len(),
            self.root.display(),
            if new.is_empty() { String::new() } else { format!("; new: {}", new.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")) }
        ));
        self.known = found;
    }

    /// With `vimp_autoreload` on: restarts each started resource whose files changed and then
    /// stayed unchanged for `SETTLE`. Call it often (every loop); it looks at the disk at most
    /// every `POLL_EVERY`. The lines for the console.
    pub fn poll(&mut self, rt: &mut Runtime, core: &mut Core, now: Instant) -> Vec<String> {
        let mut log = Vec::new();
        let on = rt.convar(AUTORELOAD_CONVAR).is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"));
        if on != self.watch.on {
            self.watch.on = on;
            self.watch.seen.clear();
            self.watch.next_poll = None;
            log.push(if on {
                "autoreload on: a started resource restarts when its files change".to_string()
            } else {
                "autoreload off".to_string()
            });
        }
        if !on || self.watch.next_poll.is_some_and(|t| now < t) {
            return log;
        }
        self.watch.next_poll = Some(now + POLL_EVERY);
        let mut due = Vec::new();
        for r in &self.started {
            let fp = fingerprint(&r.dir);
            match self.watch.seen.get_mut(&r.name) {
                None => {
                    self.watch.seen.insert(r.name.clone(), (fp, None));
                }
                Some(e) if e.0 != fp => *e = (fp, Some(now)),
                Some(e) => {
                    if e.1.is_some_and(|t| now.duration_since(t) >= SETTLE) {
                        e.1 = None;
                        due.push(r.name.clone());
                    }
                }
            }
        }
        for n in due {
            // An earlier restart in this loop may have restarted it already (a dependent).
            if self.is_started(&n) {
                log.push(format!("autoreload: {n} changed, restarting"));
                self.restart(rt, core, &n, &mut log);
            }
        }
        log
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::Out;
    use crate::Config;
    use std::collections::HashMap;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-manager-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn write(root: &Path, p: &str, s: &str) {
        let f = root.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, s).unwrap();
    }

    #[test]
    fn programs_archives_and_huge_files_are_not_sent_to_players() {
        let d = tmp("policy");
        write(&d, "pack/fxmanifest.lua", "fx_version 'cerulean'\nclient_script 'c.lua'\nfiles { 'html/*' }\n");
        write(&d, "pack/c.lua", "print('ok')");
        write(&d, "pack/html/index.html", "<p>ok</p>");
        write(&d, "pack/html/tool.exe", "MZ");
        write(&d, "pack/html/notes.txt", &format!("MZ{}", "x".repeat(200)));
        write(&d, "pack/html/assets.zip", "PK");
        let r = crate::resources::Resource::load("pack", &d.join("pack")).unwrap();
        let mut log = Vec::new();
        let cr = client_resource(&r, &mut log);
        let names: Vec<&str> = cr.files.iter().map(|f| f.1.as_str()).collect();
        assert_eq!(names, vec!["c.lua", "html/index.html"], "{log:?}");
        assert_eq!(log.iter().filter(|l| l.contains("a program")).count(), 2, "by name and by content: {log:?}");
        assert!(log.iter().any(|l| l.contains("assets.zip is an archive")));
        assert_eq!(refused_client_file("big.json", &vec![b'{'; vimp_proto::blob::MAX_BLOB]), Some("too big for the game (4 MB a file)"));
        assert_eq!(refused_client_file("img/logo.png", b"\x89PNG\r\n"), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ui_page_goes_to_the_client_as_a_file() {
        let d = tmp("uipage");
        write(&d, "menu/fxmanifest.lua", "fx_version 'cerulean'\nclient_script 'cl.lua'\nui_page 'html/index.html'\nfiles { 'html/index.html' }\n");
        write(&d, "menu/cl.lua", "print('hi')");
        write(&d, "menu/html/index.html", "<p>menu</p>");
        let r = crate::resources::Resource::load("menu", &d.join("menu")).unwrap();
        let mut log = Vec::new();
        let cr = client_resource(&r, &mut log);
        assert!(log.is_empty(), "{log:?}");
        let page = cr.files.iter().find(|(_, p, _)| p == UI_PAGE_FILE).expect("the ui_page file");
        assert_eq!(page.2, b"html/index.html");
        assert!(cr.files.iter().any(|(_, p, _)| p == "html/index.html"));
        assert_eq!(cr.scripts, vec!["cl.lua"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    fn prints(rt: &mut Runtime) -> Vec<String> {
        rt.take_out().into_iter().filter_map(|o| if let Out::Print(s) = o { Some(s) } else { None }).collect()
    }

    /// Runs what scripts asked of the manager (ExecuteCommand('restart x')), as main.rs does.
    fn pump(m: &mut Manager, rt: &mut Runtime, core: &mut Core) -> (Vec<String>, Vec<String>) {
        let (mut p, mut log) = (Vec::new(), Vec::new());
        for o in rt.take_out() {
            match o {
                Out::Print(s) => p.push(s),
                Out::Resource { verb, name } => log.extend(m.run(rt, core, &verb, name.as_deref())),
                _ => {}
            }
        }
        p.extend(prints(rt));
        (p, log)
    }

    fn setup(root: &Path) -> (Manager, Runtime, Core) {
        write(root, "base/fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\nclient_script 'c.lua'\n");
        write(root, "base/s.lua", "print('base v1')\nAddEventHandler('onResourceStop', function(r) print('base saw stop of ' .. r) end)\n");
        write(root, "base/c.lua", "-- client v1");
        write(root, "[game]/user/fxmanifest.lua", "fx_version 'cerulean'\ndependency 'base'\nserver_script 's.lua'\n");
        write(root, "[game]/user/s.lua", "print('user up')\n");
        let mut rt = Runtime::new(HashMap::new());
        let mut core = Core::new(Config::default());
        let mut m = Manager::new(root.to_path_buf(), Vec::new());
        let log = m.run(&mut rt, &mut core, "ensure", Some("user"));
        assert!(log.iter().any(|l| l.starts_with("started base")) && log.iter().any(|l| l.starts_with("started user")), "{log:#?}");
        (m, rt, core)
    }

    #[test]
    fn restart_reads_the_disk_again_and_restarts_dependents() {
        let root = tmp("restart");
        let (mut m, mut rt, mut core) = setup(&root);
        assert_eq!(m.started(), vec!["base", "user"]);
        assert_eq!(core.client_resource_names(), vec!["base", "user"]);
        let p = prints(&mut rt);
        assert!(p.iter().any(|s| s == "[base] base v1"), "{p:#?}");
        write(&root, "base/s.lua", "print('base v2')\n");
        write(&root, "base/fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\nclient_scripts { 'c.lua', 'c2.lua' }\n");
        write(&root, "base/c2.lua", "-- new client file");
        let log = m.run(&mut rt, &mut core, "restart", Some("base"));
        assert_eq!(
            log.iter().map(|l| l.split(' ').take(2).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>(),
            vec!["stopped user", "stopped base", "started base", "started user"]
        );
        let p = prints(&mut rt);
        assert!(p.iter().any(|s| s == "[base] base saw stop of user"), "{p:#?}");
        assert!(p.iter().any(|s| s == "[base] base saw stop of base"), "{p:#?}");
        assert!(p.iter().any(|s| s == "[base] base v2") && p.iter().any(|s| s == "[user] user up"), "{p:#?}");
        // The new version is what clients get.
        assert_eq!(m.started(), vec!["base", "user"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn start_stop_ensure_refresh_and_errors() {
        let root = tmp("verbs");
        let (mut m, mut rt, mut core) = setup(&root);
        prints(&mut rt);
        assert_eq!(m.run(&mut rt, &mut core, "start", Some("base")), vec!["base is already started"]);
        assert_eq!(m.run(&mut rt, &mut core, "stop", Some("user")), vec!["stopped user"]);
        assert!(!rt.is_started("user") && rt.is_started("base"));
        assert_eq!(core.client_resource_names(), vec!["base"]);
        assert_eq!(m.run(&mut rt, &mut core, "stop", Some("user")), vec!["user is not started"]);
        assert_eq!(m.run(&mut rt, &mut core, "restart", Some("user")), vec!["user is not started: use start or ensure"]);
        assert!(m.run(&mut rt, &mut core, "start", Some("nope"))[0].contains("nope: not found"));
        // A resource added after the server started: refresh lists it, start runs it.
        write(&root, "[new]/late/fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n");
        write(&root, "[new]/late/s.lua", "print('late here')\n");
        let log = m.run(&mut rt, &mut core, "refresh", None);
        assert!(log[0].contains("3 resource(s)") && log[0].ends_with("new: late"), "{log:#?}");
        assert!(m.run(&mut rt, &mut core, "ensure", Some("late"))[0].starts_with("started late"));
        assert!(m.run(&mut rt, &mut core, "ensure", Some("late")).iter().any(|l| l == "stopped late"));
        assert_eq!(prints(&mut rt).iter().filter(|s| *s == "[late] late here").count(), 2);
        // A script error is the script's problem: the resource still starts.
        write(&root, "broken/fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n");
        write(&root, "broken/s.lua", "this is not lua");
        assert!(m.run(&mut rt, &mut core, "start", Some("broken")).iter().any(|l| l.starts_with("started broken")));
        assert!(prints(&mut rt).iter().any(|s| s.starts_with("[broken] s.lua:")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_resource_may_restart_itself_and_needs_the_right_to() {
        let root = tmp("self");
        write(&root, "me/fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n");
        write(
            &root,
            "me/s.lua",
            "print('me up')\nRegisterCommand('again', function() ExecuteCommand('restart me') end, false)\n",
        );
        let mut rt = Runtime::new(HashMap::new());
        let mut core = Core::new(Config::default());
        let mut m = Manager::new(root.clone(), Vec::new());
        m.run(&mut rt, &mut core, "start", Some("me"));
        prints(&mut rt);
        // Without `add_ace resource.me command.restart allow` it may not.
        assert!(rt.command("again", 0));
        let (p, log) = pump(&mut m, &mut rt, &mut core);
        assert!(p.iter().any(|s| s == "Access denied for command restart."), "{p:#?}");
        assert!(log.is_empty());
        assert!(rt.command("add_ace resource.me command.restart allow", 0));
        assert!(rt.command("again", 0));
        let (p, log) = pump(&mut m, &mut rt, &mut core);
        assert!(log.iter().any(|l| l == "stopped me") && p.iter().any(|s| s == "[me] me up"), "{p:#?} {log:#?}");
        // From the console it is always allowed.
        assert!(rt.command("restart me", 0));
        let (_, log) = pump(&mut m, &mut rt, &mut core);
        assert!(log.iter().any(|l| l.starts_with("started me")), "{log:#?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scripts_start_and_stop_resources_and_may_veto_a_start() {
        let root = tmp("startres");
        write(&root, "boss/fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n");
        write(
            &root,
            "boss/s.lua",
            r#"
            AddEventHandler('onResourceStarting', function(r)
                print('starting ' .. r)
                if r == 'banned' then CancelEvent() end
            end)
            AddEventHandler('onResourceListRefresh', function() print('list refreshed') end)
            RegisterCommand('up', function(_, args) print('asked ' .. tostring(StartResource(args[1]))) end, false)
            RegisterCommand('down', function(_, args) StopResource(args[1]) end, false)
            "#,
        );
        write(&root, "worker/fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n");
        write(&root, "worker/s.lua", "print('worker up')\n");
        write(&root, "banned/fxmanifest.lua", "fx_version 'cerulean'\nserver_script 's.lua'\n");
        write(&root, "banned/s.lua", "print('banned up')\n");
        let mut rt = Runtime::new(HashMap::new());
        let mut core = Core::new(Config::default());
        let mut m = Manager::new(root.clone(), Vec::new());
        m.run(&mut rt, &mut core, "start", Some("boss"));
        prints(&mut rt);

        // No command right needed (FiveM's natives); it happens once the script returned.
        assert!(rt.command("up worker", 0));
        let (p, log) = pump(&mut m, &mut rt, &mut core);
        assert!(p.iter().any(|s| s == "[boss] asked true") && p.iter().any(|s| s == "[boss] starting worker"), "{p:#?}");
        assert!(p.iter().any(|s| s == "[worker] worker up") && log.iter().any(|l| l.starts_with("started worker")), "{p:#?} {log:#?}");
        assert!(rt.command("down worker", 0));
        let (_, log) = pump(&mut m, &mut rt, &mut core);
        assert!(log.iter().any(|l| l == "stopped worker"), "{log:#?}");

        // A start a script cancels does not happen.
        assert!(rt.command("up banned", 0));
        let (p, log) = pump(&mut m, &mut rt, &mut core);
        assert!(!p.iter().any(|s| s.contains("banned up")), "{p:#?}");
        assert!(log.iter().any(|l| l.contains("cancelled its start")), "{log:#?}");
        assert!(!m.is_started("banned"));

        m.run(&mut rt, &mut core, "refresh", None);
        assert!(prints(&mut rt).iter().any(|s| s == "[boss] list refreshed"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn autoreload_restarts_a_changed_resource_once_it_settles() {
        let root = tmp("auto");
        let (mut m, mut rt, mut core) = setup(&root);
        prints(&mut rt);
        let t0 = Instant::now();
        // Off by default.
        assert!(m.poll(&mut rt, &mut core, t0).is_empty());
        let mut cv = HashMap::new();
        cv.insert(AUTORELOAD_CONVAR.to_string(), ("1".to_string(), false));
        let mut rt2 = Runtime::new(cv);
        // A runtime with the convar set, and the same resources running in it.
        let mut core2 = Core::new(Config::default());
        let mut m2 = Manager::new(root.clone(), Vec::new());
        m2.run(&mut rt2, &mut core2, "ensure", Some("user"));
        prints(&mut rt2);
        assert_eq!(m2.poll(&mut rt2, &mut core2, t0), vec!["autoreload on: a started resource restarts when its files change"]);
        assert!(m2.poll(&mut rt2, &mut core2, t0 + Duration::from_millis(200)).is_empty());
        write(&root, "[game]/user/s.lua", "print('user v2, a longer file')\n");
        // Seen changed, then waits for it to settle.
        assert!(m2.poll(&mut rt2, &mut core2, t0 + Duration::from_millis(400)).is_empty());
        assert!(m2.poll(&mut rt2, &mut core2, t0 + Duration::from_millis(600)).is_empty());
        let log = m2.poll(&mut rt2, &mut core2, t0 + Duration::from_millis(800));
        assert_eq!(log.first().map(String::as_str), Some("autoreload: user changed, restarting"), "{log:#?}");
        assert!(prints(&mut rt2).iter().any(|s| s == "[user] user v2, a longer file"));
        // Only user: base did not change.
        assert!(!log.iter().any(|l| l.contains("base")), "{log:#?}");
        assert!(m2.poll(&mut rt2, &mut core2, t0 + Duration::from_millis(1600)).is_empty());
        let _ = (&mut m, &mut core);
        let _ = std::fs::remove_dir_all(&root);
    }
}
