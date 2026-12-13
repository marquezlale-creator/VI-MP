//! Server KVP: FiveM's SetResourceKvp, GetResourceKvpString, DeleteResourceKvp, StartFindKvp... in server
//! scripts. Before, these existed only in vimp.asi, and a server resource that saved its data with them failed.
//!
//! Each resource has its own keys, read from `kvp/<resource>.json` beside server.cfg the first time it asks, and
//! held in memory: reads never touch the disk. A change marks the resource; `flush` (at most once a second, when a
//! resource stops and when the server quits) hands the whole file to a writer thread, which writes it beside the
//! old one, syncs it and renames it over, so a crash or a full disk never leaves half a file. Only the newest copy
//! of each file waiting is written. A file that exists but cannot be read is never written over: that resource's
//! writes fail with an error until the owner fixes or removes it.
//!
//! Ideas from sixm (traidy2222/sixm, its store), written anew.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::luaval;

/// The longest key, in bytes.
pub const MAX_KEY: usize = 255;
/// The longest value, in bytes.
pub const MAX_VALUE: usize = 1 << 20;
/// The most one resource may keep (keys and values), in bytes.
pub const MAX_TOTAL: usize = 32 << 20;

#[derive(Default)]
struct Store {
    map: BTreeMap<String, String>,
    bytes: usize,
    dirty: bool,
    /// Its file exists but could not be read: why. Writes are refused, so it is never lost.
    broken: Option<String>,
}

enum Job {
    Write(PathBuf, Arc<Vec<u8>>),
    /// Answers once every write before it is done.
    Flushed(mpsc::Sender<()>),
}

/// The keys of every resource, and the thread that writes them.
#[derive(Default)]
pub struct Kvp {
    /// Where the files go; None: in memory only (no server.cfg, or tests).
    dir: Option<PathBuf>,
    stores: HashMap<String, Store>,
    writer: Option<mpsc::Sender<Job>>,
    /// What the writer could not do, for the console.
    errors: Arc<Mutex<Vec<String>>>,
}

/// A resource's name as a file name (resource names are folder names; anything odd becomes `_`).
fn file_name(res: &str) -> String {
    let s: String = res.chars().take(100).map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
    let s = s.trim_start_matches('.').to_string();
    if s.is_empty() { "_".into() } else { s }
}

/// Writes `bytes` to `path` so that `path` is always either the old file or the new one.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

fn writer_thread(rx: mpsc::Receiver<Job>, errors: Arc<Mutex<Vec<String>>>) {
    while let Ok(first) = rx.recv() {
        // Everything waiting: only the newest copy of each file is written.
        let mut writes: Vec<(PathBuf, Arc<Vec<u8>>)> = Vec::new();
        let mut done: Vec<mpsc::Sender<()>> = Vec::new();
        let mut take = |j: Job| match j {
            Job::Write(p, b) => {
                writes.retain(|(q, _)| *q != p);
                writes.push((p, b));
            }
            Job::Flushed(s) => done.push(s),
        };
        take(first);
        while let Ok(j) = rx.try_recv() {
            take(j);
        }
        for (path, bytes) in writes {
            if let Err(e) = write_atomic(&path, &bytes) {
                errors.lock().unwrap().push(format!("kvp: could not save {}: {e}", path.display()));
            }
        }
        for s in done {
            let _ = s.send(());
        }
    }
}

/// A store's file: one key per line, sorted, so it can be read and compared by hand.
fn encode(map: &BTreeMap<String, String>) -> Vec<u8> {
    let mut out = String::from("{\n");
    for (i, (k, v)) in map.iter().enumerate() {
        out.push_str("  ");
        luaval::json_str(&mut out, k);
        out.push_str(": ");
        luaval::json_str(&mut out, v);
        out.push_str(if i + 1 < map.len() { ",\n" } else { "\n" });
    }
    out.push_str("}\n");
    out.into_bytes()
}

/// A file written by `encode` (or by hand): an object of strings. Numbers and booleans are kept as text.
fn decode(text: &str) -> Result<BTreeMap<String, String>, String> {
    let lua = mlua::Lua::new();
    let v = luaval::json_decode(&lua, text).map_err(|e| e.to_string())?;
    let mlua::Value::Table(t) = v else { return Err("not a JSON object".into()) };
    let mut map = BTreeMap::new();
    for pair in t.pairs::<mlua::Value, mlua::Value>() {
        let (k, v) = pair.map_err(|e| e.to_string())?;
        let mlua::Value::String(k) = k else { return Err("a key that is not a string".into()) };
        let v = match v {
            mlua::Value::String(s) => s.to_string_lossy(),
            mlua::Value::Integer(i) => i.to_string(),
            mlua::Value::Number(n) => n.to_string(),
            mlua::Value::Boolean(b) => b.to_string(),
            _ => return Err(format!("the value of {} is not a string", k.to_string_lossy())),
        };
        map.insert(k.to_string_lossy(), v);
    }
    Ok(map)
}

impl Kvp {
    /// Keeps the files in `dir` (made when first written).
    pub fn new(dir: Option<PathBuf>) -> Kvp {
        Kvp { dir, ..Default::default() }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    fn path(&self, res: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{}.json", file_name(res))))
    }

    fn store(&mut self, res: &str) -> &mut Store {
        if !self.stores.contains_key(res) {
            let mut s = Store::default();
            if let Some(path) = self.path(res) {
                match std::fs::read_to_string(&path) {
                    Ok(text) => match decode(&text) {
                        Ok(map) => {
                            s.bytes = map.iter().map(|(k, v)| k.len() + v.len()).sum();
                            s.map = map;
                        }
                        Err(e) => {
                            let why = format!("{} cannot be read ({e}): fix or remove it; until then {res}'s KVP writes fail", path.display());
                            self.errors.lock().unwrap().push(format!("kvp: {why}"));
                            s.broken = Some(why);
                        }
                    },
                    // No file yet (or no folder: it is made when first written).
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
                    Err(e) => {
                        let why = format!("{} cannot be read ({e})", path.display());
                        self.errors.lock().unwrap().push(format!("kvp: {why}"));
                        s.broken = Some(why);
                    }
                }
            }
            self.stores.insert(res.to_string(), s);
        }
        self.stores.get_mut(res).unwrap()
    }

    pub fn get(&mut self, res: &str, key: &str) -> Option<String> {
        self.store(res).map.get(key).cloned()
    }

    /// Sets `key` (None: deletes it). An error says why it was not kept.
    pub fn set(&mut self, res: &str, key: &str, value: Option<&str>) -> Result<(), String> {
        if key.is_empty() || key.len() > MAX_KEY {
            return Err(format!("a KVP key must be 1 to {MAX_KEY} bytes"));
        }
        if value.is_some_and(|v| v.len() > MAX_VALUE) {
            return Err(format!("a KVP value may be at most {} KB", MAX_VALUE >> 10));
        }
        let s = self.store(res);
        if let Some(why) = &s.broken {
            return Err(why.clone());
        }
        let old = s.map.get(key).map_or(0, |v| key.len() + v.len());
        match value {
            Some(v) => {
                let bytes = s.bytes - old + key.len() + v.len();
                if bytes > MAX_TOTAL {
                    return Err(format!("{res} would keep more than {} MB of KVP", MAX_TOTAL >> 20));
                }
                if s.map.get(key).map(String::as_str) == Some(v) {
                    return Ok(());
                }
                s.map.insert(key.to_string(), v.to_string());
                s.bytes = bytes;
            }
            None => {
                if s.map.remove(key).is_none() {
                    return Ok(());
                }
                s.bytes -= old;
            }
        }
        s.dirty = true;
        Ok(())
    }

    /// The keys of `res` that start with `prefix`, sorted (StartFindKvp).
    pub fn keys(&mut self, res: &str, prefix: &str) -> Vec<String> {
        self.store(res).map.range(prefix.to_string()..).take_while(|(k, _)| k.starts_with(prefix)).map(|(k, _)| k.clone()).collect()
    }

    /// Hands every changed store to the writer thread (started the first time).
    pub fn flush(&mut self) {
        let Some(dir) = self.dir.clone() else {
            for s in self.stores.values_mut() {
                s.dirty = false;
            }
            return;
        };
        let jobs: Vec<(PathBuf, Arc<Vec<u8>>)> = self
            .stores
            .iter_mut()
            .filter(|(_, s)| s.dirty && s.broken.is_none())
            .map(|(r, s)| {
                s.dirty = false;
                (dir.join(format!("{}.json", file_name(r))), Arc::new(encode(&s.map)))
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        let tx = self.writer.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let errors = self.errors.clone();
            std::thread::Builder::new()
                .name("vimp-kvp".into())
                .spawn(move || writer_thread(rx, errors))
                .expect("kvp writer thread");
            tx
        });
        for (p, b) in jobs {
            let _ = tx.send(Job::Write(p, b));
        }
    }

    /// `flush`, then waits up to `limit` for the files to be on disk (a resource stopping, the server quitting).
    pub fn flush_wait(&mut self, limit: Duration) -> bool {
        self.flush();
        let Some(tx) = &self.writer else { return true };
        let (done_tx, done_rx) = mpsc::channel();
        if tx.send(Job::Flushed(done_tx)).is_err() {
            return false;
        }
        done_rx.recv_timeout(limit).is_ok()
    }

    /// Lines for the console about what could not be read or written.
    pub fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.errors.lock().unwrap())
    }

    /// Forgets a resource's keys in memory (written first if changed): the next use reads its file again.
    pub fn unload(&mut self, res: &str) {
        if self.stores.get(res).is_some_and(|s| s.dirty) {
            self.flush();
        }
        self.stores.remove(res);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-kvp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn values_survive_a_restart_and_the_newest_wins() {
        let dir = tmp("restart");
        let mut k = Kvp::new(Some(dir.clone()));
        for i in 0..200 {
            k.set("bank", "money:ana", Some(&i.to_string())).unwrap();
            if i % 7 == 0 {
                k.flush();
            }
        }
        k.set("bank", "money:eva", Some("12.5")).unwrap();
        k.set("bank", "odd \"key\"\n", Some("é ✓ \u{1}")).unwrap();
        k.set("shop", "open", Some("true")).unwrap();
        assert!(k.flush_wait(Duration::from_secs(5)));
        drop(k);

        let mut again = Kvp::new(Some(dir.clone()));
        assert_eq!(again.get("bank", "money:ana").as_deref(), Some("199"));
        assert_eq!(again.get("bank", "money:eva").as_deref(), Some("12.5"));
        assert_eq!(again.get("bank", "odd \"key\"\n").as_deref(), Some("é ✓ \u{1}"));
        assert_eq!(again.get("shop", "open").as_deref(), Some("true"));
        assert_eq!(again.get("shop", "money:ana"), None, "each resource has its own keys");
        assert_eq!(again.keys("bank", "money:"), vec!["money:ana", "money:eva"]);
        assert!(!dir.join("bank.json.tmp").exists());
        again.set("bank", "money:ana", None).unwrap();
        assert!(again.flush_wait(Duration::from_secs(5)));
        assert_eq!(Kvp::new(Some(dir)).get("bank", "money:ana"), None, "a delete is kept too");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_written_over() {
        let dir = tmp("broken");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bank.json"), "{ \"money\": ").unwrap();
        let mut k = Kvp::new(Some(dir.clone()));
        assert_eq!(k.get("bank", "money"), None);
        assert!(k.set("bank", "money", Some("1")).is_err());
        assert!(k.take_errors().iter().any(|e| e.contains("cannot be read")));
        assert!(k.flush_wait(Duration::from_secs(5)));
        assert_eq!(std::fs::read_to_string(dir.join("bank.json")).unwrap(), "{ \"money\": ");
        // Another resource is not held back.
        assert!(k.set("shop", "open", Some("1")).is_ok());
    }

    #[test]
    fn limits_on_keys_values_and_totals() {
        let mut k = Kvp::new(None);
        assert!(k.set("r", "", Some("x")).is_err());
        assert!(k.set("r", &"k".repeat(MAX_KEY + 1), Some("x")).is_err());
        assert!(k.set("r", "k", Some(&"v".repeat(MAX_VALUE + 1))).is_err());
        let big = "v".repeat(MAX_VALUE);
        let mut n = 0;
        while k.set("r", &format!("k{n}"), Some(&big)).is_ok() {
            n += 1;
        }
        assert_eq!(n, MAX_TOTAL / (MAX_VALUE + 2), "stops at the total");
        // Replacing a value with a smaller one is always allowed.
        assert!(k.set("r", "k0", Some("small")).is_ok());
        assert_eq!(file_name("../evil/x"), "_evil_x");
        assert_eq!(file_name("[cat]/res"), "_cat__res");
    }

    #[test]
    fn a_write_into_a_missing_folder_is_reported() {
        let dir = tmp("nofolder");
        std::fs::create_dir_all(&dir).unwrap();
        // A file where the folder should be.
        let blocked = dir.join("kvp");
        std::fs::write(&blocked, "x").unwrap();
        let mut k = Kvp::new(Some(blocked.clone()));
        k.set("r", "a", Some("1")).unwrap();
        assert!(k.flush_wait(Duration::from_secs(5)));
        assert!(k.take_errors().iter().any(|e| e.contains("could not save")));
        std::fs::remove_file(&blocked).unwrap();
        k.set("r", "a", Some("2")).unwrap();
        assert!(k.flush_wait(Duration::from_secs(5)));
        assert!(k.take_errors().is_empty());
        assert_eq!(Kvp::new(Some(blocked)).get("r", "a").as_deref(), Some("2"));
    }
}
