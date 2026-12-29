//! The musician's guitar and bass cabinet files (IR), chosen by name in the Effects view.
//! They are read here, on the UI thread, and handed ready-made to the audio callback
//! (`AudioControls::set_cabinet`).

use super::files::Shelf;
use crate::lang;
use nmp_core::cabinet::{self, MAX_FILE_BYTES};
use std::path::Path;

pub(super) const SHELF: Shelf = Shelf {
    folder: "cabinets",
    extension: "wav",
    max_bytes: MAX_FILE_BYTES,
    notes: &[(
        "Put your cabinet files here.txt",
        "Guitar and bass cabinet responses (IR): WAV files, 16, 24 or 32 bits, any rate.\r\n\
         They then appear in EpicJam: Effects, electric guitar or bass, Cabinet.\r\n",
    )],
};

/// Response of the file `name` of `folder`; none for the built-in speaker (empty name).
pub(super) fn load(folder: &Path, name: &str) -> Result<Vec<f32>, String> {
    if name.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = SHELF.read(folder, name)?;
    cabinet::from_wav(&bytes).map_err(|e| format!("{name}: {}", lang::cabinet_error(e)))
}

/// Copies a file dropped on the window into `folder`, if it can be used.
pub(super) fn import(folder: &Path, source: &Path) -> Result<String, String> {
    let check = |bytes: &[u8]| match cabinet::from_wav(bytes) {
        Ok(_) => Ok(()),
        Err(e) => Err(lang::cabinet_error(e).to_owned()),
    };
    SHELF.import(folder, source, check)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(folder: &Path) -> Vec<String> {
        SHELF.list(folder)
    }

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
