//! Identity of the running client: version, build time and executable fingerprint.
//!
//! The fingerprint is computed from the executable file itself, so it matches the one
//! the server shows for the download only if the binaries are byte-identical.

use std::sync::OnceLock;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILT: &str = env!("NMP_BUILD_TIME");

/// Fingerprint of the running executable (`"unknown"` if it cannot be read).
pub fn fingerprint() -> &'static str {
    static FP: OnceLock<String> = OnceLock::new();
    FP.get_or_init(|| {
        std::env::current_exe()
            .and_then(std::fs::read)
            .map(|bytes| nmp_core::fingerprint::fingerprint(&bytes))
            .unwrap_or_else(|_| "unknown".into())
    })
}

/// `v0.1.0 · built 2026-12-05 18:40 UTC · id 3f2a9c1e`
pub fn summary() -> String {
    format!("v{VERSION} · built {BUILT} · id {}", fingerprint())
}
