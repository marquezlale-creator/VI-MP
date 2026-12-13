//! The server and protocol clients over a simulated network (loss, delay, reordering,
//! duplicates), with no game: what sync v2 promises, checked.

use std::net::SocketAddr;

use vimp_proto::client::Client;
use vimp_proto::sim::{Conditions, SimNet};
use vimp_proto::{rec, read_appearance, appearance, Msg, Pose, ENTITY_VEHICLE, EVENT_JUMP, NODE_APPEARANCE, NODE_IDENTITY, NODE_OUTFIT, NODE_VEHSTATE};
use vimp_server::{Config, Core};

const SERVER: usize = 0;

fn addr(node: usize) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 10_000 + node as u16))
}

/// A server (node 0) and clients (node i + 1), each client with its own clock.
struct World {
    core: Core,
    net: SimNet,
    cl: Vec<Client>,
    skew: Vec<u64>,
    /// A client that has quit: it neither sends nor hears.
    dead: Vec<bool>,
    now: u64,
    /// Datagrams the server sent to the clients.
    to_clients: u64,
    /// Bytes the server sent to the clients.
    bytes_to_clients: u64,
    /// How far one frame goes (10 ms; 1 to see waits under 10 ms).
    step_ms: u64,
}

impl World {
    fn new(cond: Conditions, seed: u64) -> World {
        World::with(Config::default(), cond, seed)
    }

    fn with(cfg: Config, cond: Conditions, seed: u64) -> World {
        World { core: Core::new(cfg), net: SimNet::new(cond, seed), cl: Vec::new(), skew: Vec::new(), dead: Vec::new(), now: 0, to_clients: 0, bytes_to_clients: 0, step_ms: 10 }
    }

    fn add(&mut self, name: &str) -> usize {
        self.cl.push(Client::new(name));
        self.skew.push(1_000_000 * self.cl.len() as u64 + 37);
        self.dead.push(false);
        let i = self.cl.len() - 1;
        // Until welcomed (HELLO is repeated every second: with 30 % loss it may take a few).
        for _ in 0..3000 {
            if self.cl[i].id.is_some() {
                break;
            }
            self.frame();
        }
        assert!(self.cl[i].id.is_some(), "{name} was never welcomed");
        i
    }

    /// A client that says its install's key in HELLO (the server makes its `license:` of it).
    fn add_keyed(&mut self, name: &str, key: &str) -> usize {
        let mut c = Client::new(name);
        c.key = Some(key.to_string());
        self.cl.push(c);
        self.skew.push(1_000_000 * self.cl.len() as u64 + 37);
        self.dead.push(false);
        let i = self.cl.len() - 1;
        for _ in 0..3000 {
            if self.cl[i].id.is_some() {
                break;
            }
            self.frame();
        }
        assert!(self.cl[i].id.is_some(), "{name} was never welcomed");
        i
    }

    fn local(&self, i: usize) -> u64 {
        self.now + self.skew[i]
    }

    fn id(&self, i: usize) -> u16 {
        self.cl[i].id.expect("welcomed")
    }

    /// 10 ms of everything: arrivals, the server's tick every 50 ms, the clients' frames.
    fn frame(&mut self) {
        let now = self.now;
        for (from, to, b) in self.net.deliver(now) {
            if to == SERVER {
                self.core.on_datagram(addr(from), &b, now);
            } else if !self.dead[to - 1] {
                let l = self.local(to - 1);
                self.cl[to - 1].on_datagram(&b, l);
            }
        }
        self.core.poll(now);
        if now % 50 == 0 {
            self.core.step(now);
        }
        for (a, b) in self.core.take_out() {
            self.to_clients += 1;
            self.bytes_to_clients += b.len() as u64;
            self.net.send(now, SERVER, (a.port() - 10_000) as usize, b);
        }
        for i in 0..self.cl.len() {
            if self.dead[i] {
                continue;
            }
            let l = self.local(i);
            for b in self.cl[i].tick(l) {
                self.net.send(now, i + 1, SERVER, b);
            }
        }
        self.now += self.step_ms;
    }

    /// `ms` of frames; `f` runs before each one.
    fn run(&mut self, ms: u64, mut f: impl FnMut(&mut World)) {
        let end = self.now + ms;
        while self.now < end {
            f(self);
            self.frame();
        }
    }

    /// Client `i` sends its player's pose at 20 Hz.
    fn walk(&mut self, i: usize, pose: Pose) {
        if self.now % 50 == 0 && self.cl[i].id.is_some() {
            let (id, l) = (self.id(i), self.local(i));
            self.cl[i].send_move(id, pose, l);
        }
    }
}

fn at(x: f32) -> Pose {
    Pose { pos: [x, 0.0, 0.0], ..Pose::default() }
}

#[test]
fn an_old_client_is_told_to_update() {
    let mut core = Core::new(Config::default());
    // A v1 HELLO: version 1, name, u64 model.
    let v1 = [b'V', b'M', 1, 1, 0, 1, b'a', 0, 0, 0, 0, 0, 0, 0, 0];
    core.on_datagram(addr(1), &v1, 0);
    let out = core.take_out();
    match Msg::decode(&out[0].1) {
        Some(Msg::Refuse { reason }) => assert!(reason.contains("protocol 1"), "{reason}"),
        m => panic!("{m:?}"),
    }
    assert!(core.player_names().is_empty());
}

#[test]
fn a_password_server_lets_in_only_who_knows_it() {
    let mut core = Core::new(Config { password: Some("hunter2".into()), ..Config::default() });
    let refused = |core: &mut Core, b: &[u8], from: usize| {
        core.on_datagram(addr(from), b, 0);
        match core.take_out().first().and_then(|o| Msg::decode(&o.1)) {
            Some(Msg::Refuse { reason }) => reason,
            m => panic!("{m:?}"),
        }
    };
    let plain = Msg::Hello { version: vimp_proto::VERSION, name: "Ana".into() }.encode();
    assert!(refused(&mut core, &plain, 1).contains("needs a password"));
    assert!(refused(&mut core, &Msg::hello_with_password("Ana", "", "nope"), 1).contains("wrong password"));
    assert!(core.player_names().is_empty());
    // The server list sees the lock.
    core.on_datagram(addr(2), &vimp_proto::info_request(1), 0);
    let info = vimp_proto::ServerInfo::decode(&core.take_out()[0].1).unwrap();
    assert!(info.locked);
    core.on_datagram(addr(1), &Msg::hello_with_password("Ana", "0123456789abcdef0123", "hunter2"), 0);
    assert!(matches!(Msg::decode(&core.take_out()[0].1), Some(Msg::Welcome { .. })));
    assert_eq!(core.player_names().len(), 1);
}

#[test]
fn tick_rate_and_range_stay_within_limits_and_welcome_says_the_rate() {
    let mut c = Config::default();
    assert_eq!((c.tick_hz, c.range_in, c.range_out), (20, 300.0, 350.0));
    assert_eq!(c.set_tick_hz(5), vimp_proto::MIN_TICK_HZ);
    assert_eq!(c.set_tick_hz(120), vimp_proto::MAX_TICK_HZ);
    assert_eq!(c.set_range(20.0), vimp_proto::MIN_RANGE);
    assert_eq!(c.set_range(600.0), 600.0);
    assert_eq!(c.range_out, 650.0);
    c.set_tick_hz(30);
    let mut core = Core::new(c);
    core.on_datagram(addr(1), &Msg::Hello { version: vimp_proto::VERSION, name: "Ana".into() }.encode(), 0);
    match Msg::decode(&core.take_out()[0].1) {
        Some(Msg::Welcome { tick_hz, .. }) => assert_eq!(tick_hz, 30),
        m => panic!("{m:?}"),
    }
}

#[test]
fn the_shared_clock_is_known_within_a_few_ms() {
    let mut w = World::new(Conditions::bad(0.10), 3);
    let a = w.add("Ana");
    w.run(3000, |_| {});
    let est = w.cl[a].server_now(w.local(a)).unwrap();
    let err = (est as i64 - w.now as i64).abs();
    // Delay 40 ms plus up to 80 ms of jitter each way: the quickest exchange is nearly symmetric.
    assert!(err <= 45, "clock off by {err} ms");
}

#[test]
fn a_late_joiner_gets_the_name_and_model_with_30_percent_loss() {
    for seed in 1..=5 {
        let mut w = World::new(Conditions::bad(0.30), seed);
        let a = w.add("Ana");
        w.run(2000, |w| w.walk(a, at(1.0)));
        let ida = w.id(a);
        w.cl[a].set_node(ida, NODE_APPEARANCE, appearance(0xFBF1_DAE4_1545_B75D, 42));
        w.run(5000, |w| w.walk(a, at(1.0)));
        let b = w.add("Beto");
        w.run(5000, |w| w.walk(a, at(1.0)));
        let r = w.cl[b].remotes.get(&ida).unwrap_or_else(|| panic!("seed {seed}: B does not know A"));
        assert_eq!(r.nodes[&NODE_IDENTITY].1, b"Ana".to_vec());
        assert_eq!(read_appearance(&r.nodes[&NODE_APPEARANCE].1), Some((0xFBF1_DAE4_1545_B75D, 42)));
        assert!(!r.timeline.is_empty());
    }
}

#[test]
fn a_vehicles_state_node_reaches_whoever_joins_later() {
    let mut w = World::new(Conditions::bad(0.10), 7);
    let a = w.add("A");
    w.cl[a].claim(1, ENTITY_VEHICLE);
    w.run(2000, |w| w.walk(a, at(0.0)));
    let car = w.cl[a].mine[&1];
    let first = vec![0u8, 0, 0, 0, 250, 250, 0, 1, 0, 0, 0];
    let newest = vec![1u8, 0, 2, 0, 200, 250, 1, 0x34, 0x12, 0xFE, 0xCA];
    w.cl[a].set_node(car, NODE_VEHSTATE, first);
    w.run(500, |w| w.walk(a, at(0.0)));
    w.cl[a].set_node(car, NODE_VEHSTATE, newest.clone());
    let t = w.local(a);
    w.cl[a].send_vehicle_move(car, at(1.0), t);
    w.run(1000, |w| w.walk(a, at(0.0)));
    let b = w.add("B");
    w.run(3000, |w| {
        w.walk(a, at(0.0));
        w.walk(b, at(5.0));
    });
    assert_eq!(w.cl[b].remotes[&car].nodes[&NODE_VEHSTATE].1, newest);
}

#[test]
fn a_players_outfit_parts_reach_whoever_joins_later() {
    // A list of 30 items goes in two parts (nodes 9 and 10); a later one of 5 in one part, whose fold tells the
    // receiver the stored second part is stale. Every part is kept as any node.
    let part = |parts: u8, total: u8, fold: u32, items: std::ops::Range<u32>| {
        let mut d = vec![1u8, parts, total, 0];
        d.extend_from_slice(&fold.to_le_bytes());
        for i in items {
            d.extend_from_slice(&(0x1000_0000 + i).to_le_bytes());
            d.extend_from_slice(&(i % 3).to_le_bytes());
        }
        d
    };
    let mut w = World::new(Conditions::bad(0.10), 11);
    let a = w.add("A");
    w.run(2000, |w| w.walk(a, at(0.0)));
    let ida = w.id(a);
    let (p0, p1) = (part(2, 30, 0xAAAA_0001, 0..24), part(2, 30, 0xAAAA_0001, 24..30));
    assert!(p0.len() <= 200 && p1.len() == 8 + 6 * 8);
    w.cl[a].set_node(ida, NODE_OUTFIT, p0.clone());
    w.cl[a].set_node(ida, NODE_OUTFIT + 1, p1.clone());
    let b = w.add("B");
    w.run(3000, |w| {
        w.walk(a, at(0.0));
        w.walk(b, at(5.0));
    });
    assert_eq!(w.cl[b].remotes[&ida].nodes[&NODE_OUTFIT].1, p0);
    assert_eq!(w.cl[b].remotes[&ida].nodes[&(NODE_OUTFIT + 1)].1, p1);
    let newer = part(1, 5, 0xBBBB_0002, 0..5);
    w.cl[a].set_node(ida, NODE_OUTFIT, newer.clone());
    w.run(1000, |w| {
        w.walk(a, at(0.0));
        w.walk(b, at(5.0));
    });
    assert_eq!(w.cl[b].remotes[&ida].nodes[&NODE_OUTFIT].1, newer, "B is told the change");
    let c = w.add("C");
    w.run(3000, |w| {
        w.walk(a, at(0.0));
        w.walk(b, at(5.0));
        w.walk(c, at(-5.0));
    });
    assert_eq!(w.cl[c].remotes[&ida].nodes[&NODE_OUTFIT].1, newer, "C, who joined later, gets the newest first part");
    assert_eq!(w.cl[c].remotes[&ida].nodes[&(NODE_OUTFIT + 1)].1, p1, "and the stale second part, which its fold sets apart");
}

#[test]
fn the_newest_node_wins_whatever_is_lost_or_reordered() {
    for seed in 1..=5 {
        let mut w = World::new(Conditions::bad(0.30), seed);
        let (a, b) = (w.add("Ana"), w.add("Beto"));
        w.run(2000, |w| w.walk(a, at(0.0)));
        let ida = w.id(a);
        let mut n = 0u64;
        w.run(3000, |w| {
            w.walk(a, at(0.0));
            if w.now % 120 == 0 && n < 20 {
                n += 1;
                w.cl[a].set_node(ida, NODE_APPEARANCE, appearance(n, 0));
            }
        });
        w.run(5000, |w| w.walk(a, at(0.0)));
        let got = read_appearance(&w.cl[b].remotes[&ida].nodes[&NODE_APPEARANCE].1);
        assert_eq!(got, Some((20, 0)), "seed {seed}");
    }
}

#[test]
fn events_arrive_once_in_order_and_on_time_with_30_percent_loss() {
    for seed in 1..=5 {
        let mut w = World::new(Conditions::bad(0.30), seed);
        let (a, b) = (w.add("Ana"), w.add("Beto"));
        w.run(3000, |w| w.walk(a, at(0.0)));
        let ida = w.id(a);
        let mut sent = Vec::new();
        w.run(5000, |w| {
            w.walk(a, at(0.0));
            if w.now % 100 == 0 && sent.len() < 50 {
                let i = sent.len() as u8 + 1;
                let l = w.local(a);
                w.cl[a].event(ida, EVENT_JUMP, vec![i], l);
                sent.push((i, w.now));
            }
        });
        w.run(8000, |w| w.walk(a, at(0.0)));
        let got: Vec<(u8, u32)> = w.cl[b].events.iter().map(|e| (e.3[0], e.1)).collect();
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), (1..=50).collect::<Vec<u8>>(), "seed {seed}");
        // Each event carries when it happened on the shared clock, however late it arrived.
        for ((_, t), (_, real)) in got.iter().zip(&sent) {
            assert!((*t as i64 - *real as i64).abs() <= 45, "seed {seed}: event at {t}, happened at {real}");
        }
    }
}

#[test]
fn range_decides_who_is_known() {
    let mut w = World::new(Conditions::bad(0.10), 9);
    let (a, b) = (w.add("Ana"), w.add("Beto"));
    let walk_both = |xa: f32| move |w: &mut World| {
        w.walk(a, at(xa));
        w.walk(b, at(1000.0));
    };
    w.run(3000, walk_both(0.0));
    let ida = w.id(a);
    assert!(!w.cl[b].remotes.contains_key(&ida), "1000 m apart");
    w.run(3000, walk_both(900.0));
    assert!(w.cl[b].remotes.contains_key(&ida), "100 m apart");
    assert_eq!(w.cl[b].remotes[&ida].nodes[&NODE_IDENTITY].1, b"Ana".to_vec());
    w.run(3000, walk_both(5000.0));
    assert!(!w.cl[b].remotes.contains_key(&ida), "4 km apart");
}

#[test]
fn a_claimed_vehicle_is_shared_and_goes_with_its_owner() {
    let mut w = World::new(Conditions::bad(0.30), 5);
    let (a, b) = (w.add("Ana"), w.add("Beto"));
    w.run(2000, |w| w.walk(a, at(0.0)));
    w.cl[a].claim(7, ENTITY_VEHICLE);
    w.run(3000, |w| w.walk(a, at(0.0)));
    let car = *w.cl[a].mine.get(&7).expect("A got a network id for its car");
    w.run(3000, |w| {
        w.walk(a, at(0.0));
        if w.now % 50 == 0 {
            let l = w.local(a);
            w.cl[a].send_move(car, at(3.0), l);
        }
    });
    let ida = w.id(a);
    let r = &w.cl[b].remotes[&car];
    assert_eq!((r.owner, r.kind), (ida, ENTITY_VEHICLE));
    // A leaves: both A and the car go. (BYE is not resent: with 30 % loss, 3 of them all went missing 1 time in 37,
    // and which ones depends on every datagram before; 8 make that about 1 in 15,000.)
    for _ in 0..8 {
        let bye = w.cl[a].bye();
        w.net.send(w.now, a + 1, SERVER, bye);
    }
    w.dead[a] = true;
    w.run(5000, |_| {});
    assert!(w.cl[b].remotes.is_empty(), "{:?}", w.cl[b].remotes.keys().collect::<Vec<_>>());
}

/// How old, on average, the newest pose of A that B holds is, and how long A's events take to reach B (sender's
/// clock to B's), over an internet-like network (25 ms each way, up to 20 ms of jitter, `loss`).
fn freshness(instant: bool, loss: f64, seed: u64) -> (f64, f64) {
    let cond = Conditions { loss, duplicate: 0.0, delay_ms: 25, jitter_ms: 20 };
    let mut w = World::new(cond, seed);
    w.core.cfg.relay_instant = instant;
    let (a, b) = (w.add("Ana"), w.add("Beto"));
    w.run(3000, |w| w.walk(a, at(0.0)));
    let ida = w.id(a);
    let (mut age, mut n, mut ev, mut m, mut seen) = (0u64, 0u64, 0u64, 0u64, w.cl[b].events.len());
    w.run(20_000, |w| {
        w.walk(a, at(0.0));
        if w.now % 170 == 0 {
            let l = w.local(a);
            w.cl[a].event(ida, EVENT_SHOOT, vec![0; 12], l);
        }
        let Some(st) = w.cl[b].server_now(w.local(b)) else { return };
        if let Some(last) = w.cl[b].remotes.get(&ida).and_then(|r| r.timeline.last_t()) {
            age += st.wrapping_sub(last) as u64;
            n += 1;
        }
        for e in &w.cl[b].events[seen..] {
            ev += st.wrapping_sub(e.1) as u64;
            m += 1;
        }
        seen = w.cl[b].events.len();
    });
    (age as f64 / n.max(1) as f64, ev as f64 / m.max(1) as f64)
}

#[test]
fn instant_relay_gets_poses_and_events_there_sooner() {
    let (tick_pose, tick_ev) = freshness(false, 0.0, 11);
    let (inst_pose, inst_ev) = freshness(true, 0.0, 11);
    // With loss, three runs averaged: one run's lost datagrams swing an event's delay a lot.
    let avg = |instant: bool| {
        let r: Vec<(f64, f64)> = [12, 13, 14].iter().map(|&s| freshness(instant, 0.05, s)).collect();
        (r.iter().map(|x| x.0).sum::<f64>() / 3.0, r.iter().map(|x| x.1).sum::<f64>() / 3.0)
    };
    let (tick_pose_l, tick_ev_l) = avg(false);
    let (inst_pose_l, inst_ev_l) = avg(true);
    eprintln!(
        "newest pose age / event delay, ms: tick {tick_pose:.0} / {tick_ev:.0}, instant {inst_pose:.0} / {inst_ev:.0}; \
         with 5 % loss: tick {tick_pose_l:.0} / {tick_ev_l:.0}, instant {inst_pose_l:.0} / {inst_ev_l:.0}"
    );
    // The sim sends its poses on the tick's own 50 ms grid, so a pose waits less for the tick here than in a game.
    assert!(inst_pose + 8.0 < tick_pose, "poses: instant {inst_pose:.0} ms, tick {tick_pose:.0} ms");
    assert!(inst_ev + 15.0 < tick_ev, "events: instant {inst_ev:.0} ms, tick {tick_ev:.0} ms");
    // Averaged over three runs the gap is ~20-30 ms (one lucky run showed more): resends dominate with loss.
    assert!(inst_ev_l + 15.0 < tick_ev_l, "events with loss: instant {inst_ev_l:.0} ms, tick {tick_ev_l:.0} ms");
}

/// `n` players walking near each other, each sending at 20 Hz on its own 10 ms slot: datagrams a second each client
/// gets from the server, and how old the newest pose of player 0 is at player 1.
/// The same, averaged over three runs of the simulated network (one run's jitter can swing the ages by ~10 ms).
fn crowd(n: usize, instant: bool, batch_ms: u64) -> (f64, f64) {
    let runs: Vec<(f64, f64)> = [21, 22, 23].iter().map(|&seed| crowd_run(n, instant, batch_ms, seed)).collect();
    (runs.iter().map(|r| r.0).sum::<f64>() / 3.0, runs.iter().map(|r| r.1).sum::<f64>() / 3.0)
}

fn crowd_run(n: usize, instant: bool, batch_ms: u64, seed: u64) -> (f64, f64) {
    let cond = Conditions { loss: 0.0, duplicate: 0.0, delay_ms: 25, jitter_ms: 20 };
    let mut w = World::new(cond, seed);
    w.step_ms = 1;
    w.core.cfg.relay_instant = instant;
    w.core.cfg.relay_batch_ms = batch_ms;
    let ids: Vec<usize> = (0..n).map(|i| w.add(&format!("P{i}"))).collect();
    let send = |w: &mut World| {
        for &i in &ids {
            if w.now % 50 == (i as u64 * 7) % 50 && w.cl[i].id.is_some() {
                let (id, l) = (w.id(i), w.local(i));
                w.cl[i].send_move(id, at(i as f32 * 2.0), l);
            }
        }
    };
    w.run(3000, send);
    let id0 = w.id(ids[0]);
    let start = w.to_clients;
    let (mut age, mut k) = (0u64, 0u64);
    w.run(10_000, |w| {
        send(w);
        let Some(st) = w.cl[ids[1]].server_now(w.local(ids[1])) else { return };
        if let Some(last) = w.cl[ids[1]].remotes.get(&id0).and_then(|r| r.timeline.last_t()) {
            age += st.wrapping_sub(last) as u64;
            k += 1;
        }
    });
    ((w.to_clients - start) as f64 / 10.0 / n as f64, age as f64 / k.max(1) as f64)
}

#[test]
fn a_crowd_gets_its_poses_soon_in_few_datagrams() {
    let n = 32;
    let (tick_pkts, tick_age) = crowd(n, false, 10);
    let (each_pkts, each_age) = crowd(n, true, 0);
    let (batch_pkts, batch_age) = crowd(n, true, 10);
    eprintln!(
        "{n} players, datagrams a second per client / newest pose age: tick {tick_pkts:.0} / {tick_age:.0} ms, \
         instant each {each_pkts:.0} / {each_age:.0} ms, instant batched 10 ms {batch_pkts:.0} / {batch_age:.0} ms"
    );
    assert!(each_pkts > 400.0, "instant, one per pose: {each_pkts:.0} a second");
    // ~100 batches and the tick's 20 snapshots (empty when every pose already went: they keep the line alive).
    assert!(batch_pkts <= 125.0, "batched: {batch_pkts:.0} a second");
    assert!(batch_age + 5.0 < tick_age, "batched {batch_age:.0} ms vs tick {tick_age:.0} ms");
    // A few players: poses seldom come within 10 ms of each other for one client, so they hardly wait (~1 ms).
    let (few_each_pkts, few_each) = crowd(3, true, 0);
    let (few_batch_pkts, few_batch) = crowd(3, true, 10);
    eprintln!("3 players: each {few_each_pkts:.0}/s {few_each:.1} ms, batched {few_batch_pkts:.0}/s {few_batch:.1} ms");
    assert!(few_batch <= few_each + 3.0, "3 players: batched {few_batch:.1} ms vs each {few_each:.1} ms");
}

/// 40 players spread over 400 m (a crowd of many where each sees all): bytes a second to each client, and how old
/// (ms) the nearest other player's newest pose is for one of them, with `crowd_near` (0: off).
fn spread_crowd(crowd_near: usize) -> (f64, f64) {
    let cond = Conditions { loss: 0.0, duplicate: 0.0, delay_ms: 25, jitter_ms: 10 };
    let mut cfg = Config { crowd_near, max: 64, ..Config::default() };
    cfg.set_range(500.0);
    let mut w = World::with(cfg, cond, 33);
    w.step_ms = 1;
    let n = 40;
    let ids: Vec<usize> = (0..n).map(|i| w.add(&format!("P{i}"))).collect();
    let x = |i: usize| i as f32 * 10.0;
    let send = |w: &mut World| {
        for &i in &ids {
            if w.now % 50 == (i as u64 * 7) % 50 && w.cl[i].id.is_some() {
                let (id, l) = (w.id(i), w.local(i));
                w.cl[i].send_move(id, at(x(i)), l);
            }
        }
    };
    w.run(3000, send);
    let near = w.id(ids[1]);
    let (start, mut age, mut k) = (w.bytes_to_clients, 0u64, 0u64);
    w.run(5000, |w| {
        send(w);
        let Some(st) = w.cl[ids[0]].server_now(w.local(ids[0])) else { return };
        if let Some(last) = w.cl[ids[0]].remotes.get(&near).and_then(|r| r.timeline.last_t()) {
            age += st.wrapping_sub(last) as u64;
            k += 1;
        }
    });
    assert!(ids.iter().all(|&i| w.cl[i].remotes.len() >= n - 1), "everyone still sees everyone");
    ((w.bytes_to_clients - start) as f64 / 5.0 / n as f64, age as f64 / k.max(1) as f64)
}

#[test]
fn in_a_crowd_far_players_cost_less_and_near_ones_stay_as_fresh() {
    let (off_bytes, off_age) = spread_crowd(0);
    let (on_bytes, on_age) = spread_crowd(20);
    eprintln!("40 players over 400 m: {off_bytes:.0} B/s per client, nearest {off_age:.0} ms old; with the crowd rate {on_bytes:.0} B/s, {on_age:.0} ms");
    // The 19 farthest go at 10 a second instead of 20: about a fifth less in all.
    assert!(on_bytes < off_bytes * 0.85, "crowd rate {on_bytes:.0} B/s vs {off_bytes:.0} B/s");
    assert!(on_age <= off_age + 5.0, "the nearest stays as fresh: {on_age:.0} ms vs {off_age:.0} ms");
}

#[test]
fn the_crowd_tier_ranks_by_distance_with_a_margin() {
    use std::collections::HashSet;
    use vimp_server::{crowd_tier, CROWD_HYSTERESIS, CROWD_NEAR_M};
    let far = |i: u16| (i, (CROWD_NEAR_M + 10.0 + i as f32).powi(2));
    let kept: Vec<(u16, f32)> = (1..=30).map(far).collect();
    assert!(crowd_tier(&kept[..20], &HashSet::new(), 20).is_empty(), "20 or fewer: none");
    assert!(crowd_tier(&kept, &HashSet::new(), 0).is_empty(), "off");
    let fresh = crowd_tier(&kept, &HashSet::new(), 20);
    assert_eq!(fresh.len(), 30 - 20 - CROWD_HYSTERESIS, "new ones join only past the margin");
    let was: HashSet<u16> = (21..=30).collect();
    assert_eq!(crowd_tier(&kept, &was, 20), was, "those already slow stay slow past the cut");
    // Near ones (within CROWD_NEAR_M) are never slowed, whatever their rank.
    let close: Vec<(u16, f32)> = (1..=40).map(|i| (i, (i as f32).powi(2))).collect();
    assert!(crowd_tier(&close, &HashSet::new(), 20).is_empty());
}

/// A real recording (Larp 1, walking, running, a car) through the server, as B would draw it
/// `delay` ms behind the shared clock: how far from where A really was.
fn replay(loss: f64, seed: u64, delay: u32) -> (f32, f32) {
    let (rows, _) = rec::parse(include_str!("../../testdata/rec-larp1.csv"));
    let mut w = World::new(Conditions::bad(loss), seed);
    let (a, b) = (w.add("Ana"), w.add("Beto"));
    w.run(2000, |w| w.walk(a, rows[0].1));
    let ida = w.id(a);
    let start = w.now;
    let len = rows.last().unwrap().0;
    let mut errs = Vec::new();
    w.run(len, |w| {
        let t = w.now - start;
        w.walk(a, rec::at(&rows, t));
        // B draws a frame every 10 ms once A's pose timeline is going.
        let Some(r) = w.cl[b].remotes.get(&ida) else { return };
        let Some(st) = w.cl[b].server_now(w.local(b)) else { return };
        let show = st.wrapping_sub(delay);
        let (Some(p), true) = (r.timeline.at(show), (show as u64) > start + 500) else { return };
        let truth = rec::at(&rows, show as u64 - start);
        errs.push(p.dist2(&truth).sqrt());
    });
    errs.sort_by(f32::total_cmp);
    let avg = errs.iter().sum::<f32>() / errs.len() as f32;
    let p95 = errs[errs.len() * 95 / 100];
    println!("replay loss {loss} seed {seed} delay {delay} ms: {} frames, avg {avg:.3} m, p95 {p95:.3} m", errs.len());
    (avg, p95)
}

#[test]
fn a_recording_replays_closely_with_10_percent_loss() {
    for seed in 1..=3 {
        let (avg, p95) = replay(0.10, seed, 150);
        assert!(avg < 0.05 && p95 < 0.20, "avg {avg}, p95 {p95}");
    }
}

#[test]
fn a_recording_replays_closely_with_30_percent_loss() {
    for seed in 1..=3 {
        let (avg, p95) = replay(0.30, seed, 150);
        assert!(avg < 0.08 && p95 < 0.30, "avg {avg}, p95 {p95}");
    }
}

/// A game does not send its pose in step with the server's tick: frames come when they come (60 or 45 fps, a
/// stall), so two MOVEs sometimes land between two ticks and none before the next. The server used to forward
/// only the newest pose it held at each tick: the one before it was lost on a perfect network, and the others drew
/// a gap of 100 ms there. Every pose that arrives must reach the others.
#[test]
fn every_pose_reaches_the_others_whatever_the_senders_rhythm() {
    let mut w = World::new(Conditions::PERFECT, 3);
    let (a, b) = (w.add("Ana"), w.add("Beto"));
    w.run(1000, |w| w.walk(a, at(0.0)));
    let ida = w.id(a);
    // 40 poses at 40 ms (a game sending a little faster than the tick), then at 30/60 ms (frames of uneven length).
    let mut sent = 0u32;
    let mut next = w.now + 10;
    let gaps = [40u64, 40, 30, 60, 40, 30, 60, 40];
    w.run(2400, |w| {
        if w.now >= next && sent < 50 {
            let l = w.local(a);
            w.cl[a].send_move(ida, at(sent as f32), l);
            next = w.now + gaps[sent as usize % gaps.len()];
            sent += 1;
        }
    });
    assert_eq!(sent, 50);
    let r = &w.cl[b].remotes[&ida];
    // The 1000 ms of standing before (at most 20 poses) are in the timeline too; it keeps 64.
    let moving = (0..r.timeline.len()).filter(|&i| r.timeline.nth(i).is_some_and(|(_, p)| p.pos[0] > 0.5)).count();
    assert_eq!(moving, 49, "poses that moved (all but the first, at x 0) seen by B");
}

// ---- stage 2: vehicles, weapons, health --------------------------------------------------------

use vimp_proto::{
    health, read_health, read_shot, read_vehicle, read_weapon, shot, vehicle, weapon, ENTITY_PLAYER, EVENT_ENTER_VEHICLE,
    EVENT_LEAVE_VEHICLE, EVENT_SHOOT, NODE_HEALTH, NODE_VEHICLE, NODE_WEAPON,
};

/// A ride, with 30 % loss: A gets in its own car and drives; B, coming later, sees the car (A's),
/// A in its driver's seat and A's getting in; B gets in as a passenger of A's car, and A sees B
/// in its own car's seat 0; A gets out.
#[test]
fn a_ride_in_someone_elses_car() {
    for seed in 1..=3 {
        let mut w = World::new(Conditions::bad(0.30), seed);
        let a = w.add("Ana");
        let ida = w.id(a);
        w.run(1000, |w| w.walk(a, at(0.0)));
        w.cl[a].claim(1, ENTITY_VEHICLE);
        w.run(3000, |w| w.walk(a, at(0.0)));
        let car = w.cl[a].mine[&1];
        w.cl[a].set_node(car, NODE_APPEARANCE, appearance(0xCA4, 0));
        let l = w.local(a);
        w.cl[a].event(ida, EVENT_ENTER_VEHICLE, vehicle(car, -1), l);
        w.cl[a].set_node(ida, NODE_VEHICLE, vehicle(car, -1));
        let drive = |w: &mut World| {
            if w.now % 50 == 0 {
                let x = (w.now as f32) / 1000.0;
                let l = w.local(0);
                let pose = Pose { pos: [x, 0.0, 0.0], vel: [1.0, 0.0, 0.0], rot: [3.0, -1.0], ..Pose::default() };
                w.cl[0].send_move(car, pose, l);
                w.walk(0, pose);
            }
        };
        w.run(2000, drive);
        let b = w.add("Beto");
        w.run(4000, |w| {
            drive(w);
            w.walk(b, at(5.0));
        });
        let rc = w.cl[b].remotes.get(&car).unwrap_or_else(|| panic!("seed {seed}: B does not see the car"));
        assert_eq!((rc.owner, rc.kind), (ida, ENTITY_VEHICLE));
        assert_eq!(read_appearance(&rc.nodes[&NODE_APPEARANCE].1), Some((0xCA4, 0)));
        let last = rc.timeline.at(rc.timeline.last_t().unwrap()).unwrap();
        assert!(last.rot == [3.0, -1.0], "pitch and roll travel: {:?}", last.rot);
        let ra = &w.cl[b].remotes[&ida];
        assert_eq!(ra.kind, ENTITY_PLAYER);
        assert_eq!(read_vehicle(&ra.nodes[&NODE_VEHICLE].1), Some((car, -1)), "B knows A drives the car");
        // B joined after A got in: the event is gone, the node is what tells it.
        assert!(w.cl[b].events.is_empty());

        // B gets in as a passenger of A's car.
        let (idb, lb) = (w.id(b), w.local(b));
        w.cl[b].event(idb, EVENT_ENTER_VEHICLE, vehicle(car, 0), lb);
        w.cl[b].set_node(idb, NODE_VEHICLE, vehicle(car, 0));
        w.run(4000, |w| {
            drive(w);
            w.walk(b, at(5.0));
        });
        let rb = &w.cl[a].remotes[&idb];
        assert_eq!(read_vehicle(&rb.nodes[&NODE_VEHICLE].1), Some((car, 0)), "A sees B in its own car's seat 0");
        assert!(w.cl[a].events.iter().any(|e| e.0 == idb && e.2 == EVENT_ENTER_VEHICLE && read_vehicle(&e.3) == Some((car, 0))));

        // A gets out.
        let l = w.local(a);
        w.cl[a].event(ida, EVENT_LEAVE_VEHICLE, car.to_le_bytes().to_vec(), l);
        w.cl[a].set_node(ida, NODE_VEHICLE, vehicle(0, 0));
        w.run(4000, |w| {
            w.walk(0, at(2.0));
            w.walk(b, at(5.0));
        });
        assert_eq!(read_vehicle(&w.cl[b].remotes[&ida].nodes[&NODE_VEHICLE].1), Some((0, 0)));
        assert!(w.cl[b].events.iter().any(|e| e.0 == ida && e.2 == EVENT_LEAVE_VEHICLE));
        // The car stays A's and stays known while A keeps it.
        assert!(w.cl[b].remotes.contains_key(&car));
    }
}

#[test]
fn only_the_owner_moves_a_car() {
    let mut w = World::new(Conditions::PERFECT, 1);
    let (a, b) = (w.add("Ana"), w.add("Beto"));
    w.cl[a].claim(1, ENTITY_VEHICLE);
    w.run(1000, |w| w.walk(a, at(0.0)));
    let car = w.cl[a].mine[&1];
    w.run(1000, |w| {
        w.walk(a, at(0.0));
        if w.now % 50 == 0 {
            let l = w.local(0);
            w.cl[0].send_move(car, at(10.0), l);
            // B tries to move A's car, and to change its model.
            let l = w.local(1);
            w.cl[1].send_move(car, at(999.0), l);
        }
    });
    w.cl[b].set_node(car, NODE_APPEARANCE, appearance(666, 0));
    w.run(2000, |w| w.walk(a, at(0.0)));
    let r = &w.cl[b].remotes[&car];
    let p = r.timeline.at(r.timeline.last_t().unwrap()).unwrap();
    assert_eq!(p.pos[0], 10.0);
    assert!(!r.nodes.contains_key(&NODE_APPEARANCE));
}

/// Weapon in hand, aiming, shots (shown, nothing is hit) and health, with 30 % loss; a player who
/// comes later gets the weapon and health as they are.
#[test]
fn weapon_shots_and_health() {
    for seed in 1..=3 {
        let mut w = World::new(Conditions::bad(0.30), seed);
        let (a, b) = (w.add("Ana"), w.add("Beto"));
        let ida = w.id(a);
        w.run(1000, |w| w.walk(a, at(0.0)));
        const PISTOL: u64 = 0x1B06_D571_AAAA_0001;
        w.cl[a].set_node(ida, NODE_WEAPON, weapon(PISTOL, true));
        let mut fired = Vec::new();
        w.run(3000, |w| {
            w.walk(a, at(0.0));
            if w.now % 150 == 0 && fired.len() < 12 {
                let target = [fired.len() as f32, 20.0, 1.0];
                let l = w.local(a);
                w.cl[a].event(ida, EVENT_SHOOT, shot(target), l);
                fired.push(target);
            }
        });
        for hp in [200i16, 150, 90, 0] {
            w.cl[a].set_node(ida, NODE_HEALTH, health(hp, hp == 0));
            w.run(100, |w| w.walk(a, at(0.0)));
        }
        w.run(5000, |w| w.walk(a, at(0.0)));
        let shots: Vec<[f32; 3]> =
            w.cl[b].events.iter().filter(|e| e.0 == ida && e.2 == EVENT_SHOOT).filter_map(|e| read_shot(&e.3)).collect();
        assert_eq!(shots, fired, "seed {seed}: every shot, once, in order");
        let r = &w.cl[b].remotes[&ida];
        assert_eq!(read_weapon(&r.nodes[&NODE_WEAPON].1), Some((PISTOL, true)));
        assert_eq!(read_health(&r.nodes[&NODE_HEALTH].1), Some((0, true)), "seed {seed}: the newest health");
        // A late joiner gets them as they are now.
        let c = w.add("Ceci");
        w.run(4000, |w| w.walk(a, at(0.0)));
        let r = &w.cl[c].remotes[&ida];
        assert_eq!(read_weapon(&r.nodes[&NODE_WEAPON].1), Some((PISTOL, true)));
        assert_eq!(read_health(&r.nodes[&NODE_HEALTH].1), Some((0, true)));
    }
}

/// Animation sync, with 30 % loss: a player's MOTION node (getting into a car), its car's CONTROLS node and its
/// MELEE events reach the others as they were sent (the server passes node and event kinds it does not know as
/// they are, so a 0.2.x server does the same); a player who comes later gets the newest MOTION and CONTROLS.
#[test]
fn motion_controls_and_melee_reach_the_others() {
    use vimp_proto::{controls, melee, motion, read_controls, read_melee, read_motion, EVENT_MELEE, MB_ENTERING, MOTION_RUN,
        MOTION_VEHICLE, NODE_CONTROLS, NODE_MOTION};
    for seed in 1..=3 {
        let mut w = World::new(Conditions::bad(0.30), seed);
        let (a, b) = (w.add("Ana"), w.add("Beto"));
        let (ida, idb) = (w.id(a), w.id(b));
        w.run(1000, |w| w.walk(a, at(0.0)));
        w.cl[a].set_node(ida, NODE_MOTION, motion(MOTION_RUN, MB_ENTERING, 42, -1));
        let l = w.local(a);
        w.cl[a].event(ida, EVENT_MELEE, melee(1, idb, 7, [1.0, 2.0, 3.0]), l);
        w.run(2000, |w| w.walk(a, at(0.0)));
        let l = w.local(a);
        w.cl[a].event(ida, EVENT_MELEE, melee(0, idb, 7, [1.0, 2.0, 3.0]), l);
        w.cl[a].set_node(ida, NODE_MOTION, motion(MOTION_VEHICLE, 0, 0, 0));
        w.run(3000, |w| w.walk(a, at(0.0)));
        let r = &w.cl[b].remotes[&ida];
        assert_eq!(read_motion(&r.nodes[&NODE_MOTION].1), Some((MOTION_VEHICLE, 0, 0, 0)), "seed {seed}: the newest motion");
        let fights: Vec<u8> =
            w.cl[b].events.iter().filter(|e| e.0 == ida && e.2 == EVENT_MELEE).filter_map(|e| read_melee(&e.3)).map(|m| m.0).collect();
        assert_eq!(fights, vec![1, 0], "seed {seed}: both melee events, once, in order");
        // A car of A's with its controls.
        w.cl[a].claim(1, ENTITY_VEHICLE);
        w.run(3000, |w| w.walk(a, at(0.0)));
        let car = w.cl[a].mine[&1];
        w.cl[a].set_node(car, NODE_CONTROLS, controls(-0.5, 1.0, 0.0, 0.0));
        w.run(3000, |w| {
            if w.now % 50 == 0 {
                let l = w.local(a);
                w.cl[a].send_move(car, at(5.0), l);
            }
            w.walk(a, at(0.0));
        });
        let got = read_controls(&w.cl[b].remotes[&car].nodes[&NODE_CONTROLS].1).unwrap();
        assert!((got[0] + 0.5).abs() < 0.01 && got[1] == 1.0, "seed {seed}: {got:?}");
        let c = w.add("Ceci");
        w.run(4000, |w| w.walk(a, at(0.0)));
        assert_eq!(read_motion(&w.cl[c].remotes[&ida].nodes[&NODE_MOTION].1), Some((MOTION_VEHICLE, 0, 0, 0)));
        assert!(w.cl[c].remotes[&car].nodes.contains_key(&NODE_CONTROLS));
    }
}

/// Resources: a client that runs scripts gets every client file and then the start, in order, over
/// a lossy network; events go both ways; a client that does not run scripts is never sent a blob.
#[test]
fn resources_and_script_events_over_a_lossy_network() {
    use vimp_proto::blob;
    use vimp_server::ScriptIn;
    let mut w = World::new(Conditions::bad(0.30), 11);
    let big: Vec<u8> = (0..30_000u32).map(|i| (i % 251) as u8).collect();
    w.core.set_client_resources(vec![vimp_server::ClientResource {
        name: "voz".into(),
        files: vec![("voz".into(), "shared.lua".into(), b"Cfg = {}".to_vec()), ("voz".into(), "client/main.lua".into(), big.clone())],
        scripts: vec!["shared.lua".into(), "client/main.lua".into()],
        ..Default::default()
    }]);
    let a = w.add("Ana");
    let old = w.add("Viejo");
    w.cl[a].send_blob(blob::KIND_HELLO_SCRIPTS, &[]);
    w.cl[a].send_blob(blob::KIND_EVENT, &blob::event("pma-voice:setTalkingMode", &[0x91, 0x02]));
    w.run(3_000, |_| {});
    let ida = w.id(a);
    let mut ins = w.core.take_script_in();
    assert!(ins.contains(&ScriptIn::ScriptsReady { id: ida }));
    w.core.send_resources(ida);
    w.run(20_000, |_| {});
    let got = std::mem::take(&mut w.cl[a].blobs);
    assert_eq!(got.len(), 3, "two files and the start");
    assert_eq!(blob::read_file(&got[0].1).unwrap().1, "shared.lua");
    let (_, path, bytes) = blob::read_file(&got[1].1).unwrap();
    assert_eq!((path.as_str(), bytes == big), ("client/main.lua", true));
    assert_eq!(blob::read_start(&got[2].1), Some(("voz".into(), vec!["shared.lua".into(), "client/main.lua".into()])));
    ins.extend(w.core.take_script_in());
    assert!(ins.contains(&ScriptIn::Event { from: ida, name: "pma-voice:setTalkingMode".into(), args: vec![0x91, 0x02] }));
    w.core.trigger_client(-1, "pma-voice:syncRadioData", &[0x90]);
    w.run(5_000, |_| {});
    assert_eq!(w.cl[a].blobs, vec![(blob::KIND_EVENT, blob::event("pma-voice:syncRadioData", &[0x90]))]);
    assert!(w.cl[old].blobs.is_empty());
}

/// A resource restarted while players are in: those who run scripts get STOP, the new files and
/// START, in that order; a player who joins later gets only the new version; a stopped resource
/// is not sent to later players.
/// A second visit with the files kept (KIND_HELLO_CACHE): the server sends their hashes, not their bytes, and the
/// client gets the same files; one it lost is asked for again, and its resource starts only once it came.
#[test]
fn a_second_visit_takes_kept_files_and_asks_for_a_lost_one() {
    use std::collections::HashMap;
    let big: Vec<u8> = (0..60_000u32).map(|i| (i % 253) as u8).collect();
    let res = vimp_server::ClientResource {
        name: "map".into(),
        files: vec![("map".into(), "a.lua".into(), b"A = 1".to_vec()), ("map".into(), "big.bin".into(), big.clone())],
        scripts: vec!["a.lua".into()],
        ..Default::default()
    };
    let visit = |cache: HashMap<[u8; 32], Vec<u8>>, seed: u64| {
        let mut w = World::new(Conditions::bad(0.10), seed);
        w.core.set_client_resources(vec![res.clone()]);
        let mut c = Client::new("Ana");
        c.cache = Some(cache);
        w.cl.push(c);
        w.skew.push(1_000_037);
        w.dead.push(false);
        for _ in 0..3000 {
            if w.cl[0].id.is_some() {
                break;
            }
            w.frame();
        }
        w.cl[0].hello_cache();
        w.cl[0].send_blob(vimp_proto::blob::KIND_HELLO_SCRIPTS, &[]);
        let start = w.bytes_to_clients;
        // As main.rs does: once its game says it runs scripts, the resources go.
        let id = w.id(0);
        for _ in 0..3000 {
            if w.core.take_script_in().contains(&vimp_server::ScriptIn::ScriptsReady { id }) {
                w.core.send_resources(id);
                break;
            }
            w.frame();
        }
        w.run(8000, |_| {});
        let files: Vec<(String, String, Vec<u8>)> =
            w.cl[0].blobs.iter().filter(|b| b.0 == vimp_proto::blob::KIND_FILE).filter_map(|b| vimp_proto::blob::read_file(&b.1)).collect();
        let started = w.cl[0].blobs.iter().position(|b| b.0 == vimp_proto::blob::KIND_START);
        let last_file = w.cl[0].blobs.iter().rposition(|b| b.0 == vimp_proto::blob::KIND_FILE);
        (w.bytes_to_clients - start, files, started.is_some_and(|s| last_file.is_some_and(|f| f < s)), w.cl.remove(0).cache.unwrap())
    };
    let (first_bytes, first_files, first_ok, cache) = visit(HashMap::new(), 41);
    assert_eq!(first_files.len(), 2);
    assert!(first_ok, "START after the files");
    assert_eq!(cache.len(), 2, "both files kept");
    let (second_bytes, second_files, second_ok, _) = visit(cache.clone(), 42);
    eprintln!("first visit {first_bytes} B, second (files kept) {second_bytes} B");
    assert!(second_bytes * 4 < first_bytes, "kept files are not sent again: {second_bytes} vs {first_bytes}");
    assert_eq!(second_files.iter().map(|f| (&f.1, &f.2)).collect::<Vec<_>>(), first_files.iter().map(|f| (&f.1, &f.2)).collect::<Vec<_>>());
    assert!(second_ok);
    // The big file was lost from the cache (the client still said it had it): asked for, sent, then the START.
    let mut lying = cache.clone();
    let big_hash = vimp_proto::sha256::sha256(&big);
    lying.insert(big_hash, b"not the file".to_vec());
    let (_, third_files, third_ok, _) = visit(lying, 43);
    assert!(third_files.iter().any(|f| f.1 == "big.bin" && f.2 == big), "the real file came, not the bad copy");
    assert!(third_ok, "the START waited for it");
}

#[test]
fn a_restarted_resource_reaches_players_in_and_later_with_20_percent_loss() {
    use vimp_proto::blob;
    use vimp_server::ClientResource;
    let mut w = World::new(Conditions::bad(0.20), 5);
    let v = |text: &str| ClientResource {
        name: "hud".into(),
        files: vec![("hud".into(), "c.lua".into(), text.as_bytes().to_vec())],
        scripts: vec!["c.lua".into()],
        ..Default::default()
    };
    w.core.set_client_resources(vec![v("v1")]);
    let a = w.add("Ana");
    let old = w.add("Viejo");
    w.cl[a].send_blob(blob::KIND_HELLO_SCRIPTS, &[]);
    w.run(3_000, |_| {});
    let ida = w.id(a);
    w.core.take_script_in();
    w.core.send_resources(ida);
    w.run(5_000, |_| {});
    assert_eq!(w.cl[a].blobs.len(), 2);
    w.cl[a].blobs.clear();
    // restart hud
    assert!(w.core.stop_client_resource("hud"));
    w.core.start_client_resource(v("v2"));
    w.run(5_000, |_| {});
    let got = std::mem::take(&mut w.cl[a].blobs);
    let kinds: Vec<u8> = got.iter().map(|b| b.0).collect();
    assert_eq!(kinds, vec![blob::KIND_STOP, blob::KIND_FILE, blob::KIND_START]);
    assert_eq!(blob::read_stop(&got[0].1).as_deref(), Some("hud"));
    assert_eq!(blob::read_file(&got[1].1).unwrap().2, b"v2");
    assert!(w.cl[old].blobs.is_empty());
    // A later player gets v2 only.
    let late = w.add("Tarde");
    w.cl[late].send_blob(blob::KIND_HELLO_SCRIPTS, &[]);
    w.run(3_000, |_| {});
    let idl = w.id(late);
    w.core.take_script_in();
    w.core.send_resources(idl);
    w.run(5_000, |_| {});
    let got = std::mem::take(&mut w.cl[late].blobs);
    assert_eq!(got.len(), 2);
    assert_eq!(blob::read_file(&got[0].1).unwrap().2, b"v2");
    // Stopped: STOP to those in, nothing for the next.
    assert!(w.core.stop_client_resource("hud"));
    assert!(!w.core.stop_client_resource("hud"));
    w.run(3_000, |_| {});
    assert_eq!(w.cl[a].blobs, vec![(blob::KIND_STOP, blob::stop("hud"))]);
    assert!(w.core.client_resource_names().is_empty());
}

#[test]
fn chat_reaches_everyone_who_shows_it_in_order_with_30_percent_loss() {
    use vimp_proto::blob;
    let mut w = World::new(Conditions::bad(0.30), 23);
    let a = w.add("Lucía");
    let b = w.add("Mateo");
    let old = w.add("Viejo");
    w.cl[a].send_blob(blob::KIND_HELLO_CHAT, &[]);
    w.cl[b].send_blob(blob::KIND_HELLO_CHAT, &[]);
    w.run(2_000, |_| {});
    w.cl[a].send_blob(blob::KIND_CHAT, "  ¿vamos al\npuerto?  ".as_bytes());
    w.cl[b].send_blob(blob::KIND_CHAT, b"voy");
    // Past the 5 s window, so the burst below starts from nothing.
    w.run(5_500, |_| {});
    let lines = |c: &Client| -> Vec<(u16, String, String)> {
        c.blobs.iter().filter(|(k, _)| *k == blob::KIND_CHAT).filter_map(|(_, body)| blob::read_chat(body)).collect()
    };
    let (ida, idb) = (w.id(a), w.id(b));
    for i in [a, b] {
        let got = lines(&w.cl[i]);
        // The welcome from the server, then the two lines, the sender's own included.
        assert_eq!(got[0].0, 0);
        assert!(got.contains(&(ida, "Lucía".into(), "¿vamos al puerto?".into())), "{got:?}");
        assert!(got.contains(&(idb, "Mateo".into(), "voy".into())), "{got:?}");
    }
    // A client that never said it shows chat is never sent any (an item it cannot read would hold its lane).
    assert!(w.cl[old].blobs.is_empty());

    // Past the burst, the sender is told to slow down and the others get nothing more.
    for i in 0..8 {
        w.cl[a].send_blob(blob::KIND_CHAT, format!("spam {i}").as_bytes());
    }
    w.run(3_000, |_| {});
    let got = lines(&w.cl[b]);
    assert_eq!(got.iter().filter(|l| l.2.starts_with("spam")).count(), 5, "{got:?}");
    assert!(lines(&w.cl[a]).iter().any(|l| l.0 == 0 && l.2.starts_with("Slow down")));

    // Leaving is told to the rest.
    w.dead[a] = true;
    w.run(25_000, |_| {});
    assert!(lines(&w.cl[b]).iter().any(|l| l.0 == 0 && l.2 == "Lucía lost connection"), "{:?}", lines(&w.cl[b]));
}

/// The speaker is told its voice arrives and how many players it went to (VOICE_ACK), at most four
/// times a second; a speaker a server script muted is told so.
#[test]
fn a_speaker_learns_who_hears_them() {
    let mut core = Core::new(Config::default());
    let hello = |name: &str| Msg::Hello { version: vimp_proto::VERSION, name: name.into() }.encode();
    core.on_datagram(addr(1), &hello("Ana"), 0);
    core.on_datagram(addr(2), &hello("Bea"), 0);
    let ids: Vec<u16> = core
        .take_out()
        .iter()
        .filter_map(|(_, b)| match Msg::decode(b) {
            Some(Msg::Welcome { id, .. }) => Some(id),
            _ => None,
        })
        .collect();
    let (ana, bea) = (ids[0], ids[1]);
    let frame = |seq: u16, players: Vec<u16>| Msg::Voice { seq, flags: 0, range: 15.0, channels: vec![], players, data: vec![0xFC; 20] }.encode();
    let acks = |core: &mut Core| -> Vec<(u16, u16, u8)> {
        core.take_out()
            .iter()
            .filter(|(a, _)| *a == addr(1))
            .filter_map(|(_, b)| match Msg::decode(b) {
                Some(Msg::VoiceAck { seq, heard_by, flags }) => Some((seq, heard_by, flags)),
                _ => None,
            })
            .collect()
    };
    // To Bea: heard by one. Frames 20 ms apart for a second: four or five acks, not fifty.
    let mut got = Vec::new();
    for i in 0..50u16 {
        core.on_datagram(addr(1), &frame(i, vec![bea]), 1000 + i as u64 * 20);
        got.extend(acks(&mut core));
    }
    assert!((4..=5).contains(&got.len()), "{got:?}");
    assert!(got.iter().all(|&(_, n, f)| n == 1 && f == 0), "{got:?}");
    assert_eq!(got[0].0, 0);
    // To nobody: heard by none.
    core.on_datagram(addr(1), &frame(60, vec![]), 3000);
    assert_eq!(acks(&mut core), vec![(60, 0, 0)]);
    // Muted by a script: told so, and Bea gets nothing.
    core.set_voice_muted(ana, true);
    core.on_datagram(addr(1), &frame(61, vec![bea]), 4000);
    let out = core.take_out();
    assert!(!out.iter().any(|(a, b)| *a == addr(2) && matches!(Msg::decode(b), Some(Msg::VoiceFrom { .. }))));
    let muted: Vec<_> = out.iter().filter_map(|(_, b)| match Msg::decode(b) {
        Some(Msg::VoiceAck { flags, .. }) => Some(flags),
        _ => None,
    }).collect();
    assert_eq!(muted, vec![vimp_proto::VA_MUTED]);
}

// ---- vehicles handed over by the server, and seats it checks (blob::KIND_OWNER, KIND_SEAT) ---------------

mod handover {
    use super::*;
    use vimp_proto::{blob, vehicle, NODE_VEHICLE};

    #[test]
    fn the_owner_choice_keeps_near_owners_and_needs_a_clear_margin() {
        use vimp_server::{vehicle_owner_choice as pick, VEHICLE_KEEP_M, VEHICLE_MARGIN_M, VEHICLE_RELEASE_M};
        assert_eq!(pick(Some(10.0), Some((7, 1.0))), None, "an owner near it keeps it, even if someone is nearer");
        assert_eq!(pick(Some(VEHICLE_KEEP_M), Some((7, 1.0))), None);
        let d = VEHICLE_KEEP_M + 20.0;
        assert_eq!(pick(Some(d), Some((7, d - VEHICLE_MARGIN_M + 1.0))), None, "not nearer by the margin");
        assert_eq!(pick(Some(d), Some((7, d - VEHICLE_MARGIN_M))), Some(7));
        assert_eq!(pick(Some(d), None), None, "no one else near: the owner keeps it");
        assert_eq!(pick(Some(VEHICLE_RELEASE_M + 1.0), Some((7, 140.0))), Some(7));
        assert_eq!(pick(Some(VEHICLE_RELEASE_M + 1.0), None), Some(0), "far, no one near: the server keeps it");
        assert_eq!(pick(None, Some((7, 100.0))), Some(7), "the server kept it: whoever comes near");
        assert_eq!(pick(None, None), None);
    }

    /// A gets out of its car and walks away; B stands by the car. Near, A keeps it; far, B gets it; A coming back
    /// does not take it from B; with both far the server keeps it; whoever comes near again gets it.
    #[test]
    fn a_car_left_behind_goes_to_who_is_near_and_does_not_flip_back_and_forth() {
        for (seed, loss) in [(21, 0.0), (22, 0.10)] {
            let (mut w, ids, car) = setup(Conditions::bad(loss), seed, &[0.0, 10.0]);
            let (ida, idb) = (w.id(ids[0]), w.id(ids[1]));
            let stay = |w: &mut World, ms: u64, a: f32, b: f32| w.run(ms, |w| tick(w, &ids, &[a, b], car, 1.0, &[]));
            stay(&mut w, 1500, 0.0, 10.0);
            assert_eq!(w.core.vehicle_owner(car), Some((ida, 0)), "seed {seed}");
            w.cl[ids[0]].set_node(ida, NODE_VEHICLE, vehicle(0, 0));
            stay(&mut w, 2000, 0.0, 10.0);
            stay(&mut w, 3000, 120.0, 10.0);
            assert_eq!(w.core.vehicle_owner(car), Some((ida, 0)), "seed {seed}: within {} m A keeps it", vimp_server::VEHICLE_KEEP_M);
            stay(&mut w, 3000, 200.0, 10.0);
            assert_eq!(w.core.vehicle_owner(car), Some((idb, 1)), "seed {seed}: {:?}", w.core.log);
            assert!(w.core.log.iter().any(|l| l.contains("went far")), "seed {seed}");
            stay(&mut w, 5000, 5.0, 10.0);
            assert_eq!(w.core.vehicle_owner(car), Some((idb, 1)), "seed {seed}: A back near does not take it from B");
            // Both teleport far (with loss, one of them may be heard of first: the car may go once to the other).
            stay(&mut w, 3000, -400.0, 400.0);
            let (keeper, epoch) = w.core.vehicle_owner(car).unwrap();
            assert_eq!(keeper, 0, "seed {seed}: no one near: the server keeps it: {:?}", w.core.log);
            stay(&mut w, 3000, 3.0, 400.0);
            assert_eq!(w.core.vehicle_owner(car), Some((ida, epoch + 1)), "seed {seed}: {:?}", w.core.log);
            assert_eq!(w.cl[ids[0]].driving.get(&car), Some(&(epoch + 1)), "seed {seed}: A's client knows it drives it again");
        }
    }

    /// A vehicle a server script made (CreateVehicle) beside two players: both see it, the nearest drives it, and
    /// deleting it takes it from everyone.
    #[test]
    fn a_vehicle_a_script_made_is_seen_driven_by_the_nearest_and_deleted() {
        let mut w = World::new(Conditions::bad(0.05), 51);
        let (a, b) = (w.add("Ana"), w.add("Beto"));
        w.cl[a].hello_vehicles();
        w.cl[b].hello_vehicles();
        let walk = |w: &mut World| {
            w.walk(a, at(0.0));
            w.walk(b, at(20.0));
        };
        w.run(1500, walk);
        let net = vimp_server::SCRIPT_ID_FIRST + 7;
        let model = vimp_proto::model::model_key("adder");
        assert!(w.core.create_script_vehicle(net, model, [3.0, 0.0, 0.0], 1.0, 0));
        assert!(!w.core.create_script_vehicle(net, model, [3.0, 0.0, 0.0], 1.0, 0), "the id is taken");
        assert!(!w.core.create_script_vehicle(5, model, [3.0, 0.0, 0.0], 1.0, 0), "not a script's id");
        let ida = w.id(a);
        w.run(4000, |w| {
            walk(w);
            if w.now % 50 == 0 && w.cl[a].driving.contains_key(&net) {
                let l = w.local(a);
                w.cl[a].send_vehicle_move(net, at(3.5), l);
            }
        });
        assert_eq!(w.core.vehicle_owner(net).map(|o| o.0), Some(ida), "the nearest drives it: {:?}", w.core.log);
        let rb = w.cl[b].remotes.get(&net).expect("Beto sees it");
        assert_eq!(read_appearance(&rb.nodes[&NODE_APPEARANCE].1).map(|m| m.0), Some(model));
        assert!(w.core.delete_script_entity(net));
        w.run(2000, walk);
        assert!(!w.cl[b].remotes.contains_key(&net), "gone for everyone");
        assert!(!w.core.delete_script_entity(5), "only a script's");
    }

    /// Players (that take vehicles) at the given x, and A's car (claimed, at x 1) driven by A.
    fn setup(cond: Conditions, seed: u64, xs: &[f32]) -> (World, Vec<usize>, u16) {
        let mut w = World::new(cond, seed);
        let ids: Vec<usize> = xs.iter().enumerate().map(|(i, _)| w.add(&format!("P{i}"))).collect();
        for &i in &ids {
            w.cl[i].hello_vehicles();
        }
        w.cl[ids[0]].claim(1, ENTITY_VEHICLE);
        let xs2 = xs.to_vec();
        let ids2 = ids.clone();
        w.run(2000, |w| {
            for (k, &i) in ids2.iter().enumerate() {
                w.walk(i, at(xs2[k]));
            }
        });
        assert!(ids.iter().all(|&i| w.cl[i].vehicles), "the server said it hands vehicles over");
        let car = w.cl[ids[0]].mine[&1];
        let ida = w.id(ids[0]);
        w.cl[ids[0]].set_node(ida, NODE_VEHICLE, vehicle(car, -1));
        (w, ids, car)
    }

    /// Everyone walks at their x; whoever drives `car` (as their client knows) sends its pose at `car_x` (the
    /// first player, its maker, always at 1).
    fn tick(w: &mut World, ids: &[usize], xs: &[f32], car: u16, car_x: f32, silent: &[usize]) {
        if w.now % 50 != 0 {
            return;
        }
        for (k, &i) in ids.iter().enumerate() {
            w.walk(i, at(xs[k]));
            let drives = w.cl[i].driving.contains_key(&car) || w.cl[i].mine.values().any(|&n| n == car);
            if drives && !silent.contains(&i) {
                let l = w.local(i);
                w.cl[i].send_vehicle_move(car, at(if i == ids[0] { 1.0 } else { car_x }), l);
            }
        }
    }

    #[test]
    fn a_new_driver_takes_the_car_and_an_old_epoch_is_dropped() {
        for (seed, loss) in [(1, 0.0), (2, 0.10), (3, 0.10)] {
            let xs = [0.0, 5.0];
            let (mut w, ids, car) = setup(Conditions::bad(loss), seed, &xs);
            let (a, b) = (ids[0], ids[1]);
            let (ida, idb) = (w.id(a), w.id(b));
            w.run(1000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
            assert_eq!(w.core.vehicle_owner(car), Some((ida, 0)));
            assert_eq!(w.core.seat_holder(car, -1), Some(ida));
            // A gets out: A is still the nearest, so it keeps it.
            w.cl[a].set_node(ida, NODE_VEHICLE, vehicle(0, 0));
            w.run(1000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
            assert_eq!(w.core.vehicle_owner(car), Some((ida, 0)), "seed {seed}");
            assert_eq!(w.core.seat_holder(car, -1), None);
            // B asks for the wheel: B drives it now, epoch 1, and everyone who takes vehicles is told.
            w.cl[b].request_seat(car, -1, true);
            w.run(2000, |w| tick(w, &ids, &xs, car, 20.0, &[]));
            assert_eq!(w.core.vehicle_owner(car), Some((idb, 1)), "seed {seed}: {:?}", w.core.log);
            assert_eq!(w.cl[b].driving.get(&car), Some(&1));
            assert_eq!(w.cl[a].owners.get(&car), Some(&(idb, 1)));
            assert!(!w.cl[a].mine.values().any(|&n| n == car), "A no longer counts it as its own");
            assert_eq!(w.cl[a].seats.get(&(car, -1)), Some(&idb), "A is told who sits at the wheel");
            // A now sees B's poses of it.
            let r = &w.cl[a].remotes[&car];
            assert_eq!(r.timeline.at(r.timeline.last_t().unwrap()).unwrap().pos[0], 20.0, "seed {seed}");
            // A pose from before the hand-over (epoch 0) is dropped, even from the owner; A's are not its to send.
            let t = w.cl[b].server_now(w.local(b)).unwrap();
            let stale = Msg::move_with_epoch(car, u32::MAX / 2, t, &at(999.0), 0);
            let now = w.now;
            w.core.on_datagram(addr(b + 1), &stale, now);
            let la = w.local(a);
            w.cl[a].send_vehicle_move(car, at(777.0), la);
            w.run(1000, |w| tick(w, &ids, &xs, car, 21.0, &[]));
            let r = &w.cl[a].remotes[&car];
            assert_eq!(r.timeline.at(r.timeline.last_t().unwrap()).unwrap().pos[0], 21.0, "seed {seed}");
        }
    }

    #[test]
    fn a_new_owner_that_sends_nothing_for_2_s_loses_the_car() {
        let xs = [0.0, 4.0, 30.0];
        let (mut w, ids, car) = setup(Conditions::PERFECT, 1, &xs);
        let (a, b, c) = (ids[0], ids[1], ids[2]);
        let (ida, idb, idc) = (w.id(a), w.id(b), w.id(c));
        w.run(500, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        w.cl[a].set_node(ida, NODE_VEHICLE, vehicle(0, 0));
        w.cl[b].request_seat(car, -1, true);
        w.run(500, |w| tick(w, &ids, &xs, car, 1.0, &[b]));
        assert_eq!(w.core.vehicle_owner(car), Some((idb, 1)));
        // B never reports it: after 2 s the next nearest (C: A is at 0, nearer, so A first).
        w.run(2000, |w| tick(w, &ids, &xs, car, 1.0, &[b]));
        assert_eq!(w.core.vehicle_owner(car), Some((ida, 2)), "{:?}", w.core.log);
        // A reports it: it stays A's.
        w.run(3000, |w| tick(w, &ids, &xs, car, 1.0, &[b]));
        assert_eq!(w.core.vehicle_owner(car), Some((ida, 2)));
        // Now no one but C reports anything: B (asks for the wheel) and A go silent.
        w.cl[b].set_node(idb, NODE_VEHICLE, vehicle(car, -1));
        w.run(500, |w| tick(w, &ids, &xs, car, 1.0, &[a, b]));
        assert_eq!(w.core.vehicle_owner(car), Some((idb, 3)));
        w.run(2500, |w| tick(w, &ids, &xs, car, 1.0, &[a, b]));
        assert_eq!(w.core.vehicle_owner(car), Some((ida, 4)), "B silent: the nearest but B");
        w.run(2500, |w| tick(w, &ids, &xs, car, 1.0, &[a, b, c]));
        assert_eq!(w.core.vehicle_owner(car), Some((idc, 5)), "A silent too: C");
        w.run(2500, |w| tick(w, &ids, &xs, car, 1.0, &[a, b, c]));
        assert_eq!(w.core.vehicle_owner(car), Some((0, 6)), "no one reports it: the server keeps it");
        assert!(w.core.log.iter().any(|l| l.contains("sent no pose of it")));
    }

    #[test]
    fn when_its_owner_leaves_the_nearest_takes_it_else_the_server_keeps_it() {
        // B within reach (150 m): B takes it.
        let xs = [0.0, 60.0];
        let (mut w, ids, car) = setup(Conditions::bad(0.10), 4, &xs);
        let (a, b) = (ids[0], ids[1]);
        let idb = w.id(b);
        w.run(1000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        for _ in 0..3 {
            let bye = w.cl[a].bye();
            w.net.send(w.now, a + 1, SERVER, bye);
        }
        w.dead[a] = true;
        w.run(2000, |w| tick(w, &ids, &xs, car, 2.0, &[]));
        assert_eq!(w.core.vehicle_owner(car).map(|o| o.0), Some(idb));
        assert!(w.cl[b].driving.contains_key(&car));

        // B beyond reach (200 m, still in range): the server keeps it where it was, and B still sees it.
        let xs = [0.0, 200.0];
        let (mut w, ids, car) = setup(Conditions::PERFECT, 5, &xs);
        let (a, b) = (ids[0], ids[1]);
        let idb = w.id(b);
        w.run(1000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        w.cl[a].bye();
        let bye = w.cl[a].bye();
        w.net.send(w.now, a + 1, SERVER, bye);
        w.dead[a] = true;
        w.run(1000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        assert_eq!(w.core.vehicle_owner(car), Some((0, 1)));
        assert!(w.cl[b].remotes.contains_key(&car), "B still sees the kept car");
        // B walks to it and takes the wheel.
        let xs = [0.0, 3.0];
        w.run(500, |w| w.walk(b, at(3.0)));
        w.cl[b].request_seat(car, -1, true);
        w.run(1000, |w| tick(w, &ids, &xs, car, 5.0, &[a]));
        assert_eq!(w.core.vehicle_owner(car), Some((idb, 2)));
    }

    /// A drives its car; its game dies and comes back (same install key, same name, a new port). The old session
    /// goes at once ("reconnecting"); its seat goes free and its car goes as when a player leaves (the nearest
    /// within reach, else the server keeps it); the new session hears of vehicles, sees the car and takes the wheel
    /// (epoch up); the old session's late poses are dropped.
    #[test]
    fn coming_back_with_the_same_license_frees_the_car_and_the_new_session_takes_it() {
        let key = "0123456789abcdef0123";
        for (seed, loss, bx) in [(11, 0.0, 200.0f32), (12, 0.10, 200.0), (13, 0.0, 60.0), (14, 0.10, 60.0)] {
            let mut w = World::new(Conditions::bad(loss), seed);
            let a = w.add_keyed("Ana", key);
            let b = w.add("Bea");
            w.cl[a].hello_vehicles();
            w.cl[b].hello_vehicles();
            w.cl[a].claim(1, ENTITY_VEHICLE);
            w.run(2000, |w| {
                w.walk(a, at(0.0));
                w.walk(b, at(bx));
            });
            let car = w.cl[a].mine[&1];
            let (ida, idb) = (w.id(a), w.id(b));
            w.cl[a].set_node(ida, NODE_VEHICLE, vehicle(car, -1));
            let ids = [a, b];
            w.run(1500, |w| tick(w, &ids, &[0.0, bx], car, 1.0, &[]));
            assert_eq!(w.core.vehicle_owner(car), Some((ida, 0)), "seed {seed}");
            assert_eq!(w.core.seat_holder(car, -1), Some(ida));

            // A's game dies at the wheel and comes back from another port, well before TIMEOUT_MS.
            w.dead[a] = true;
            let a2 = w.add_keyed("Ana", key);
            let ida2 = w.id(a2);
            assert_ne!(ida2, ida);
            assert!(w.core.log.iter().any(|l| l.contains(&format!("(id {ida}): reconnecting"))), "{:?}", w.core.log);
            assert_eq!(w.core.seat_holder(car, -1), None, "seed {seed}: its seat goes free");
            let keeper = if bx <= vimp_server::OWNER_REACH { idb } else { 0 };
            assert_eq!(w.core.vehicle_owner(car), Some((keeper, 1)), "seed {seed}: {:?}", w.core.log);

            // The new session hears of vehicles and sees the car (whoever keeps it), then takes the wheel.
            w.cl[a2].hello_vehicles();
            let drive = |w: &mut World, x: f32| {
                w.walk(a2, at(0.0));
                w.walk(b, at(bx));
                if w.now % 50 == 0 {
                    for i in [a2, b] {
                        if w.cl[i].driving.contains_key(&car) {
                            let l = w.local(i);
                            w.cl[i].send_vehicle_move(car, at(x), l);
                        }
                    }
                }
            };
            w.run(1500, |w| drive(w, 1.0));
            assert!(w.cl[a2].vehicles, "seed {seed}");
            if keeper == 0 {
                // The server kept it, no one near; the new session is near it: it is handed the car.
                assert_eq!(w.core.vehicle_owner(car), Some((ida2, 2)), "seed {seed}: {:?}", w.core.log);
                assert_eq!(w.cl[a2].driving.get(&car), Some(&2), "seed {seed}");
            } else {
                assert!(w.cl[a2].remotes.contains_key(&car), "seed {seed}: the new session sees its old car");
                assert_eq!(w.cl[a2].owners.get(&car), Some(&(keeper, 1)), "seed {seed}");
            }
            assert!(w.cl[a2].mine.is_empty(), "the new session claims nothing by itself");
            w.cl[a2].request_seat(car, -1, true);
            w.run(2000, |w| drive(w, 7.0));
            assert_eq!(w.core.vehicle_owner(car), Some((ida2, 2)), "seed {seed}: {:?}", w.core.log);
            assert_eq!(w.cl[a2].driving.get(&car), Some(&2));
            assert_eq!(w.core.seat_holder(car, -1), Some(ida2));

            // Late poses from the old session's port (with its epoch, or none) change nothing.
            let t = w.cl[a2].server_now(w.local(a2)).unwrap();
            let now = w.now;
            for ep in [0u16, 1, 2] {
                let stale = Msg::move_with_epoch(car, u32::MAX / 2, t, &at(999.0), ep);
                w.core.on_datagram(addr(a + 1), &stale, now);
            }
            w.run(1000, |w| drive(w, 8.0));
            let r = &w.cl[b].remotes[&car];
            assert_eq!(r.timeline.at(r.timeline.last_t().unwrap()).unwrap().pos[0], 8.0, "seed {seed}");
            assert_eq!(w.core.vehicle_owner(car), Some((ida2, 2)));
        }
    }

    /// VI:MP starts over in the same game (same address, a new session) while its car is out there. It asks for
    /// its old entity back (as the game's client does: the wheel, when the server keeps it) instead of claiming
    /// its car anew: everyone sees one car, its owner the new session, epoch up. If someone took the car
    /// meanwhile, it stays theirs: the one coming back claims nothing.
    #[test]
    fn starting_over_in_the_same_game_takes_the_old_car_back_unless_someone_took_it() {
        for (seed, loss, bx, b_takes) in [(31, 0.0, 200.0f32, false), (32, 0.10, 200.0, false), (33, 0.0, 4.0, true), (34, 0.10, 4.0, true)] {
            let mut w = World::new(Conditions::bad(loss), seed);
            let a = w.add("Ana");
            let b = w.add("Bea");
            w.cl[a].hello_vehicles();
            w.cl[b].hello_vehicles();
            w.cl[a].claim(1, ENTITY_VEHICLE);
            w.run(2000, |w| {
                w.walk(a, at(0.0));
                w.walk(b, at(bx));
            });
            let car = w.cl[a].mine[&1];
            let (ida, idb) = (w.id(a), w.id(b));
            w.cl[a].set_node(ida, NODE_VEHICLE, vehicle(car, -1));
            w.run(1500, |w| tick(w, &[a, b], &[0.0, bx], car, 1.0, &[]));
            assert_eq!(w.core.vehicle_owner(car), Some((ida, 0)), "seed {seed}");

            // Starts over: same address, fresh lanes, no id. The game's car is still there (at x 1). B's game goes on
            // meanwhile: a car handed to it is reported.
            w.cl[a] = Client::new("Ana");
            for _ in 0..3000 {
                if w.cl[a].id.is_some() {
                    break;
                }
                if b_takes && w.now.is_multiple_of(50) && w.cl[b].driving.contains_key(&car) {
                    let l = w.local(b);
                    w.cl[b].send_vehicle_move(car, at(4.0), l);
                }
                w.frame();
            }
            let ida2 = w.id(a);
            assert_ne!(ida2, ida, "seed {seed}");
            w.cl[a].hello_vehicles();
            let mut asked = false;
            w.run(3000, |w| {
                w.walk(a, at(0.0));
                w.walk(b, at(bx));
                if b_takes && w.now % 50 == 0 {
                    if w.cl[b].driving.contains_key(&car) && !w.cl[b].seats.contains_key(&(car, -1)) {
                        w.cl[b].request_seat(car, -1, true);
                    }
                    if w.cl[b].driving.contains_key(&car) {
                        let l = w.local(b);
                        w.cl[b].send_vehicle_move(car, at(4.0), l);
                    }
                }
                // The game's client: its old entity, kept by the server, is asked back; someone else's is left.
                if !asked && w.cl[a].owners.get(&car).is_some_and(|o| o.0 == 0) {
                    w.cl[a].request_seat(car, -1, true);
                    asked = true;
                }
                if w.now % 50 == 0 && w.cl[a].driving.contains_key(&car) {
                    let l = w.local(a);
                    w.cl[a].send_vehicle_move(car, at(1.0), l);
                }
            });
            let ids: Vec<u16> = w.cl[b].remotes.keys().copied().collect();
            if b_takes {
                assert_eq!(w.core.vehicle_owner(car), Some((idb, 1)), "seed {seed}: B keeps it: {:?}", w.core.log);
                assert!(!asked, "seed {seed}");
                assert!(w.cl[a].remotes.contains_key(&car), "seed {seed}: A sees B's car");
                assert_eq!(ids, vec![ida2], "seed {seed}: B sees A and drives the one car");
            } else {
                assert_eq!(w.core.vehicle_owner(car), Some((ida2, 2)), "seed {seed}: {:?}", w.core.log);
                assert_eq!(w.cl[a].driving.get(&car), Some(&2));
                let mut want = vec![ida2, car];
                want.sort();
                assert_eq!(ids, want, "seed {seed}: B sees A and one car");
                let r = &w.cl[b].remotes[&car];
                assert_eq!(r.timeline.at(r.timeline.last_t().unwrap()).unwrap().pos[0], 1.0, "seed {seed}");
            }
            assert!(w.cl[a].mine.is_empty(), "seed {seed}: nothing claimed anew");
        }
    }

    #[test]
    fn seats_are_given_once_and_only_near() {
        let xs = [0.0, 4.0, 6.0, 100.0];
        let (mut w, ids, car) = setup(Conditions::bad(0.10), 6, &xs);
        let (a, b, c, d) = (ids[0], ids[1], ids[2], ids[3]);
        let (ida, idb) = (w.id(a), w.id(b));
        w.run(1000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        w.cl[b].request_seat(car, -1, true); // A drives: taken
        w.cl[b].request_seat(car, 0, true); // free: B's
        w.run(1500, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        w.cl[c].request_seat(car, 0, true); // B holds it: taken
        w.cl[d].request_seat(car, 1, true); // 99 m away: too far
        w.cl[c].request_seat(999, 0, true); // no such vehicle
        w.run(1500, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        assert_eq!(w.cl[b].refused_seats, vec![(car, -1, ida, blob::SEAT_TAKEN)]);
        assert_eq!(w.cl[c].refused_seats, vec![(car, 0, idb, blob::SEAT_TAKEN), (999, 0, 0, blob::SEAT_NO_VEHICLE)]);
        assert_eq!(w.cl[d].refused_seats, vec![(car, 1, 0, blob::SEAT_TOO_FAR)]);
        assert_eq!(w.core.seat_holder(car, 0), Some(idb));
        assert_eq!(w.cl[a].seats.get(&(car, 0)), Some(&idb), "the owner sees who sits in its car");
        assert_eq!(w.core.vehicle_owner(car), Some((ida, 0)), "a passenger takes nothing");
        // B never sits there (no VEHICLE node): after 10 s the seat is free again.
        w.run(10_000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        assert_eq!(w.core.seat_holder(car, 0), None);
        assert_eq!(w.cl[a].seats.get(&(car, 0)), None);
    }

    #[test]
    fn a_jack_takes_the_seat_and_tells_the_one_pulled_out() {
        let xs = [0.0, 4.0, 100.0];
        let (mut w, ids, car) = setup(Conditions::bad(0.10), 8, &xs);
        let (a, b, d) = (ids[0], ids[1], ids[2]);
        let (ida, idb) = (w.id(a), w.id(b));
        w.run(1000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        assert_eq!(w.core.seat_holder(car, -1), Some(ida), "A sits at the wheel");
        w.cl[d].request_seat_jack(car, -1); // 100 m away: too far
        w.cl[b].request_seat_jack(car, -1); // B pulls A out
        // A's game names the wheel a while longer (its ped is still getting out): it does not take it back.
        w.run(2000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        assert_eq!(w.cl[d].refused_seats, vec![(car, -1, 0, blob::SEAT_TOO_FAR)]);
        assert_eq!(w.cl[a].jacked, vec![(car, -1, idb)], "A is told who took its seat");
        assert!(w.cl[b].refused_seats.is_empty());
        assert_eq!(w.core.seat_holder(car, -1), Some(idb));
        assert_eq!(w.core.vehicle_owner(car).map(|o| o.0), Some(idb), "the new driver drives it");
        assert!(w.cl[b].driving.contains_key(&car));
        // A is out (no vehicle) and B sits there: B keeps it.
        w.cl[a].set_node(ida, NODE_VEHICLE, vehicle(0, 0));
        w.cl[b].set_node(idb, NODE_VEHICLE, vehicle(car, -1));
        w.run(8000, |w| tick(w, &ids, &xs, car, 4.0, &[]));
        assert_eq!(w.core.seat_holder(car, -1), Some(idb));
        assert_eq!(w.cl[a].seats.get(&(car, -1)), Some(&idb), "A sees B at the wheel");
    }

    #[test]
    fn with_jacking_off_a_jack_is_refused_as_taken() {
        let xs = [0.0, 4.0];
        let (mut w, ids, car) = setup(Conditions::PERFECT, 9, &xs);
        w.core.cfg.jacking = false;
        let (a, b) = (ids[0], ids[1]);
        let ida = w.id(a);
        w.run(1000, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        w.cl[b].request_seat_jack(car, -1);
        w.cl[b].request_seat_jack(car, 0); // a free seat is simply given
        w.run(1500, |w| tick(w, &ids, &xs, car, 1.0, &[]));
        assert_eq!(w.cl[b].refused_seats, vec![(car, -1, ida, blob::SEAT_TAKEN)]);
        assert!(w.cl[a].jacked.is_empty());
        assert_eq!(w.core.seat_holder(car, -1), Some(ida));
        assert_eq!(w.core.seat_holder(car, 0), Some(w.id(b)));
    }

    #[test]
    fn an_older_client_keeps_its_car_and_is_sent_none_of_this() {
        let mut w = World::new(Conditions::PERFECT, 7);
        let (a, b) = (w.add("Old"), w.add("New"));
        w.cl[b].hello_vehicles();
        w.cl[a].claim(1, ENTITY_VEHICLE);
        w.run(1500, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
        });
        let car = w.cl[a].mine[&1];
        let (ida, idb) = (w.id(a), w.id(b));
        // B sits at the wheel of the old client's car: it stays the old client's.
        w.cl[b].set_node(idb, NODE_VEHICLE, vehicle(car, -1));
        w.run(2000, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
            if w.now % 50 == 0 {
                let l = w.local(a);
                w.cl[a].send_move(car, at(1.0), l);
            }
        });
        assert_eq!(w.core.vehicle_owner(car), Some((ida, 0)));
        assert!(w.cl[b].driving.is_empty());
        assert!(w.cl[a].blobs.iter().all(|(k, _)| *k < blob::KIND_HELLO_VEHICLES), "the old client got no vehicle blob");
    }
}

/// The WELCOMEs a core sent to `to` (id, the session number it repeats).
fn welcomes(core: &mut Core, to: SocketAddr) -> Vec<(u16, Option<u64>)> {
    core.take_out()
        .iter()
        .filter(|o| o.0 == to)
        .filter_map(|o| match Msg::decode(&o.1) {
            Some(Msg::Welcome { id, .. }) => Some((id, Msg::welcome_session(&o.1))),
            _ => None,
        })
        .collect()
}

/// (a) The WELCOME is lost; the game's client keeps sending PINGs (from its own thread, welcomed or not) and says
/// HELLO again with the same session number: the same session, the same id, nobody dropped.
/// (b) A HELLO of this start that comes late (a duplicate, or reordered after MOVEs and reliable items): the
/// session goes on.
#[test]
fn a_lost_welcome_or_a_late_hello_of_the_same_start_keeps_the_session() {
    let mut core = Core::new(Config::default());
    let hello = Msg::hello_with_session("Ana", "", "", 0xABCD);
    core.on_datagram(addr(1), &hello, 0);
    let first = welcomes(&mut core, addr(1));
    assert_eq!(first.len(), 1);
    let (id, echo) = first[0];
    assert_eq!(echo, Some(0xABCD), "the WELCOME repeats the session number");
    // (a) lost: PINGs, then HELLO again.
    core.on_datagram(addr(1), &Msg::Ping { t: 1 }.encode(), 500);
    core.on_datagram(addr(1), &hello, 1000);
    assert_eq!(welcomes(&mut core, addr(1)), vec![(id, Some(0xABCD))]);
    // (b) traffic of the session, then a late copy of the HELLO.
    core.on_datagram(addr(1), &Msg::Move { net: id, seq: 1, t: 1000, pose: at(1.0) }.encode(), 1100);
    let claim = Msg::Rel { seq: 1, item: vimp_proto::Item::Claim { local: 1, kind: ENTITY_VEHICLE } }.encode();
    core.on_datagram(addr(1), &claim, 1150);
    core.on_datagram(addr(1), &hello, 1200);
    assert_eq!(welcomes(&mut core, addr(1)), vec![(id, Some(0xABCD))]);
    assert_eq!(core.player_names().len(), 1);
    assert!(!core.log.iter().any(|l| l.contains("reconnecting")), "{:?}", core.log);
    // Its next reliable item is still heard (the lane goes on: seq 2).
    let claim2 = Msg::Rel { seq: 2, item: vimp_proto::Item::Claim { local: 2, kind: ENTITY_VEHICLE } }.encode();
    core.on_datagram(addr(1), &claim2, 1300);
    core.step(1300);
    let entities = core.take_out().iter().filter(|o| o.0 == addr(1)).count();
    assert!(entities > 0);
    assert_eq!(core.entity_count(), 3, "its player and both claims");
}

/// (d) An older client (no session number): a HELLO from its address is answered with the WELCOME again, as before,
/// and with no number in it.
#[test]
fn an_older_client_without_a_session_number_is_welcomed_again() {
    let mut core = Core::new(Config::default());
    let hello = Msg::Hello { version: vimp_proto::VERSION, name: "Old".into() }.encode();
    core.on_datagram(addr(1), &hello, 0);
    let w = welcomes(&mut core, addr(1));
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].1, None);
    core.on_datagram(addr(1), &Msg::Ping { t: 1 }.encode(), 100);
    core.on_datagram(addr(1), &hello, 200);
    assert_eq!(welcomes(&mut core, addr(1)), vec![(w[0].0, None)]);
    assert!(!core.log.iter().any(|l| l.contains("reconnecting")));
    // A HELLO with a key and the old layout still gives the key (a 0.2.x server reads the same bytes).
    let keyed = Msg::hello_with_session("Ana", "0123456789abcdef0123", "pw", 7);
    assert_eq!(Msg::hello_key(&keyed).as_deref(), Some("0123456789abcdef0123"));
    assert_eq!(Msg::hello_password(&keyed).as_deref(), Some("pw"));
    assert_eq!(Msg::hello_session(&keyed), Some(7));
    assert_eq!(Msg::hello_session(&Msg::hello_with_password("Ana", "", "pw")), None);
}

/// (a), (b) and (c) over a bad network (loss, delay, duplicates, reordering): clients that never start over are
/// never dropped as "reconnecting", whatever copies of their HELLO arrive late.
#[test]
fn repeated_hellos_over_a_bad_network_drop_no_one() {
    for (seed, loss) in [(41, 0.0), (42, 0.10), (43, 0.30)] {
        let mut w = World::new(Conditions::bad(loss), seed);
        let a = w.add("Ana");
        let b = w.add("Bea");
        let (ida, idb) = (w.id(a), w.id(b));
        w.cl[a].claim(1, ENTITY_VEHICLE);
        w.run(10_000, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
        });
        assert!(!w.core.log.iter().any(|l| l.contains("reconnecting")), "seed {seed}: {:?}", w.core.log);
        assert_eq!((w.id(a), w.id(b)), (ida, idb));
        assert!(w.cl[a].mine.contains_key(&1), "seed {seed}");
    }
}

/// (e) A WELCOME of an earlier start that arrives late at the client that started over is not taken: the client
/// waits for its own (an id that is not its session's would leave it invisible).
#[test]
fn a_late_welcome_of_an_earlier_start_is_not_taken() {
    for (seed, loss) in [(51, 0.0), (52, 0.10)] {
        let mut w = World::new(Conditions::bad(loss), seed);
        let a = w.add("Ana");
        let b = w.add("Bea");
        let ida = w.id(a);
        let old_session = w.cl[a].session;
        w.run(1000, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
        });
        w.cl[a] = Client::new("Ana");
        assert_ne!(w.cl[a].session, old_session);
        // The old start's WELCOME, late, before anything else.
        let late = Msg::welcome_with_session(ida, 20, 5, old_session);
        let l = w.local(a);
        w.cl[a].on_datagram(&late, l);
        assert_eq!(w.cl[a].id, None, "seed {seed}: not ours");
        for _ in 0..3000 {
            if w.cl[a].id.is_some() {
                break;
            }
            w.frame();
        }
        let ida2 = w.id(a);
        assert_ne!(ida2, ida, "seed {seed}");
        w.run(2000, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
        });
        assert!(w.cl[b].remotes.contains_key(&ida2), "seed {seed}: Bea sees Ana's new session");
        assert!(w.cl[a].remotes.contains_key(&w.id(b)), "seed {seed}: Ana sees Bea");
    }
}

/// A HELLO of an earlier start that arrives late, after the client started over: the new session goes on (no
/// WELCOME, no drop). Core level (exact), and over the network with 0 % and 10 % loss.
#[test]
fn a_late_hello_of_an_earlier_start_is_ignored() {
    let mut core = Core::new(Config::default());
    let old = Msg::hello_with_session("Ana", "", "", 1);
    core.on_datagram(addr(1), &old, 0);
    let first = welcomes(&mut core, addr(1))[0].0;
    core.on_datagram(addr(1), &Msg::hello_with_session("Ana", "", "", 2), 1000);
    let second = welcomes(&mut core, addr(1))[0].0;
    assert_ne!(first, second);
    core.on_datagram(addr(1), &old, 1100);
    assert!(welcomes(&mut core, addr(1)).is_empty(), "no WELCOME for it");
    assert_eq!(core.player_names().len(), 1);
    assert_eq!(core.log.iter().filter(|l| l.contains("reconnecting")).count(), 1, "{:?}", core.log);
    // Two more starts: the first number is still remembered (up to REPLACED_KEPT).
    core.on_datagram(addr(1), &Msg::hello_with_session("Ana", "", "", 3), 2000);
    core.on_datagram(addr(1), &Msg::hello_with_session("Ana", "", "", 4), 3000);
    let last = welcomes(&mut core, addr(1)).last().unwrap().0;
    for n in [1u64, 2, 3] {
        core.on_datagram(addr(1), &Msg::hello_with_session("Ana", "", "", n), 3100);
    }
    assert!(welcomes(&mut core, addr(1)).is_empty());
    assert_eq!(core.log.iter().filter(|l| l.contains("reconnecting")).count(), 3);
    let _ = last;

    for (seed, loss) in [(61, 0.0), (62, 0.10)] {
        let mut w = World::new(Conditions::bad(loss), seed);
        let a = w.add("Ana");
        let b = w.add("Bea");
        let old_session = w.cl[a].session;
        let ida = w.id(a);
        w.run(1000, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
        });
        w.cl[a] = Client::new("Ana");
        for _ in 0..3000 {
            if w.cl[a].id.is_some() {
                break;
            }
            w.frame();
        }
        let ida2 = w.id(a);
        assert_ne!(ida2, ida);
        w.cl[a].claim(1, ENTITY_VEHICLE);
        // The old start's HELLO, late, three times over the next second.
        let late = Msg::hello_with_session("Ana", "", "", old_session);
        w.run(1500, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
            if w.now % 500 == 0 {
                let now = w.now;
                w.core.on_datagram(addr(a + 1), &late, now);
            }
        });
        assert_eq!(w.id(a), ida2, "seed {seed}");
        assert_eq!(w.core.log.iter().filter(|l| l.contains("reconnecting")).count(), 1, "seed {seed}: {:?}", w.core.log);
        assert!(w.core.log.iter().any(|l| l.contains("late HELLO of an earlier start")), "seed {seed}");
        assert!(w.cl[a].mine.contains_key(&1), "seed {seed}: the new session is heard");
        assert!(w.cl[b].remotes.contains_key(&ida2), "seed {seed}");
    }
}

/// (c)
/// VI:MP in the game starts over from the same socket (the client after 8 s with nothing from the server, while
/// the server still holds its session): its reliable lanes start again at 1. Its reliable items must get through.
#[test]
fn a_client_that_starts_over_from_the_same_address_is_heard_again() {
    for (seed, loss) in [(21, 0.0), (22, 0.10)] {
        let mut w = World::new(Conditions::bad(loss), seed);
        let a = w.add("Ana");
        let b = w.add("Bea");
        let ida = w.id(a);
        w.cl[a].claim(1, ENTITY_VEHICLE);
        w.run(1500, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
        });
        assert!(w.cl[a].mine.contains_key(&1), "seed {seed}");
        w.cl[a] = Client::new("Ana");
        for _ in 0..3000 {
            if w.cl[a].id.is_some() {
                break;
            }
            w.frame();
        }
        let ida2 = w.id(a);
        w.cl[a].claim(2, ENTITY_VEHICLE);
        w.run(2000, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(3.0));
        });
        assert!(w.cl[a].mine.contains_key(&2), "seed {seed}: the server never heard the new claim: {:?}", w.core.log);
        assert_eq!(w.cl[a].unacked(), 0, "seed {seed}");
        assert!(w.cl[a].remotes.contains_key(&w.id(b)), "seed {seed}: it is told of the others again");
        assert_ne!(ida2, ida, "seed {seed}: a new session");
        assert!(w.cl[b].remotes.contains_key(&ida2), "seed {seed}");
        assert!(w.core.log.iter().any(|l| l.contains(&format!("(id {ida}): reconnecting"))), "seed {seed}");
    }
}

#[test]
fn coming_back_from_a_new_address_drops_the_old_session_at_once() {
    use vimp_server::{ScriptIn, RECONNECTED};
    let mut core = Core::new(Config { max: 2, ..Config::default() });
    let welcome = |core: &mut Core| match core.take_out().iter().find_map(|o| Msg::decode(&o.1)) {
        Some(Msg::Welcome { id, .. }) => id,
        m => panic!("{m:?}"),
    };
    let key = "0123456789abcdef0123";
    core.on_datagram(addr(1), &Msg::hello_with_key("Ana", key), 0);
    let first = welcome(&mut core);
    // Same install, other name (a second game on the same PC): both stay.
    core.on_datagram(addr(2), &Msg::hello_with_key("Bea", key), 10);
    welcome(&mut core);
    assert_eq!(core.player_names().len(), 2);
    // Ana's game crashed and comes back from a new port. The server is full, but her old session
    // is hers: it goes, and she is let in, well before TIMEOUT_MS.
    core.take_script_in();
    core.on_datagram(addr(3), &Msg::hello_with_key("ana", key), 1_000);
    let second = welcome(&mut core);
    assert_ne!(first, second);
    let mut names: Vec<String> = core.player_names().iter().map(|n| n.split('#').next().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, vec!["Bea".to_string(), "ana".to_string()]);
    let ins = core.take_script_in();
    assert!(ins.contains(&ScriptIn::Dropped { id: first, reason: RECONNECTED.into() }), "{ins:?}");
    assert!(core.log.iter().any(|l| l.contains("reconnecting")));
    // No key: nothing to match, nobody is dropped (and the server is full).
    let plain = Msg::Hello { version: vimp_proto::VERSION, name: "Bea".into() }.encode();
    core.on_datagram(addr(4), &plain, 2_000);
    assert!(matches!(core.take_out().iter().find_map(|o| Msg::decode(&o.1)), Some(Msg::Refuse { .. })));
    assert_eq!(core.player_names().len(), 2);
}

/// Latent events both ways, over a lossy network: whole, at their rate, and without holding back the
/// ordinary events sent after them. A client that does not put pieces together gets them at once.
#[test]
fn latent_events_arrive_whole_at_their_rate_and_do_not_hold_back_the_others() {
    use vimp_proto::blob;
    use vimp_server::ScriptIn;
    let mut w = World::new(Conditions::bad(0.10), 31);
    let a = w.add("Ana");
    let old = w.add("Viejo");
    w.cl[a].hello_latent();
    w.cl[a].send_blob(blob::KIND_HELLO_SCRIPTS, &[]);
    w.cl[old].send_blob(blob::KIND_HELLO_SCRIPTS, &[]);
    w.run(2_000, |_| {});
    assert!(w.cl[a].latent, "the server said it puts latent events together");
    w.core.take_script_in();
    w.cl[a].blobs.clear();
    w.cl[old].blobs.clear();
    let big: Vec<u8> = (0..60_000u32).map(|i| (i % 253) as u8).collect();
    let whole = (blob::KIND_EVENT, blob::event("big", &big));
    let quick = (blob::KIND_EVENT, blob::event("quick", &[0x90]));
    let start = w.now;
    w.core.trigger_client_latent(-1, "big", &big, 20_000);
    w.core.trigger_client(-1, "quick", &[0x90]);
    w.run(1_000, |_| {});
    assert_eq!(w.cl[a].blobs, vec![quick.clone()], "the later event does not wait for the latent one");
    let mut done = 0;
    for _ in 0..2_000 {
        w.run(10, |_| {});
        if done == 0 && w.cl[a].blobs.len() == 2 {
            done = w.now - start;
        }
    }
    assert_eq!(w.cl[a].blobs, vec![quick.clone(), whole.clone()]);
    assert!((2_900..6_000).contains(&done), "60 000 bytes at 20 000/s took {done} ms");
    assert_eq!(w.cl[old].blobs, vec![whole, quick], "an older client gets both as ordinary events, in order");

    // And from the client: one ScriptIn::Event, once it is whole.
    let (ida, up) = (w.id(a), big[..40_000].to_vec());
    assert!(w.cl[a].latent_event("up", &up, 20_000));
    w.run(1_000, |_| {});
    assert!(w.core.take_script_in().is_empty(), "40 000 bytes at 20 000/s are not in after a second");
    w.run(6_000, |_| {});
    assert_eq!(w.core.take_script_in(), vec![ScriptIn::Event { from: ida, name: "up".into(), args: up }]);
}

/// A banned player does not get in and is told why and until when; one whose ban is over does. A kick
/// puts a player out with the reason on its screen, and a chat line "/ban" is a command, not chat.
#[test]
fn bans_keep_players_out_until_they_end_and_kicks_say_why() {
    use vimp_server::{admin, ScriptIn};
    let words = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
    let mut w = World::new(Conditions::bad(0.10), 41);
    // 2026-12-11 12:00 UTC.
    w.core.set_unix_time(1_796_990_400);
    let ana = w.add_keyed("Ana", "aaaaaaaaaaaaaaaa0001");
    let eva = w.add_keyed("Eva", "eeeeeeeeeeeeeeee0002");
    let ida = w.id(ana);

    // Ten minutes for Ana.
    let said = admin::run(&mut w.core, &words(&format!("ban {ida} 10 rude words")), "console");
    assert!(said[0].starts_with("banned Ana until 2026-12-11 12:10 UTC (#1)"), "{said:?}");
    w.run(2_000, |_| {});
    let why = w.cl[ana].refused.clone().expect("told");
    assert_eq!(why, "Banned (until 2026-12-11 12:10 UTC): rude words");
    assert_eq!(w.core.player_names().len(), 1, "only Eva is left");
    // The same install again: refused at HELLO. This computer's own address was not banned.
    let again = w.cl.len();
    let mut c = Client::new("Ana");
    c.key = Some("aaaaaaaaaaaaaaaa0001".into());
    w.cl.push(c);
    w.skew.push(5);
    w.dead.push(false);
    w.run(3_000, |_| {});
    assert!(w.cl[again].id.is_none());
    assert!(w.cl[again].refused.as_deref().is_some_and(|r| r.contains("rude words")), "{:?}", w.cl[again].refused);
    let l = admin::run(&mut w.core, &words("banlist"), "console");
    assert!(l[0].contains("#1 Ana [license:"), "{l:?}");

    // Eleven minutes later the ban is over.
    w.core.set_unix_time(1_796_990_400 + 11 * 60);
    let later = w.add_keyed("Ana", "aaaaaaaaaaaaaaaa0001");
    assert!(w.cl[later].id.is_some());
    assert_eq!(admin::run(&mut w.core, &words("banlist"), "console"), vec!["no bans"]);

    // A kick: out with the reason, but free to come back.
    let ide = w.id(eva);
    assert_eq!(admin::run(&mut w.core, &words(&format!("kick {ide} go away")), "console"), vec![format!("kicked Eva (id {ide})")]);
    w.run(2_000, |_| {});
    assert_eq!(w.cl[eva].refused.as_deref(), Some("Kicked: go away"));
    assert_eq!(w.core.player_names().len(), 1);
    assert!(w.add_keyed("Eva", "eeeeeeeeeeeeeeee0002") > 0);

    // By identifier, with nobody on it, then lifted.
    let said = admin::run(&mut w.core, &words("ban ip:127.0.0.9 0"), "console");
    assert!(said[0].starts_with("banned ip:127.0.0.9 permanently"), "{said:?}");
    assert_eq!(admin::run(&mut w.core, &words("unban ip:127.0.0.9"), "console"), vec!["lifted 1 ban(s)"]);
    assert_eq!(admin::run(&mut w.core, &words("kick 999"), "console"), vec!["no player 999"]);

    // "/kick 1" typed in the chat is a command for the scripts' access lists to judge; the others
    // do not see it.
    let bo = w.add("Bo");
    let cy = w.add("Cy");
    for i in [bo, cy] {
        w.cl[i].send_blob(vimp_proto::blob::KIND_HELLO_CHAT, &[]);
    }
    w.run(2_000, |_| {});
    w.core.take_script_in();
    w.cl[cy].blobs.clear();
    w.cl[bo].send_blob(vimp_proto::blob::KIND_CHAT, b"/kick 1 bye");
    w.run(2_000, |_| {});
    let from = w.id(bo);
    assert_eq!(w.core.take_script_in(), vec![ScriptIn::Command { from, line: "/kick 1 bye".into() }]);
    assert!(w.cl[cy].blobs.is_empty(), "not a chat line");
}

/// A client that sends events too fast has them thrown away, and one far past the limit is put out
/// with FiveM's message; the others are not touched.
#[test]
fn a_flood_of_events_is_thrown_away_and_then_the_client_is_put_out() {
    use vimp_proto::blob;
    use vimp_server::ScriptIn;
    let mut w = World::new(Conditions::PERFECT, 7);
    let a = w.add("Ana");
    let b = w.add("Bo");
    w.run(1_000, |_| {});
    w.core.take_script_in();
    let events = |ins: Vec<ScriptIn>| ins.into_iter().filter(|i| matches!(i, ScriptIn::Event { .. })).count();
    for _ in 0..300 {
        w.cl[a].send_blob(blob::KIND_EVENT, &blob::event("spam", &[0x90]));
    }
    w.cl[b].send_blob(blob::KIND_EVENT, &blob::event("fine", &[0x90]));
    w.run(400, |_| {});
    let got = events(w.core.take_script_in());
    assert!((200..=230).contains(&got), "a burst of 200 and what it filled meanwhile, and Bo's: {got}");
    assert!(w.cl[a].refused.is_none());
    for _ in 0..600 {
        w.cl[a].send_blob(blob::KIND_EVENT, &blob::event("spam", &[0x90]));
    }
    w.run(3_000, |_| {});
    assert_eq!(w.cl[a].refused.as_deref(), Some("Reliable network event overflow."));
    assert!(w.cl[b].refused.is_none());
    assert_eq!(w.core.player_names().len(), 1);

    // One event too big for the byte limit puts its sender out by itself.
    w.cl[b].send_blob(blob::KIND_EVENT, &blob::event("huge", &vec![0x90; 400 * 1024]));
    w.run(20_000, |_| {});
    assert_eq!(w.cl[b].refused.as_deref(), Some("Reliable network event size overflow: huge"));
}

/// What main.rs does between the core and the scripts, as far as joining goes.
fn pump(w: &mut World, rt: &mut vimp_server::script::Runtime, log: &mut Vec<String>) {
    use vimp_server::script::Out;
    use vimp_server::ScriptIn;
    rt.tick();
    for i in w.core.take_script_in() {
        match i {
            ScriptIn::Connecting { id, name, endpoint, license } => rt.player_connecting(id, &name, &endpoint, license.as_deref()),
            ScriptIn::ConnectingGone { id } => rt.connecting_gone(id),
            ScriptIn::Joined { id, name, old } => rt.player_joined_from(old, id, &name, "127.0.0.1:1", None),
            ScriptIn::Dropped { id, reason } => rt.player_dropped(id, &reason),
            ScriptIn::WeaponDamage { from, target, damage, weapon } => {
                if rt.weapon_damage_event(from, target, damage, weapon) {
                    w.core.hurt_canceled();
                } else {
                    w.core.deliver_hurt(from, target, damage, weapon);
                }
            }
            _ => {}
        }
    }
    for o in rt.take_out() {
        match o {
            Out::Connect { id, verdict } => w.core.connecting(id, verdict),
            Out::Print(s) => log.push(s),
            _ => {}
        }
    }
}

/// playerConnecting with deferrals: an allow list lets one in and not another, the screen shows what
/// it says meanwhile, a canceled event gives the kick reason, and one nobody decides about times out.
#[test]
fn deferrals_keep_players_waiting_until_the_scripts_decide() {
    use vimp_server::resources::Resource;
    use vimp_server::script::Runtime;
    let dir = std::env::temp_dir().join(format!("vimp-sim-defer-{}", std::process::id())).join("allow");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fxmanifest.lua"), "fx_version 'cerulean'\nserver_script 'server.lua'\n").unwrap();
    std::fs::write(
        dir.join("server.lua"),
        r#"
        AddEventHandler('playerConnecting', function(name, setKickReason, deferrals)
            local src = source
            if name == 'Rude' then setKickReason('rude name') CancelEvent() return end
            deferrals.defer()
            Wait(0)
            deferrals.update('Hello ' .. GetPlayerName(src) .. ', ' .. GetPlayerIdentifiers(src)[1] .. ', ' .. #GetPlayers() .. ' in')
            Wait(60)
            if name == 'Slow' or name == 'Held' or name == 'Banned' then return end
            if name == 'Eve' then deferrals.done('You are not on the list.') return end
            if name == 'Carla' then deferrals.presentCard({ type = 'AdaptiveCard', body = { { type = 'TextBlock', text = 'Rules' } } }) Wait(60) end
            deferrals.done()
        end)
        AddEventHandler('playerJoining', function(old)
            print(('joined %s from %s %s'):format(GetPlayerName(source), tostring(tonumber(old) >= 65000), GetPlayerName(old) == nil))
        end)
        "#,
    )
    .unwrap();
    let mut w = World::new(Conditions::PERFECT, 11);
    w.core.ask_before_joining(true);
    w.core.deferral_timeout_ms = 3_000;
    let mut rt = Runtime::new(Default::default());
    rt.start(&Resource::load("allow", &dir).unwrap()).unwrap();
    let mut log = Vec::new();
    let run = |w: &mut World, rt: &mut Runtime, log: &mut Vec<String>, ms: u64| {
        for _ in 0..ms / 10 {
            // The scripts' Wait is by the real clock.
            std::thread::sleep(std::time::Duration::from_millis(1));
            w.frame();
            pump(w, rt, log);
        }
    };
    let knock = |w: &mut World, name: &str| {
        w.cl.push(Client::new(name));
        w.skew.push(1_000_000 * w.cl.len() as u64 + 37);
        w.dead.push(false);
        w.cl.len() - 1
    };

    let (ana, eve, rude, slow) = (knock(&mut w, "Ana"), knock(&mut w, "Eve"), knock(&mut w, "Rude"), knock(&mut w, "Slow"));
    run(&mut w, &mut rt, &mut log, 200);
    assert_eq!(w.cl[ana].connecting.as_deref(), Some("allow: Hello Ana, vimp:Ana, 0 in"));
    assert!(w.cl[ana].id.is_none() && w.cl[ana].refused.is_none());
    assert_eq!(w.cl[rude].refused.as_deref(), Some("rude name"));
    assert!(w.core.player_names().is_empty());

    run(&mut w, &mut rt, &mut log, 800);
    assert!(w.cl[ana].id.is_some(), "allowed: welcomed");
    assert_eq!(w.cl[eve].refused.as_deref(), Some("You are not on the list."));
    assert!(w.cl[slow].id.is_none() && w.cl[slow].refused.is_none());
    assert!(log.iter().any(|l| l.ends_with("joined Ana from true true")), "{log:?}");

    run(&mut w, &mut rt, &mut log, 3_000);
    assert_eq!(w.cl[slow].refused.as_deref(), Some("connection timed out"));

    // A card shows its text; a ban made meanwhile, and a resource stopped meanwhile, keep out.
    let (carla, banned, held) = (knock(&mut w, "Carla"), knock(&mut w, "Banned"), knock(&mut w, "Held"));
    run(&mut w, &mut rt, &mut log, 700);
    assert_eq!(w.cl[carla].connecting.as_deref(), Some("allow: Rules"));
    assert!(log.iter().any(|l| l.contains("presentCard")), "{log:?}");
    w.core.ban_identifier("vimp:Banned", Some(5), "griefing", "console").unwrap().1.unwrap();
    run(&mut w, &mut rt, &mut log, 600);
    assert!(w.cl[carla].id.is_some());
    assert!(w.cl[banned].refused.as_deref().is_some_and(|r| r.ends_with("griefing")), "{:?}", w.cl[banned].refused);
    assert!(rt.stop("allow"));
    run(&mut w, &mut rt, &mut log, 200);
    assert_eq!(w.cl[held].refused.as_deref(), Some("allow stopped while you were connecting: try again"));
    assert_eq!(w.core.connecting_count(), 0);

    // With no one handling playerConnecting a player joins at once.
    let dan = knock(&mut w, "Dan");
    run(&mut w, &mut rt, &mut log, 200);
    assert!(w.cl[dan].id.is_some());
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// ---- PvP: HIT from the shooter, HURT to the victim (server/src/combat.rs, server/src/pvp.rs) --------------------

mod pvp {
    use super::*;
    use vimp_proto::blob;

    const PISTOL: u64 = 0x1B06_D571;

    /// The HURTs client `i` was sent: (attacker, damage, weapon).
    fn hurts(c: &Client) -> Vec<(u16, u16, u64)> {
        c.blobs.iter().filter(|(k, _)| *k == blob::KIND_HURT).filter_map(|(_, b)| blob::read_hurt(b)).collect()
    }

    fn rule(c: &Client) -> Option<u8> {
        c.blobs.iter().find(|(k, _)| *k == blob::KIND_HELLO_COMBAT).and_then(|(_, b)| b.first().copied())
    }

    fn chat(c: &Client) -> Vec<String> {
        c.blobs.iter().filter(|(k, _)| *k == blob::KIND_CHAT).filter_map(|(_, b)| blob::read_chat(b)).map(|l| l.2).collect()
    }

    /// Two players who take hits and show chat, near each other.
    fn two(cfg: Config, loss: f64, seed: u64) -> (World, usize, usize) {
        let mut w = World::with(cfg, Conditions::bad(loss), seed);
        let a = w.add_keyed("Ana", "ana-key");
        let b = w.add_keyed("Beto", "beto-key");
        for i in [a, b] {
            w.cl[i].send_blob(blob::KIND_HELLO_COMBAT, &[]);
            w.cl[i].send_blob(blob::KIND_HELLO_CHAT, &[]);
        }
        w.run(2_000, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(5.0));
        });
        (w, a, b)
    }

    fn near(w: &mut World, a: usize, b: usize, ms: u64) {
        w.run(ms, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(5.0));
        });
    }

    /// A's hits on B reach B once each, in order, over 30 % loss; damage above the cap is cut; hits on oneself, on
    /// a player who does not take hits, and from a client that never said it reports them go nowhere.
    #[test]
    fn a_hit_reaches_its_victim_and_only_it() {
        for seed in 1..=3 {
            let (mut w, a, b) = two(Config::default(), 0.30, seed);
            let old = w.add("Viejo");
            let (ida, idb, idold) = (w.id(a), w.id(b), w.id(old));
            assert_eq!(rule(&w.cl[a]), Some(blob::PVP_ON), "seed {seed}: the rule is told");
            w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 34, PISTOL));
            w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 900, PISTOL));
            w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(ida, 10, PISTOL));
            w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idold, 10, PISTOL));
            w.cl[old].send_blob(blob::KIND_HIT, &blob::hit(idb, 10, 0));
            near(&mut w, a, b, 4_000);
            assert_eq!(hurts(&w.cl[b]), vec![(ida, 34, PISTOL), (ida, 250, PISTOL)], "seed {seed}");
            assert!(hurts(&w.cl[a]).is_empty());
            assert!(w.cl[old].blobs.is_empty(), "an older client is sent none of this");
            assert_eq!(w.core.combat.hits_delivered, 2);
            assert_eq!(w.core.combat.damage_capped, 1);
            assert_eq!(w.core.combat.hits_dropped, 2, "self and the player who takes no hits");
        }
    }

    /// A death is told to everyone in the chat: by whoever hurt the victim last (within 10 s), with a car when the
    /// hit came with none, or by nothing; once per death; not at all with vimp_death_messages off.
    #[test]
    fn a_death_is_told_with_its_killer() {
        let deaths = |c: &Client| -> Vec<String> {
            chat(c).into_iter().filter(|l| l.contains("killed") || l.contains("ran over") || l.contains("died")).collect()
        };
        for seed in 1..=2 {
            let (mut w, a, b) = two(Config::default(), 0.20, seed);
            let (ida, idb) = (w.id(a), w.id(b));
            // Ana shoots Beto, then Beto dies (his HEALTH node says so twice: one line).
            w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 120, PISTOL));
            near(&mut w, a, b, 2_000);
            w.cl[b].set_node(idb, NODE_HEALTH, health(0, true));
            near(&mut w, a, b, 1_000);
            w.cl[b].set_node(idb, NODE_HEALTH, health(0, true));
            near(&mut w, a, b, 2_000);
            // He comes back; then dies with no one's hit (a fall).
            w.cl[b].set_node(idb, NODE_HEALTH, health(200, false));
            near(&mut w, a, b, 1_000);
            w.cl[b].set_node(idb, NODE_HEALTH, health(0, true));
            near(&mut w, a, b, 2_000);
            // Beto runs Ana over.
            w.cl[b].set_node(idb, NODE_HEALTH, health(200, false));
            w.cl[b].send_blob(blob::KIND_HIT, &blob::hit(ida, 200, 0));
            near(&mut w, a, b, 2_000);
            w.cl[a].set_node(ida, NODE_HEALTH, health(0, true));
            near(&mut w, a, b, 3_000);
            let want = vec!["Ana killed Beto".to_string(), "Beto died".into(), "Beto ran over Ana".into()];
            assert_eq!(deaths(&w.cl[a]), want, "seed {seed}: Ana's chat");
            assert_eq!(deaths(&w.cl[b]), want, "seed {seed}: Beto's chat");
            // The scripts are told too (baseevents): who died, who killed them, with what.
            let died: Vec<(u16, Option<u16>, u64)> = w
                .core
                .take_script_in()
                .into_iter()
                .filter_map(|i| match i {
                    vimp_server::ScriptIn::Died { victim, killer, weapon, pos, .. } => {
                        assert!(pos.is_some(), "where the victim was");
                        Some((victim, killer, weapon))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(died, vec![(idb, Some(ida), PISTOL), (idb, None, 0), (ida, Some(idb), 0)], "seed {seed}");
        }
        // A hit too long before the death is no kill; with vimp_death_messages off, no line at all.
        let (mut w, a, b) = two(Config::default(), 0.0, 3);
        let idb = w.id(b);
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 50, PISTOL));
        near(&mut w, a, b, 11_000);
        w.cl[b].set_node(idb, NODE_HEALTH, health(0, true));
        near(&mut w, a, b, 1_000);
        assert_eq!(deaths(&w.cl[a]), vec!["Beto died".to_string()]);
        let (mut w, a, b) = two(Config { death_messages: false, ..Config::default() }, 0.0, 4);
        let idb = w.id(b);
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 50, PISTOL));
        near(&mut w, a, b, 1_000);
        w.cl[b].set_node(idb, NODE_HEALTH, health(0, true));
        near(&mut w, a, b, 1_000);
        assert!(deaths(&w.cl[a]).is_empty());
    }

    #[test]
    fn with_vimp_pvp_off_no_hit_arrives() {
        let cfg = Config { pvp: vimp_server::pvp::Rule::Off, ..Config::default() };
        let (mut w, a, b) = two(cfg, 0.10, 4);
        let idb = w.id(b);
        assert_eq!(rule(&w.cl[a]), Some(blob::PVP_OFF));
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 34, PISTOL));
        w.cl[b].send_blob(blob::KIND_CHAT, "/pvp".as_bytes());
        near(&mut w, a, b, 3_000);
        assert!(hurts(&w.cl[b]).is_empty());
        assert_eq!(w.core.pvp.stats.refused_rule_off, 1);
        assert!(chat(&w.cl[b]).iter().any(|l| l == "PvP is off on this server."), "{:?}", chat(&w.cl[b]));
    }

    /// More than the burst at once: the rest is dropped; later, at the rate, they pass again.
    #[test]
    fn hits_past_the_rate_are_dropped() {
        let calm = Conditions { loss: 0.0, duplicate: 0.0, delay_ms: 20, jitter_ms: 0 };
        let mut w = World::with(Config::default(), calm, 5);
        let a = w.add("Ana");
        let b = w.add("Beto");
        for i in [a, b] {
            w.cl[i].send_blob(blob::KIND_HELLO_COMBAT, &[]);
        }
        near(&mut w, a, b, 1_000);
        let idb = w.id(b);
        for _ in 0..80 {
            w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 5, PISTOL));
        }
        near(&mut w, a, b, 300);
        let got = hurts(&w.cl[b]).len();
        assert!((30..=40).contains(&got), "the burst of 30 and a few more at 20/s: {got}");
        assert_eq!(w.core.combat.hits_dropped as usize, 80 - got);
        near(&mut w, a, b, 2_000);
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 5, PISTOL));
        near(&mut w, a, b, 500);
        assert_eq!(hurts(&w.cl[b]).len(), got + 1, "refilled");
    }

    /// /passive: hits on or by a passive player are refused; the others are told; /pvp takes 30 s; after hurting
    /// someone a player can't go passive. The state is kept by license: coming back keeps the lock.
    #[test]
    fn passive_mode_and_its_cooldowns() {
        let (mut w, a, b) = two(Config::default(), 0.20, 6);
        let (ida, idb) = (w.id(a), w.id(b));
        w.cl[b].send_blob(blob::KIND_CHAT, "/passive".as_bytes());
        near(&mut w, a, b, 2_000);
        assert!(chat(&w.cl[b]).iter().any(|l| l.starts_with("Passive mode on")), "{:?}", chat(&w.cl[b]));
        assert!(chat(&w.cl[a]).iter().any(|l| l == "Beto is in passive mode."), "{:?}", chat(&w.cl[a]));
        assert!(!chat(&w.cl[a]).iter().any(|l| l.contains("/passive")), "the command is not relayed as chat");
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 20, PISTOL));
        w.cl[b].send_blob(blob::KIND_HIT, &blob::hit(ida, 20, PISTOL));
        near(&mut w, a, b, 2_000);
        assert!(hurts(&w.cl[b]).is_empty() && hurts(&w.cl[a]).is_empty());
        assert_eq!(w.core.pvp.stats.refused_passive, 2);
        // Back to PvP: 30 s of countdown.
        w.cl[b].send_blob(blob::KIND_CHAT, "/pvp".as_bytes());
        near(&mut w, a, b, 10_000);
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 20, PISTOL));
        near(&mut w, a, b, 1_000);
        assert!(hurts(&w.cl[b]).is_empty(), "still counting down");
        near(&mut w, a, b, 21_000);
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 20, PISTOL));
        near(&mut w, a, b, 1_000);
        assert_eq!(hurts(&w.cl[b]), vec![(ida, 20, PISTOL)]);
        // Ana hurt Beto: she can't go passive now.
        w.cl[a].send_blob(blob::KIND_CHAT, "/passive".as_bytes());
        near(&mut w, a, b, 2_000);
        assert!(chat(&w.cl[a]).iter().any(|l| l.contains("passive mode unlocks in")), "{:?}", chat(&w.cl[a]));
        w.cl[a].send_blob(blob::KIND_CHAT, "/pvp status".as_bytes());
        near(&mut w, a, b, 2_000);
        assert!(chat(&w.cl[a]).iter().any(|l| l.starts_with("Server PvP rule: on. PvP is on for you. Passive mode unlocks")));
    }

    /// weaponDamageEvent: a handler that cancels keeps the hit from its victim; one that does not lets it through.
    #[test]
    fn a_canceled_weapon_damage_event_is_not_delivered() {
        use vimp_server::resources::Resource;
        use vimp_server::script::Runtime;
        let dir = std::env::temp_dir().join(format!("vimp-sim-wde-{}", std::process::id())).join("guard");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("fxmanifest.lua"), "fx_version 'cerulean'\nserver_script 'server.lua'\n").unwrap();
        std::fs::write(
            dir.join("server.lua"),
            r#"
            AddEventHandler('weaponDamageEvent', function(sender, data)
                print(('damage %s -> %s %s %s'):format(source, data.hitGlobalId, data.weaponDamage, data.weaponType))
                if data.weaponDamage >= 100 then CancelEvent() end
            end)
            "#,
        )
        .unwrap();
        let m = std::fs::read_to_string(dir.join("fxmanifest.lua")).unwrap();
        let res = Resource { name: "guard".into(), dir: dir.clone(), manifest: vimp_server::resources::parse_manifest(&m) };
        let mut rt = Runtime::new(Default::default());
        rt.start(&res).unwrap();
        let (mut w, a, b) = two(Config::default(), 0.20, 7);
        w.core.script_damage = true;
        let (ida, idb) = (w.id(a), w.id(b));
        let mut log = Vec::new();
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 40, PISTOL));
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 120, PISTOL));
        w.cl[a].send_blob(blob::KIND_HIT, &blob::hit(idb, 60, PISTOL));
        w.run(4_000, |w| {
            w.walk(a, at(0.0));
            w.walk(b, at(5.0));
            pump(w, &mut rt, &mut log);
        });
        assert_eq!(hurts(&w.cl[b]), vec![(ida, 40, PISTOL), (ida, 60, PISTOL)], "{log:?}");
        assert_eq!(w.core.combat.hits_canceled, 1);
        assert!(log.iter().any(|l| l.contains(&format!("damage {ida} -> {idb} 120 {PISTOL}"))), "{log:?}");
    }

    /// SHOOT events past the caps (a target that is not a number, or farther than a sniper reaches) are not relayed.
    #[test]
    fn bad_shots_are_not_relayed() {
        use vimp_proto::{read_shot, shot, EVENT_SHOOT};
        let (mut w, a, b) = two(Config::default(), 0.0, 8);
        let ida = w.id(a);
        for t in [[1.0, 2.0, 3.0], [f32::NAN, 0.0, 0.0], [5000.0, 0.0, 0.0], [4.0, 5.0, 6.0]] {
            let l = w.local(a);
            w.cl[a].event(ida, EVENT_SHOOT, shot(t), l);
            near(&mut w, a, b, 100);
        }
        near(&mut w, a, b, 2_000);
        let got: Vec<[f32; 3]> =
            w.cl[b].events.iter().filter(|e| e.0 == ida && e.2 == EVENT_SHOOT).filter_map(|e| read_shot(&e.3)).collect();
        assert_eq!(got, vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
        assert_eq!(w.core.combat.shots_dropped, 2);
    }
}

/// The default hardcap resource: with sv_maxclients 1 the second player is told the server is full.
#[test]
fn hardcap_refuses_past_sv_maxclients() {
    use vimp_server::resources::Resource;
    use vimp_server::script::Runtime;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/example/resources/hardcap");
    let mut w = World::new(Conditions::PERFECT, 29);
    w.core.ask_before_joining(true);
    let mut rt = Runtime::new(std::collections::HashMap::from([("sv_maxclients".to_string(), ("1".to_string(), false))]));
    rt.start(&Resource::load("hardcap", &dir).unwrap()).unwrap();
    let mut log = Vec::new();
    let knock = |w: &mut World, rt: &mut Runtime, log: &mut Vec<String>, name: &str| {
        w.cl.push(Client::new(name));
        w.skew.push(1_000_000 * w.cl.len() as u64 + 37);
        w.dead.push(false);
        let i = w.cl.len() - 1;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(1));
            w.frame();
            pump(w, rt, log);
        }
        i
    };
    let ana = knock(&mut w, &mut rt, &mut log, "Ana");
    let bo = knock(&mut w, &mut rt, &mut log, "Bo");
    assert!(w.cl[ana].id.is_some(), "{:?}", w.cl[ana].refused);
    assert!(w.cl[bo].id.is_none());
    assert_eq!(w.cl[bo].refused.as_deref(), Some("This server is full (1 players)."), "{log:?}");
}

/// The default sessionmanager resource keeps the list of who is in.
#[test]
fn sessionmanager_lists_who_is_in() {
    use vimp_server::resources::Resource;
    use vimp_server::script::{Out, Runtime};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/example/resources/sessionmanager");
    let mut rt = Runtime::new(Default::default());
    rt.start(&Resource::load("sessionmanager", &dir).unwrap()).unwrap();
    let said = |rt: &mut Runtime| {
        assert!(rt.command("session", 0));
        rt.tick();
        let mut lines: Vec<String> =
            rt.take_out().into_iter().filter_map(|o| if let Out::Print(s) = o { Some(s) } else { None }).collect();
        lines.sort();
        lines
    };
    rt.player_joined(1, "Ana", "127.0.0.1:1", None);
    rt.player_joined(2, "Bo", "127.0.0.1:2", None);
    assert_eq!(said(&mut rt), ["[sessionmanager] [1] Ana, 0 s", "[sessionmanager] [2] Bo, 0 s"]);
    rt.player_dropped(1, "left");
    assert_eq!(said(&mut rt), ["[sessionmanager] [2] Bo, 0 s"]);
}

/// The default admin resource: its commands need ACE, answer in the chat, and move players by an event.
#[test]
fn admin_commands_need_the_right_and_move_players() {
    use vimp_server::resources::Resource;
    use vimp_server::script::{Out, Runtime};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/example/resources/admin");
    let mut rt = Runtime::new(Default::default());
    rt.start(&Resource::load("admin", &dir).unwrap()).unwrap();
    for line in ["players", "tp", "bring", "announce"] {
        assert!(rt.command(&format!("add_ace group.admin command.{line} allow"), 0));
    }
    assert!(rt.command("add_principal identifier.license:aa group.admin", 0));
    rt.player_joined(1, "Ana", "127.0.0.1:1", Some("aa"));
    rt.player_joined(2, "Bo Peep", "127.0.0.1:2", Some("bb"));
    rt.set_player_pos(1, Some([0.0, 0.0, 10.0]));
    rt.set_player_pos(2, Some([30.0, 40.0, 10.0]));
    rt.take_out();
    // What a command said to whom, and whom it moved.
    let run = |rt: &mut Runtime, line: &str, src: u16| {
        assert!(rt.command(line, src), "{line}");
        rt.tick();
        let (mut said, mut moved) = (Vec::new(), Vec::new());
        for o in rt.take_out() {
            match o {
                Out::Chat { target, line } => said.push((target, line)),
                Out::ClientEvent { target, name, .. } if name == "admin:teleport" => moved.push(target),
                _ => {}
            }
        }
        said.sort_by_key(|s| s.0);
        (said, moved)
    };
    let (said, _) = run(&mut rt, "/players", 1);
    let lines: Vec<&str> = said.iter().map(|s| s.1.as_str()).collect();
    assert_eq!(lines, ["admin: 2 player(s)", "admin: #1 Ana (you)", "admin: #2 Bo Peep, 50 m"]);
    assert_eq!(run(&mut rt, "/tp bo", 1), (vec![(1, "admin: to Bo Peep".to_string())], vec![1]));
    let (said, moved) = run(&mut rt, "/bring 2", 1);
    assert_eq!((said.len(), moved), (2, vec![2]));
    assert_eq!(run(&mut rt, "/announce hello all", 1), (vec![(-1, "ANNOUNCEMENT: hello all".to_string())], vec![]));
    assert_eq!(run(&mut rt, "/tp nobody", 1), (vec![(1, "admin: no player nobody".to_string())], vec![]));
    for line in ["/players", "/tp 1", "/bring 1", "/announce x"] {
        let name = line.split_whitespace().next().unwrap().trim_start_matches('/');
        let denied = format!("Access denied for command {name}.");
        assert_eq!(run(&mut rt, line, 2), (vec![(2, denied)], vec![]), "{line}");
    }
    // The server window sees licenses.
    assert!(rt.command("players", 0));
    rt.tick();
    let printed: Vec<Out> = rt.take_out();
    assert!(printed.contains(&Out::Print("[admin] #2 Bo Peep, license:bb".into())), "{printed:?}");
}

/// A chat line "/name ..." of a command a resource registered goes to the scripts, not to the other
/// players; any other line stays a chat line.
#[test]
fn a_resource_command_typed_in_the_chat_is_not_shown_to_the_others() {
    use vimp_proto::blob;
    use vimp_server::ScriptIn;
    let mut w = World::new(Conditions::PERFECT, 23);
    let a = w.add("Ana");
    let b = w.add("Bo");
    for i in [a, b] {
        w.cl[i].send_blob(blob::KIND_HELLO_CHAT, &[]);
    }
    w.core.set_script_commands(["players".to_string()]);
    w.run(2_000, |_| {});
    w.core.take_script_in();
    w.cl[b].blobs.clear();
    w.cl[a].send_blob(blob::KIND_CHAT, b"/Players now");
    w.run(2_000, |_| {});
    let from = w.id(a);
    assert_eq!(w.core.take_script_in(), vec![ScriptIn::Command { from, line: "/Players now".into() }]);
    assert!(w.cl[b].blobs.is_empty(), "not a chat line");

    w.cl[a].send_blob(blob::KIND_CHAT, b"/nothing");
    w.run(2_000, |_| {});
    assert!(w.core.take_script_in().is_empty());
    assert!(w.cl[b].blobs.iter().any(|(kind, _)| *kind == blob::KIND_CHAT), "an unknown word is a chat line, as before");
}

/// Weapons on the ground: one player drops, everyone who takes part sees it, the first near enough to ask gets it and
/// everyone sees it go; a player who joins late is sent what lies there; an older client is sent none of it.
#[test]
fn a_dropped_weapon_is_seen_by_all_and_taken_once_with_20_percent_loss() {
    use vimp_proto::blob;
    const PISTOL: u64 = 0x1B06_D571;
    let mut w = World::new(Conditions::bad(0.20), 31);
    let a = w.add("Ana");
    let b = w.add("Bruno");
    let c = w.add("Carla");
    let old = w.add("Viejo");
    for i in [a, b, c] {
        w.cl[i].send_blob(blob::KIND_HELLO_DROPS, &[]);
    }
    let pos = |x: f32| Pose { pos: [x, 0.0, 0.0], ..Pose::default() };
    w.run(2_000, |w| {
        w.walk(a, pos(0.0));
        w.walk(b, pos(2.0));
        w.walk(c, pos(3.0));
    });
    let dropped = |cl: &Client| -> Vec<blob::Dropped> {
        cl.blobs.iter().filter(|(k, _)| *k == blob::KIND_DROPPED).filter_map(|(_, b)| blob::read_dropped(b)).collect()
    };
    let picked = |cl: &Client| -> Vec<(u32, u16)> {
        cl.blobs.iter().filter(|(k, _)| *k == blob::KIND_PICKED).filter_map(|(_, b)| blob::read_picked(b)).collect()
    };
    for i in [a, b, c] {
        assert!(w.cl[i].blobs.iter().any(|(k, _)| *k == blob::KIND_HELLO_DROPS), "the server says it takes drops");
    }
    w.cl[a].send_blob(blob::KIND_DROP, &blob::drop(PISTOL, 60, [1.0, 0.0, 0.0]));
    // A drop far from its player is refused.
    w.cl[a].send_blob(blob::KIND_DROP, &blob::drop(PISTOL, 60, [500.0, 0.0, 0.0]));
    w.run(2_000, |w| {
        w.walk(a, pos(0.0));
        w.walk(b, pos(2.0));
        w.walk(c, pos(3.0));
    });
    let seen = dropped(&w.cl[b]);
    assert_eq!(seen.len(), 1, "{seen:?}");
    let d = seen[0];
    assert_eq!((d.by, d.weapon, d.ammo, d.pos), (w.id(a), PISTOL, 60, [1.0, 0.0, 0.0]));
    assert_eq!(dropped(&w.cl[a]), vec![d], "the dropper sees it too");
    assert_eq!(dropped(&w.cl[c]), vec![d]);
    // Both ask; whoever's PICKUP comes first gets it, and everyone is told the same taker.
    w.cl[b].send_blob(blob::KIND_PICKUP, &blob::pickup(d.id));
    w.cl[c].send_blob(blob::KIND_PICKUP, &blob::pickup(d.id));
    w.run(3_000, |w| {
        w.walk(a, pos(0.0));
        w.walk(b, pos(2.0));
        w.walk(c, pos(3.0));
    });
    let taker = picked(&w.cl[a]);
    assert_eq!(taker.len(), 1, "{taker:?}");
    assert_eq!(taker[0].0, d.id);
    assert!(taker[0].1 == w.id(b) || taker[0].1 == w.id(c));
    for i in [b, c] {
        assert!(picked(&w.cl[i]).contains(&taker[0]), "everyone hears who took it");
    }
    assert!(w.core.drops.is_empty());
    // A second drop lies there when someone joins late: they are sent it.
    w.cl[a].send_blob(blob::KIND_DROP, &blob::drop(PISTOL, 0, [0.5, 0.0, 0.0]));
    w.run(1_500, |w| w.walk(a, pos(0.0)));
    let late = w.add("Tarde");
    w.cl[late].send_blob(blob::KIND_HELLO_DROPS, &[]);
    w.run(2_000, |_| {});
    let got = dropped(&w.cl[late]);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].pos, [0.5, 0.0, 0.0]);
    // It lies 5 minutes, then everyone is told it is gone (taken by no one).
    w.run(vimp_server::drops::TTL_MS + 1_000, |_| {});
    assert!(picked(&w.cl[late]).contains(&(got[0].id, 0)));
    assert!(w.core.drops.is_empty());
    // A client that never said HELLO_DROPS gets none of these blobs.
    assert!(w.cl[old].blobs.iter().all(|(k, _)| ![blob::KIND_DROPPED, blob::KIND_PICKED, blob::KIND_HELLO_DROPS].contains(k)));
}

#[test]
fn player_scope_events_fire_when_players_enter_and_leave_range() {
    use vimp_server::ScriptIn;
    let mut core = Core::new(Config::default());
    core.on_datagram(addr(1), &Msg::Hello { version: vimp_proto::VERSION, name: "Ana".into() }.encode(), 0);
    core.on_datagram(addr(2), &Msg::Hello { version: vimp_proto::VERSION, name: "Bob".into() }.encode(), 0);
    let ids = core.player_ids();
    let ida = ids[0];
    let idb = ids[1];
    core.take_script_in();
    let here = Pose { pos: [0.0, 0.0, 0.0], ..Default::default() };
    let far = Pose { pos: [500.0, 0.0, 0.0], ..Default::default() };
    let near = Pose { pos: [5.0, 0.0, 0.0], ..Default::default() };
    core.on_datagram(addr(1), &Msg::Move { net: ida, seq: 1, t: 100, pose: here }.encode(), 100);
    core.on_datagram(addr(2), &Msg::Move { net: idb, seq: 1, t: 100, pose: far }.encode(), 100);
    for t in (0..10).map(|i| 200 + i * 50) {
        core.step(t);
    }
    core.on_datagram(addr(2), &Msg::Move { net: idb, seq: 2, t: 500, pose: far }.encode(), 500);
    for t in (0..10).map(|i| 600 + i * 50) {
        core.step(t);
    }
    core.on_datagram(addr(2), &Msg::Move { net: idb, seq: 3, t: 900, pose: near }.encode(), 900);
    for t in (0..10).map(|i| 1000 + i * 50) {
        core.step(t);
    }
    core.on_datagram(addr(2), &Msg::Move { net: idb, seq: 4, t: 1200, pose: far }.encode(), 1200);
    for t in (0..15).map(|i| 1300 + i * 50) {
        core.step(t);
    }
    let ins = core.take_script_in();
    let entered = ins
        .iter()
        .filter(|i| matches!(i, ScriptIn::PlayerScope { for_player, other, entered: true } if *for_player == ida && *other == idb))
        .count();
    let left = ins
        .iter()
        .filter(|i| matches!(i, ScriptIn::PlayerScope { for_player, other, entered: false } if *for_player == ida && *other == idb))
        .count();
    assert!(entered >= 1, "scope in: {ins:?}");
    assert!(left >= 1, "scope out: {ins:?}");
}

#[test]
fn routing_buckets_hide_players_in_other_worlds() {
    let mut core = Core::new(Config::default());
    core.on_datagram(addr(1), &Msg::Hello { version: vimp_proto::VERSION, name: "Ana".into() }.encode(), 0);
    core.on_datagram(addr(2), &Msg::Hello { version: vimp_proto::VERSION, name: "Bob".into() }.encode(), 0);
    let ids = core.player_ids();
    let (ida, idb) = (ids[0], ids[1]);
    assert!(core.set_player_routing_bucket(idb, 3));
    let pose = Pose { pos: [0.0, 0.0, 0.0], ..Default::default() };
    core.on_datagram(addr(1), &Msg::Move { net: ida, seq: 1, t: 1, pose }.encode(), 1);
    core.on_datagram(addr(2), &Msg::Move { net: idb, seq: 1, t: 1, pose }.encode(), 1);
    core.step(50);
    let mut sees = |id: u16| {
        core.take_out()
            .into_iter()
            .filter(|(a, _)| *a == if id == ida { addr(1) } else { addr(2) })
            .flat_map(|(_, m)| match Msg::decode(&m) {
                Some(Msg::Snapshot { moved, .. }) => moved.into_iter().map(|x| x.net).collect::<Vec<_>>(),
                _ => vec![],
            })
            .collect::<Vec<_>>()
    };
    assert!(sees(ida).is_empty(), "Ana must not see Bob in bucket 3");
}

/// vimp_client_logs: a game that offers its log is asked for it, and what it sends comes out for its file in order,
/// with 20 % loss; a game that does not offer it, or a server with it off, gets no ask; over the rate is cut and said.
#[test]
fn client_logs_reach_their_file_in_order_with_20_percent_loss() {
    use vimp_proto::blob;
    let mut cfg = Config::default();
    cfg.client_logs = true;
    let mut w = World::with(cfg, Conditions::bad(0.20), 41);
    let a = w.add("Ana Ñ/..");
    let quiet = w.add("Callado");
    w.cl[a].send_blob(blob::KIND_HELLO_LOGS, &[]);
    w.run(2_000, |_| {});
    assert!(w.cl[a].blobs.iter().any(|(k, _)| *k == blob::KIND_HELLO_LOGS), "the server asks for the log");
    assert!(w.cl[quiet].blobs.iter().all(|(k, _)| *k != blob::KIND_HELLO_LOGS), "nor asks a game that did not offer it");
    let mut sent = String::new();
    for i in 0..200 {
        let chunk = format!("[12:00:{:02}.000] line {i}\x01\n", i % 60);
        sent.push_str(&chunk.replace('\x01', "?"));
        w.cl[a].send_blob(blob::KIND_LOG, chunk.as_bytes());
        w.run(20, |_| {});
    }
    w.run(3_000, |_| {});
    let out = w.core.take_client_logs();
    let file = &out[0].0;
    assert!(out.iter().all(|(f, _)| f == file), "one file for the visit");
    assert!(file.ends_with(&format!("-Ana_____-id{}.log", w.id(a))) && file.matches('/').count() == 1, "{file}");
    let head = String::from_utf8(out[0].1.clone()).unwrap();
    assert!(head.starts_with("# VI:MP client log of Ana Ñ/.."), "{head}");
    let body: String = out[1..].iter().map(|(_, t)| String::from_utf8(t.clone()).unwrap()).collect();
    assert_eq!(body, sent, "every line, in order, control characters made '?'");
    // More than CLIENT_LOG_RATE in one second: the rest is dropped, and the next piece says how much.
    let big = vec![b'x'; blob::LOG_CHUNK];
    for _ in 0..(vimp_server::CLIENT_LOG_RATE / blob::LOG_CHUNK * 4) {
        w.cl[a].send_blob(blob::KIND_LOG, &big);
    }
    w.run(1_500, |_| {});
    w.cl[a].send_blob(blob::KIND_LOG, b"after\n");
    w.run(1_500, |_| {});
    let text: String = w.core.take_client_logs().iter().map(|(_, t)| String::from_utf8_lossy(t).into_owned()).collect();
    assert!(text.contains("bytes of this log dropped") && text.ends_with("after\n"), "{}", &text[text.len().saturating_sub(200)..]);
    // Off (the default): no ask, nothing kept.
    let mut w = World::new(Conditions::bad(0.0), 42);
    let b = w.add("Bruno");
    w.cl[b].send_blob(blob::KIND_HELLO_LOGS, &[]);
    w.run(1_000, |_| {});
    w.cl[b].send_blob(blob::KIND_LOG, b"nothing\n");
    w.run(1_000, |_| {});
    assert!(w.cl[b].blobs.iter().all(|(k, _)| *k != blob::KIND_HELLO_LOGS));
    assert!(w.core.take_client_logs().is_empty());
}

#[test]
fn utc_dates_and_file_safe_names() {
    assert_eq!(vimp_server::utc(0), (1970, 1, 1, 0, 0, 0));
    assert_eq!(vimp_server::utc(1_798_000_000), (2026, 12, 23, 4, 26, 40));
    assert_eq!(vimp_server::utc(951_782_400), (2000, 2, 29, 0, 0, 0));
    assert_eq!(vimp_server::file_safe("a b/c\\d..e"), "a_b_c_d__e");
    assert_eq!(vimp_server::file_safe(""), "player");
}

#[test]
fn shared_population_one_host_per_area_and_its_people_go_with_it() {
    use vimp_proto::{blob, ENTITY_PED, ENTITY_TRAFFIC};
    let roles = |w: &World, i: usize| -> Vec<u8> { w.cl[i].blobs.iter().filter(|b| b.0 == blob::KIND_POPULATION).map(|b| b.1[0]).collect() };
    // Off by default: nobody is told anything, and a person cannot be claimed.
    let mut w = World::new(Conditions::bad(0.0), 3);
    let a = w.add("Ana");
    w.run(2500, |w| w.walk(a, at(0.0)));
    assert!(roles(&w, a).is_empty());
    w.cl[a].claim(1, ENTITY_PED);
    w.run(1000, |w| w.walk(a, at(0.0)));
    assert!(w.cl[a].mine.is_empty(), "no shared population: no people");

    let mut w = World::new(Conditions::bad(0.10), 4);
    w.core.cfg.population = 4;
    let (a, b, c) = (w.add("Ana"), w.add("Beto"), w.add("Caro"));
    let walk = |w: &mut World| {
        w.walk(a, at(0.0));
        w.walk(b, at(40.0));
        w.walk(c, at(2000.0));
    };
    w.run(4000, walk);
    let (ida, idb, idc) = (w.id(a), w.id(b), w.id(c));
    assert_eq!(w.core.population_role(ida), blob::POP_HOST, "the first in an area hosts");
    assert_eq!(w.core.population_role(idb), blob::POP_GUEST, "40 m from a host");
    assert_eq!(w.core.population_role(idc), blob::POP_HOST, "2 km away: an area of its own");
    assert_eq!(roles(&w, a).last(), Some(&blob::POP_HOST));
    let told = w.cl[a].blobs.iter().rev().find(|b| b.0 == blob::KIND_POPULATION).unwrap().1.clone();
    assert_eq!(told, vec![blob::POP_HOST, 4, 2, 120, 0], "role, people, cars, radius");
    // A guest's claims of people are refused; the host's go up to its limits (4 people, 2 cars).
    w.cl[b].claim(1, ENTITY_PED);
    for l in 1..=6 {
        w.cl[a].claim(l, ENTITY_PED);
    }
    for l in 11..=13 {
        w.cl[a].claim(l, ENTITY_TRAFFIC);
    }
    w.run(2000, walk);
    assert!(w.cl[b].mine.is_empty());
    assert_eq!(w.cl[a].mine.len(), 6, "4 people and 2 cars: {:?}", w.cl[a].mine);
    let person = w.cl[a].mine[&1];
    let car = w.cl[a].mine[&11];
    w.run(2000, |w| {
        walk(w);
        if w.now % 50 == 0 {
            let l = w.local(a);
            w.cl[a].send_move(person, at(5.0), l);
            w.cl[a].send_move(car, at(9.0), l);
        }
    });
    assert_eq!((w.cl[b].remotes[&person].owner, w.cl[b].remotes[&person].kind), (ida, ENTITY_PED));
    assert_eq!(w.cl[b].remotes[&car].kind, ENTITY_VEHICLE, "a traffic car is a vehicle to the others");
    // The host walks away: B hosts its own area now, and A's people and cars are gone from B's game.
    w.run(4000, |w| {
        w.walk(a, at(900.0));
        w.walk(b, at(40.0));
        w.walk(c, at(2000.0));
    });
    assert_eq!(w.core.population_role(idb), blob::POP_HOST);
    assert!(!w.cl[b].remotes.contains_key(&person) && !w.cl[b].remotes.contains_key(&car), "left behind by its host: removed");
    assert_eq!(w.core.population_role(ida), blob::POP_HOST, "alone at 900 m: a host still");
    // B, hosting now, shares a car beside C's way; when B leaves, the car goes with it, never handed to anyone.
    w.cl[b].claim(21, ENTITY_TRAFFIC);
    w.run(1500, |w| {
        w.walk(a, at(900.0));
        w.walk(b, at(40.0));
        w.walk(c, at(2000.0));
    });
    let bcar = w.cl[b].mine[&21];
    w.run(1500, |w| {
        w.walk(a, at(900.0));
        w.walk(b, at(40.0));
        if w.now % 50 == 0 {
            let l = w.local(b);
            w.cl[b].send_move(bcar, at(45.0), l);
        }
    });
    assert_eq!(w.core.vehicle_owner(bcar), Some((idb, 0)));
    for _ in 0..8 {
        let bye = w.cl[b].bye();
        w.net.send(w.now, b + 1, SERVER, bye);
    }
    w.dead[b] = true;
    w.run(3000, |w| w.walk(a, at(900.0)));
    assert_eq!(w.core.vehicle_owner(bcar), None, "the traffic car went with its host");
}

#[test]
fn population_hosts_stay_put_and_buckets_are_apart() {
    use std::collections::HashSet;
    use vimp_server::population_hosts;
    let p = |id: u16, bucket: i32, x: f32| (id, bucket, [x, 0.0, 0.0]);
    let none = HashSet::new();
    assert_eq!(population_hosts(&[p(1, 0, 0.0), p(2, 0, 100.0), p(3, 0, 200.0)], &none, 150.0), HashSet::from([1, 3]));
    // 2 hosted before: it keeps hosting, and 1 and 3 (within 150 m of it) do not.
    assert_eq!(population_hosts(&[p(1, 0, 0.0), p(2, 0, 100.0), p(3, 0, 200.0)], &HashSet::from([2]), 150.0), HashSet::from([2]));
    // Another routing bucket is another world.
    assert_eq!(population_hosts(&[p(1, 0, 0.0), p(2, 7, 10.0)], &none, 150.0), HashSet::from([1, 2]));
}

#[test]
fn a_person_made_by_a_server_script_stands_for_everyone_near() {
    let mut w = World::new(Conditions::bad(0.05), 52);
    let (a, b) = (w.add("Ana"), w.add("Beto"));
    w.cl[a].hello_vehicles();
    w.cl[b].hello_vehicles();
    let walk = |w: &mut World| {
        w.walk(a, at(0.0));
        w.walk(b, at(20.0));
    };
    w.run(1500, walk);
    let net = vimp_server::SCRIPT_ID_FIRST + 9;
    let model = vimp_proto::model::model_key("a_m_m_aa_bigshot_beachpop_mixed_high_00");
    assert!(w.core.create_script_ped(net, model, [5.0, 0.0, 0.0], 90.0, 0));
    w.run(3000, walk);
    for i in [a, b] {
        let r = w.cl[i].remotes.get(&net).expect("seen by both");
        assert_eq!((r.owner, r.kind), (0, vimp_proto::ENTITY_PED), "no player's game drives it");
        assert_eq!(read_appearance(&r.nodes[&NODE_APPEARANCE].1).map(|m| m.0), Some(model));
    }
    assert_eq!(w.core.vehicle_owner(net), None, "not a vehicle");
    assert!(w.core.delete_script_entity(net));
    w.run(2000, walk);
    assert!(!w.cl[a].remotes.contains_key(&net));
}
