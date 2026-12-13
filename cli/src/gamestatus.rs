//! The game's state as vimp.asi writes it beside itself once a second (client/status.h, vimp-status.txt):
//! connecting, waiting (the server's scripts decide), connected, refused (with why) or lost. `vimp play --wait`
//! prints each change, `vimp status` the last one. A file older than STALE_MS means the game stopped saying (closed,
//! or stuck). The idea comes from ViceM's launcher status channel.

use std::path::Path;

pub const FILE: &str = "vimp-status.txt";
pub const STALE_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GameStatus {
    pub state: String,
    pub detail: String,
    pub server: String,
    pub id: i32,
    pub players: u32,
    pub t_ms: u64,
    /// What the server's scripts asked to show in Discord (`rp_<key>=` lines: text, app, asset...; discord.rs).
    pub presence: std::collections::BTreeMap<String, String>,
}

pub fn parse(text: &str) -> Option<GameStatus> {
    let mut s = GameStatus { id: -1, ..Default::default() };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k {
            "state" => s.state = v.to_string(),
            "detail" => s.detail = v.to_string(),
            "server" => s.server = v.to_string(),
            "id" => s.id = v.parse().unwrap_or(-1),
            "players" => s.players = v.parse().unwrap_or(0),
            "t" => s.t_ms = v.parse().unwrap_or(0),
            _ => {
                if let Some(key) = k.strip_prefix("rp_") {
                    s.presence.insert(key.to_string(), v.to_string());
                }
            }
        }
    }
    (!s.state.is_empty()).then_some(s)
}

/// The status in `mods`, and whether it is fresh at `now_ms` (unix ms).
pub fn read(mods: &Path, now_ms: u64) -> Option<(GameStatus, bool)> {
    let s = parse(&std::fs::read_to_string(mods.join(FILE)).ok()?)?;
    let fresh = now_ms.saturating_sub(s.t_ms) <= STALE_MS;
    Some((s, fresh))
}

/// One line for a person: "connected to 1.2.3.4:7788 as id 7 (4 others in range)", "refused: wrong password"...
pub fn line(s: &GameStatus) -> String {
    match s.state.as_str() {
        "connected" => format!("connected to {} as id {} ({} other{} known)", s.server, s.id, s.players, if s.players == 1 { "" } else { "s" }),
        "refused" => format!("refused by {}: {}", s.server, s.detail),
        "waiting" => format!("waiting at {}: {}", s.server, s.detail),
        "lost" => format!("lost {}: {}", s.server, s.detail),
        "connecting" => format!("connecting to {}...", s.server),
        other => format!("{other}: {}", s.detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_games_status_file_is_read_and_said() {
        let text = "state=connected\ndetail=as id 7\nserver=203.0.113.5:7788\nid=7\nplayers=4\nt=1700000000000\n";
        let s = parse(text).unwrap();
        assert_eq!((s.state.as_str(), s.id, s.players), ("connected", 7, 4));
        assert_eq!(line(&s), "connected to 203.0.113.5:7788 as id 7 (4 others known)");
        let r = parse("state=refused\ndetail=wrong password\nserver=h:1\nid=-1\nplayers=0\nt=5\n").unwrap();
        assert_eq!(line(&r), "refused by h:1: wrong password");
        assert_eq!(parse("nothing here"), None);
        let dir = std::env::temp_dir().join(format!("vimp-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), text).unwrap();
        assert_eq!(read(&dir, 1_700_000_003_000).map(|r| r.1), Some(true));
        assert_eq!(read(&dir, 1_700_000_009_000).map(|r| r.1), Some(false), "stale after 5 s");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
