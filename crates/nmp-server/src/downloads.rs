//! Client binaries offered for download on the web panel.
//!
//! The server never builds clients: they are compiled where the toolchain is (the
//! Windows client needs MSVC + LLVM + the ASIO SDK) and dropped into a folder, which
//! the server scans on each request (so new files appear without a restart).
//! Naming convention: `nmp-client-<os>-<arch>[.exe]`, e.g.
//! `nmp-client-windows-x86_64.exe`, `nmp-client-macos-aarch64`, `nmp-client-linux-x86_64`.
//!
//! Security: only regular files listed in that folder can be served; a requested name
//! must match one of them exactly, so path traversal (`..`, separators) is impossible.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

const PREFIX: &str = "nmp-client-";

/// One downloadable client, as shown on the web panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientBinary {
    pub file: String,
    /// "windows", "macos", "linux" or "other".
    pub os: String,
    pub arch: String,
    pub size: u64,
    /// Short SHA-256 of the file; the client shows the same id for itself.
    pub fingerprint: String,
}

/// Parses `nmp-client-<os>-<arch>[.exe]`; other names are ignored (returns `None`).
pub fn parse_name(file: &str) -> Option<(String, String)> {
    let rest = file.strip_prefix(PREFIX)?;
    let rest = rest.strip_suffix(".exe").unwrap_or(rest);
    let (os, arch) = rest.split_once('-')?;
    if os.is_empty() || arch.is_empty() {
        return None;
    }
    let os = match os {
        "windows" | "macos" | "linux" => os,
        _ => "other",
    };
    Some((os.to_owned(), arch.to_owned()))
}

/// (size, mtime, fingerprint) of a file when it was last hashed.
type CachedFingerprint = (u64, Option<SystemTime>, String);

/// Folder of downloadable clients.
#[derive(Debug, Clone)]
pub struct ClientDir {
    dir: PathBuf,
    /// file -> (size, mtime, fingerprint): binaries are only hashed when they change.
    fingerprints: Arc<Mutex<HashMap<String, CachedFingerprint>>>,
}

impl ClientDir {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            fingerprints: Arc::default(),
        }
    }

    fn fingerprint(&self, file: &str, size: u64, mtime: Option<SystemTime>) -> String {
        let mut cache = self.fingerprints.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((s, m, fp)) = cache.get(file) {
            if *s == size && *m == mtime {
                return fp.clone();
            }
        }
        let fp = std::fs::read(self.dir.join(file))
            .map(|b| nmp_core::fingerprint::fingerprint(&b))
            .unwrap_or_default();
        cache.insert(file.to_owned(), (size, mtime, fp.clone()));
        fp
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Lists valid client binaries, sorted by OS then arch. Missing folder = empty list.
    pub fn list(&self) -> Vec<ClientBinary> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<ClientBinary> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok().filter(|m| m.is_file())?;
                let file = e.file_name().into_string().ok()?;
                let (os, arch) = parse_name(&file)?;
                let fingerprint = self.fingerprint(&file, meta.len(), meta.modified().ok());
                Some(ClientBinary {
                    file,
                    os,
                    arch,
                    size: meta.len(),
                    fingerprint,
                })
            })
            .collect();
        out.sort_by(|a, b| (&a.os, &a.arch).cmp(&(&b.os, &b.arch)));
        out
    }

    /// Path of a listed binary; `None` for anything not in [`Self::list`].
    pub fn resolve(&self, file: &str) -> Option<PathBuf> {
        self.list()
            .into_iter()
            .find(|c| c.file == file)
            .map(|c| self.dir.join(c.file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_naming_convention() {
        let p = |s| parse_name(s).map(|(o, a)| format!("{o}/{a}"));
        assert_eq!(
            p("nmp-client-windows-x86_64.exe").as_deref(),
            Some("windows/x86_64")
        );
        assert_eq!(
            p("nmp-client-macos-aarch64").as_deref(),
            Some("macos/aarch64")
        );
        assert_eq!(
            p("nmp-client-freebsd-x86_64").as_deref(),
            Some("other/x86_64")
        );
        assert_eq!(p("nmp-client-windows"), None);
        assert_eq!(p("README.md"), None);
        // Licences of what the clients contain, next to them.
        assert_eq!(p("nmp-client-credits.txt"), None);
    }

    #[test]
    fn only_listed_files_resolve() {
        let dir = std::env::temp_dir().join(format!("nmp-dl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("nmp-client-linux-x86_64"), b"bin").unwrap();
        std::fs::write(dir.join("secret.txt"), b"no").unwrap();
        let d = ClientDir::new(dir.clone());

        let list = d.list();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].os.as_str(), list[0].size), ("linux", 3));
        assert_eq!(
            list[0].fingerprint,
            nmp_core::fingerprint::fingerprint(b"bin")
        );
        assert!(d.resolve("nmp-client-linux-x86_64").is_some());
        assert!(d.resolve("secret.txt").is_none());
        assert!(d.resolve("../nmp-client-linux-x86_64").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
