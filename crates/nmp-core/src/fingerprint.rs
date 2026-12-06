//! Short, stable identifier of a binary: the first 8 hex digits of its SHA-256.
//!
//! The server shows it next to each downloadable client and the client shows it for
//! its own executable: equal fingerprints mean byte-identical binaries, whatever the
//! file name, date or the machine it was copied to.

use sha2::{Digest, Sha256};

/// Hex digits kept: 32 bits, plenty to tell builds apart by eye.
pub const LEN: usize = 8;

pub fn fingerprint(bytes: &[u8]) -> String {
    sha256(bytes)
        .iter()
        .take(LEN / 2)
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_value_and_sensitivity() {
        // SHA-256("abc") = ba7816bf...
        assert_eq!(fingerprint(b"abc"), "ba7816bf");
        assert_ne!(fingerprint(b"abc"), fingerprint(b"abd"));
    }
}
