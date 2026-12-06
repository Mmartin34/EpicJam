//! HTTPS certificate: user-provided PEM files, or a self-signed pair generated once
//! in `<data>/tls/` and reused (so browsers only need one security exception).

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// SHA-256 fingerprint of the first certificate of a PEM file, formatted like the
/// browsers show it (`AB:CD:...`). Logged at startup: musicians can compare it with
/// the browser's certificate viewer before accepting a self-signed certificate.
pub fn certificate_fingerprint(cert_pem: &Path) -> Option<String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::CertificateDer;
    let der = CertificateDer::pem_file_iter(cert_pem).ok()?.next()?.ok()?;
    let hash = nmp_core::fingerprint::sha256(&der);
    Some(
        hash.iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// Returns `(cert.pem, key.pem)` paths, generating a self-signed pair if needed.
pub fn ensure_certificate(data_dir: &Path, extra_names: &[String]) -> Result<(PathBuf, PathBuf)> {
    let dir = data_dir.join("tls");
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    if cert.is_file() && key.is_file() {
        return Ok((cert, key));
    }
    std::fs::create_dir_all(&dir)?;
    let mut names = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if let Ok(host) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        names.push(host.to_lowercase());
    }
    names.extend(
        extra_names
            .iter()
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty()),
    );
    names.dedup();
    let generated = rcgen::generate_simple_self_signed(names.clone())
        .context("cannot generate a self-signed certificate")?;
    std::fs::write(&cert, generated.cert.pem())?;
    std::fs::write(&key, generated.signing_key.serialize_pem())?;
    restrict_permissions(&key);
    tracing::info!(?names, path = %cert.display(), "generated self-signed TLS certificate");
    Ok((cert, key))
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}
