//! What anyone can make the server do before they are a player (server/src/guard.rs), and the limits on players'
//! MOVEs and unacked items, through `Core` as a socket would drive it.

use std::net::SocketAddr;

use vimp_proto::{info_request, Msg, Pose, VERSION};
use vimp_server::{guard, Config, Core, MAX_UNACKED, MOVE_BURST};

fn from(ip: u8, port: u16) -> SocketAddr {
    SocketAddr::from(([203, 0, 113, ip], port))
}

fn refusals(core: &mut Core) -> Vec<String> {
    core.take_out()
        .iter()
        .filter_map(|o| match Msg::decode(&o.1) {
            Some(Msg::Refuse { reason }) => Some(reason),
            _ => None,
        })
        .collect()
}

#[test]
fn the_server_list_is_answered_within_a_rate_per_address() {
    let mut core = Core::new(Config::default());
    for _ in 0..200 {
        core.on_datagram(from(1, 5000), &info_request(1), 1000);
    }
    assert_eq!(core.take_out().len(), guard::INFO_BURST as usize, "a forged address gets a few answers, not 200");
    core.on_datagram(from(2, 5000), &info_request(1), 1000);
    assert_eq!(core.take_out().len(), 1, "another address is answered");
    // A second later the first is answered again.
    core.on_datagram(from(1, 5000), &info_request(1), 2000);
    assert_eq!(core.take_out().len(), 1);
    assert_eq!(core.guard.stats.info_dropped, 200 - guard::INFO_BURST as u64);
}

#[test]
fn hellos_from_one_address_past_the_rate_get_no_answer() {
    let mut core = Core::new(Config { max: 0, ..Config::default() });
    let hello = Msg::Hello { version: VERSION, name: "x".into() }.encode();
    for port in 0..100u16 {
        core.on_datagram(from(1, 6000 + port), &hello, 0);
    }
    assert_eq!(refusals(&mut core).len(), guard::HELLO_BURST as usize, "server full, said a few times only");
}

#[test]
fn guessing_the_password_locks_the_address_out_for_a_while() {
    let mut core = Core::new(Config { password: Some("hunter2".into()), ..Config::default() });
    let mut now = 0;
    for i in 0..guard::PASSWORD_TRIES {
        now += 1000;
        core.on_datagram(from(1, 7000), &Msg::hello_with_password("Eve", "", &format!("guess{i}")), now);
        assert_eq!(refusals(&mut core), vec!["wrong password".to_string()]);
    }
    // Now even the right one is not looked at, from that address...
    now += 1000;
    core.on_datagram(from(1, 7000), &Msg::hello_with_password("Eve", "", "hunter2"), now);
    let r = refusals(&mut core);
    assert!(r.len() == 1 && r[0].starts_with("too many wrong passwords"), "{r:?}");
    assert!(core.player_names().is_empty());
    // ...but another address gets in, and so does this one once the lock is over.
    core.on_datagram(from(2, 7000), &Msg::hello_with_password("Ana", "", "hunter2"), now);
    assert!(core.take_out().iter().any(|o| matches!(Msg::decode(&o.1), Some(Msg::Welcome { .. }))));
    now += guard::PASSWORD_LOCK_MS;
    core.on_datagram(from(1, 7000), &Msg::hello_with_password("Eve", "", "hunter2"), now);
    assert!(core.take_out().iter().any(|o| matches!(Msg::decode(&o.1), Some(Msg::Welcome { .. }))));
    assert_eq!(core.player_names().len(), 2);
}

fn welcomed(core: &mut Core, at: SocketAddr, name: &str) -> u16 {
    core.on_datagram(at, &Msg::Hello { version: VERSION, name: name.into() }.encode(), 0);
    core.take_out()
        .iter()
        .find_map(|o| match Msg::decode(&o.1) {
            Some(Msg::Welcome { id, .. }) => Some(id),
            _ => None,
        })
        .expect("welcomed")
}

fn pose_at(x: f32) -> Pose {
    Pose { pos: [x, 0.0, 0.0], ..Default::default() }
}

#[test]
fn a_flood_of_moves_is_cut_to_the_rate_and_nowhere_places_are_dropped() {
    let mut core = Core::new(Config::default());
    let a = welcomed(&mut core, from(1, 1), "Ana");
    let _b = welcomed(&mut core, from(2, 1), "Bea");
    // 1000 MOVEs in one millisecond: at most the burst is taken.
    for seq in 1..=1000u32 {
        core.on_datagram(from(1, 1), &Msg::Move { net: a, seq, t: seq, pose: pose_at(seq as f32 * 0.001) }.encode(), 10);
    }
    assert_eq!(core.moves_dropped, 1000 - MOVE_BURST as u64);
    let x = core.player_pos(a).unwrap()[0];
    assert!((x - MOVE_BURST as f32 * 0.001).abs() < 1e-4, "the last pose taken was the burst's last: {x}");
    // A position no map has.
    let before = core.moves_dropped;
    core.on_datagram(from(1, 1), &Msg::Move { net: a, seq: 5000, t: 5000, pose: pose_at(5.0e6) }.encode(), 10_000);
    assert_eq!(core.moves_dropped, before + 1);
    assert!(core.player_pos(a).unwrap()[0] < 1.0);
    // A normal pace goes through untouched.
    let before = core.moves_dropped;
    for i in 0..200u32 {
        let t = 20_000 + i as u64 * 50;
        core.on_datagram(from(1, 1), &Msg::Move { net: a, seq: 6000 + i, t: t as u32, pose: pose_at(i as f32) }.encode(), t);
    }
    assert_eq!(core.moves_dropped, before);
}

#[test]
fn a_game_that_pings_but_never_acks_is_put_out() {
    let mut core = Core::new(Config::default());
    let _a = welcomed(&mut core, from(1, 1), "Ana");
    // It shows chat; then the server keeps telling it things (chat lines, on the reliable lane) it never acks.
    let hi = vimp_proto::blob::split(vimp_proto::blob::KIND_HELLO_CHAT, &[]).remove(0);
    core.on_datagram(from(1, 1), &Msg::Rel { seq: 1, item: hi }.encode(), 0);
    let mut now = 0;
    while core.player_names().len() == 1 && now < 3_600_000 {
        for _ in 0..500 {
            core.say("spam");
        }
        now += 1000;
        core.on_datagram(from(1, 1), &Msg::Ping { t: now }.encode(), now);
        core.step(now);
        core.take_out();
    }
    assert!(core.player_names().is_empty(), "put out once more than {MAX_UNACKED} items wait");
    assert!(core.log.iter().any(|l| l.contains("network overflow")), "{:?}", core.log.iter().rev().take(5).collect::<Vec<_>>());
}

#[test]
fn names_are_cleaned_and_never_shared() {
    use vimp_server::clean_name;
    assert_eq!(clean_name("  Ana\u{7}\n  Maria\t "), "Ana Maria");
    assert_eq!(clean_name("\u{1b}[31m"), "[31m");
    assert_eq!(clean_name(" \u{0} "), "player");
    assert_eq!(clean_name(&"é".repeat(40)).chars().count(), 32);
    let mut core = Core::new(Config::default());
    welcomed(&mut core, from(1, 1), "Ana");
    welcomed(&mut core, from(2, 1), "ana");
    welcomed(&mut core, from(3, 1), "Ana\r\n");
    let mut names = core.player_names();
    names.sort();
    assert_eq!(names, vec!["Ana (3)#3", "Ana#1", "ana (2)#2"]);
}

#[test]
fn a_listener_hears_by_proximity_only_its_nearest_talkers() {
    use vimp_proto::VF_PROXIMITY;
    use vimp_server::MAX_PROXIMITY_TALKERS;
    let mut core = Core::new(Config::default());
    let listener = welcomed(&mut core, from(100, 1), "Lia");
    core.on_datagram(from(100, 1), &Msg::Move { net: listener, seq: 1, t: 1, pose: pose_at(0.0) }.encode(), 1);
    // Twelve talkers, 1 to 12 metres away.
    let talkers: Vec<(u16, SocketAddr)> = (1..=12u8)
        .map(|i| {
            let at = from(i, 1);
            let id = welcomed(&mut core, at, &format!("T{i}"));
            core.on_datagram(at, &Msg::Move { net: id, seq: 1, t: 1, pose: pose_at(i as f32) }.encode(), 1);
            (id, at)
        })
        .collect();
    core.take_out();
    let frame = |seq| Msg::Voice { seq, flags: VF_PROXIMITY, range: 30.0, channels: vec![], players: vec![], data: vec![0xFC; 20] }.encode();
    let heard = |core: &mut Core| -> Vec<u16> {
        let mut v: Vec<u16> = core
            .take_out()
            .iter()
            .filter(|o| o.0 == from(100, 1))
            .filter_map(|o| match Msg::decode(&o.1) {
                Some(Msg::VoiceFrom { from, .. }) => Some(from),
                _ => None,
            })
            .collect();
        v.sort();
        v.dedup();
        v
    };
    // All talk at once, farthest first: the listener ends up hearing the nearest eight.
    let mut now = 1000;
    for round in 0..5u16 {
        for &(_, at) in talkers.iter().rev() {
            core.on_datagram(at, &frame(round), now);
        }
        now += 20;
    }
    core.take_out();
    for &(_, at) in talkers.iter().rev() {
        core.on_datagram(at, &frame(9), now);
    }
    let want: Vec<u16> = talkers[..MAX_PROXIMITY_TALKERS].iter().map(|t| t.0).collect();
    assert_eq!(heard(&mut core), want);
    // The nearest stop talking: once their hold is over, the farther ones are heard.
    now += vimp_server::TALKER_HOLD_MS + 50;
    for &(_, at) in &talkers[4..] {
        core.on_datagram(at, &frame(10), now);
    }
    assert_eq!(heard(&mut core), talkers[4..].iter().map(|t| t.0).collect::<Vec<_>>());
    // Targeted voice (a radio, a phone) always arrives, whatever the count.
    let (far_id, far_at) = talkers[11];
    core.on_datagram(far_at, &Msg::Voice { seq: 11, flags: 0, range: 0.0, channels: vec![], players: vec![listener], data: vec![1; 20] }.encode(), now + 1);
    assert_eq!(heard(&mut core), vec![far_id]);
}

mod password_challenge {
    use super::*;
    use vimp_proto::client::Client;

    /// A client and a server, talking directly (no loss): until the client is welcomed or refused.
    fn talk(core: &mut Core, c: &mut Client, at: SocketAddr, sent: &mut Vec<Vec<u8>>) {
        for step in 0..50u64 {
            let now = 1000 + step * 1100;
            for d in c.tick(now) {
                sent.push(d.clone());
                core.on_datagram(at, &d, now);
            }
            for (to, d) in core.take_out() {
                if to == at {
                    c.on_datagram(&d, now);
                }
            }
            if c.id.is_some() || c.refused.is_some() {
                return;
            }
        }
    }

    fn client(name: &str, pw: Option<&str>) -> Client {
        let mut c = Client::new(name);
        c.password = pw.map(str::to_string);
        c
    }

    fn locked(plain: bool) -> Core {
        Core::new(Config { password: Some("hunter2".into()), password_plain: plain, ..Config::default() })
    }

    #[test]
    fn a_newer_client_gets_in_without_ever_sending_the_password() {
        let mut core = locked(false);
        let (mut c, mut sent) = (client("Ana", Some("hunter2")), Vec::new());
        talk(&mut core, &mut c, from(1, 1), &mut sent);
        assert!(c.id.is_some(), "refused: {:?}", c.refused);
        assert!(!sent.iter().any(|d| d.windows(7).any(|w| w == b"hunter2")), "the password never went out");
        assert!(sent.iter().any(|d| Msg::hello_password_raw(d).is_some_and(|f| f.len() == 33 && f[0] == vimp_proto::PROOF_MARK)));
    }

    #[test]
    fn a_wrong_password_or_none_is_refused() {
        let mut core = locked(true);
        let (mut c, mut sent) = (client("Eve", Some("guess")), Vec::new());
        talk(&mut core, &mut c, from(2, 1), &mut sent);
        assert_eq!(c.refused.as_deref(), Some("wrong password"));
        let (mut c, mut sent) = (client("Bob", None), Vec::new());
        talk(&mut core, &mut c, from(3, 1), &mut sent);
        assert_eq!(c.refused.as_deref(), Some("this server needs a password"));
        assert_eq!(core.player_names().len(), 0);
    }

    #[test]
    fn a_proof_is_no_good_from_another_address_or_after_its_salt_expired() {
        let mut core = locked(false);
        let hello = |field: &[u8]| Msg::hello_with_flags("Mal", "", field, 42, vimp_proto::HF_CHALLENGE);
        let salt_of = |core: &mut Core| core.take_out().iter().find_map(|o| vimp_proto::read_challenge(&o.1)).expect("challenged");
        core.on_datagram(from(4, 1), &hello(&[]), 0);
        let (salt, flags) = salt_of(&mut core);
        assert_eq!(flags, vimp_proto::CH_PASSWORD);
        let proof = vimp_proto::proof_field(&vimp_proto::password_proof(&salt, "hunter2"));
        // Seen on the network and replayed from elsewhere: refused.
        core.on_datagram(from(5, 1), &hello(&proof), 10);
        assert_eq!(refusals(&mut core), vec!["wrong password".to_string()]);
        // From its own address, two windows later: refused; with a fresh salt: in.
        core.on_datagram(from(4, 1), &hello(&proof), 2 * vimp_proto::CHALLENGE_MS + 1);
        assert_eq!(refusals(&mut core), vec!["wrong password".to_string()]);
        core.on_datagram(from(4, 1), &hello(&[]), 2 * vimp_proto::CHALLENGE_MS + 2);
        let (salt, _) = salt_of(&mut core);
        let proof = vimp_proto::proof_field(&vimp_proto::password_proof(&salt, "hunter2"));
        core.on_datagram(from(4, 1), &hello(&proof), 2 * vimp_proto::CHALLENGE_MS + 3);
        assert_eq!(core.player_names().len(), 1);
    }

    #[test]
    fn a_forged_address_gets_no_place_and_cannot_put_a_player_out() {
        let mut core = Core::new(Config::default());
        // A newer client from a forged address: only a 20-byte CHALLENGE goes there, no place is taken.
        let forged = Msg::hello_with_flags("Ghost", "", &[], 9, vimp_proto::HF_CHALLENGE);
        for port in 0..50u16 {
            core.on_datagram(from(9, 2000 + port), &forged, 0);
        }
        let out = core.take_out();
        assert!(out.iter().all(|o| vimp_proto::read_challenge(&o.1).is_some() && o.1.len() <= forged.len()));
        assert!(core.player_names().is_empty());
        // A real player proves its address and joins.
        let (mut c, mut sent) = (client("Ana", None), Vec::new());
        talk(&mut core, &mut c, from(10, 1), &mut sent);
        assert!(c.id.is_some());
        // Someone forges a HELLO for a new session from Ana's address: with no proof it is ignored...
        core.on_datagram(from(10, 1), &Msg::hello_with_session("Ana", "", "", 777), 60_000);
        core.on_datagram(from(10, 1), &Msg::hello_with_flags("Ana", "", &[0xFF; 33], 778, vimp_proto::HF_CHALLENGE), 60_001);
        assert_eq!(core.player_names().len(), 1, "Ana is still in");
        assert!(core.log.iter().any(|l| l.contains("without a valid proof")));
        // ...while Ana's own game, starting over, proves it again and gets a new session.
        let mut again = client("Ana", None);
        let (mut sent2, now) = (Vec::new(), 61_000);
        for step in 0..10u64 {
            for d in again.tick(now + step * 1100) {
                sent2.push(d.clone());
                core.on_datagram(from(10, 1), &d, now + step * 1100);
            }
            for (to, d) in core.take_out() {
                if to == from(10, 1) {
                    again.on_datagram(&d, now + step * 1100);
                }
            }
            if again.id.is_some() {
                break;
            }
        }
        assert!(again.id.is_some(), "{:?}", core.log.iter().rev().take(4).collect::<Vec<_>>());
        assert!(core.log.iter().any(|l| l.contains("reconnecting")));
    }

    #[test]
    fn vimp_require_challenge_refuses_older_clients() {
        let mut core = Core::new(Config { require_challenge: true, ..Config::default() });
        core.on_datagram(from(11, 1), &Msg::hello_with_session("Old", "", "", 5), 0);
        assert_eq!(refusals(&mut core), vec!["update vimp.asi".to_string()]);
        let (mut c, mut sent) = (client("New", None), Vec::new());
        talk(&mut core, &mut c, from(12, 1), &mut sent);
        assert!(c.id.is_some());
    }

    #[test]
    fn older_clients_and_older_servers_still_work() {
        // An older vimp.asi sends the password in clear: taken unless vimp_password_plain is off.
        let old = Msg::hello_with_session("Old", "", "hunter2", 7);
        let mut core = locked(true);
        core.on_datagram(from(6, 1), &old, 0);
        assert_eq!(core.player_names().len(), 1);
        let mut core = locked(false);
        core.on_datagram(from(6, 1), &old, 0);
        assert_eq!(refusals(&mut core), vec!["update vimp.asi".to_string()]);
        // A newer client and an older server (it never challenges, it asks for the password): then in clear.
        let mut c = client("New", Some("hunter2"));
        let first = c.tick(0).remove(0);
        assert_eq!(Msg::hello_password_raw(&first), Some(&[][..]), "nothing in clear at first");
        c.on_datagram(&Msg::Refuse { reason: "this server needs a password".into() }.encode(), 10);
        assert!(c.refused.is_none(), "not given up");
        let again = c.tick(20).remove(0);
        assert_eq!(Msg::hello_password_raw(&again), Some(&b"hunter2"[..]));
    }
}

#[test]
fn a_player_whose_router_changes_port_keeps_its_session() {
    use vimp_proto::client::Client;
    let mut core = Core::new(Config::default());
    let mut c = Client::new("Ana");
    let (old, new) = (from(20, 5000), from(20, 6111));
    // Joins from `old`.
    let mut now = 0;
    while c.id.is_none() && now < 20_000 {
        for d in c.tick(now) {
            core.on_datagram(old, &d, now);
        }
        for (to, d) in core.take_out() {
            if to == old {
                c.on_datagram(&d, now);
            }
        }
        now += 100;
    }
    let id = c.id.expect("welcomed");
    assert!(c.token.is_some_and(|t| t != 0), "WELCOME gave a token");
    core.take_script_in();
    let switched = now;
    // From now on its datagrams come from `new`: the server does not know that address, so the client hears nothing,
    // and after 2 s it sends its token once a second.
    let mut moved_at = None;
    for _ in 0..80 {
        now += 100;
        core.step(now);
        for d in c.tick(now) {
            core.on_datagram(new, &d, now);
        }
        for (to, d) in core.take_out() {
            if to == new {
                if !matches!(Msg::decode(&d), Some(Msg::Pong { .. })) {
                    moved_at.get_or_insert(now);
                }
                c.on_datagram(&d, now);
            }
        }
    }
    let at = moved_at.expect("the server sends to the new address");
    assert!((3_000..6_000).contains(&(at - switched)), "moved {} ms after the switch", at - switched);
    assert_eq!(core.player_addr(id), Some(new), "{:?}", core.log);
    assert!(core.log.iter().any(|l| l.contains("moved from")), "{:?}", core.log);
    assert_eq!(core.player_names().len(), 1, "no drop, no new join");
    assert!(!core.take_script_in().iter().any(|i| matches!(i, vimp_server::ScriptIn::Dropped { .. })));
}

#[test]
fn a_rebind_does_not_take_a_live_session_or_work_without_the_token() {
    let mut core = Core::new(Config::default());
    let id = welcomed(&mut core, from(21, 1), "Bea");
    // The token is not known to an attacker; a wrong one does nothing.
    core.on_datagram(from(66, 1), &vimp_proto::rebind(0xDEAD_BEEF), 10_000);
    assert_eq!(core.player_addr(id), Some(from(21, 1)));
    // Even with the right token, a session whose address still talks is not moved.
    core.on_datagram(from(21, 1), &Msg::Ping { t: 1 }.encode(), 10_000);
    let token = core.player_token(id).unwrap();
    core.on_datagram(from(66, 1), &vimp_proto::rebind(token), 10_500);
    assert_eq!(core.player_addr(id), Some(from(21, 1)), "its old address spoke 0.5 s ago");
    core.on_datagram(from(66, 1), &vimp_proto::rebind(token), 10_000 + vimp_proto::REBIND_AFTER_MS);
    assert_eq!(core.player_addr(id), Some(from(66, 1)));
}

#[test]
fn pvp_state_changes_reach_the_scripts() {
    use vimp_server::ScriptIn;
    let mut core = Core::new(Config::default());
    let id = welcomed(&mut core, from(30, 1), "Ana");
    core.step(1000);
    let pvp = |core: &mut Core| -> Vec<(bool, u8)> {
        core.take_script_in().into_iter().filter_map(|i| if let ScriptIn::PvpState { passive, team, .. } = i { Some((passive, team)) } else { None }).collect()
    };
    assert_eq!(pvp(&mut core), vec![(false, 0)], "told once at first");
    core.step(1600);
    assert!(pvp(&mut core).is_empty(), "not again while it is the same");
    // "/passive" in the chat (the reliable lane: shows chat, then the line).
    let items = [
        vimp_proto::blob::split(vimp_proto::blob::KIND_HELLO_CHAT, &[]),
        vimp_proto::blob::split(vimp_proto::blob::KIND_CHAT, b"/passive"),
    ];
    for (seq, it) in items.into_iter().flatten().enumerate() {
        core.on_datagram(from(30, 1), &Msg::Rel { seq: seq as u32 + 1, item: it }.encode(), 2000);
    }
    core.step(2600);
    assert_eq!(pvp(&mut core), vec![(true, 0)], "{:?}", core.log);
    let _ = id;
}

#[test]
fn vimp_record_writes_each_players_path_for_the_bot_to_replay() {
    let mut core = Core::new(Config { record: true, ..Config::default() });
    let id = welcomed(&mut core, from(40, 1), "Ana");
    // Its model, then 3 s of walking at 20 MOVEs a second.
    let node = vimp_proto::Item::Node { net: id, node: vimp_proto::NODE_APPEARANCE, version: 1, data: vimp_proto::appearance(0x32ED_CFD0_1740_03E8, 0) };
    core.on_datagram(from(40, 1), &Msg::Rel { seq: 1, item: node }.encode(), 10);
    for i in 0..60u32 {
        let now = 1000 + i as u64 * 50;
        let pose = Pose { pos: [i as f32 * 0.07, 2.0, 3.0], heading: 1.5, vel: [1.4, 0.0, 0.0], flags: 1, ..Default::default() };
        core.on_datagram(from(40, 1), &Msg::Move { net: id, seq: i + 1, t: now as u32, pose }.encode(), now);
    }
    let recs = core.take_records();
    let file = recs[0].0.clone();
    assert!(file.ends_with(&format!("-Ana-id{id}.csv")), "{file}");
    assert!(recs.iter().all(|r| r.0 == file), "one file per visit");
    let text: String = recs.iter().map(|r| String::from_utf8(r.1.clone()).unwrap()).collect();
    let (rows, model) = vimp_proto::rec::parse(&text);
    assert_eq!(model, Some(0x32ED_CFD0_1740_03E8));
    assert!((29..=31).contains(&rows.len()), "10 rows a second: {}", rows.len());
    assert_eq!(rows[0].0, 0);
    let last = rows.last().unwrap();
    assert!((last.0 as i64 - 2900).abs() <= 100 && (last.1.pos[0] - 59.0 * 0.07).abs() < 0.2 && last.1.flags == 1, "{last:?}");
    // Off by default: nothing.
    let mut core = Core::new(Config::default());
    let id = welcomed(&mut core, from(41, 1), "Bea");
    core.on_datagram(from(41, 1), &Msg::Move { net: id, seq: 1, t: 1, pose: Pose::default() }.encode(), 100);
    assert!(core.take_records().is_empty());
}

#[test]
fn impossible_jumps_are_logged_not_refused() {
    let mut core = Core::new(Config::default());
    let id = welcomed(&mut core, from(50, 1), "Mal");
    let mv = |core: &mut Core, seq: u32, now: u64, x: f32| {
        core.on_datagram(from(50, 1), &Msg::Move { net: id, seq, t: now as u32, pose: pose_at(x) }.encode(), now);
    };
    // The first poses after joining (a spawn) do not count.
    mv(&mut core, 1, 100, 0.0);
    mv(&mut core, 2, 150, 5000.0);
    assert_eq!(core.jumps, 0);
    // Later: 2 km in 50 ms.
    mv(&mut core, 3, 5000, 5000.0);
    mv(&mut core, 4, 5050, 7000.0);
    assert_eq!(core.jumps, 1);
    assert!(core.log.iter().any(|l| l.contains("jumped 2000 m")), "{:?}", core.log);
    assert!((core.player_pos(id).unwrap()[0] - 7000.0).abs() < 0.1, "not refused");
    // Walking pace: nothing.
    mv(&mut core, 5, 5100, 7000.07);
    assert_eq!(core.jumps, 1);
}

#[test]
fn a_signed_key_gives_a_vimpkey_identifier_nobody_can_replay() {
    use vimp_proto::client::Client;
    let seed = [7u8; 32];
    let join = |core: &mut Core, at: SocketAddr, c: &mut Client, start: u64| {
        let mut now = start;
        while c.id.is_none() && c.refused.is_none() && now < start + 20_000 {
            for d in c.tick(now) {
                core.on_datagram(at, &d, now);
            }
            for (to, d) in core.take_out() {
                if to == at {
                    c.on_datagram(&d, now);
                }
            }
            now += 100;
        }
    };
    let mut core = Core::new(Config::default());
    let mut ana = Client::new("Ana");
    ana.identity = Some(seed);
    join(&mut core, from(60, 1), &mut ana, 0);
    let id = ana.id.expect("in");
    let (pk, _) = vimp_proto::identity::sign(&seed, &[0; 16]);
    let want = vimp_proto::identity::key_id(&pk);
    assert_eq!(core.player_key(id), Some(want.as_str()));
    // A client with no key: no identifier, as before.
    let mut bob = Client::new("Bob");
    join(&mut core, from(61, 1), &mut bob, 0);
    assert_eq!(core.player_key(bob.id.unwrap()), None);
    // Someone who saw Ana's block (signed for her salt) puts it in their own HELLO: it is no good for theirs.
    let (pk, sig) = vimp_proto::identity::sign(&seed, &[9; 16]);
    let hello = |field: &[u8]| {
        let mut h = Msg::hello_with_flags("Eve", "", field, 77, vimp_proto::HF_CHALLENGE);
        h.extend(vimp_proto::identity::block(&pk, &sig));
        h
    };
    core.on_datagram(from(62, 1), &hello(&[]), 100);
    let (salt, _) = core.take_out().iter().find_map(|o| vimp_proto::read_challenge(&o.1)).unwrap();
    let proof = vimp_proto::proof_field(&vimp_proto::password_proof(&salt, ""));
    core.on_datagram(from(62, 1), &hello(&proof), 200);
    let eve = core.take_out().iter().find_map(|o| match Msg::decode(&o.1) {
        Some(Msg::Welcome { id, .. }) => Some(id),
        _ => None,
    });
    assert_eq!(core.player_key(eve.expect("Eve is in")), None, "but not as Ana's key");
}

#[test]
fn license_from_key_is_opt_in_and_keeps_the_old_one() {
    use vimp_proto::client::Client;
    use vimp_server::ident;
    let seed = [11u8; 32];
    let install = "a".repeat(64);
    let join = |core: &mut Core, at: SocketAddr, c: &mut Client| {
        let mut now = 0;
        while c.id.is_none() && c.refused.is_none() && now < 20_000 {
            for d in c.tick(now) {
                core.on_datagram(at, &d, now);
            }
            for (to, d) in core.take_out() {
                if to == at {
                    c.on_datagram(&d, now);
                }
            }
            now += 100;
        }
    };
    let player = || {
        let mut c = Client::new("Ana");
        c.identity = Some(seed);
        c.key = Some(install.clone());
        c
    };
    let key_id = vimp_proto::identity::key_id(&vimp_proto::identity::sign(&seed, &[0; 16]).0);
    // Off (the default): license: is the install key's, as always.
    let mut core = Core::new(Config::default());
    let mut a = player();
    join(&mut core, from(70, 1), &mut a);
    let id = a.id.unwrap();
    assert_eq!(core.player_license(id), Some(ident::license(&install).as_str()));
    assert_eq!(core.player_license_old(id), None);
    // On: license: is the signed key's; the install's goes on as license_old:.
    let mut core = Core::new(Config { license_from_key: true, ..Config::default() });
    let mut a = player();
    join(&mut core, from(71, 1), &mut a);
    let id = a.id.unwrap();
    assert_eq!(core.player_license(id), Some(ident::license_from_key(&key_id).as_str()));
    assert_eq!(core.player_license_old(id), Some(ident::license(&install).as_str()));
    // A player with no signed key keeps the install's.
    let mut b = Client::new("Bob");
    b.key = Some("b".repeat(64));
    join(&mut core, from(72, 1), &mut b);
    assert_eq!(core.player_license(b.id.unwrap()), Some(ident::license(&"b".repeat(64)).as_str()));
    // A ban by the old (install) license still keeps the player out.
    let mut core = Core::new(Config { license_from_key: true, ..Config::default() });
    core.ban_identifier(&format!("license:{}", ident::license(&install)), None, "old ban", "test");
    let mut a = player();
    join(&mut core, from(73, 1), &mut a);
    assert!(a.id.is_none() && a.refused.is_some(), "banned under the old license");
}
