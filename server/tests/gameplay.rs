//! The optional resources wantedshare and revive (testdata/example/resources): their server side, through the real
//! script runtime. (Their client side uses the game's natives and is not tried here.)

use std::collections::HashMap;
use std::path::PathBuf;

use vimp_server::resources::Resource;
use vimp_server::script::{Out, Runtime};

fn start(name: &str, convars: &[(&str, &str)]) -> Runtime {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../testdata/example/resources").join(name);
    let mut rt = Runtime::new(convars.iter().map(|(k, v)| (k.to_string(), (v.to_string(), false))).collect::<HashMap<_, _>>());
    let r = Resource::load(name, &dir).unwrap();
    for (k, v) in r.declared_convars() {
        rt.default_convar(&k, &v);
    }
    rt.start(&r).unwrap();
    rt
}

fn player(rt: &mut Runtime, id: u16, x: f32, team: u8) {
    rt.player_joined(id, &format!("P{id}"), &format!("10.0.0.{id}:1"), None);
    rt.set_player_pos(id, Some([x, 0.0, 0.0]));
    rt.set_player_state(id, "pvpTeam", vec![team]);
}

/// msgpack args: one small positive integer.
fn arg(n: u8) -> Vec<u8> {
    vec![0x91, n]
}

fn client_events(rt: &mut Runtime) -> Vec<(i32, String)> {
    rt.take_out()
        .into_iter()
        .filter_map(|o| match o {
            Out::ClientEvent { target, name, .. } => Some((target, name)),
            Out::Print(p) if p.contains("error") => panic!("{p}"),
            _ => None,
        })
        .collect()
}

#[test]
fn a_wanted_level_reaches_near_teammates_only() {
    let mut rt = start("wantedshare", &[]);
    player(&mut rt, 1, 0.0, 2);
    player(&mut rt, 2, 50.0, 2); // teammate, near
    player(&mut rt, 3, 900.0, 2); // teammate, far
    player(&mut rt, 4, 10.0, 5); // another team, near
    rt.take_out();
    rt.net_event(1, "wantedshare:level", &arg(3));
    assert_eq!(client_events(&mut rt), vec![(2, "wantedshare:raise".to_string())]);
    // Not again within a second; a level out of range is ignored.
    rt.net_event(1, "wantedshare:level", &arg(4));
    rt.net_event(2, "wantedshare:level", &arg(9));
    assert!(client_events(&mut rt).is_empty());
    // wantedshare_everyone: anyone near.
    let mut rt = start("wantedshare", &[("wantedshare_everyone", "true")]);
    player(&mut rt, 1, 0.0, 0);
    player(&mut rt, 4, 10.0, 0);
    rt.take_out();
    rt.net_event(1, "wantedshare:level", &arg(2));
    assert_eq!(client_events(&mut rt), vec![(4, "wantedshare:raise".to_string())]);
}

#[test]
fn a_downed_player_is_revived_by_someone_near_or_gets_up_alone() {
    let mut rt = start("revive", &[]);
    player(&mut rt, 1, 0.0, 0);
    player(&mut rt, 2, 2.0, 0);
    player(&mut rt, 3, 40.0, 0);
    rt.take_out();
    rt.player_died(1, None, 0, Some([0.0; 3]), None);
    rt.tick();
    assert!(rt.replicated_state().iter().any(|(b, k, v)| b == "player:1" && k == "down" && v == &[0xc3]), "down, for every game to see");
    rt.take_out();
    // Too far: nothing. Near: revived.
    rt.net_event(3, "revive:help", &arg(1));
    assert!(client_events(&mut rt).is_empty());
    rt.net_event(2, "revive:help", &arg(1));
    assert_eq!(client_events(&mut rt), vec![(1, "revive:up".to_string())]);
    rt.net_event(2, "revive:help", &arg(1));
    assert!(client_events(&mut rt).is_empty(), "not down any more");
    // revive_auto_seconds: up alone.
    let mut rt = start("revive", &[("revive_auto_seconds", "1")]);
    player(&mut rt, 1, 0.0, 0);
    rt.player_died(1, None, 0, Some([0.0; 3]), None);
    rt.take_out();
    let mut got = Vec::new();
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        rt.tick();
        got.extend(client_events(&mut rt));
    }
    assert_eq!(got, vec![(1, "revive:up".to_string())]);
}

fn chat(rt: &mut Runtime) -> Vec<(i32, String)> {
    rt.take_out()
        .into_iter()
        .filter_map(|o| match o {
            Out::Chat { target, line } => Some((target, line)),
            Out::Print(p) if p.contains("error") => panic!("{p}"),
            _ => None,
        })
        .collect()
}

/// Runs the resource's threads for `ms` (its race loop looks every 200 ms).
fn run(rt: &mut Runtime, ms: u64) -> Vec<(i32, String)> {
    let mut got = Vec::new();
    for _ in 0..ms / 50 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        rt.tick();
        got.extend(chat(rt));
    }
    got
}

#[test]
fn a_race_is_judged_by_the_server_checkpoint_by_checkpoint() {
    let mut rt = start("races", &[("races_countdown", "0")]);
    player(&mut rt, 1, 0.0, 0);
    player(&mut rt, 2, 0.0, 0);
    player(&mut rt, 3, 0.0, 0);
    // Ana records a track of three points along x.
    for x in [50.0, 100.0, 150.0] {
        rt.set_player_pos(1, Some([x, 0.0, 0.0]));
        rt.command("race record docks", 1);
    }
    let said = chat(&mut rt);
    assert!(said.iter().any(|(t, l)| *t == 1 && l.contains("docks: checkpoint 3")), "{said:?}");
    rt.command("race record docks", 2);
    assert!(chat(&mut rt).iter().any(|(t, l)| *t == 2 && l.contains("someone else's track")), "only its maker adds points");
    // Ana and Beto race; Caro joins too, then teleports.
    for id in [1, 2, 3] {
        rt.set_player_pos(id, Some([0.0, 0.0, 0.0]));
        rt.command("race join docks", id);
    }
    rt.command("race start", 2);
    assert!(chat(&mut rt).iter().any(|(t, l)| *t == 2 && l.contains("only the one who opened")));
    rt.command("race start", 1);
    run(&mut rt, 300);
    // A checkpoint out of order does not count: Beto goes to the last one first.
    rt.set_player_pos(2, Some([140.0, 0.0, 0.0]));
    rt.set_player_pos(3, Some([5000.0, 0.0, 0.0]));
    let said = run(&mut rt, 400);
    assert!(said.iter().any(|(t, l)| *t == 3 && l.contains("Out of the race")), "a teleport is out: {said:?}");
    let mut all = said.clone();
    for x in [50.0, 100.0, 150.0] {
        rt.set_player_pos(1, Some([x + 3.0, 0.0, 0.0]));
        all.extend(run(&mut rt, 300));
    }
    rt.set_player_pos(2, Some([120.0, 0.0, 0.0]));
    all.extend(run(&mut rt, 300));
    for x in [50.0, 100.0, 150.0] {
        rt.set_player_pos(2, Some([x, 4.0, 0.0]));
        all.extend(run(&mut rt, 300));
    }
    all.extend(run(&mut rt, 400));
    let results: Vec<&String> = all.iter().filter(|(t, l)| *t == 1 && l.starts_with("race: docks: ")).map(|(_, l)| l).collect();
    assert_eq!(results.len(), 1, "{all:?}");
    let r = results[0];
    let (ana, beto) = (r.find("1. P1").expect(r), r.find("2. P2").expect(r));
    assert!(ana < beto && r.contains("P3 out"), "{r}");
    // The track is kept; the race is over.
    rt.command("race list", 2);
    assert!(chat(&mut rt).iter().any(|(_, l)| l.contains("docks (3 points)")));
}
