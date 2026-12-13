//! The player's key: an Ed25519 key a game makes once (random) and never sends. With each answer to a server's
//! CHALLENGE it signs "vimp-identity-v1" | salt, and sends its public key and the signature after HELLO's flags:
//! u8 1, 32 bytes of public key, 64 bytes of signature (an older server reads no further). The server checks the
//! signature against the salt it made for that address and time, and gives the player the identifier
//! `vimpkey:<40 hex digits of SHA-256 of the key>`.
//!
//! Unlike `license:` (made from an install key the game sends in clear, so any server it visits could replay it
//! elsewhere), nobody who saw a HELLO can make another one: the secret stays in the game. It adds an identifier and
//! changes none: `license:` stays as it was, for the data servers already keep under it. What it does not stop: a
//! server the player is connected to relaying another server's challenge to them in real time (only a key
//! infrastructure would). (The idea of a signed identity comes from sixm and Sawgrass; written for VI:MP.)

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

/// The tag after HELLO's flags that says a public key and a signature follow.
pub const ID_ED25519: u8 = 1;

/// What is signed: the tag, then the CHALLENGE's salt.
pub fn message(salt: &[u8; 16]) -> Vec<u8> {
    let mut m = b"vimp-identity-v1".to_vec();
    m.extend_from_slice(salt);
    m
}

/// The public key and the signature of `salt` by the key made from `seed` (32 random bytes).
pub fn sign(seed: &[u8; 32], salt: &[u8; 16]) -> ([u8; 32], [u8; 64]) {
    let k = SigningKey::from_bytes(seed);
    (k.verifying_key().to_bytes(), k.sign(&message(salt)).to_bytes())
}

/// Whether `sig` is the key `pk`'s signature of `salt`.
pub fn verify(pk: &[u8; 32], salt: &[u8; 16], sig: &[u8; 64]) -> bool {
    let Ok(k) = VerifyingKey::from_bytes(pk) else { return false };
    k.verify(&message(salt), &Signature::from_bytes(sig)).is_ok()
}

/// Whether `sig` is `pk`'s signature of `msg` (any bytes: a release's SHA256SUMS.txt).
pub fn verify_bytes(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    let Ok(k) = VerifyingKey::from_bytes(pk) else { return false };
    k.verify(msg, &Signature::from_bytes(sig)).is_ok()
}

/// The signature of `msg` by the key made from `seed`, and its public key.
pub fn sign_bytes(seed: &[u8; 32], msg: &[u8]) -> ([u8; 32], [u8; 64]) {
    let k = SigningKey::from_bytes(seed);
    (k.verifying_key().to_bytes(), k.sign(msg).to_bytes())
}

/// What goes after `vimpkey:`.
pub fn key_id(pk: &[u8; 32]) -> String {
    let mut m = b"vimp-key:".to_vec();
    m.extend_from_slice(pk);
    crate::sha256::sha256(&m)[..20].iter().map(|b| format!("{b:02x}")).collect()
}

/// The identity block (tag, key, signature).
pub fn block(pk: &[u8; 32], sig: &[u8; 64]) -> Vec<u8> {
    let mut v = vec![ID_ED25519];
    v.extend_from_slice(pk);
    v.extend_from_slice(sig);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn rfc_8032_vector_and_what_vimp_asi_signs() {
        // RFC 8032, test 1: the same key and signature client/identity_test.cpp checks with the C side.
        let seed: [u8; 32] = unhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60").try_into().unwrap();
        let k = SigningKey::from_bytes(&seed);
        assert_eq!(k.verifying_key().to_bytes().to_vec(), unhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"));
        assert_eq!(
            k.sign(b"").to_bytes().to_vec(),
            unhex("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b")
        );
        let salt: [u8; 16] = core::array::from_fn(|i| i as u8);
        let (pk, sig) = sign(&seed, &salt);
        assert!(verify(&pk, &salt, &sig));
        let mut other = salt;
        other[0] ^= 1;
        assert!(!verify(&pk, &other, &sig), "another salt");
        let mut bad = sig;
        bad[10] ^= 1;
        assert!(!verify(&pk, &salt, &bad), "a changed signature");
        assert_eq!(key_id(&pk).len(), 40);
        // What the C side gives for this salt (client/identity_test.cpp checks the same).
        let hexs: String = sig.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hexs, "830fb29a50800314354eaf5979a772755a6a5106fe0390e687f9798c4aac8fe17cfae4b88e8ad89e1c9191404919584591cc3228e6e4f699f49e97d8da7cb50f");
    }
}
