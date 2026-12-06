//! Shared authentication primitives (pure, no I/O, no randomness source).
//!
//! One stored secret serves both the web login and the audio handshake:
//!
//! - `key = Argon2id(password, salt)` (32 bytes), stored by the server with its salt.
//!   The password itself is never stored and never sent over UDP.
//! - **Web**: the server recomputes the key from the submitted password (over HTTPS)
//!   and compares in constant time.
//! - **Audio (UDP)**: challenge/response. The server sends the user's salt and a fresh
//!   random nonce; the client derives the key from the password and answers
//!   `HMAC-SHA256(key, nonce)`. A recorded exchange cannot be replayed (new nonce)
//!   and does not reveal the password.
//! - **Session**: both sides then derive `session_key = HMAC(key, "session" || nonce)`.
//!   Every client -> server packet carries a truncated HMAC tag under that key, so the
//!   cleartext session token alone cannot redirect, inject into or end a session.
//!
//! Limitation: the stored key is password-equivalent for the audio handshake, so the
//! users file must stay private (it lives in the server's data volume).

use argon2::{Algorithm, Argon2, Params, Version};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

pub const KEY_LEN: usize = 32;
pub const SALT_LEN: usize = 16;
pub const NONCE_LEN: usize = 16;
pub const MAC_LEN: usize = 32;
/// Truncated HMAC appended to client packets: 64 bits, enough for online forgery
/// (each guess costs the attacker a packet and the window is one session).
pub const TAG_LEN: usize = 8;

type HmacSha256 = Hmac<Sha256>;

/// Argon2id cost: 19 MiB, 2 passes (OWASP baseline). Changing it invalidates every
/// stored key, so it is part of the protocol.
const M_COST_KIB: u32 = 19 * 1024;
const T_COST: u32 = 2;

pub type Key = [u8; KEY_LEN];

/// Derives the stored/shared key from a password. Takes ~20-50 ms on purpose.
pub fn derive_key(password: &str, salt: &[u8; SALT_LEN]) -> Key {
    let params = Params::new(M_COST_KIB, T_COST, 1, Some(KEY_LEN)).expect("valid constant params");
    let mut key = [0u8; KEY_LEN];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .expect("salt and output lengths are valid");
    key
}

/// Response to an audio challenge.
pub fn challenge_response(key: &Key, nonce: &[u8; NONCE_LEN]) -> [u8; MAC_LEN] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC accepts any key");
    mac.update(nonce);
    mac.finalize().into_bytes().into()
}

/// Constant-time check of a challenge response.
pub fn verify_response(key: &Key, nonce: &[u8; NONCE_LEN], response: &[u8]) -> bool {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC accepts any key");
    mac.update(nonce);
    mac.verify_slice(response).is_ok()
}

/// `HMAC-SHA256(key, parts[0] || parts[1] || ...)`: domain-separated keyed hash used
/// for session keys, packet tags, stateless handshake cookies and decoy salts.
pub fn keyed_hash(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(key).expect("HMAC accepts any key");
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

/// Per-session key, known to the client (from the password) and the server (stored key).
pub fn session_key(key: &Key, nonce: &[u8; NONCE_LEN]) -> Key {
    keyed_hash(key, &[b"epicjam-session", nonce])
}

/// Tag authenticating one client packet (allocation-free: hot path).
pub fn packet_tag(session_key: &Key, packet: &[u8]) -> [u8; TAG_LEN] {
    let full = keyed_hash(session_key, &[packet]);
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&full[..TAG_LEN]);
    tag
}

/// Constant-time check of a packet tag.
pub fn verify_tag(session_key: &Key, packet: &[u8], tag: &[u8]) -> bool {
    let mut mac =
        <HmacSha256 as KeyInit>::new_from_slice(session_key).expect("HMAC accepts any key");
    mac.update(packet);
    tag.len() == TAG_LEN && mac.verify_truncated_left(tag).is_ok()
}

/// Constant-time equality, for comparing derived keys.
pub fn keys_equal(a: &Key, b: &Key) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_roundtrip_and_rejections() {
        let salt = [7u8; SALT_LEN];
        let key = derive_key("correct horse", &salt);
        assert_eq!(key, derive_key("correct horse", &salt), "deterministic");
        assert_ne!(key, derive_key("wrong", &salt));

        let nonce = [1u8; NONCE_LEN];
        let resp = challenge_response(&key, &nonce);
        assert!(verify_response(&key, &nonce, &resp));
        assert!(
            !verify_response(&key, &[2u8; NONCE_LEN], &resp),
            "other nonce"
        );
        assert!(!verify_response(&derive_key("wrong", &salt), &nonce, &resp));
        assert!(!verify_response(&key, &nonce, &resp[..16]), "truncated");
        assert!(keys_equal(&key, &key.clone()));
    }

    #[test]
    fn packet_tags_bind_key_and_content() {
        let sk = session_key(&[3u8; KEY_LEN], &[4u8; NONCE_LEN]);
        let tag = packet_tag(&sk, b"audio");
        assert!(verify_tag(&sk, b"audio", &tag));
        assert!(!verify_tag(&sk, b"audiO", &tag), "content changed");
        let other = session_key(&[3u8; KEY_LEN], &[5u8; NONCE_LEN]);
        assert!(!verify_tag(&other, b"audio", &tag), "other session");
        assert!(!verify_tag(&sk, b"audio", &tag[..4]), "truncated");
    }
}
