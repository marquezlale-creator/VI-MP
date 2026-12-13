//! Updates from the GitHub releases of VI:MP (github.com/bcortezf/VI-MP).
//!
//! vimp.exe asks for the latest release, and when it is newer than itself, downloads its
//! `*-windows-x64.zip` and puts the files beside vimp.exe. A running vimp.exe (or vimp-server.exe) cannot be
//! overwritten on Windows but can be renamed: the old file becomes `<name>.old`, the new one takes its
//! place, and the `.old` files go at the next start. What the user made is never touched: config.ini,
//! vimp.ini, and the server folder's files that are already there (server.cfg, resources).
//!
//! Std only: Windows' own curl.exe and tar.exe download and unzip (HTTPS only, and only release files of
//! github.com/bcortezf/VI-MP). Nothing is installed unless its SHA-256 (worked out here, `Sha256`) matches what
//! the release publishes: GitHub's digest of the asset and the release's SHA256SUMS.txt, which must agree
//! when both are there; a release with neither is refused. `auto_update` in config.ini: auto (default: install
//! on opening the window), notify (only say so) or off. See docs/SECURITY.md.
//!
//! Two channels (`update_channel` in config.ini, docs/UPDATES.md): stable (default) takes GitHub's latest
//! release, which is never a pre-release (built from main); beta takes the newest release of all,
//! pre-releases included (built from develop, tagged like v0.2.3-beta.1).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const REPO: &str = "bcortezf/VI-MP";

/// The version of this vimp.exe. VIMP_FAKE_VERSION pretends another one (to test updates).
pub fn current() -> String {
    std::env::var("VIMP_FAKE_VERSION").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// What `update_channel` says: "stable" or "beta".
pub fn channel(value: Option<String>) -> &'static str {
    match value.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "beta" | "staging" | "pre" | "prerelease" | "develop" => "beta",
        _ => "stable",
    }
}

/// What `auto_update` says: "auto", "notify" or "off".
pub fn mode(value: Option<String>) -> &'static str {
    match value.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "off" | "0" | "no" | "false" => "off",
        "notify" | "ask" => "notify",
        _ => "auto",
    }
}

/// A vimp.exe built from the repo (in target\release or target\debug): updates would mix a release into a
/// working copy, so they are off there.
pub fn dev_build(exe_dir: &Path) -> bool {
    let in_target = exe_dir.parent().and_then(|p| p.file_name()).is_some_and(|n| n.eq_ignore_ascii_case("target"));
    in_target && exe_dir.join("../../Cargo.toml").is_file()
}

// ---- versions -----------------------------------------------------------------------------------

/// A version as semver orders it: "v0.2.3-beta.1" -> ([0, 2, 3], ["beta", "1"]). Build metadata (+...) does
/// not count.
fn parse_version(v: &str) -> (Vec<u64>, Vec<String>) {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.split('+').next().unwrap_or("");
    let (core, pre) = v.split_once('-').unwrap_or((v, ""));
    let mut nums: Vec<u64> = core.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect();
    while nums.len() > 1 && nums.last() == Some(&0) {
        nums.pop();
    }
    let pre = if pre.is_empty() { Vec::new() } else { pre.split('.').map(|s| s.trim().to_ascii_lowercase()).collect() };
    (nums, pre)
}

fn cmp_pre_part(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// Semver order: 0.2.3-beta.1 < 0.2.3-beta.2 < 0.2.3-rc.1 < 0.2.3 < 0.2.4-beta.1.
pub fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    let ((mut an, ap), (mut bn, bp)) = (parse_version(a), parse_version(b));
    let n = an.len().max(bn.len());
    an.resize(n, 0);
    bn.resize(n, 0);
    match an.cmp(&bn) {
        Equal => {}
        o => return o,
    }
    match (ap.is_empty(), bp.is_empty()) {
        (true, true) => return Equal,
        (true, false) => return Greater,
        (false, true) => return Less,
        _ => {}
    }
    for (x, y) in ap.iter().zip(&bp) {
        match cmp_pre_part(x, y) {
            Equal => {}
            o => return o,
        }
    }
    ap.len().cmp(&bp.len())
}

/// Is `latest` newer than `current`?
pub fn newer(latest: &str, current: &str) -> bool {
    compare(latest, current) == std::cmp::Ordering::Greater
}

// ---- a small JSON reader (the release from GitHub's API) ------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn parse(s: &str) -> Option<Json> {
        let mut p = Parser { s: s.as_bytes(), i: 0 };
        let v = p.value(0)?;
        p.ws();
        (p.i == p.s.len()).then_some(v)
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn num(&self, key: &str) -> Option<f64> {
        match self.get(key)? {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn truthy(&self, key: &str) -> bool {
        matches!(self.get(key), Some(Json::Bool(true)))
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn eat(&mut self, word: &str) -> bool {
        if self.s[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: u32) -> Option<Json> {
        if depth > 64 {
            return None;
        }
        self.ws();
        match *self.s.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut o = Vec::new();
                self.ws();
                if self.eat("}") {
                    return Some(Json::Obj(o));
                }
                loop {
                    self.ws();
                    let k = self.string()?;
                    self.ws();
                    if !self.eat(":") {
                        return None;
                    }
                    o.push((k, self.value(depth + 1)?));
                    self.ws();
                    if self.eat(",") {
                        continue;
                    }
                    return self.eat("}").then_some(Json::Obj(o));
                }
            }
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                self.ws();
                if self.eat("]") {
                    return Some(Json::Arr(a));
                }
                loop {
                    a.push(self.value(depth + 1)?);
                    self.ws();
                    if self.eat(",") {
                        continue;
                    }
                    return self.eat("]").then_some(Json::Arr(a));
                }
            }
            b'"' => self.string().map(Json::Str),
            b't' if self.eat("true") => Some(Json::Bool(true)),
            b'f' if self.eat("false") => Some(Json::Bool(false)),
            b'n' if self.eat("null") => Some(Json::Null),
            _ => {
                let start = self.i;
                while self.i < self.s.len() && matches!(self.s[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok().map(Json::Num)
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
        self.i += 4;
        u32::from_str_radix(h, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        if !self.eat("\"") {
            return None;
        }
        let mut out = Vec::new();
        loop {
            let c = *self.s.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let e = *self.s.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xD800..0xDC00).contains(&hi) && self.eat("\\u") {
                                let lo = self.hex4()?;
                                0x10000 + ((hi - 0xD800) << 10) + (lo.wrapping_sub(0xDC00) & 0x3FF)
                            } else {
                                hi
                            };
                            char::from_u32(cp).unwrap_or('\u{FFFD}')
                        }
                        other => other as char,
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c => out.push(c),
            }
        }
    }
}

// ---- the latest release -------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub tag: String,
    /// The release's page on GitHub.
    pub page: String,
    pub notes: String,
    pub asset: String,
    pub url: String,
    pub size: u64,
    /// Lowercase hex, when GitHub gives it.
    pub sha256: Option<String>,
    /// The release's SHA256SUMS.txt (tools/package-release.ps1), when it has one, and its signature (SIG).
    pub sums_url: Option<String>,
    pub sig_url: Option<String>,
    /// A GitHub pre-release (the beta channel's).
    pub prerelease: bool,
}

/// The release to install from GitHub's answer: one release (/releases/latest) or a list (/releases), for
/// a channel. Stable never takes a pre-release; beta takes the newest version of all. Err if there is none
/// with a Windows zip.
pub fn release_from(json: &str, channel: &str) -> Result<Release, String> {
    let j = Json::parse(json).ok_or("GitHub's answer is not JSON")?;
    if let Some(m) = j.str("message") {
        return Err(format!("GitHub: {m}"));
    }
    let list = match &j {
        Json::Arr(a) => a.iter().collect::<Vec<_>>(),
        one => vec![one],
    };
    let mut first_err = None;
    let mut best: Option<Release> = None;
    for r in list {
        if channel != "beta" && r.truthy("prerelease") {
            continue;
        }
        match release_of(r) {
            Ok(rel) => {
                if best.as_ref().map_or(true, |b| newer(&rel.tag, &b.tag)) {
                    best = Some(rel);
                }
            }
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    best.ok_or_else(|| first_err.unwrap_or_else(|| format!("{REPO} has no {channel} release yet")))
}

fn release_of(j: &Json) -> Result<Release, String> {
    let tag = j.str("tag_name").ok_or("the release has no tag")?.to_string();
    if j.truthy("draft") {
        return Err(format!("{tag} is a draft"));
    }
    let assets = match j.get("assets") {
        Some(Json::Arr(a)) => a.as_slice(),
        _ => &[],
    };
    let zip = assets
        .iter()
        .find(|a| a.str("name").is_some_and(|n| n.to_ascii_lowercase().ends_with("-windows-x64.zip")))
        .or_else(|| assets.iter().find(|a| a.str("name").is_some_and(|n| n.to_ascii_lowercase().ends_with(".zip"))))
        .ok_or_else(|| format!("{tag} has no Windows zip yet"))?;
    let sha256 = zip
        .str("digest")
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(str::to_ascii_lowercase)
        .filter(|h| is_hex64(h));
    let sums_url = assets
        .iter()
        .find(|a| a.str("name").is_some_and(|n| n.eq_ignore_ascii_case(SUMS)))
        .and_then(|a| a.str("browser_download_url"))
        .map(str::to_string);
    let sig_url = assets
        .iter()
        .find(|a| a.str("name").is_some_and(|n| n.eq_ignore_ascii_case(SIG)))
        .and_then(|a| a.str("browser_download_url"))
        .map(str::to_string);
    Ok(Release {
        sig_url,
        page: j.str("html_url").unwrap_or_default().to_string(),
        notes: j.str("body").unwrap_or_default().to_string(),
        asset: zip.str("name").unwrap_or_default().to_string(),
        url: zip.str("browser_download_url").ok_or("the zip has no download link")?.to_string(),
        size: zip.num("size").unwrap_or(0.0) as u64,
        sha256,
        sums_url,
        prerelease: j.truthy("prerelease"),
        tag,
    })
}

/// The checksum list a release carries beside its zip.
pub const SUMS: &str = "SHA256SUMS.txt";
/// The release asset holding the Ed25519 signature of SHA256SUMS.txt (128 hex digits), by the project's release key.
pub const SIG: &str = "SHA256SUMS.txt.sig";
/// The project's release key (its public half, 64 hex digits). While it is empty, releases are checked as before
/// (GitHub's digest and SHA256SUMS.txt); once the owners set it (and the RELEASE_SIGNING_KEY secret, release.yml),
/// an update installs only if SHA256SUMS.txt carries its signature: a release made by someone who got into the
/// repository but not the key is refused. `vimp release-key` makes a pair. (The idea comes from sixm's signed
/// update manifest.)
pub const RELEASE_KEY: &str = "";

/// The release key as bytes, when it is set.
pub fn release_key() -> Option<[u8; 32]> {
    unhex32(RELEASE_KEY)
}

pub fn unhex32(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// With a release key: SHA256SUMS.txt must be there and carry its signature. Without one: nothing to check.
pub fn check_signature(key: Option<[u8; 32]>, sums: Option<&str>, sig: Option<&str>) -> Result<(), String> {
    let Some(key) = key else { return Ok(()) };
    let sums = sums.ok_or_else(|| format!("the release has no {SUMS}, and this vimp checks releases' signatures: not installed"))?;
    let sig = sig.map(str::trim).unwrap_or_default();
    let bytes: Option<[u8; 64]> = (sig.len() == 128)
        .then(|| (0..64).map(|i| u8::from_str_radix(&sig[2 * i..2 * i + 2], 16).ok()).collect::<Option<Vec<u8>>>())
        .flatten()
        .and_then(|v| v.try_into().ok());
    match bytes {
        Some(s) if vimp_proto::identity::verify_bytes(&key, sums.as_bytes(), &s) => Ok(()),
        Some(_) => Err(format!("{SUMS} is not signed by VI:MP's release key: not installed")),
        None => Err(format!("the release has no valid {SIG}, and this vimp checks releases' signatures: not installed")),
    }
}

fn is_hex64(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// VIMP_UPDATE_URL is set: a test (docs/UPDATES.md), where file:// and other hosts are allowed.
fn test_mode() -> bool {
    std::env::var("VIMP_UPDATE_URL").is_ok_and(|u| !u.trim().is_empty())
}

/// Whether a release file may be downloaded from `url`: HTTPS from this repo's releases on github.com (GitHub
/// then redirects to its own download host, HTTPS too: curl is told to refuse anything else). In a test
/// (`test_mode`) any address is allowed.
pub fn trusted_url(url: &str, test: bool) -> bool {
    if test {
        return true;
    }
    let prefix = format!("https://github.com/{REPO}/releases/download/");
    url.len() > prefix.len() && url[..prefix.len()].eq_ignore_ascii_case(&prefix) && !url.contains("..") && !url.contains('@')
}

/// The SHA-256 for `asset` in a SHA256SUMS.txt (`<hex>  <name>`, or `<hex> *<name>`), lowercase.
pub fn sum_for(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, name) = l.trim().split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (is_hex64(hash) && name == asset).then(|| hash.to_ascii_lowercase())
    })
}

/// The SHA-256 the download must have: GitHub's digest of the asset and the line for it in SHA256SUMS.txt.
/// Both must agree when both are there; at least one must be. `sums` is the text of SHA256SUMS.txt if the
/// release has one.
pub fn expected_sha256(digest: Option<&str>, sums: Option<&str>, asset: &str) -> Result<String, String> {
    let listed = match sums {
        Some(text) => Some(sum_for(text, asset).ok_or_else(|| format!("{SUMS} does not list {asset}: not installed"))?),
        None => None,
    };
    match (digest.map(str::to_ascii_lowercase), listed) {
        (Some(d), Some(l)) if d != l => Err(format!("GitHub says {asset} has SHA-256 {d}, {SUMS} says {l}: not installed")),
        (Some(d), _) => Ok(d),
        (None, Some(l)) => Ok(l),
        (None, None) => Err(format!("the release publishes no SHA-256 for {asset}, so it cannot be checked: not installed")),
    }
}

/// Whether the downloaded file's SHA-256 (`have`) is the published one (`want`).
pub fn verify(have: &str, want: &str, asset: &str) -> Result<(), String> {
    if have.eq_ignore_ascii_case(want) {
        Ok(())
    } else {
        Err(format!("the download's SHA-256 is {have}, the release says {want} for {asset}: not installed"))
    }
}

/// Where to ask: VIMP_UPDATE_URL (another repo, or a file:// to test), else the repo's latest release
/// (stable) or its last 30 releases, pre-releases included (beta).
fn api_url(channel: &str) -> String {
    std::env::var("VIMP_UPDATE_URL").ok().filter(|u| !u.trim().is_empty()).unwrap_or_else(|| match channel {
        "beta" => format!("https://api.github.com/repos/{REPO}/releases?per_page=30"),
        _ => format!("https://api.github.com/repos/{REPO}/releases/latest"),
    })
}

pub(crate) fn tool(name: &str) -> Command {
    // System32's own, not one that happens to be first in PATH.
    let path = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join(format!("{name}.exe")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(name));
    let mut c = Command::new(path);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// curl.exe for one address: HTTPS only (redirects too), unless a test points elsewhere.
fn curl(url: &str) -> Command {
    let proto = if test_mode() { "=https,file" } else { "=https" };
    let mut c = tool("curl");
    c.args(["-fsSL", "--proto", proto, "--proto-redir", proto, "--retry", "2", "-A"]).arg(format!("VI-MP-updater/{}", current())).arg(url);
    c
}

/// Asks GitHub for the latest release of a channel (10 s at most).
pub fn latest(channel: &str) -> Result<Release, String> {
    let out = curl(&api_url(channel))
        .args(["-H", "Accept: application/vnd.github+json", "--max-time", "10"])
        .output()
        .map_err(|e| format!("cannot run curl.exe ({e}); it comes with Windows 10 and 11"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        return Err(if err.contains("404") {
            // /releases/latest skips pre-releases: 404 there can mean "only betas so far".
            format!("{REPO} has no {channel} release yet")
        } else if err.contains("403") || err.contains("429") {
            "GitHub said too many checks from this network; try again in an hour".into()
        } else {
            format!("cannot reach GitHub: {}", if err.is_empty() { "no answer" } else { err })
        });
    }
    release_from(&String::from_utf8_lossy(&out.stdout), channel)
}

// ---- download -----------------------------------------------------------------------------------

fn work_dir(tag: &str) -> PathBuf {
    let tag: String = tag.chars().filter(|c| c.is_ascii_alphanumeric() || ".-_".contains(*c)).collect();
    std::env::temp_dir().join("vimp-update").join(tag)
}

/// A small file of the release (64 KB at most), if it has one.
fn fetch_small(url: Option<&str>, what: &str) -> Result<Option<String>, String> {
    let Some(url) = url else { return Ok(None) };
    if !trusted_url(url, test_mode()) {
        return Err(format!("{what} is not on {REPO}'s releases ({url}): not installed"));
    }
    let out = curl(url).args(["--max-time", "30", "--max-filesize", "65536"]).output().map_err(|e| format!("cannot run curl.exe: {e}"))?;
    if !out.status.success() {
        return Err(format!("cannot download {what}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// The release's SHA256SUMS.txt, if it has one (1 MB at most).
fn fetch_sums(rel: &Release) -> Result<Option<String>, String> {
    let Some(url) = &rel.sums_url else { return Ok(None) };
    if !trusted_url(url, test_mode()) {
        return Err(format!("{SUMS} is not on {REPO}'s releases ({url}): not installed"));
    }
    let out = curl(url)
        .args(["--max-time", "30", "--max-filesize", "1048576"])
        .output()
        .map_err(|e| format!("cannot run curl.exe: {e}"))?;
    if !out.status.success() {
        return Err(format!("cannot download {SUMS}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// Downloads the release's zip; `progress(done, total)` while it comes. Refuses an address outside the repo's
/// releases, then checks size and SHA-256 (`expected_sha256`): a file that does not match is deleted.
pub fn download(rel: &Release, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf, String> {
    if !trusted_url(&rel.url, test_mode()) {
        return Err(format!("{} is not on {REPO}'s releases ({}): not installed", rel.asset, rel.url));
    }
    let sums = fetch_sums(rel)?;
    if let Some(key) = release_key() {
        let sig = fetch_small(rel.sig_url.as_deref(), SIG)?;
        check_signature(Some(key), sums.as_deref(), sig.as_deref())?;
    }
    let want = expected_sha256(rel.sha256.as_deref(), sums.as_deref(), &rel.asset)?;
    let dir = work_dir(&rel.tag);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let zip = dir.join("release.zip");
    let mut child = curl(&rel.url)
        .args(["--max-time", "900", "-o"])
        .arg(&zip)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run curl.exe: {e}"))?;
    let mut last = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if last.elapsed() >= Duration::from_millis(250) {
                    last = Instant::now();
                    progress(std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0), rel.size);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("cannot watch curl.exe: {e}")),
        }
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut e, &mut err);
        }
        return Err(format!("the download failed: {}", err.trim()));
    }
    let got = std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
    progress(got, rel.size.max(got));
    if rel.size > 0 && got != rel.size {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("the download is {got} bytes, GitHub says {}", rel.size));
    }
    let checked = sha256_file(&zip).and_then(|have| verify(&have, &want, &rel.asset));
    if checked.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    checked.map(|()| zip)
}

// ---- SHA-256 (FIPS 180-4), so the check needs no other program ---------------------------------------

pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    len: usize,
    total: u64,
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
    0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
    0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
    0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Default for Sha256 {
    fn default() -> Self {
        Sha256 {
            h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            buf: [0; 64],
            len: 0,
            total: 0,
        }
    }
}

impl Sha256 {
    fn block(&mut self, b: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, c) in b.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let t1 = h
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22)).wrapping_add((a & b) ^ (a & c) ^ (b & c));
            (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
        }
        for (s, v) in self.h.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let n = (64 - self.len).min(data.len());
            self.buf[self.len..self.len + n].copy_from_slice(&data[..n]);
            self.len += n;
            data = &data[n..];
            if self.len == 64 {
                let b = self.buf;
                self.block(&b);
                self.len = 0;
            }
        }
    }

    /// The digest, lowercase hex.
    pub fn hex(mut self) -> String {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.len != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        self.h.iter().map(|w| format!("{w:08x}")).collect()
    }
}

/// The SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut h = Sha256::default();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        }
    }
    Ok(h.hex())
}

/// Unzips (tar.exe reads zips) and finds the folder with vimp.exe: the zip's root or its one folder.
pub fn extract(zip: &Path) -> Result<PathBuf, String> {
    let dir = zip.with_file_name("files");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let out = tool("tar").arg("-xf").arg(zip).arg("-C").arg(&dir).output().map_err(|e| format!("cannot run tar.exe: {e}"))?;
    if !out.status.success() {
        return Err(format!("cannot unzip the release: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    release_root(&dir)
}

fn release_root(dir: &Path) -> Result<PathBuf, String> {
    if dir.join("vimp.exe").is_file() {
        return Ok(dir.to_path_buf());
    }
    let subs: Vec<PathBuf> = std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    match subs.as_slice() {
        [one] if one.join("vimp.exe").is_file() => Ok(one.clone()),
        _ => Err("the release zip has no vimp.exe".into()),
    }
}

// ---- install ------------------------------------------------------------------------------------

/// Never written by an update, wherever they are.
const USER_FILES: [&str; 2] = ["config.ini", "vimp.ini"];

/// Every file under `root`, relative to it.
fn files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(root.join(&rel)) else { continue };
        for e in rd.flatten() {
            let r = rel.join(e.file_name());
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(r),
                Ok(t) if t.is_file() => out.push(r),
                _ => {}
            }
        }
    }
    out.sort();
    out
}

fn is_old(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".old") || n.contains(".old-")
}

/// Windows ERROR_SHARING_VIOLATION (32): another process (or our own hold) has the file open.
fn file_in_use(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(32)
}

const MOVE_ASIDE_TRIES: u32 = 25;
const MOVE_ASIDE_WAIT: Duration = Duration::from_millis(100);

fn move_aside_hint(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_string_lossy();
    let n = name.as_ref();
    if n.eq_ignore_ascii_case("ViceHook.dll") || n.eq_ignore_ascii_case("vimp.asi") || n.eq_ignore_ascii_case("xinput1_4.dll") {
        Some("Close GTA VI if it is open, then try the update again.")
    } else if n.eq_ignore_ascii_case("vimp.exe") {
        Some("Only one VI:MP window should run during an update.")
    } else {
        None
    }
}

fn move_aside(dst: &Path) -> Result<Option<PathBuf>, String> {
    if !dst.exists() {
        return Ok(None);
    }
    let old = old_name(dst);
    let mut last = None;
    for attempt in 0..MOVE_ASIDE_TRIES {
        match std::fs::rename(dst, &old) {
            Ok(()) => return Ok(Some(old)),
            Err(e) if file_in_use(&e) && attempt + 1 < MOVE_ASIDE_TRIES => {
                last = Some(e);
                std::thread::sleep(MOVE_ASIDE_WAIT);
            }
            Err(e) => return Err(move_aside_err(dst, &e)),
        }
    }
    Err(move_aside_err(dst, last.as_ref().expect("last error after retries")))
}

fn move_aside_err(dst: &Path, err: &std::io::Error) -> String {
    let mut msg = format!("cannot move {} aside: {err}", dst.display());
    if file_in_use(err) {
        if let Some(hint) = move_aside_hint(dst) {
            msg.push_str(" ");
            msg.push_str(hint);
        }
    }
    msg
}

/// The name the file in use moves to: `<name>.old`, or `<name>.old-<n>` while an older one is still held.
fn old_name(dst: &Path) -> PathBuf {
    let base = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let first = dst.with_file_name(format!("{base}.old"));
    if !first.exists() || std::fs::remove_file(&first).is_ok() {
        return first;
    }
    (1..1000).map(|n| dst.with_file_name(format!("{base}.old-{n}"))).find(|p| !p.exists() || std::fs::remove_file(p).is_ok()).unwrap_or(first)
}

#[derive(Debug, Default, PartialEq)]
pub struct Installed {
    pub replaced: Vec<String>,
    pub added: Vec<String>,
    /// The user's files that stayed as they are.
    pub kept: Vec<String>,
}

/// Puts the release's files (`from`) into `to`. All or nothing: if one cannot be written, the ones done
/// already go back as they were.
pub fn install(from: &Path, to: &Path) -> Result<Installed, String> {
    let mut done = Installed::default();
    // (new file, the old one moved aside or None if there was none)
    let mut undo: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    let mut result = Ok(());
    for rel in files(from) {
        let name = rel.display().to_string();
        let file = rel.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let dst = to.join(&rel);
        let in_server = rel.components().next().is_some_and(|c| c.as_os_str().eq_ignore_ascii_case("server"));
        if USER_FILES.contains(&file.as_str()) || is_old(&file) || (in_server && dst.exists()) {
            if dst.exists() {
                done.kept.push(name);
            }
            continue;
        }
        let src = from.join(&rel);
        if dst.is_file() && std::fs::read(&src).ok() == std::fs::read(&dst).ok() {
            continue;
        }
        let step = (|| -> Result<Option<PathBuf>, String> {
            if let Some(dir) = dst.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
            }
            let old = move_aside(&dst)?;
            if let Err(e) = std::fs::copy(&src, &dst) {
                if let Some(o) = &old {
                    let _ = std::fs::rename(o, &dst);
                }
                return Err(format!("cannot write {}: {e}", dst.display()));
            }
            Ok(old)
        })();
        match step {
            Ok(old) => {
                if old.is_some() { &mut done.replaced } else { &mut done.added }.push(name);
                undo.push((dst, old));
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    if let Err(e) = result {
        for (dst, old) in undo.into_iter().rev() {
            let _ = std::fs::remove_file(&dst);
            if let Some(o) = old {
                let _ = std::fs::rename(&o, &dst);
            }
        }
        return Err(format!("{e}. Nothing was changed."));
    }
    if let Err(e) = crate::client_digest::write_digest(to) {
        for (dst, old) in undo.into_iter().rev() {
            let _ = std::fs::remove_file(&dst);
            if let Some(o) = old {
                let _ = std::fs::rename(o, &dst);
            }
        }
        return Err(format!("{e}. Nothing was changed."));
    }
    Ok(done)
}

/// The `.old` files a past update left beside vimp.exe and one folder down (the ones still held stay for
/// next time).
pub fn clean_old(dir: &Path) {
    let mut dirs = vec![dir.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(dir) {
        dirs.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    }
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_file()) && is_old(&e.file_name().to_string_lossy()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

pub fn clean_downloads() {
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join("vimp-update"));
}

/// The whole update: download, check, unzip, install into `to`. `progress` gets a line for each step and
/// (done, total) bytes while downloading.
pub fn update(rel: &Release, to: &Path, mut step: impl FnMut(&str), progress: impl FnMut(u64, u64)) -> Result<Installed, String> {
    step(&format!("Downloading {} ({:.1} MB)...", rel.asset, rel.size as f64 / 1e6));
    let zip = download(rel, progress)?;
    step("Checked (SHA-256). Unzipping...");
    let root = extract(&zip)?;
    step("Installing...");
    let done = install(&root, to)?;
    clean_downloads();
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_a_release_key_only_signed_sums_install() {
        let seed = [3u8; 32];
        let sums = "abc  VI-MP-v1-windows-x64.zip\n";
        let (pk, sig) = vimp_proto::identity::sign_bytes(&seed, sums.as_bytes());
        let hex: String = sig.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(check_signature(None, None, None), Ok(()), "no key set: as before");
        assert_eq!(check_signature(Some(pk), Some(sums), Some(&hex)), Ok(()));
        assert!(check_signature(Some(pk), Some("abd  VI-MP-v1-windows-x64.zip\n"), Some(&hex)).is_err(), "changed sums");
        assert!(check_signature(Some(pk), Some(sums), None).is_err(), "no signature");
        assert!(check_signature(Some(pk), None, Some(&hex)).is_err(), "no sums");
        assert!(check_signature(Some(pk), Some(sums), Some("zz")).is_err());
        assert_eq!(unhex32(&"ab".repeat(32)), Some([0xab; 32]));
        assert_eq!(unhex32("abc"), None);
        assert!(release_key().is_none() || RELEASE_KEY.len() == 64);
    }

    #[test]
    fn versions() {
        assert!(newer("v0.2.2", "0.2.1"));
        assert!(newer("v0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.99.99"));
        assert!(!newer("v0.2.1", "0.2.1"));
        assert!(!newer("v0.2.1", "0.2.1.0"));
        assert!(!newer("v0.2.0", "0.2.1"));
        assert!(!newer("v0.2.1-beta", "0.2.1"));
        assert!(newer("v0.2.3-beta.1", "0.2.2"));
        assert!(newer("v0.2.3-beta.2", "0.2.3-beta.1"));
        assert!(newer("v0.2.3-beta.10", "0.2.3-beta.9"));
        assert!(newer("v0.2.3-rc.1", "0.2.3-beta.5"));
        assert!(newer("v0.2.3", "0.2.3-beta.5"));
        assert!(!newer("v0.2.3-beta.5", "0.2.3"));
        assert!(newer("v0.2.3-beta.1.1", "0.2.3-beta.1"));
        assert!(!newer("v0.2.3+build7", "0.2.3"));
        assert_eq!(channel(None), "stable");
        assert_eq!(channel(Some(" Beta ".into())), "beta");
        assert_eq!(channel(Some("staging".into())), "beta");
        assert_eq!(mode(None), "auto");
        assert_eq!(mode(Some(" Off ".into())), "off");
        assert_eq!(mode(Some("0".into())), "off");
        assert_eq!(mode(Some("notify".into())), "notify");
    }

    #[test]
    fn json() {
        let j = Json::parse(r#" {"a":[1,-2.5e1,true,null],"s":"x\"y\\z\n\u00e1\ud83d\ude00","o":{}} "#).unwrap();
        assert_eq!(j.get("a"), Some(&Json::Arr(vec![Json::Num(1.0), Json::Num(-25.0), Json::Bool(true), Json::Null])));
        assert_eq!(j.str("s"), Some("x\"y\\z\ná😀"));
        assert_eq!(j.get("o"), Some(&Json::Obj(vec![])));
        assert!(Json::parse("{\"a\":1,}").is_none());
        assert!(Json::parse("[1] 2").is_none());
        assert!(Json::parse(&"[".repeat(500)).is_none());
    }

    #[test]
    fn release_from_github() {
        let api = r###"{"url":"x","html_url":"https://github.com/bcortezf/VI-MP/releases/tag/v0.2.2","tag_name":"v0.2.2",
          "draft":false,"prerelease":false,"body":"## What's new\r\n- auto-update",
          "assets":[{"name":"notes.txt","size":3,"browser_download_url":"https://x/notes.txt"},
            {"name":"VI-MP-v0.2.2-windows-x64.zip","size":4020616,"digest":"sha256:ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
             "browser_download_url":"https://github.com/bcortezf/VI-MP/releases/download/v0.2.2/VI-MP-v0.2.2-windows-x64.zip"}]}"###;
        let r = release_from(api, "stable").unwrap();
        assert_eq!(r.tag, "v0.2.2");
        assert_eq!(r.asset, "VI-MP-v0.2.2-windows-x64.zip");
        assert_eq!(r.size, 4020616);
        assert_eq!(r.sha256.as_deref(), Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"));
        assert!(r.notes.starts_with("## What's new"));
        assert!(!r.prerelease);
        assert!(release_from(r#"{"tag_name":"v1","assets":[]}"#, "stable").unwrap_err().contains("no Windows zip"));
        assert!(release_from(r#"{"message":"Not Found"}"#, "stable").unwrap_err().contains("Not Found"));
    }

    #[test]
    fn channels_pick_their_release() {
        let rel = |tag: &str, pre: bool| {
            format!(
                r#"{{"tag_name":"{tag}","prerelease":{pre},"draft":false,"html_url":"h","body":"",
                "assets":[{{"name":"VI-MP-{tag}-windows-x64.zip","size":1,"browser_download_url":"https://x/{tag}.zip"}}]}}"#
            )
        };
        // GitHub lists the newest first, but do not count on it.
        let list = format!(
            "[{},{},{},{},{}]",
            rel("v0.2.3-beta.1", true),
            rel("v0.2.3-beta.2", true),
            rel("v0.2.2", false),
            r#"{"tag_name":"v0.2.4-beta.1","prerelease":true,"draft":true,"assets":[]}"#,
            rel("v0.2.1", false)
        );
        assert_eq!(release_from(&list, "beta").unwrap().tag, "v0.2.3-beta.2");
        assert!(release_from(&list, "beta").unwrap().prerelease);
        assert_eq!(release_from(&list, "stable").unwrap().tag, "v0.2.2");
        // Beta also takes a stable release once it is the newest.
        let list = format!("[{},{}]", rel("v0.2.3", false), rel("v0.2.3-beta.2", true));
        assert_eq!(release_from(&list, "beta").unwrap().tag, "v0.2.3");
        // A list with only pre-releases has nothing for stable.
        let list = format!("[{}]", rel("v0.2.3-beta.1", true));
        assert!(release_from(&list, "stable").unwrap_err().contains("no stable release"));
        assert_eq!(release_from("[]", "beta").unwrap_err(), format!("{REPO} has no beta release yet"));
        // 0.2.5-beta.1 after 0.2.4: Beta moves up to it, Stable stays on 0.2.4 (nothing newer for it).
        let list = format!("[{},{}]", rel("v0.2.5-beta.1", true), rel("v0.2.4", false));
        assert!(newer("v0.2.5-beta.1", "0.2.4"));
        assert_eq!(release_from(&list, "beta").unwrap().tag, "v0.2.5-beta.1");
        assert_eq!(release_from(&list, "stable").unwrap().tag, "v0.2.4");
        assert!(!newer(&release_from(&list, "stable").unwrap().tag, "0.2.4"));
        assert!(!newer("v0.2.4", "0.2.5-beta.1"));
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vimp-update-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(dir: &Path, rel: &str, text: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn read(dir: &Path, rel: &str) -> String {
        std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|_| "<none>".into())
    }

    #[test]
    fn install_keeps_the_users_files() {
        let (from, to) = (tmp("from"), tmp("to"));
        for (f, t) in [
            ("vimp.exe", "new exe"),
            ("vimp.asi", "new asi"),
            ("ViceHook.dll", "same"),
            ("licenses/LICENSE-new.txt", "lic"),
            ("server/server.cfg", "release cfg"),
            ("server/resources/hello/fxmanifest.lua", "hello"),
            ("server/resources/extra/fxmanifest.lua", "extra"),
            ("config.ini", "release config"),
        ] {
            put(&from, f, t);
        }
        for (f, t) in [
            ("vimp.exe", "old exe"),
            ("vimp.asi", "old asi"),
            ("ViceHook.dll", "same"),
            ("config.ini", "mine"),
            ("server/server.cfg", "my cfg"),
            ("server/resources/hello/fxmanifest.lua", "my hello"),
        ] {
            put(&to, f, t);
        }
        let done = install(&from, &to).unwrap();
        assert_eq!(read(&to, "vimp.exe"), "new exe");
        assert_eq!(read(&to, "vimp.exe.old"), "old exe");
        assert_eq!(read(&to, "vimp.asi"), "new asi");
        assert_eq!(read(&to, "ViceHook.dll.old"), "<none>");
        assert_eq!(read(&to, "licenses/LICENSE-new.txt"), "lic");
        assert_eq!(read(&to, "config.ini"), "mine");
        assert_eq!(read(&to, "server/server.cfg"), "my cfg");
        assert_eq!(read(&to, "server/resources/hello/fxmanifest.lua"), "my hello");
        assert_eq!(read(&to, "server/resources/extra/fxmanifest.lua"), "extra");
        assert_eq!(done.replaced.len(), 2, "{done:?}");
        assert!(done.kept.iter().any(|k| k.ends_with("server.cfg")));
        // Again: an old .old is replaced, nothing else changes.
        put(&from, "vimp.exe", "newer exe");
        install(&from, &to).unwrap();
        assert_eq!(read(&to, "vimp.exe.old"), "new exe");
        clean_old(&to);
        assert_eq!(read(&to, "vimp.exe.old"), "<none>");
        assert_eq!(read(&to, "vimp.exe"), "newer exe");
        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(&to);
    }

    #[test]
    fn install_undoes_on_failure() {
        let (from, to) = (tmp("from2"), tmp("to2"));
        put(&from, "a.txt", "new a");
        put(&from, "b/c.txt", "new c");
        put(&to, "a.txt", "old a");
        // "b" is a file where the release needs a folder: the second file cannot be written.
        put(&to, "b", "in the way");
        assert!(install(&from, &to).unwrap_err().contains("Nothing was changed"));
        assert_eq!(read(&to, "a.txt"), "old a");
        assert_eq!(read(&to, "a.txt.old"), "<none>");
        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(&to);
    }

    #[test]
    fn finds_the_release_folder() {
        let d = tmp("root");
        put(&d, "VI-MP-v0.2.2-windows-x64/vimp.exe", "x");
        assert_eq!(release_root(&d).unwrap(), d.join("VI-MP-v0.2.2-windows-x64"));
        put(&d, "vimp.exe", "x");
        assert_eq!(release_root(&d).unwrap(), d);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sha256_known_answers() {
        let hex = |d: &[u8]| {
            let mut h = Sha256::default();
            h.update(d);
            h.hex()
        };
        // FIPS 180-4 / NIST examples.
        assert_eq!(hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(hex(&vec![b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        // Any split of the input gives the same digest (lengths around the 55/56/64-byte padding edges).
        for n in [55usize, 56, 63, 64, 65, 119, 120, 200] {
            let data: Vec<u8> = (0..n).map(|i| (i * 7 + 3) as u8).collect();
            let whole = hex(&data);
            for cut in [0, 1, n / 2, n.saturating_sub(1), n] {
                let mut h = Sha256::default();
                h.update(&data[..cut]);
                h.update(&data[cut..]);
                assert_eq!(h.hex(), whole, "n {n} cut {cut}");
            }
        }
        let d = tmp("sha");
        put(&d, "f.bin", "abc");
        assert_eq!(sha256_file(&d.join("f.bin")).unwrap(), hex(b"abc"));
        assert!(sha256_file(&d.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn checksums_must_be_published_and_agree() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let zip = "VI-MP-v0.2.5-windows-x64.zip";
        let sums = format!("{a}  {zip}\n\nFiles in the zip (VI-MP-v0.2.5-windows-x64/):\n\n{b}  vimp.exe\n");
        assert_eq!(sum_for(&sums, zip).as_deref(), Some(a.as_str()));
        assert_eq!(sum_for(&sums, "vimp.exe").as_deref(), Some(b.as_str()));
        assert_eq!(sum_for(&format!("{}  {zip}", a.to_uppercase()), zip).as_deref(), Some(a.as_str()));
        assert_eq!(sum_for(&format!("{a} *{zip}"), zip).as_deref(), Some(a.as_str()), "binary-mode marker");
        assert_eq!(sum_for(&sums, "other.zip"), None);
        assert_eq!(sum_for("xyz  VI-MP.zip", "VI-MP.zip"), None, "not a SHA-256");
        // Both there and equal, or only one of them: that one.
        assert_eq!(expected_sha256(Some(&a.to_uppercase()), Some(&sums), zip).unwrap(), a);
        assert_eq!(expected_sha256(Some(&a), None, zip).unwrap(), a);
        assert_eq!(expected_sha256(None, Some(&sums), zip).unwrap(), a);
        // They disagree, the list leaves the zip out, or nothing is published: refused.
        assert!(expected_sha256(Some(&b), Some(&sums), zip).unwrap_err().contains("not installed"));
        assert!(expected_sha256(Some(&a), Some("nothing here"), zip).unwrap_err().contains("does not list"));
        assert!(expected_sha256(None, None, zip).unwrap_err().contains("publishes no SHA-256"));
        assert!(verify(&a, &a.to_uppercase(), zip).is_ok());
        assert!(verify(&a, &b, zip).unwrap_err().contains("not installed"));
    }

    #[test]
    fn downloads_only_from_the_repos_releases() {
        let ok = format!("https://github.com/{REPO}/releases/download/v0.2.5/VI-MP-v0.2.5-windows-x64.zip");
        assert!(trusted_url(&ok, false));
        assert!(trusted_url(&ok.replace("bcortezf/VI-MP", "BCortezF/vi-mp"), false), "GitHub names ignore case");
        for bad in [
            "http://github.com/bcortezf/VI-MP/releases/download/v0.2.5/x.zip",
            "https://github.com/someone/VI-MP/releases/download/v0.2.5/x.zip",
            "https://github.com/bcortezf/VI-MP-fork/releases/download/v0.2.5/x.zip",
            "https://github.com.evil.example/bcortezf/VI-MP/releases/download/v0.2.5/x.zip",
            "https://github.com/bcortezf/VI-MP/releases/download/../../../other/x.zip",
            "https://github.com/bcortezf/VI-MP/releases/download/",
            "https://evil.example/x.zip",
            "file:///C:/test/x.zip",
        ] {
            assert!(!trusted_url(bad, false), "{bad}");
        }
        // A test (VIMP_UPDATE_URL) may use file:// and its own server.
        assert!(trusted_url("file:///C:/test/x.zip", true));
    }

    #[test]
    fn a_release_lists_its_checksums_file() {
        let api = r#"{"tag_name":"v0.2.5","assets":[
            {"name":"VI-MP-v0.2.5-windows-x64.zip","size":1,"browser_download_url":"https://github.com/bcortezf/VI-MP/releases/download/v0.2.5/VI-MP-v0.2.5-windows-x64.zip"},
            {"name":"SHA256SUMS.txt","size":1,"browser_download_url":"https://github.com/bcortezf/VI-MP/releases/download/v0.2.5/SHA256SUMS.txt"}]}"#;
        let r = release_from(api, "stable").unwrap();
        assert_eq!(r.sums_url.as_deref(), Some("https://github.com/bcortezf/VI-MP/releases/download/v0.2.5/SHA256SUMS.txt"));
        assert_eq!(r.sha256, None);
        assert_eq!(release_from(r#"{"tag_name":"v1","assets":[{"name":"a-windows-x64.zip","browser_download_url":"u"}]}"#, "stable").unwrap().sums_url, None);
    }

    #[test]
    fn dev_builds_are_left_alone() {
        let d = tmp("dev");
        put(&d, "Cargo.toml", "[workspace]");
        std::fs::create_dir_all(d.join("target").join("release")).unwrap();
        assert!(dev_build(&d.join("target").join("release")));
        assert!(!dev_build(&d));
        let _ = std::fs::remove_dir_all(&d);
    }
}
