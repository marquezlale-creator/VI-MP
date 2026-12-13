//! Join codes: a server's IPv4 address and port as 10 characters (Crockford's base32, read in two groups of five,
//! "7ZK3M-9QD2H"), easier to read out or type than "203.0.113.5:7788". They need no service: the code is the
//! address. `vimp play <code>` and `vimp servers add <name> <code>` take one; the server says its own once it knows
//! the address the world reaches (sv_upnp). The idea comes from gecko-vimp's address codes; written for VI:MP.
//! Crockford's alphabet leaves out I, L, O and U; reading, i/l count as 1 and o as 0, and dashes and spaces go.

use std::net::{Ipv4Addr, SocketAddrV4};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub fn encode(a: SocketAddrV4) -> String {
    let v: u64 = (u64::from(u32::from(*a.ip())) << 16) | u64::from(a.port());
    let mut s = String::with_capacity(11);
    for i in (0..10).rev() {
        s.push(ALPHABET[((v >> (i * 5)) & 31) as usize] as char);
        if i == 5 {
            s.push('-');
        }
    }
    s
}

pub fn decode(code: &str) -> Option<SocketAddrV4> {
    let mut v: u64 = 0;
    let mut n = 0;
    for c in code.chars().filter(|c| *c != '-' && !c.is_whitespace()) {
        let c = match c.to_ascii_uppercase() {
            'I' | 'L' => '1',
            'O' => '0',
            c => c,
        };
        let d = ALPHABET.iter().position(|&x| x as char == c)? as u64;
        v = (v << 5) | d;
        n += 1;
    }
    if n != 10 {
        return None;
    }
    let port = (v & 0xFFFF) as u16;
    let ip = Ipv4Addr::from((v >> 16) as u32);
    (port != 0 && !ip.is_unspecified()).then(|| SocketAddrV4::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_forgive_typing() {
        for a in ["203.0.113.5:7788", "1.2.3.4:30120", "255.255.255.254:65535", "10.0.0.1:1"] {
            let a: SocketAddrV4 = a.parse().unwrap();
            let c = encode(a);
            assert_eq!(c.len(), 11, "{c}");
            assert_eq!(decode(&c), Some(a));
            assert_eq!(decode(&c.to_lowercase().replace('-', " ")), Some(a), "lower case, a space");
        }
        let a: SocketAddrV4 = "203.0.113.5:7788".parse().unwrap();
        let c = encode(a).replace('1', "l").replace('0', "o");
        assert_eq!(decode(&c), Some(a), "l for 1, o for 0");
        assert_eq!(decode("ABCDE"), None, "too short");
        assert_eq!(decode("ABCDE-FGHJU"), None, "U is not in the alphabet");
        assert_eq!(decode("00000-00000"), None, "no address");
        assert_eq!(decode("203.0.113.5:7788"), None, "an address is not a code");
    }
}
