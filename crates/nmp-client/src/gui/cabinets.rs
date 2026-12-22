//! The musician's guitar and bass cabinet files (IR): a folder of WAV files, chosen by name in the
//! Effects view. Files are read here, on the UI thread, and handed ready-made to the
//! audio callback (`AudioControls::set_cabinet`).

use nmp_core::cabinet::{self, MAX_FILE_BYTES};
use std::path::{Path, PathBuf};

/// Most files listed: the menu is not a file manager.
const MAX_LISTED: usize = 200;
const README: &str = "Put your cabinet files here.txt";

pub(super) fn folder() -> PathBuf {
    crate::support::app_dir().join("cabinets")
}

/// Names of the WAV files in `folder`, sorted; empty when it does not exist.
pub(super) fn list(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| is_wav(&entry.path()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .take(MAX_LISTED)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

pub(super) fn is_wav(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
}

/// Response of the file `name` of `folder`; none for the built-in speaker (empty name).
pub(super) fn load(folder: &Path, name: &str) -> Result<Vec<f32>, String> {
    if name.is_empty() {
        return Ok(Vec::new());
    }
    // From the settings file: a name, never a path to somewhere else.
    if Path::new(name).file_name() != Some(name.as_ref()) {
        return Err(format!("{name}: not a file name"));
    }
    read(&folder.join(name))
}

fn read(path: &Path) -> Result<Vec<f32>, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let failed = |e: std::io::Error| format!("{name}: {e}");
    if std::fs::metadata(path).map_err(failed)?.len() > MAX_FILE_BYTES {
        return Err(format!("{name}: too large for a cabinet file"));
    }
    let bytes = std::fs::read(path).map_err(failed)?;
    cabinet::from_wav(&bytes).map_err(|e| format!("{name}: {e}"))
}

/// Copies a file dropped on the window into `folder`; returns its name there. A file that
/// cannot be used is refused, and one already there is never replaced by another one.
pub(super) fn import(folder: &Path, source: &Path) -> Result<String, String> {
    read(source)?;
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("this file name cannot be used")?;
    let failed = |e: std::io::Error| format!("{name}: {e}");
    std::fs::create_dir_all(folder).map_err(failed)?;
    let target = folder.join(name);
    if target.exists() {
        let same = std::fs::read(&target).ok() == std::fs::read(source).ok();
        return if same {
            Ok(name.to_owned())
        } else {
            Err(format!("another {name} is already in the folder"))
        };
    }
    std::fs::copy(source, &target).map_err(failed)?;
    Ok(name.to_owned())
}

/// Opens the folder in the file manager.
pub(super) fn open_folder() {
    let folder = folder();
    let readme = folder.join(README);
    let text =
        "Guitar and bass cabinet responses (IR): WAV files, 16, 24 or 32 bits, any rate.\r\n\
                They then appear in EpicJam: Effects, electric guitar or bass, Cabinet.\r\n";
    let ready = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&readme, text));
    if let Err(e) = ready {
        tracing::warn!("cannot create the cabinet folder: {e}");
        return;
    }
    crate::support::reveal(&readme);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(samples: &[i16]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        out.extend(48_000u32.to_le_bytes());
        out.extend([0; 6]);
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend((samples.len() as u32 * 2).to_le_bytes());
        out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        out
    }

    #[test]
    fn files_are_imported_listed_and_loaded() {
        let root = std::env::temp_dir().join(format!("epicjam-cabinets-{}", std::process::id()));
        let (folder, elsewhere) = (root.join("cabinets"), root.join("downloads"));
        std::fs::create_dir_all(&elsewhere).unwrap();
        assert!(list(&folder).is_empty());
        assert_eq!(load(&folder, ""), Ok(vec![]));

        let source = elsewhere.join("British 4x12.WAV");
        std::fs::write(&source, wav(&[20_000, 5_000, -3_000, 1_000])).unwrap();
        let name = import(&folder, &source).unwrap();
        assert_eq!(list(&folder), ["British 4x12.WAV"]);
        assert_eq!(load(&folder, &name).unwrap().len(), 4);
        // Again: nothing to do. Another file with the same name: not replaced.
        assert_eq!(import(&folder, &source).as_ref(), Ok(&name));
        std::fs::write(&source, wav(&[-20_000, 9])).unwrap();
        assert!(import(&folder, &source).is_err());
        assert_eq!(load(&folder, &name).unwrap().len(), 4);

        let text = elsewhere.join("notes.wav");
        std::fs::write(&text, "not a sound").unwrap();
        assert!(import(&folder, &text).is_err());
        assert_eq!(list(&folder).len(), 1);
        for bad in [
            "missing.wav",
            "../downloads/British 4x12.WAV",
            "..",
            "a/b.wav",
        ] {
            assert!(load(&folder, bad).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
