//! NAT punching over real sockets on this machine: a server registers its room, a player looks it up, the server
//! punches toward the player.

use std::net::UdpSocket;
use std::time::{Duration, Instant};
use vimp_proto::rendezvous::{self, Rdv};
use vimp_server::introducer::{HostLink, Introducer};

#[test]
fn a_player_finds_the_server_through_the_introducer() {
    let intro_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let intro_addr = intro_sock.local_addr().unwrap();
    intro_sock.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = stop.clone();
    let service = std::thread::spawn(move || {
        let mut i = Introducer::new();
        let start = Instant::now();
        let mut buf = [0u8; 256];
        while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
            if let Ok((n, from)) = intro_sock.recv_from(&mut buf) {
                for (to, b) in i.handle(from, &buf[..n], start.elapsed().as_millis() as u64, 1_700_000_000) {
                    intro_sock.send_to(&b, to).unwrap();
                }
            }
        }
    });

    // The game server: its game socket registers.
    let host = UdpSocket::bind("127.0.0.1:0").unwrap();
    host.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let seed = [7u8; 32];
    let mut link = HostLink::new(intro_addr, seed);
    host.send_to(&link.poll(Instant::now(), 1_700_000_000).unwrap(), intro_addr).unwrap();
    let mut buf = [0u8; 256];
    let (n, _) = host.recv_from(&mut buf).unwrap();
    let line = link.on_packet(&buf[..n]).log;
    let room = link.room.clone().unwrap().0;
    assert!(line.unwrap().contains(&room));

    // The player: looks the room up from its game socket, while the server answers the introducer.
    let player = UdpSocket::bind("127.0.0.1:0").unwrap();
    let player_addr = player.local_addr().unwrap();
    let host_addr = host.local_addr().unwrap();
    let host_side = std::thread::spawn(move || {
        let (n, from) = host.recv_from(&mut buf).unwrap();
        assert_eq!(from, intro_addr);
        let punches = link.on_packet(&buf[..n]).send;
        for (to, b) in &punches {
            host.send_to(b, to).unwrap();
        }
        punches
    });
    let found = rendezvous::lookup(&player, intro_addr, &room, Duration::from_secs(3)).unwrap();
    assert_eq!(found, host_addr);
    let punches = host_side.join().unwrap();
    assert_eq!(punches[0].0, player_addr, "the server punches toward the player's address as the introducer saw it");
    player.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut b = [0u8; 16];
    let (n, from) = player.recv_from(&mut b).unwrap();
    assert_eq!((from, Rdv::decode(&b[..n])), (host_addr, Some(Rdv::Punch)));

    let missing = rendezvous::lookup(&player, intro_addr, "0000000000AB", Duration::from_secs(2));
    assert!(missing.unwrap_err().contains("no server in room"));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    service.join().unwrap();
}

#[test]
fn a_player_whose_punching_fails_goes_through_the_relay() {
    use vimp_server::introducer::Service;
    let svc_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let intro_addr = svc_sock.local_addr().unwrap();
    let mut svc = Service::new(svc_sock, Some("127.0.0.1".parse().unwrap())).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = stop.clone();
    let service = std::thread::spawn(move || {
        while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
            if !svc.poll() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        svc.relays()
    });
    let host = UdpSocket::bind("127.0.0.1:0").unwrap();
    host.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut link = HostLink::new(intro_addr, [8u8; 32]);
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    host.send_to(&link.poll(Instant::now(), unix).unwrap(), intro_addr).unwrap();
    let mut buf = [0u8; 2048];
    let (n, _) = host.recv_from(&mut buf).unwrap();
    link.on_packet(&buf[..n]);
    let room = link.room.clone().unwrap().0;
    // The server answers what comes to it (INTRO: its punches, which the player does not wait for; relayed data: back).
    let host_side = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let Ok((n, _)) = host.recv_from(&mut buf) else { continue };
            let r = link.on_packet(&buf[..n]);
            if let Some((from, payload)) = r.relayed {
                assert!(rendezvous::relay_tag(from).is_some(), "a relayed player has an address of its own");
                let mut answer = b"echo:".to_vec();
                answer.extend_from_slice(&payload);
                let w = link.wrap(from, &answer).expect("wrapped for the relay");
                host.send_to(&w, link.introducer).unwrap();
                return from;
            }
        }
        panic!("nothing relayed");
    });
    let player = UdpSocket::bind("127.0.0.1:0").unwrap();
    let (relay, relayed) = rendezvous::meet(&player, intro_addr, &room, Duration::from_secs(3), true).unwrap();
    assert!(relayed && relay != intro_addr, "a port of its own: {relay}");
    player.send_to(b"VM\x04ping", relay).unwrap();
    player.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut b = [0u8; 64];
    let (n, from) = player.recv_from(&mut b).unwrap();
    assert_eq!((from, &b[..n]), (relay, &b"echo:VM\x04ping"[..]));
    host_side.join().unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(service.join().unwrap(), 1);
}
