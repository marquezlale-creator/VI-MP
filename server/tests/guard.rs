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
