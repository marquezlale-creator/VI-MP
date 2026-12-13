//! vimp-masterlist: a public server list (docs/MASTERLIST.md). Servers with `sv_master 1` POST heartbeats to
//! /heartbeat; the launcher reads GET /servers (verified servers) or /servers?all=1. Signed heartbeats are checked
//! (server/src/masterlist.rs); each new server is asked over UDP whether it answers before it is listed. Plain HTTP:
//! put it behind a TLS proxy (Caddy, nginx) for https://.
//!
//!   vimp-masterlist [--bind 0.0.0.0:8080] [--require-signed]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vimp_server::masterlist::{parse_http, Masterlist, MAX_BODY};

static OPEN: AtomicUsize = AtomicUsize::new(0);
const MAX_OPEN: usize = 256;

fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Asks `addr` for its INFO (3 tries, 1 s each): whether a VI:MP server answers there.
fn answers(addr: SocketAddr) -> bool {
    let Ok(sock) = UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }) else { return false };
    let _ = sock.set_read_timeout(Some(Duration::from_secs(1)));
    let mut buf = [0u8; 1500];
    for t in 0..3u64 {
        let _ = sock.send_to(&vimp_proto::info_request(t), addr);
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            if from == addr && vimp_proto::ServerInfo::decode(&buf[..n]).is_some() {
                return true;
            }
        }
    }
    false
}

fn reply(s: &mut TcpStream, code: &str, body: &str) {
    let _ = write!(
        s,
        "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn serve(mut s: TcpStream, list: Arc<Mutex<Masterlist>>, start: Instant) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let ip = match s.peer_addr() {
        Ok(a) => a.ip(),
        Err(_) => return,
    };
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    let req = loop {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
        if raw.len() > MAX_BODY + 4096 {
            return reply(&mut s, "413 Payload Too Large", r#"{"ok":false,"error":"too long"}"#);
        }
        if let Some(r) = parse_http(&raw) {
            break r;
        }
    };
    let now = start.elapsed().as_millis() as u64;
    match (req.0.as_str(), req.1.split('?').next().unwrap_or("")) {
        ("POST", "/heartbeat") => {
            let r = list.lock().unwrap().heartbeat(ip, &req.2, now, unix());
            match r {
                Ok((body, ask)) => {
                    reply(&mut s, "200 OK", &body);
                    if ask {
                        if let Some(port) = vimp_server::masterlist::parse_flat(&req.2)
                            .and_then(|f| f.into_iter().find(|f| f.0 == "port"))
                            .and_then(|f| if let vimp_server::masterlist::J::N(n) = f.1 { Some(n as u16) } else { None })
                        {
                            let addr = SocketAddr::new(ip, port);
                            if answers(addr) {
                                list.lock().unwrap().mark_verified(addr);
                            }
                        }
                    }
                }
                Err(e) => reply(&mut s, "400 Bad Request", &format!("{{\"ok\":false,\"error\":\"{}\"}}", e.replace('"', "'"))),
            }
        }
        ("GET", "/servers") => {
            let all = req.1.contains("all=1");
            let body = list.lock().unwrap().list_json(now, all);
            reply(&mut s, "200 OK", &body);
        }
        _ => reply(&mut s, "404 Not Found", r#"{"ok":false,"error":"POST /heartbeat or GET /servers"}"#),
    }
}

fn main() {
    let mut bind = "0.0.0.0:8080".to_string();
    let mut signed = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--bind" => bind = args.next().unwrap_or(bind),
            "--require-signed" => signed = true,
            "-h" | "--help" => {
                println!("vimp-masterlist [--bind 0.0.0.0:8080] [--require-signed]");
                return;
            }
            other => {
                eprintln!("unknown argument {other} (try --help)");
                std::process::exit(2);
            }
        }
    }
    let listener = TcpListener::bind(&bind).unwrap_or_else(|e| {
        eprintln!("cannot listen on tcp {bind}: {e}");
        std::process::exit(1);
    });
    println!("vimp-masterlist {} on http://{bind} ({})", env!("CARGO_PKG_VERSION"), if signed { "signed heartbeats only" } else { "signed or not" });
    let list = Arc::new(Mutex::new(Masterlist::new(signed)));
    let start = Instant::now();
    {
        let list = list.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(60));
            let mut l = list.lock().unwrap();
            l.prune(start.elapsed().as_millis() as u64);
            println!("listings {}", l.len());
        });
    }
    for conn in listener.incoming().flatten() {
        if OPEN.load(Ordering::Relaxed) >= MAX_OPEN {
            continue; // dropped: too many at once
        }
        OPEN.fetch_add(1, Ordering::Relaxed);
        let list = list.clone();
        std::thread::spawn(move || {
            serve(conn, list, start);
            OPEN.fetch_sub(1, Ordering::Relaxed);
        });
    }
}
