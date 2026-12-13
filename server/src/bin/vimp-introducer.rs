//! vimp-introducer: the meeting point for servers behind a home router (NAT punching, docs/INTRODUCER.md). Run it on
//! a machine with a public address and an open UDP port (7790 by default); servers point `sv_introducer` at it and
//! players join with `room:<code>@<this host>`. It keeps rooms in memory only and passes no game traffic.
//!
//!   vimp-introducer [--bind 0.0.0.0:7790]

use std::net::UdpSocket;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vimp_server::introducer::Introducer;

fn main() {
    let mut bind = format!("0.0.0.0:{}", vimp_proto::rendezvous::DEFAULT_PORT);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--bind" => bind = args.next().unwrap_or(bind),
            "-h" | "--help" => {
                println!("vimp-introducer [--bind 0.0.0.0:{}]", vimp_proto::rendezvous::DEFAULT_PORT);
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
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    println!("vimp-introducer {} listening on udp {bind}", env!("CARGO_PKG_VERSION"));
    let start = Instant::now();
    let mut intro = Introducer::new();
    let mut next_stats = Instant::now() + Duration::from_secs(60);
    let mut buf = [0u8; 256];
    loop {
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            let unix = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            for (to, b) in intro.handle(from, &buf[..n], start.elapsed().as_millis() as u64, unix) {
                let _ = sock.send_to(&b, to);
            }
        }
        if Instant::now() >= next_stats {
            next_stats += Duration::from_secs(60);
            intro.prune(start.elapsed().as_millis() as u64);
            println!("rooms {}, registers {}, introductions {}", intro.rooms(), intro.registered, intro.introduced);
        }
    }
}
