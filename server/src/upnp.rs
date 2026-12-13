//! UPnP port forwarding (IGD), so a host behind a home router needs not open the port by hand: `sv_upnp 1` in
//! server.cfg. The server finds the router (SSDP), asks it to forward its UDP port (the game) and TCP port
//! (info.json) to this PC for an hour, renews it before then, and says what the world can reach. When the router's
//! own outside address is a private or shared one (CGNAT: 100.64.0.0/10), a forward on it does not help: the server
//! says so ("double NAT") instead of claiming success.
//!
//! Only the standard library: one UDP multicast question, then plain HTTP/1.0 to the router. Ideas from sixm,
//! GotTwoApples and Menyoo DX12, which all do this; written anew for VI:MP.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// How long a forward is asked for; it is renewed at 5/6 of it.
pub const LEASE_S: u32 = 3600;
const SSDP: &str = "239.255.255.250:1900";
const SEARCH: [&str; 4] = [
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];
const SERVICES: [&str; 3] =
    ["urn:schemas-upnp-org:service:WANIPConnection:2", "urn:schemas-upnp-org:service:WANIPConnection:1", "urn:schemas-upnp-org:service:WANPPPConnection:1"];
/// The most of a router's answer read.
const MAX_BODY: usize = 1 << 20;

/// A router that forwards ports: where to send its SOAP actions, which service, and our address as it sees us.
#[derive(Debug, Clone, PartialEq)]
pub struct Gateway {
    pub control_url: String,
    pub service: String,
    pub local_ip: Ipv4Addr,
}

/// What became of the forward.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Forwarded: players reach the server at this address.
    Mapped(SocketAddr),
    /// Forwarded, but the router's outside address is itself private or shared (double NAT, CGNAT): players outside
    /// cannot reach it; the forward has to be made on the router in front, or the provider asked for a public address.
    DoubleNat(IpAddr),
    /// No router answered (UPnP off on the router, or none).
    NoRouter,
    /// The router said no, or answered something we could not read.
    Failed(String),
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Status::Mapped(a) => match a {
                SocketAddr::V4(v4) => write!(f, "forwarded: players reach this server at {a} (join code {})", vimp_proto::joincode::encode(*v4)),
                SocketAddr::V6(_) => write!(f, "forwarded: players reach this server at {a}"),
            },
            Status::DoubleNat(ip) => write!(
                f,
                "forwarded on the router, but its outside address {ip} is private or shared (double NAT or CGNAT): \
                 players outside cannot reach it; forward the port on the router in front, or ask the provider for a public address"
            ),
            Status::NoRouter => write!(f, "no router answered (turn UPnP on in the router, or forward the port by hand)"),
            Status::Failed(e) => write!(f, "the router refused: {e}"),
        }
    }
}

/// An address the world cannot reach directly: private, shared (CGNAT), loopback, link-local, multicast or reserved.
pub fn not_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_multicast()
                || v.is_unspecified()
                || v.is_broadcast()
                || (o[0] == 100 && (o[1] & 0xC0) == 64)
                || o[0] >= 240
        }
        IpAddr::V6(v) => v.is_loopback() || v.is_unspecified() || v.is_multicast(),
    }
}

/// The LOCATION of an SSDP answer, if it is a 200 with an http:// one on the address that answered.
pub fn parse_ssdp(answer: &str, from: IpAddr) -> Option<String> {
    let mut lines = answer.lines();
    if !lines.next()?.contains(" 200") {
        return None;
    }
    let loc = lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("location").then(|| v.trim().to_string())
    })?;
    let (host, _, _) = split_url(&loc)?;
    // A router names itself: an answer that sends us elsewhere is not followed.
    let ip: IpAddr = host.split(':').next()?.parse().ok()?;
    (ip == from).then_some(loc)
}

/// Asks the local network for a router (SSDP M-SEARCH), waiting `wait`. The first LOCATION that answers.
pub fn discover(wait: Duration) -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    let _ = sock.set_multicast_ttl_v4(2);
    for st in SEARCH {
        let q = format!("M-SEARCH * HTTP/1.1\r\nHOST: {SSDP}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {st}\r\n\r\n");
        let _ = sock.send_to(q.as_bytes(), SSDP);
    }
    let until = Instant::now() + wait;
    let mut buf = [0u8; 2048];
    while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        let _ = sock.set_read_timeout(Some(left));
        let Ok((n, from)) = sock.recv_from(&mut buf) else { break };
        if let Some(loc) = parse_ssdp(&String::from_utf8_lossy(&buf[..n]), from.ip()) {
            return Some(loc);
        }
    }
    None
}

/// "http://host:port/path" -> ("host:port", path, port). Only http.
fn split_url(url: &str) -> Option<(String, String, u16)> {
    let rest = url.strip_prefix("http://")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let port = match host.rsplit_once(':') {
        Some((_, p)) => p.parse().ok()?,
        None => 80,
    };
    let host = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    Some((host, path.to_string(), port))
}

/// A plain HTTP/1.0 request to the router (no chunks, the answer ends when the router closes). The status and body.
fn http(url: &str, method: &str, headers: &[(&str, &str)], body: &str) -> Result<(u16, String), String> {
    let (host, path, _) = split_url(url).ok_or_else(|| format!("not an http URL: {url}"))?;
    let addr = host.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    s.take(MAX_BODY as u64).read_to_end(&mut out).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("not an HTTP answer")?;
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    Ok((status, body))
}

/// The text inside the first `<name>...</name>` of `xml`, namespace prefixes ignored (`<u:name>`). Enough for the
/// flat answers routers give.
fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let mut at = 0;
    while let Some(i) = xml[at..].find('<') {
        let start = at + i + 1;
        let end = start + xml[start..].find('>')?;
        let inner = &xml[start..end];
        if !inner.starts_with('/') && !inner.starts_with('?') {
            let full = inner.split_whitespace().next().unwrap_or("").trim_end_matches('/');
            if full.rsplit(':').next() == Some(name) {
                let body = end + 1;
                let stop = body + xml[body..].find("</")?;
                return Some(xml[body..stop].trim());
            }
        }
        at = end;
    }
    None
}

/// Reads a router's description: the control URL of its port-forwarding service, made absolute.
pub fn gateway_of(location: &str) -> Result<Gateway, String> {
    let (status, xml) = http(location, "GET", &[], "")?;
    if status != 200 {
        return Err(format!("its description answered {status}"));
    }
    let mut found = None;
    for block in xml.split("<service>").skip(1) {
        let block = block.split("</service>").next().unwrap_or("");
        let Some(st) = tag(block, "serviceType") else { continue };
        if let Some(rank) = SERVICES.iter().position(|s| *s == st) {
            if let Some(ctl) = tag(block, "controlURL") {
                if found.as_ref().is_none_or(|(r, _, _): &(usize, String, String)| rank < *r) {
                    found = Some((rank, st.to_string(), ctl.to_string()));
                }
            }
        }
    }
    let (_, service, ctl) = found.ok_or("it has no port-forwarding service")?;
    let base = tag(&xml, "URLBase").filter(|b| b.starts_with("http://")).map(str::to_string).unwrap_or_else(|| location.to_string());
    let control_url = if ctl.starts_with("http://") {
        ctl
    } else {
        let (host, _, _) = split_url(&base).ok_or("bad base URL")?;
        format!("http://{host}{}{ctl}", if ctl.starts_with('/') { "" } else { "/" })
    };
    // Our address as the router sees us: the one we reach it from.
    let (host, _, _) = split_url(&control_url).ok_or("bad control URL")?;
    let router = host.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let probe = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    probe.connect(router).map_err(|e| e.to_string())?;
    let local_ip = match probe.local_addr().map_err(|e| e.to_string())?.ip() {
        IpAddr::V4(v) => v,
        IpAddr::V6(_) => return Err("the router is IPv6 only".into()),
    };
    Ok(Gateway { control_url, service, local_ip })
}

impl Gateway {
    fn soap(&self, action: &str, args: &[(&str, String)]) -> Result<String, String> {
        let mut inner = String::new();
        for (k, v) in args {
            inner.push_str(&format!("<{k}>{v}</{k}>"));
        }
        let body = format!(
            "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{}\">{inner}</u:{action}></s:Body></s:Envelope>",
            self.service
        );
        let soap_action = format!("\"{}#{action}\"", self.service);
        let (status, reply) = http(&self.control_url, "POST", &[("Content-Type", "text/xml; charset=\"utf-8\""), ("SOAPAction", &soap_action)], &body)?;
        if status == 200 {
            return Ok(reply);
        }
        let code = tag(&reply, "errorCode").unwrap_or("?");
        let text = tag(&reply, "errorDescription").unwrap_or("");
        Err(format!("UPnP error {code} {text}").trim().to_string())
    }

    /// Forwards `port` (`proto` "UDP" or "TCP") to this PC for `lease` seconds; a router that takes only permanent
    /// forwards (error 725) gets one with no lease.
    pub fn map(&self, port: u16, proto: &str, lease: u32, what: &str) -> Result<(), String> {
        let args = |lease: u32| {
            vec![
                ("NewRemoteHost", String::new()),
                ("NewExternalPort", port.to_string()),
                ("NewProtocol", proto.to_string()),
                ("NewInternalPort", port.to_string()),
                ("NewInternalClient", self.local_ip.to_string()),
                ("NewEnabled", "1".to_string()),
                ("NewPortMappingDescription", what.to_string()),
                ("NewLeaseDuration", lease.to_string()),
            ]
        };
        match self.soap("AddPortMapping", &args(lease)) {
            Err(e) if e.contains("725") => self.soap("AddPortMapping", &args(0)).map(|_| ()),
            r => r.map(|_| ()),
        }
    }

    pub fn unmap(&self, port: u16, proto: &str) -> Result<(), String> {
        let args = vec![("NewRemoteHost", String::new()), ("NewExternalPort", port.to_string()), ("NewProtocol", proto.to_string())];
        self.soap("DeletePortMapping", &args).map(|_| ())
    }

    pub fn external_ip(&self) -> Result<IpAddr, String> {
        let reply = self.soap("GetExternalIPAddress", &[])?;
        tag(&reply, "NewExternalIPAddress").and_then(|s| s.parse().ok()).ok_or_else(|| "no outside address in its answer".into())
    }

    /// Forwards the game's UDP port and info.json's TCP port, and says what the world reaches.
    pub fn forward(&self, port: u16) -> Status {
        if let Err(e) = self.map(port, "UDP", LEASE_S, "VI:MP server") {
            return Status::Failed(e);
        }
        // The TCP port only serves info.json to server lists: its failure is not the game's.
        let _ = self.map(port, "TCP", LEASE_S, "VI:MP server info");
        match self.external_ip() {
            Ok(ip) if not_public(ip) => Status::DoubleNat(ip),
            Ok(ip) => Status::Mapped(SocketAddr::new(ip, port)),
            Err(e) => Status::Failed(e),
        }
    }
}

/// `sv_upnp 1`: in a thread of its own, finds the router, forwards `port`, renews it at 5/6 of the lease, and sends
/// each line for the console to `log`. The forward lapses by itself an hour after the server stops.
pub fn spawn(port: u16, log: std::sync::mpsc::Sender<String>) {
    std::thread::Builder::new()
        .name("vimp-upnp".into())
        .spawn(move || {
            let Some(loc) = discover(Duration::from_secs(3)) else {
                let _ = log.send(format!("upnp: {}", Status::NoRouter));
                return;
            };
            let gw = match gateway_of(&loc) {
                Ok(g) => g,
                Err(e) => {
                    let _ = log.send(format!("upnp: the router at {loc} cannot forward ports: {e}"));
                    return;
                }
            };
            let mut last = None;
            loop {
                let st = gw.forward(port);
                if last.as_ref() != Some(&st) {
                    let _ = log.send(format!("upnp: port {port} (UDP, and TCP for info.json): {st}"));
                    last = Some(st.clone());
                }
                let wait = if matches!(st, Status::Mapped(_) | Status::DoubleNat(_)) { LEASE_S as u64 * 5 / 6 } else { 300 };
                std::thread::sleep(Duration::from_secs(wait));
            }
        })
        .expect("upnp thread");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[test]
    fn addresses_the_world_cannot_reach() {
        for ip in ["10.0.0.1", "192.168.1.1", "172.16.5.4", "100.64.0.1", "100.127.255.254", "127.0.0.1", "169.254.1.1", "0.0.0.0", "240.0.0.1"] {
            assert!(not_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "100.63.255.255", "100.128.0.1", "203.0.113.5"] {
            assert!(!not_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn ssdp_answers_are_followed_only_to_who_answered() {
        let ok = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=120\r\nLocation: http://192.168.1.1:5000/rootDesc.xml\r\nST: x\r\n\r\n";
        let ip: IpAddr = "192.168.1.1".parse().unwrap();
        assert_eq!(parse_ssdp(ok, ip).as_deref(), Some("http://192.168.1.1:5000/rootDesc.xml"));
        assert_eq!(parse_ssdp(ok, "192.168.1.66".parse().unwrap()), None, "it points somewhere else");
        assert_eq!(parse_ssdp(&ok.replace("200 OK", "404 Not Found"), ip), None);
        assert_eq!(parse_ssdp(&ok.replace("http://", "https://"), ip), None);
        assert_eq!(split_url("http://10.0.0.1/ctl"), Some(("10.0.0.1:80".into(), "/ctl".into(), 80)));
    }

    /// A router on loopback: its description, and SOAP actions answered as a real IGD would, recorded.
    fn fake_router(external: &'static str, only_permanent: bool) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut buf = vec![0u8; 65536];
                let mut got = 0;
                // Read the head, then the body by its length.
                loop {
                    let n = s.read(&mut buf[got..]).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    got += n;
                    let text = String::from_utf8_lossy(&buf[..got]).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                        if body.len() >= len {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf[..got]).to_string();
                let reply = if req.starts_with("GET /desc.xml") {
                    let desc = "<root><device><serviceList><service><serviceType>urn:schemas-upnp-org:service:Layer3Forwarding:1</serviceType><controlURL>/l3f</controlURL></service><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service></serviceList></device></root>";
                    format!("HTTP/1.0 200 OK\r\nContent-Type: text/xml\r\n\r\n{desc}")
                } else if req.starts_with("POST /ctl/IPConn") {
                    let action = req.split("#").nth(1).and_then(|a| a.split('"').next()).unwrap_or("").to_string();
                    seen2.lock().unwrap().push(format!("{action} {}", tag(&req, "NewProtocol").unwrap_or("")) + &format!(" lease={}", tag(&req, "NewLeaseDuration").unwrap_or("")));
                    if action == "AddPortMapping" && only_permanent && tag(&req, "NewLeaseDuration") != Some("0") {
                        "HTTP/1.0 500 Internal Server Error\r\n\r\n<s:Envelope><s:Body><s:Fault><detail><UPnPError><errorCode>725</errorCode><errorDescription>OnlyPermanentLeasesSupported</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>".to_string()
                    } else if action == "GetExternalIPAddress" {
                        format!("HTTP/1.0 200 OK\r\n\r\n<s:Envelope><s:Body><u:GetExternalIPAddressResponse><NewExternalIPAddress>{external}</NewExternalIPAddress></u:GetExternalIPAddressResponse></s:Body></s:Envelope>")
                    } else {
                        "HTTP/1.0 200 OK\r\n\r\n<s:Envelope><s:Body/></s:Envelope>".to_string()
                    }
                } else {
                    "HTTP/1.0 404 Not Found\r\n\r\n".to_string()
                };
                let _ = s.write_all(reply.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{port}/desc.xml"), seen)
    }

    #[test]
    fn a_router_forwards_both_ports_and_tells_its_outside_address() {
        let (loc, seen) = fake_router("203.0.113.7", false);
        let gw = gateway_of(&loc).unwrap();
        assert!(gw.control_url.ends_with("/ctl/IPConn") && gw.service.ends_with("WANIPConnection:1"), "{gw:?}");
        assert_eq!(gw.local_ip, Ipv4Addr::LOCALHOST);
        assert_eq!(gw.forward(7788), Status::Mapped("203.0.113.7:7788".parse().unwrap()));
        assert_eq!(
            *seen.lock().unwrap(),
            vec!["AddPortMapping UDP lease=3600", "AddPortMapping TCP lease=3600", "GetExternalIPAddress  lease="]
        );
        gw.unmap(7788, "UDP").unwrap();
    }

    #[test]
    fn a_shared_outside_address_is_double_nat_and_permanent_only_routers_work() {
        let (loc, seen) = fake_router("100.72.1.2", true);
        let gw = gateway_of(&loc).unwrap();
        assert_eq!(gw.forward(30120), Status::DoubleNat("100.72.1.2".parse().unwrap()));
        let s = seen.lock().unwrap();
        assert_eq!(s[0], "AddPortMapping UDP lease=3600");
        assert_eq!(s[1], "AddPortMapping UDP lease=0", "error 725: again with no lease");
        assert!(Status::DoubleNat("100.72.1.2".parse().unwrap()).to_string().contains("double NAT"));
    }

    #[test]
    fn a_router_without_forwarding_is_said_so() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Some(Ok(mut s)) = l.incoming().next() {
                let mut b = [0u8; 4096];
                let _ = s.read(&mut b);
                let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n<root><serviceList></serviceList></root>");
            }
        });
        let e = gateway_of(&format!("http://127.0.0.1:{port}/d.xml")).unwrap_err();
        assert!(e.contains("no port-forwarding service"), "{e}");
    }
}
