//! Folders of the musician's own sound files (cabinets, captured amps), next to the
//! client's settings: listed in a menu, filled by hand or by dropping files on the window.
//! Everything here runs on the UI thread.

use std::path::{Path, PathBuf};

/// Most files listed: the menu is not a file manager.
const MAX_LISTED: usize = 200;

/// One kind of files.
pub(super) struct Shelf {
    pub folder: &'static str,
    /// Without the dot, any case.
    pub extension: &'static str,
    pub max_bytes: u64,
    /// Names and texts of the notes put in the folder; the first one explains it.
    pub notes: &'static [(&'static str, &'static str)],
}

impl Shelf {
    pub fn folder(&self) -> PathBuf {
        crate::support::app_dir().join(self.folder)
    }

    pub fn takes(&self, path: &Path) -> bool {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(self.extension))
    }

    /// Names of the files in `folder`, sorted; empty when it does not exist.
    pub fn list(&self, folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| self.takes(&entry.path()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .take(MAX_LISTED)
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        names
    }

    /// Content of the file `name` of `folder`.
    pub fn read(&self, folder: &Path, name: &str) -> Result<Vec<u8>, String> {
        // From the settings file: a name, never a path to somewhere else.
        if Path::new(name).file_name() != Some(name.as_ref()) {
            return Err(format!("{name}: not a file name"));
        }
        self.read_file(&folder.join(name))
    }

    fn read_file(&self, path: &Path) -> Result<Vec<u8>, String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let failed = |e: std::io::Error| format!("{name}: {e}");
        if std::fs::metadata(path).map_err(failed)?.len() > self.max_bytes {
            return Err(format!("{name}: too large"));
        }
        std::fs::read(path).map_err(failed)
    }

    /// Copies a file dropped on the window into `folder`; returns its name there. A file
    /// that `check` refuses is not, and one already there is never replaced by another one.
    pub fn import(
        &self,
        folder: &Path,
        source: &Path,
        check: impl FnOnce(&[u8]) -> Result<(), String>,
    ) -> Result<String, String> {
        let bytes = self.read_file(source)?;
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("this file name cannot be used")?;
        check(&bytes).map_err(|e| format!("{name}: {e}"))?;
        let failed = |e: std::io::Error| format!("{name}: {e}");
        std::fs::create_dir_all(folder).map_err(failed)?;
        let target = folder.join(name);
        if target.exists() {
            return if std::fs::read(&target).ok() == Some(bytes) {
                Ok(name.to_owned())
            } else {
                Err(format!("another {name} is already in the folder"))
            };
        }
        std::fs::write(&target, bytes).map_err(failed)?;
        Ok(name.to_owned())
    }

    /// Creates the folder if needed, with its notes.
    pub fn prepare(&self, folder: &Path) -> std::io::Result<()> {
        let write = |(name, text): &(&str, &str)| std::fs::write(folder.join(name), text);
        std::fs::create_dir_all(folder).and_then(|()| self.notes.iter().try_for_each(write))
    }

    /// Opens the folder in the file manager.
    pub fn open(&self) {
        let folder = self.folder();
        if let Err(e) = self.prepare(&folder) {
            tracing::warn!("cannot create the folder of the {}: {e}", self.folder);
            return;
        }
        let first = self.notes.first().map_or("", |(name, _)| name);
        crate::support::reveal(&folder.join(first));
    }
}
