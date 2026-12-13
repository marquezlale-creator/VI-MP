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
