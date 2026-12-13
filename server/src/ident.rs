//! A player's identifier of FiveM's `license:` kind. vimp.asi makes a key once per install and says
//! it in HELLO; the server never shows the key, only its SHA-256 cut to 40 hex digits (the length of
//! FiveM's). It tells installs apart, it does not prove who somebody is: nobody vouches for the key.

pub use vimp_proto::sha256::sha256;

/// The 40 hex digits after `license:` for an install's key.
pub fn license(key: &str) -> String {
    sha256(format!("vimp-license:{key}").as_bytes())[..20].iter().map(|b| format!("{b:02x}")).collect()
}

/// `license:` made of the player's signed key (its `vimpkey:`) instead of its install key, with
/// vimp_license_from_key: nobody can claim it without the key, and it stays the same on a new install that keeps
/// the key. 40 hex digits, as the other.
pub fn license_from_key(key_id: &str) -> String {
    sha256(format!("vimp-license-from-key:{key_id}").as_bytes())[..20].iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_answers() {
        let hex = |d: &[u8]| sha256(d).iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(license("0123456789abcdef").len(), 40);
        assert_ne!(license("0123456789abcdef"), license("0123456789abcdeg"));
    }
}
