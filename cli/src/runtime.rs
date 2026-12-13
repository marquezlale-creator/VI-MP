//! The game layers ("builds") VI:MP can start the game with, and what differs between them.
//!
//! Every layer here runs the same game (Xbox Series 1.0.2.1, `game_scarlett_master.exe`), and ViceHook finds
//! it under each one (by its PDB name, or a `<layer>-image-*` module), so vimp.asi is the same everywhere. What
//! differs is the program, the prefix of its variables, where it loads mods from and where it keeps its files:
//!
//! | family  | program (in the folder)        | variables  | mods                                              |
//! |---------|--------------------------------|------------|---------------------------------------------------|
//! | larp    | `bin\larp.exe`                 | `LARP_*`   | `<folder>\mods` (larp loads it; an older larp     |
//! |         |                                |            | without its own loader gets ViceHook's loader)    |
//! | victory | `victory.exe`, `bin\`, `target\release\` | `VICTORY_*` | none of its own: ViceHook's loader beside the program, `mods` by it |
//! | darner  | `bin\darner.exe`               | `DARNER_*` | `%DARNER_HOME%\mods`, else `%LOCALAPPDATA%\darner\mods` |
//! | custom  | a command line (`runtime_command`) | -      | `runtime_mods`                                    |
//!
//! larp's forks (larp-amd, GIMZZY's build, ...) are larp: same program name, same variables, same folders.
//! VODKA (skuza's larp fork) is larp too, with its own program name: `vodka.exe` alone in its folder, `mods`
//! beside it, saves, settings.ini and caches where its launcher puts them (`paths.dataDir` / `cacheDir` in
//! `%APPDATA%\app.skuza.vodka\launcher-config.json`, by default that folder's `data` and `cache`), else in
//! `%LOCALAPPDATA%\larp` (`vodka.exe config`).
//! All three programs start the game the same way: `<exe> run <game> --console series-x --execute`.
//! Their networks only cut the game's own connections; vimp.asi's Winsock is the host's and goes out.
//!
//! config.ini: `larp` is the layer's folder (the key keeps its old name), `runtime` = auto (default) | larp |
//! victory | darner | custom; for custom, `runtime_command` (`{game}` stands for the game exe) and `runtime_mods`.

use std::path::{Path, PathBuf};

/// The PE header timestamp of `game_scarlett_master.exe` from Xbox Series 1.0.2.1, the build VI:MP (and ViceHook,
/// and ScriptHook VI's native table, `nativedb/db/1794606036`) is made for. The idea of checking it comes from
/// 4PlayersCoop, which pins the build the same way.
pub const GAME_PE_TIMESTAMP: u32 = 1_794_606_036;

/// The TimeDateStamp in a Windows program's header: "MZ", the header's offset at 0x3C, "PE\0\0" there, then the
/// stamp 8 bytes after. None if `head` (the program's first bytes) is not one.
pub fn pe_timestamp_of(head: &[u8]) -> Option<u32> {
    if head.len() < 0x40 || &head[..2] != b"MZ" {
        return None;
    }
    let at = u32::from_le_bytes(head[0x3C..0x40].try_into().ok()?) as usize;
    let sig = head.get(at..at + 4)?;
    if sig != b"PE\0\0" {
        return None;
    }
    Some(u32::from_le_bytes(head.get(at + 8..at + 12)?.try_into().ok()?))
}

/// The program's TimeDateStamp, read from its first 4 KB.
pub fn pe_timestamp(path: &Path) -> Option<u32> {
    use std::io::Read;
    let mut head = vec![0u8; 4096];
    let mut f = std::fs::File::open(path).ok()?;
    let n = f.read(&mut head).ok()?;
    head.truncate(n);
    pe_timestamp_of(&head)
}

/// A warning when `game` is not the build VI:MP is made for (another update of the game: offsets, natives and
/// ViceHook's patterns may not match, and it fails in odd ways in game). None when it is, or cannot be read.
pub fn game_build_warning(game: &Path) -> Option<String> {
    let stamp = pe_timestamp(game)?;
    (stamp != GAME_PE_TIMESTAMP).then(|| {
        format!(
            "{} is not the game build VI:MP is made for (its PE timestamp is {stamp}, 1.0.2.1's is {GAME_PE_TIMESTAMP}): \
             it may crash or misbehave",
            game.display()
        )
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    Larp,
    Victory,
    Darner,
    Custom,
}

impl Family {
    pub fn word(self) -> &'static str {
        match self {
            Family::Larp => "larp",
            Family::Victory => "victory",
            Family::Darner => "darner",
            Family::Custom => "custom",
        }
    }

    /// A family from config.ini or `--runtime`; None for "auto" (or an empty value).
    pub fn parse(s: &str) -> Result<Option<Family>, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(None),
            "larp" | "larpcity" | "cnf" | "larp-amd" | "gimzzy" => Ok(Some(Family::Larp)),
            "victory" | "raptor" | "victory-nvidia" | "vicious" => Ok(Some(Family::Victory)),
            "darner" => Ok(Some(Family::Darner)),
            "custom" => Ok(Some(Family::Custom)),
            o => Err(format!("runtime: {o} is not auto, larp, victory, darner or custom")),
        }
    }

    /// The program's file names (larp's forks that renamed it too).
    fn exe_names(self) -> &'static [&'static str] {
        match self {
            Family::Larp => &["larp.exe", "vodka.exe"],
            Family::Victory => &["victory.exe"],
            Family::Darner => &["darner.exe"],
            Family::Custom => &[],
        }
    }

    /// The prefix of the layer's variables (none for custom).
    pub fn prefix(self) -> &'static str {
        match self {
            Family::Larp => "LARP_",
            Family::Victory => "VICTORY_",
            Family::Darner => "DARNER_",
            Family::Custom => "",
        }
    }

    /// Whether the launcher's graphics settings (resolution, upscaler, quality, frame generation, controls) mean
    /// something to it. larp and Darner share VIctory-NVIDIA's names; VIctory forks such as Raptor have their own
    /// switches (pass them with `--set VICTORY_...`).
    pub fn has_graphics(self) -> bool {
        matches!(self, Family::Larp | Family::Darner)
    }
}

/// The layer VI:MP plays with.
#[derive(Clone, Debug)]
pub struct Runtime {
    pub family: Family,
    /// The folder picked in Settings (config `larp`): where logs and VI:MP's own data go.
    pub root: PathBuf,
    /// The program (custom: the first word of the command).
    pub exe: PathBuf,
    /// Where ViceHook.dll, vimp.asi and vimp.ini go.
    pub mods: PathBuf,
    /// ViceHook's loader (`xinput1_4.dll`) goes beside the program: the layer has no mods loader of its own.
    pub loader: bool,
    /// For custom: the whole command line, `{game}` for the game exe.
    pub command: Option<String>,
}

/// The program of `family` in `dir`, or in the usual places under it.
fn find_exe(dir: &Path, family: Family) -> Option<PathBuf> {
    family
        .exe_names()
        .iter()
        .flat_map(|name| [dir.join("bin").join(name), dir.join(name), dir.join("target").join("release").join(name)])
        .find(|p| p.is_file())
}

/// The folder people mean for a program: the one above `bin` or `target\release`, else its own.
fn root_of(exe: &Path) -> PathBuf {
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let is = |p: &Path, n: &str| p.file_name().is_some_and(|f| f.eq_ignore_ascii_case(n));
    if is(&dir, "bin") {
        return dir.parent().map(Path::to_path_buf).unwrap_or(dir);
    }
    if is(&dir, "release") && dir.parent().is_some_and(|t| is(t, "target")) {
        return dir.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or(dir);
    }
    dir
}

/// Which family a program is, by its file name.
fn family_of_exe(exe: &Path) -> Option<Family> {
    let n = exe.file_name()?.to_string_lossy().to_ascii_lowercase();
    [Family::Larp, Family::Victory, Family::Darner].into_iter().find(|f| f.exe_names().contains(&n.as_str()))
}

/// Finds the layer in `path` (its folder, or its program): the family asked for, else the first that is there
/// (larp, then Darner, then VIctory).
pub fn detect(path: &Path, want: Option<Family>) -> Result<(Family, PathBuf, PathBuf), String> {
    if path.is_file() {
        let f = family_of_exe(path).ok_or_else(|| format!("{} is not larp.exe, vodka.exe, victory.exe or darner.exe", path.display()))?;
        if want.is_some_and(|w| w != f && w != Family::Custom) {
            return Err(format!("{} is {}, not {}", path.display(), f.word(), want.unwrap().word()));
        }
        return Ok((f, root_of(path), path.to_path_buf()));
    }
    let order: Vec<Family> = match want {
        Some(f) => vec![f],
        None => vec![Family::Larp, Family::Darner, Family::Victory],
    };
    for f in order {
        if let Some(exe) = find_exe(path, f) {
            return Ok((f, path.to_path_buf(), exe));
        }
    }
    Err(match want {
        Some(f) => format!("{} has no {} (looked in bin\\, the folder and target\\release\\)", path.display(), f.exe_names().join(" or ")),
        None => format!(
            "{} is not a game folder VI:MP knows: no bin\\larp.exe, vodka.exe, bin\\darner.exe or victory.exe (for another layer, \
             `vimp config runtime custom` with runtime_command and runtime_mods)",
            path.display()
        ),
    })
}

/// Whether `file` holds `needle` (ASCII or UTF-16): how we tell a larp with its own mods loader, and ViceHook's
/// loader from another xinput1_4.dll.
pub fn file_has(file: &Path, needle: &str) -> bool {
    let Ok(bytes) = std::fs::read(file) else { return false };
    let a = needle.as_bytes();
    let w: Vec<u8> = needle.bytes().flat_map(|b| [b, 0]).collect();
    bytes.windows(a.len()).any(|x| x == a) || bytes.windows(w.len()).any(|x| x == w.as_slice())
}

impl Runtime {
    /// The layer in `path` (a folder or a program). `want`: the family from config/`--runtime` (None: auto).
    pub fn open(path: &Path, want: Option<Family>, command: Option<String>, mods: Option<String>) -> Result<Runtime, String> {
        if want == Some(Family::Custom) {
            let command = command.filter(|c| !c.trim().is_empty()).ok_or("runtime custom needs runtime_command (e.g. `C:\\X\\x.exe run {game} --execute`)")?;
            let mods = mods.map(PathBuf::from).ok_or("runtime custom needs runtime_mods: the folder its mods load from")?;
            let exe = PathBuf::from(split_command(&command).first().cloned().unwrap_or_default());
            return Ok(Runtime { family: Family::Custom, root: path.to_path_buf(), exe, mods, loader: false, command: Some(command) });
        }
        let (family, root, exe) = detect(path, want)?;
        let exe_dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
        // A mods folder by the program: the one above bin\ or target\release\ (where larp's loader and ViceHook's
        // look first), else beside it.
        let by_exe = if root != exe_dir { exe_dir.parent().map(|p| p.join("mods")).unwrap_or_else(|| exe_dir.join("mods")) } else { exe_dir.join("mods") };
        let (mods, loader) = match family {
            // larp 1.3 and its forks load <root>\mods themselves (LARP_NO_MODS turns that off); an older one
            // needs ViceHook's loader, which loads the same folder.
            Family::Larp => (by_exe, !file_has(&exe, "LARP_NO_MODS")),
            Family::Darner => {
                let home = std::env::var_os("DARNER_HOME").map(PathBuf::from).filter(|p| p.is_dir());
                let local = std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("darner"));
                (home.or(local).unwrap_or_else(|| root.clone()).join("mods"), false)
            }
            Family::Victory => (by_exe, true),
            Family::Custom => unreachable!(),
        };
        Ok(Runtime { family, root, exe, mods, loader, command: None })
    }

    /// The program's name without .exe, lower case: "larp", "vodka", "victory"...
    pub fn variant(&self) -> String {
        self.exe.file_stem().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_else(|| self.family.word().into())
    }

    /// A short name for people: "larp · Larp", "vodka · vodka-win64", "victory · VIctory-Raptor".
    pub fn label(&self) -> String {
        let folder = self.root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| self.root.display().to_string());
        let what = if self.family == Family::Custom { "custom".into() } else { self.variant() };
        format!("{what} · {folder}")
    }

    /// A fork that keeps its graphics and controls in its own settings.ini (VODKA, set from its launcher): VI:MP
    /// passes only what the person set in VI:MP's Settings, not its own defaults (1440p, no upscaler...).
    pub fn keeps_own_graphics(&self) -> bool {
        self.family == Family::Larp && self.variant() != "larp"
    }

    /// The layer's own name for a setting (`DATA_DIR` -> `LARP_DATA_DIR`); None when it has no such variable.
    pub fn var(&self, name: &str) -> Option<String> {
        match self.family {
            Family::Custom => None,
            Family::Victory if !matches!(name, "DATA_DIR" | "CACHE_DIR") => None,
            f => Some(format!("{}{name}", f.prefix())),
        }
    }

    /// The folder VODKA's own launcher gives vodka.exe (`paths.<key>` in %APPDATA%\app.skuza.vodka\
    /// launcher-config.json, else `<sub>` beside that file) when it exists: where VODKA players' saves,
    /// settings.ini and shader caches really are.
    fn vodka_launcher_dir(&self, key: &str, sub: &str) -> Option<PathBuf> {
        if self.variant() != "vodka" {
            return None;
        }
        let home = PathBuf::from(std::env::var_os("APPDATA")?).join("app.skuza.vodka");
        let text = std::fs::read_to_string(home.join("launcher-config.json")).unwrap_or_default();
        json_string(&text, key).map(PathBuf::from).filter(|p| p.is_dir()).or_else(|| Some(home.join(sub)).filter(|p| p.is_dir()))
    }

    /// Where the layer keeps its saves and settings when nothing says otherwise.
    pub fn default_data(&self) -> Option<PathBuf> {
        let local = || std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        match self.family {
            // larp's folder if it has one (VI:MP's test install), then VODKA's launcher's, else where larp and its
            // forks keep them by default (`vodka.exe config`).
            Family::Larp => Some(self.root.join("data"))
                .filter(|d| d.is_dir())
                .or_else(|| self.vodka_launcher_dir("dataDir", "data"))
                .or_else(|| local().map(|l| l.join("larp").join("data"))),
            Family::Victory => local().map(|l| l.join("victory").join("data")),
            Family::Darner => local().map(|l| l.join("darner").join("data")),
            Family::Custom => None,
        }
    }

    pub fn default_cache(&self) -> Option<PathBuf> {
        let local = || std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        match self.family {
            Family::Larp => Some(self.root.join("cache"))
                .filter(|d| d.is_dir())
                .or_else(|| self.vodka_launcher_dir("cacheDir", "cache"))
                .or_else(|| local().map(|l| l.join("larp").join("cache"))),
            Family::Victory => local().map(|l| l.join("victory").join("cache")),
            Family::Darner => local().map(|l| l.join("darner").join("cache-next")),
            Family::Custom => None,
        }
    }

    /// VI:MP's own data folders (freeroam without a save game): in larp's folder as before; for the others under
    /// %LOCALAPPDATA%\ViMP\<family>, since VIctory refuses data inside its source folder.
    pub fn vimp_data(&self, player: &str) -> PathBuf {
        let base = match self.family {
            Family::Larp => self.root.join("vimp"),
            f => std::env::var_os("LOCALAPPDATA")
                .map(|l| PathBuf::from(l).join("ViMP").join(f.word()))
                .unwrap_or_else(|| self.root.join("vimp")),
        };
        base.join(player).join("data")
    }

    /// The game the layer was pointed at: larp's game-dir.txt (a folder), Raptor's game-path.txt (the exe).
    pub fn known_game(&self) -> Option<PathBuf> {
        for f in ["game-dir.txt", "game-path.txt"] {
            let line = std::fs::read_to_string(self.root.join(f)).unwrap_or_default();
            let p = PathBuf::from(line.lines().next().unwrap_or("").trim().trim_matches('"'));
            if p.as_os_str().is_empty() {
                continue;
            }
            let exe = if p.is_dir() { p.join("game_scarlett_master.exe") } else { p };
            if exe.is_file() {
                return Some(exe);
            }
        }
        None
    }

    /// The program and its arguments, as one Windows command line after the program.
    pub fn command_line(&self, game: &Path, console: &str, extra: &[String]) -> (PathBuf, String) {
        let q = |s: &str| if s.contains(' ') || s.is_empty() { format!("\"{s}\"") } else { s.to_string() };
        if let Some(cmd) = &self.command {
            let words = split_command(&cmd.replace("{game}", &format!("\"{}\"", game.display())));
            let mut args: Vec<String> = words.iter().skip(1).map(|w| q(w)).collect();
            args.extend(extra.iter().map(|e| q(e)));
            return (PathBuf::from(words.first().cloned().unwrap_or_default()), args.join(" "));
        }
        let mut args = format!("run \"{}\" --console series-{} --execute", game.display(), if console == "s" { "s" } else { "x" });
        for e in extra {
            args.push(' ');
            args.push_str(&q(e));
        }
        (self.exe.clone(), args)
    }
}

/// The game's own switch that skips the startup logos and intro movies (what larp's `series-x.cmd` passes).
/// The game only looks at its first argument, so it must come right after `--`.
pub const SKIP_INTRO: &str = "-skipToIIS";

/// `extra` (more arguments for the layer's `run`) with `-skipToIIS` as the game's first argument: larp hands
/// what follows `--` to the game. Kept as it is when it is already there.
pub fn with_skip_intro(mut extra: Vec<String>) -> Vec<String> {
    match extra.iter().position(|a| a == "--") {
        Some(d) if extra.get(d + 1).is_some_and(|a| a == SKIP_INTRO) => {}
        Some(d) => extra.insert(d + 1, SKIP_INTRO.into()),
        None => extra.extend(["--".into(), SKIP_INTRO.into()]),
    }
    extra
}

/// Splits a command line into words: spaces separate, double quotes group.
pub fn split_command(s: &str) -> Vec<String> {
    let (mut words, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// The first `"key": "value"` string in a JSON text, unescaped (enough for a path in a launcher's config).
fn json_string(text: &str, key: &str) -> Option<String> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let (mut out, mut chars) = (String::new(), rest.chars());
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out).filter(|s| !s.is_empty()),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                o => out.push(o),
            },
            c => out.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_game_build_is_read_from_its_pe_header() {
        let mut exe = vec![0u8; 0x200];
        exe[..2].copy_from_slice(b"MZ");
        exe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        exe[0x80..0x84].copy_from_slice(b"PE\0\0");
        exe[0x88..0x8C].copy_from_slice(&GAME_PE_TIMESTAMP.to_le_bytes());
        assert_eq!(pe_timestamp_of(&exe), Some(GAME_PE_TIMESTAMP));
        let dir = std::env::temp_dir().join(format!("vimp-pe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.exe");
        std::fs::write(&good, &exe).unwrap();
        assert_eq!(game_build_warning(&good), None);
        exe[0x88..0x8C].copy_from_slice(&1_800_000_000u32.to_le_bytes());
        let other = dir.join("other.exe");
        std::fs::write(&other, &exe).unwrap();
        assert!(game_build_warning(&other).is_some_and(|w| w.contains("1800000000")));
        // Not a program, cut short, or a header pointing outside: nothing read, no warning.
        assert_eq!(pe_timestamp_of(b"not a program"), None);
        assert_eq!(pe_timestamp_of(&exe[..0x84]), None);
        let mut bad = exe.clone();
        bad[0x3C..0x40].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        assert_eq!(pe_timestamp_of(&bad), None);
        assert_eq!(game_build_warning(&dir.join("missing.exe")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn reads_a_launcher_path() {
        let t = r#"{ "paths": { "gameDir": "C:\\G", "dataDir" : "C:\\Users\\x\\AppData\\Roaming\\app.skuza.vodka\\data", "bindings": "" } }"#;
        assert_eq!(json_string(t, "dataDir").as_deref(), Some(r"C:\Users\x\AppData\Roaming\app.skuza.vodka\data"));
        assert_eq!(json_string(t, "bindings"), None);
        assert_eq!(json_string(t, "cacheDir"), None);
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-rt-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn finds_each_layout() {
        let larp = tmp("larp");
        std::fs::create_dir_all(larp.join("bin")).unwrap();
        std::fs::write(larp.join("bin").join("larp.exe"), b"..L\0A\0R\0P\0_\0N\0O\0_\0M\0O\0D\0S\0..").unwrap();
        let rt = Runtime::open(&larp, None, None, None).unwrap();
        assert_eq!(rt.family, Family::Larp);
        assert_eq!(rt.mods, larp.join("mods"));
        assert!(!rt.loader, "larp with its own loader");
        assert_eq!(rt.var("UPSCALER").as_deref(), Some("LARP_UPSCALER"));

        // An older larp, without the loader: ViceHook's goes in bin\.
        std::fs::write(larp.join("bin").join("larp.exe"), b"old").unwrap();
        assert!(Runtime::open(&larp, None, None, None).unwrap().loader);

        // Picking the program itself gives the same folder.
        let rt = Runtime::open(&larp.join("bin").join("larp.exe"), None, None, None).unwrap();
        assert_eq!(rt.root, larp);

        let vic = tmp("victory");
        std::fs::create_dir_all(vic.join("target").join("release")).unwrap();
        std::fs::write(vic.join("target").join("release").join("victory.exe"), b"x").unwrap();
        let rt = Runtime::open(&vic, None, None, None).unwrap();
        assert_eq!(rt.family, Family::Victory);
        assert!(rt.loader);
        assert_eq!(rt.mods, vic.join("target").join("mods"));
        assert_eq!(rt.var("UPSCALER"), None);
        assert_eq!(rt.var("DATA_DIR").as_deref(), Some("VICTORY_DATA_DIR"));
        assert!(Runtime::open(&vic, Some(Family::Larp), None, None).is_err());

        let flat = tmp("flat");
        std::fs::write(flat.join("victory.exe"), b"x").unwrap();
        let rt = Runtime::open(&flat, None, None, None).unwrap();
        assert_eq!(rt.root, flat);
        assert_eq!(rt.mods, flat.join("mods"));

        // VODKA: vodka.exe alone in its folder, mods beside it, its own graphics.
        let vodka = tmp("vodka");
        std::fs::write(vodka.join("vodka.exe"), b"..LARP_NO_MODS..").unwrap();
        let rt = Runtime::open(&vodka, None, None, None).unwrap();
        assert_eq!(rt.family, Family::Larp);
        assert_eq!(rt.mods, vodka.join("mods"));
        assert!(!rt.loader);
        assert!(rt.keeps_own_graphics());
        assert!(rt.label().starts_with("vodka · "));
        assert_eq!(Runtime::open(&vodka.join("vodka.exe"), None, None, None).unwrap().root, vodka);
        let _ = std::fs::remove_dir_all(&vodka);

        assert!(Runtime::open(&tmp("empty"), None, None, None).is_err());
        for d in [larp, vic, flat] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn command_lines() {
        let rt = Runtime { family: Family::Larp, root: "C:\\L".into(), exe: "C:\\L\\bin\\larp.exe".into(), mods: "C:\\L\\mods".into(), loader: false, command: None };
        let (exe, args) = rt.command_line(Path::new("C:\\G 6\\game_scarlett_master.exe"), "x", &["--stream-budget".into(), "4096".into()]);
        assert_eq!(exe, PathBuf::from("C:\\L\\bin\\larp.exe"));
        assert_eq!(args, "run \"C:\\G 6\\game_scarlett_master.exe\" --console series-x --execute --stream-budget 4096");

        let rt = Runtime::open(Path::new("C:\\X"), Some(Family::Custom), Some("\"C:\\My Layer\\x.exe\" go {game} --fast".into()), Some("C:\\X\\mods".into())).unwrap();
        let (exe, args) = rt.command_line(Path::new("C:\\G\\g.exe"), "x", &[]);
        assert_eq!(exe, PathBuf::from("C:\\My Layer\\x.exe"));
        assert_eq!(args, "go C:\\G\\g.exe --fast");
        assert_eq!(split_command("a \"b c\" \"\" d"), vec!["a", "b c", "", "d"]);
    }

    #[test]
    fn skip_intro_is_the_games_first_argument() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(with_skip_intro(Vec::new()), v(&["--", "-skipToIIS"]));
        assert_eq!(with_skip_intro(v(&["--stream-budget", "4096"])), v(&["--stream-budget", "4096", "--", "-skipToIIS"]));
        assert_eq!(with_skip_intro(v(&["--", "-foo"])), v(&["--", "-skipToIIS", "-foo"]));
        assert_eq!(with_skip_intro(v(&["--", "-skipToIIS"])), v(&["--", "-skipToIIS"]));
    }

    #[test]
    fn parses_families() {
        assert_eq!(Family::parse("auto").unwrap(), None);
        assert_eq!(Family::parse("larp-amd").unwrap(), Some(Family::Larp));
        assert_eq!(Family::parse("Raptor").unwrap(), Some(Family::Victory));
        assert!(Family::parse("xenia").is_err());
    }
}
