//! vimp-introducer: the meeting point for servers behind a home router (NAT punching, docs/INTRODUCER.md). Run it on
//! a machine with a public address and an open UDP port (7790 by default); servers point `sv_introducer` at it and
//! players join with `room:<code>@<this host>`. It keeps rooms in memory only. With `--relay <public ip>` it also
//! passes the game for players whose punching fails (each gets a UDP port of its own: open the ephemeral range, or
//! run it where nothing filters UDP), at most 64 players and 256 KB/s each way each.
//!
//!   vimp-introducer [--bind 0.0.0.0:7790] [--relay <public ip>]

use std::net::{IpAddr, UdpSocket};
use std::time::{Duration, Instant};
use vimp_server::introducer::Service;

fn main() {
    let mut bind = format!("0.0.0.0:{}", vimp_proto::rendezvous::DEFAULT_PORT);
    let mut relay: Option<IpAddr> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--bind" => bind = args.next().unwrap_or(bind),
            "--relay" => {
                relay = Some(args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| {
                    eprintln!("--relay needs the public IP address players reach this machine at");
                    std::process::exit(2);
                }))
            }
            "-h" | "--help" => {
                println!("vimp-introducer [--bind 0.0.0.0:{}] [--relay <public ip>]", vimp_proto::rendezvous::DEFAULT_PORT);
                return;
            }
            other => {
                eprintln!("unknown argument {other} (try --help)");
                std::process::exit(2);
            }
        }
    }
    let sock = UdpSocket::bind(&bind).unwrap_or_else(|e| {
        eprintln!("cannot listen on udp {bind}: {e}");
        std::process::exit(1);
    });
    let mut svc = Service::new(sock, relay).unwrap_or_else(|e| {
        eprintln!("cannot use the socket: {e}");
        std::process::exit(1);
    });
    println!(
        "vimp-introducer {} listening on udp {bind}{}",
        env!("CARGO_PKG_VERSION"),
        relay.map(|ip| format!(", relaying at {ip}")).unwrap_or_default()
    );
    let mut next_stats = Instant::now() + Duration::from_secs(60);
    loop {
        if !svc.poll() {
            std::thread::sleep(Duration::from_millis(1));
        }
        if Instant::now() >= next_stats {
            next_stats += Duration::from_secs(60);
            svc.prune();
            println!(
                "rooms {}, registers {}, introductions {}, relays {}, relayed {} KB",
                svc.intro.rooms(),
                svc.intro.registered,
                svc.intro.introduced,
                svc.relays(),
                svc.relayed_bytes / 1024
            );
        }
    }
}
