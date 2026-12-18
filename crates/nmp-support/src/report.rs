//! Troubleshooting archive: a ZIP with text sections and the log files, built in
//! memory (a few MB at most) by the caller's helper thread or blocking task.

use crate::logs::LogTarget;
use crate::system;
use nmp_core::archive::{ArchiveError, DateTime, ZipWriter};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Largest part of one log file put in an archive (its end: the most recent lines).
pub const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;

/// An archive being assembled. Problems reading a part do not abort it: they are
/// listed in `report-errors.txt`.
pub struct Report {
    zip: ZipWriter,
    errors: Vec<String>,
}

impl Default for Report {
    fn default() -> Self {
        Self::new()
    }
}

impl Report {
    pub fn new() -> Self {
        Self {
            zip: ZipWriter::new(DateTime::from_unix(system::now_unix())),
            errors: Vec::new(),
        }
    }

    pub fn text(&mut self, name: &str, text: &str) {
        if let Err(e) = self.zip.add(name, text.as_bytes()) {
            self.errors.push(format!("{name}: {e}"));
        }
    }

    /// Adds `system.txt` ([`system::describe`]).
    pub fn system(&mut self) {
        self.text("system.txt", &system::describe());
    }

    /// Adds every log file of `target` under `logs/`.
    pub fn logs(&mut self, target: &LogTarget) {
        for path in target.files() {
            let name = path
                .file_name()
                .map_or_else(|| "log".into(), |n| n.to_string_lossy().into_owned());
            match read_tail(&path, MAX_LOG_BYTES) {
                Ok(bytes) => {
                    if let Err(e) = self.zip.add(&format!("logs/{name}"), &bytes) {
                        self.errors.push(format!("{name}: {e}"));
                    }
                }
                Err(e) => self.errors.push(format!("{name}: {e}")),
            }
        }
    }

    pub fn finish(mut self) -> Result<Vec<u8>, ArchiveError> {
        if !self.errors.is_empty() {
            let text = self.errors.join("\n");
            self.zip.add("report-errors.txt", text.as_bytes())?;
        }
        self.zip.finish()
    }
}

/// `epicjam-client-report-20261218-192451.zip`
pub fn file_name(program: &str) -> String {
    format!(
        "epicjam-{program}-report-{}.zip",
        DateTime::from_unix(system::now_unix()).compact()
    )
}

/// The last `max` bytes of a file, prefixed with a note when cut.
fn read_tail(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let mut out = Vec::new();
    if len > max {
        out.extend_from_slice(format!("[... first {} bytes cut ...]\n", len - max).as_bytes());
        f.seek(SeekFrom::Start(len - max))?;
    }
    f.read_to_end(&mut out)?;
    Ok(out)
}
