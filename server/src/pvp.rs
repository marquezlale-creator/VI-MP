//! The server's PvP rule and each player's passive mode, checked before a hit is handed to its victim.
//!
//! - The rule (`set vimp_pvp "..."` in server.cfg):
//!   - `off`: no player hurts another, ever.
//!   - `opt-in`: players join passive and turn PvP on with `/pvp`.
//!   - `on` (default): players join PvP-active and may go passive.
//!   - `teams`: like `on`, and players on the same team (`/team N`, 1..=8; 0 = no team) can't hurt each other.
//! - A hit is delivered only if both players are active ([`Pvp::may_damage`]).
//! - Cooldowns, as in GTA Online: after hurting a player you can't go passive for [`PASSIVE_LOCK_MS`]; leaving
//!   passive takes [`ACTIVATE_DELAY_MS`], and you stay passive (can't hurt or be hurt) until it runs out.
//! - Players use chat commands (`/passive`, `/pvp`, `/team N`, `/pvp status`), which the server takes out of
//!   the chat and answers with a server chat line.
//!
//! Ported from ReVIved-MP (https://github.com/ReVIvedMP/ReVIved-MP, commit 60ea182), server/src/pvp.rs (B129),
//! GPL-3.0-or-later, Copyright (c) the ReVIvedMP contributors.
//! Changed for VI:MP: a player's state is kept by a key the server gives (its `license:` when its HELLO had one,
//! else its name), not by name, and the name only goes into the lines the others read; times are the server's
//! milliseconds; the rule is the `vimp_pvp` convar; the per-player state event (A137) is left out.

use std::collections::HashMap;

/// After hurting a player, this long before you may go passive (GTA Online: 2 min after a kill).
pub const PASSIVE_LOCK_MS: u64 = 120_000;
/// Leaving passive mode takes this long (GTA Online: 30 s, weapons away).
pub const ACTIVATE_DELAY_MS: u64 = 30_000;
/// Highest team number for `/team N`.
pub const MAX_TEAM: u8 = 8;
/// Most remembered keys of players who left (their state is kept only while a lock runs).
const MAX_REMEMBERED: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rule {
    Off,
    OptIn,
    #[default]
    On,
    Teams,
}

impl Rule {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" => Some(Rule::Off),
            "opt-in" | "optin" => Some(Rule::OptIn),
            "on" | "1" | "true" => Some(Rule::On),
            "teams" => Some(Rule::Teams),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Rule::Off => "off",
            Rule::OptIn => "opt-in",
            Rule::On => "on",
            Rule::Teams => "teams",
        }
    }

    /// The byte a client is told (`blob::PVP_*`).
    pub fn byte(self) -> u8 {
        match self {
            Rule::Off => 0,
            Rule::OptIn => 1,
            Rule::On => 2,
            Rule::Teams => 3,
        }
    }
}

/// Why a hit was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    RuleOff,
    ShooterPassive,
    TargetPassive,
    SameTeam,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    passive: bool,
    /// Leaving passive: active from this server time.
    active_at: Option<u64>,
    /// May not go passive before this server time.
    lock_until: u64,
    team: u8,
}

/// Counters for the log and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PvpStats {
    pub refused_rule_off: u64,
    pub refused_passive: u64,
    pub refused_same_team: u64,
}

/// What a chat command did: the answer to the sender, and a line for everyone else if the state changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub to_sender: String,
    pub to_others: Option<String>,
}

#[derive(Debug, Default)]
pub struct Pvp {
    pub rule: Rule,
    /// Keyed by the server's key of each player (`license:...` or `name:...`).
    players: HashMap<String, State>,
    /// Keys of players who left, oldest first (kept while their lock runs).
    left: Vec<String>,
    pub stats: PvpStats,
}

fn secs(ms: u64) -> u64 {
    ms.div_ceil(1000)
}

impl Pvp {
    pub fn new(rule: Rule) -> Self {
        Self { rule, ..Default::default() }
    }

    fn fresh(&self) -> State {
        State { passive: self.rule == Rule::OptIn, active_at: None, lock_until: 0, team: 0 }
    }

    /// A player joined: a returning key keeps its state, a new one starts as the rule says.
    pub fn join(&mut self, key: &str, now: u64) {
        self.left.retain(|n| n != key);
        self.forget_expired(now);
        let s = self.fresh();
        self.players.entry(key.to_string()).or_insert(s);
    }

    /// A player left: its state is kept only while its lock runs (so leaving doesn't clear the lock).
    pub fn leave(&mut self, key: &str, now: u64) {
        if self.players.get(key).is_some_and(|s| s.lock_until > now) {
            self.left.retain(|n| n != key);
            self.left.push(key.to_string());
            if self.left.len() > MAX_REMEMBERED {
                let old = self.left.remove(0);
                self.players.remove(&old);
            }
        } else {
            self.players.remove(key);
        }
    }

    fn forget_expired(&mut self, now: u64) {
        let players = &mut self.players;
        self.left.retain(|n| {
            let keep = players.get(n).is_some_and(|s| s.lock_until > now);
            if !keep {
                players.remove(n);
            }
            keep
        });
    }

    fn state(&mut self, key: &str, now: u64) -> &mut State {
        let fresh = self.fresh();
        let s = self.players.entry(key.to_string()).or_insert(fresh);
        if s.active_at.is_some_and(|t| t <= now) {
            s.passive = false;
            s.active_at = None;
        }
        s
    }

    /// The player's team (0: none).
    pub fn team(&mut self, key: &str, now: u64) -> u8 {
        self.state(key, now).team
    }

    /// The player may hurt and be hurt by other players right now.
    pub fn is_active(&mut self, key: &str, now: u64) -> bool {
        self.rule != Rule::Off && !self.state(key, now).passive
    }

    /// Whether `shooter` may hurt `target` now. Counts refusals.
    pub fn may_damage(&mut self, shooter: &str, target: &str, now: u64) -> Result<(), Refusal> {
        let r = self.check(shooter, target, now);
        match r {
            Err(Refusal::RuleOff) => self.stats.refused_rule_off += 1,
            Err(Refusal::ShooterPassive | Refusal::TargetPassive) => self.stats.refused_passive += 1,
            Err(Refusal::SameTeam) => self.stats.refused_same_team += 1,
            Ok(()) => {}
        }
        r
    }

    fn check(&mut self, shooter: &str, target: &str, now: u64) -> Result<(), Refusal> {
        if self.rule == Rule::Off {
            return Err(Refusal::RuleOff);
        }
        if !self.is_active(shooter, now) {
            return Err(Refusal::ShooterPassive);
        }
        if !self.is_active(target, now) {
            return Err(Refusal::TargetPassive);
        }
        if self.rule == Rule::Teams {
            let a = self.state(shooter, now).team;
            let b = self.state(target, now).team;
            if a != 0 && a == b {
                return Err(Refusal::SameTeam);
            }
        }
        Ok(())
    }

    /// A hit by `shooter` on another player was delivered: it may not go passive for a while.
    pub fn hurt_someone(&mut self, shooter: &str, now: u64) {
        self.state(shooter, now).lock_until = now + PASSIVE_LOCK_MS;
    }

    /// A chat line from the player keyed `key`, called `name`. `None`: not a PvP command, relay it as chat.
    /// `Some`: the server's answer.
    pub fn command(&mut self, key: &str, name: &str, text: &str, now: u64) -> Option<Reply> {
        let mut words = text.split_whitespace();
        let cmd = words.next()?.to_ascii_lowercase();
        let arg = words.next().map(|w| w.to_ascii_lowercase());
        let me = |t: &str| Reply { to_sender: t.to_string(), to_others: None };
        let both = |t: String, o: String| Some(Reply { to_sender: t, to_others: Some(o) });
        match (cmd.as_str(), arg.as_deref()) {
            ("/pvp", Some("status")) | ("/passive", Some("status")) => Some(me(&self.status(key, now))),
            ("/passive", None | Some("on")) => {
                if self.rule == Rule::Off {
                    return Some(me("PvP is off on this server: nobody can hurt you."));
                }
                let s = self.state(key, now);
                if s.passive && s.active_at.is_none() {
                    return Some(me("You are already in passive mode."));
                }
                // Still passive during the countdown: staying passive needs no unlock.
                if !s.passive && s.lock_until > now {
                    let left = secs(s.lock_until - now);
                    return Some(me(&format!("You hurt a player recently: passive mode unlocks in {left} s.")));
                }
                s.passive = true;
                s.active_at = None;
                both("Passive mode on: players can't hurt you and you can't hurt them.".into(), format!("{name} is in passive mode."))
            }
            ("/pvp", None | Some("on")) | ("/passive", Some("off")) => {
                if self.rule == Rule::Off {
                    return Some(me("PvP is off on this server."));
                }
                let s = self.state(key, now);
                if !s.passive {
                    return Some(me("PvP is already on for you."));
                }
                if let Some(t) = s.active_at {
                    return Some(me(&format!("PvP turns on in {} s.", secs(t - now))));
                }
                s.active_at = Some(now + ACTIVATE_DELAY_MS);
                let n = secs(ACTIVATE_DELAY_MS);
                both(
                    format!("Leaving passive mode: PvP turns on in {n} s. Keep your weapon away until then."),
                    format!("{name} leaves passive mode in {n} s."),
                )
            }
            ("/team", arg) => {
                if self.rule != Rule::Teams {
                    return Some(me("This server doesn't use teams."));
                }
                let Some(team) = arg.and_then(|a| a.parse::<u8>().ok()).filter(|t| *t <= MAX_TEAM) else {
                    return Some(me(&format!("Use /team N with N from 1 to {MAX_TEAM} (0 leaves your team).")));
                };
                self.state(key, now).team = team;
                if team == 0 {
                    both("You left your team.".into(), format!("{name} left their team."))
                } else {
                    both(format!("You are on team {team}."), format!("{name} joined team {team}."))
                }
            }
            ("/pvp" | "/passive", Some(_)) => Some(me("Use /passive, /pvp, /pvp status (and /team N on a teams server).")),
            _ => None,
        }
    }

    fn status(&mut self, key: &str, now: u64) -> String {
        let rule = self.rule;
        let s = *self.state(key, now);
        let mut t = format!("Server PvP rule: {}. ", rule.name());
        if rule == Rule::Off {
            t.push_str("Nobody can hurt another player.");
            return t;
        }
        match s.active_at {
            Some(at) => t.push_str(&format!("You are passive; PvP turns on in {} s.", secs(at - now))),
            None if s.passive => t.push_str("You are in passive mode."),
            None => t.push_str("PvP is on for you."),
        }
        if s.lock_until > now {
            t.push_str(&format!(" Passive mode unlocks in {} s.", secs(s.lock_until - now)));
        }
        if rule == Rule::Teams {
            if s.team == 0 {
                t.push_str(" No team.");
            } else {
                t.push_str(&format!(" Team {}.", s.team));
            }
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;

    fn pvp(rule: Rule) -> Pvp {
        let mut p = Pvp::new(rule);
        p.join("license:ann", 0);
        p.join("license:bob", 0);
        p
    }

    const ANN: &str = "license:ann";
    const BOB: &str = "license:bob";

    #[test]
    fn rule_parse() {
        for r in [Rule::Off, Rule::OptIn, Rule::On, Rule::Teams] {
            assert_eq!(Rule::parse(r.name()), Some(r));
        }
        assert_eq!(Rule::parse(" ON "), Some(Rule::On));
        assert_eq!(Rule::parse("maybe"), None);
        assert_eq!(Rule::default(), Rule::On);
    }

    #[test]
    fn off_refuses_every_hit_and_commands_say_so() {
        let mut p = pvp(Rule::Off);
        assert_eq!(p.may_damage(ANN, BOB, S), Err(Refusal::RuleOff));
        assert!(p.command(ANN, "Ann", "/pvp", S).unwrap().to_sender.contains("off"));
        assert_eq!(p.may_damage(ANN, BOB, 60 * S), Err(Refusal::RuleOff));
        assert_eq!(p.stats.refused_rule_off, 2);
    }

    #[test]
    fn on_allows_until_someone_goes_passive() {
        let mut p = pvp(Rule::On);
        assert_eq!(p.may_damage(ANN, BOB, S), Ok(()));
        let r = p.command(BOB, "Bob", "/passive", S).unwrap();
        assert!(r.to_others.unwrap().contains("Bob"));
        assert_eq!(p.may_damage(ANN, BOB, 2 * S), Err(Refusal::TargetPassive));
        assert_eq!(p.may_damage(BOB, ANN, 2 * S), Err(Refusal::ShooterPassive));
        assert_eq!(p.stats.refused_passive, 2);
    }

    #[test]
    fn opt_in_starts_passive_and_waits_out_the_countdown() {
        let mut p = pvp(Rule::OptIn);
        assert_eq!(p.may_damage(ANN, BOB, S), Err(Refusal::ShooterPassive));
        p.command(ANN, "Ann", "/pvp", S).unwrap();
        p.command(BOB, "Bob", "/pvp", S).unwrap();
        // Still passive during the 30 s countdown.
        assert_eq!(p.may_damage(ANN, BOB, S + ACTIVATE_DELAY_MS - 1), Err(Refusal::ShooterPassive));
        assert!(p.command(ANN, "Ann", "/pvp", 10 * S).unwrap().to_sender.contains("21 s"));
        assert_eq!(p.may_damage(ANN, BOB, S + ACTIVATE_DELAY_MS), Ok(()));
    }

    #[test]
    fn going_passive_again_cancels_the_countdown() {
        let mut p = pvp(Rule::OptIn);
        p.command(ANN, "Ann", "/pvp", 0).unwrap();
        p.command(ANN, "Ann", "/passive", 5 * S).unwrap();
        assert!(!p.is_active(ANN, 40 * S));
    }

    #[test]
    fn hurting_someone_locks_passive_for_two_minutes() {
        let mut p = pvp(Rule::On);
        p.hurt_someone(ANN, 10 * S);
        let r = p.command(ANN, "Ann", "/passive", 20 * S).unwrap();
        assert!(r.to_sender.contains("110 s"), "{}", r.to_sender);
        assert!(r.to_others.is_none());
        assert!(p.is_active(ANN, 20 * S));
        assert!(p.command(ANN, "Ann", "/passive", 10 * S + PASSIVE_LOCK_MS).unwrap().to_others.is_some());
        assert!(!p.is_active(ANN, 10 * S + PASSIVE_LOCK_MS));
    }

    #[test]
    fn rejoining_keeps_the_lock_but_a_clean_leave_forgets() {
        let mut p = pvp(Rule::On);
        p.hurt_someone(ANN, 0);
        p.leave(ANN, S);
        p.join(ANN, 2 * S);
        assert!(p.command(ANN, "Ann", "/passive", 3 * S).unwrap().to_sender.contains("unlocks"));
        p.command(BOB, "Bob", "/passive", S).unwrap();
        p.leave(BOB, 2 * S);
        p.join(BOB, 3 * S);
        assert!(p.is_active(BOB, 3 * S), "no lock: a rejoin starts fresh");
    }

    #[test]
    fn the_key_decides_not_the_name() {
        // Another player who takes Ann's name is not Ann: the lock stays with Ann's license.
        let mut p = pvp(Rule::On);
        p.hurt_someone(ANN, 0);
        p.join("license:other", S);
        let r = p.command("license:other", "Ann", "/passive", 2 * S).unwrap();
        assert!(r.to_others.is_some(), "{}", r.to_sender);
        assert!(p.command(ANN, "Ann", "/passive", 2 * S).unwrap().to_sender.contains("unlocks"));
    }

    #[test]
    fn teams_protect_teammates_only() {
        let mut p = pvp(Rule::Teams);
        p.join("license:cat", 0);
        assert_eq!(p.may_damage(ANN, BOB, S), Ok(()), "team 0 is no team");
        p.command(ANN, "Ann", "/team 2", S).unwrap();
        p.command(BOB, "Bob", "/team 2", S).unwrap();
        p.command("license:cat", "Cat", "/team 3", S).unwrap();
        assert_eq!(p.may_damage(ANN, BOB, S), Err(Refusal::SameTeam));
        assert_eq!(p.may_damage(ANN, "license:cat", S), Ok(()));
        assert!(p.command(ANN, "Ann", "/team 9", S).unwrap().to_sender.contains("1 to 8"));
        p.command(BOB, "Bob", "/team 0", S).unwrap();
        assert_eq!(p.may_damage(ANN, BOB, S), Ok(()));
        assert_eq!(p.stats.refused_same_team, 1);
        let mut on = pvp(Rule::On);
        assert!(on.command(ANN, "Ann", "/team 2", S).unwrap().to_sender.contains("doesn't use teams"));
    }

    #[test]
    fn other_chat_is_not_a_command() {
        let mut p = pvp(Rule::On);
        assert_eq!(p.command(ANN, "Ann", "hello /pvp", S), None);
        assert_eq!(p.command(ANN, "Ann", "/tp 1 2 3", S), None);
        assert_eq!(p.command(ANN, "Ann", "", S), None);
        assert!(p.command(ANN, "Ann", "/PVP STATUS", S).unwrap().to_sender.contains("rule: on"));
    }
}
