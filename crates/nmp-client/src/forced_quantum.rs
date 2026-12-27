//! Makes PipeWire use the chosen buffer on a computer that forces a larger block size,
//! for the time of a session.
//!
//! Ubuntu Studio forces 1024 frames (21 ms) at each login, whatever the applications ask
//! for: too late to play together, and constant dropouts. It does so twice: on the whole
//! computer (`clock.force-quantum`), and in each application (`PIPEWIRE_QUANTUM`). Lifting
//! the first is not enough: a browser that plays would still impose its 1024 on the sound
//! card. The chosen buffer is thus forced in its place, and the computer's setting is put
//! back when the session ends. A smaller forced size is left as it is: replacing it would
//! add latency.
//!
//! A client that is killed or crashes puts nothing back: what to restore is noted in a file
//! during the session, and [`restore_left_over`] does it at the next launch.
//!
//! Runs `pw-metadata` (part of PipeWire): only when a session starts and ends, never
//! from an audio callback.

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const KEY: &str = "clock.force-quantum";

/// Puts the computer's setting back when dropped: to be dropped after the streams.
#[derive(Debug)]
pub struct SessionQuantum {
    change: Change,
    /// Locked until the setting is back. `None`: another client holds it, or no file.
    note: Option<Note>,
}

/// The computer's setting, and the one of the session in its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Change {
    before: u32,
    buffer: u32,
}

impl SessionQuantum {
    /// Forces `buffer`, the size chosen in the client, if the computer forces a larger one.
    /// `applications`: the size its applications are told to force, if any. Without
    /// `pw-metadata`, the session goes on with the computer's setting.
    pub fn force(buffer: u32, applications: Option<u32>) -> Option<Self> {
        // First: what a crashed session left is not the computer's setting.
        let mut note = open_note();
        let before = read()?;
        if !in_the_way(before, applications, buffer) {
            return None;
        }
        let change = Change { before, buffer };
        // Noted before the change: a crash in between leaves nothing to restore.
        if let Some(Err(e)) = note.as_mut().map(|n| n.save(change)) {
            tracing::warn!("cannot note the block size of PipeWire: {e}");
        }
        if !write(buffer) {
            tracing::warn!(before, buffer, "cannot change the block size of PipeWire");
            if let Some(note) = &mut note {
                note.clear();
            }
            return None;
        }
        tracing::info!(
            before,
            buffer,
            "block size of PipeWire forced for the session"
        );
        Some(Self { change, note })
    }
}

impl Drop for SessionQuantum {
    fn drop(&mut self) {
        if !self.change.undo(read, write) {
            // The note stays: the next launch tries again.
            tracing::warn!(change = ?self.change, "cannot put the block size of PipeWire back");
        } else if let Some(note) = &mut self.note {
            note.clear();
        }
    }
}

impl Change {
    /// Puts the computer's setting back. False if it could not be done.
    fn undo(self, read: impl Fn() -> Option<u32>, write: impl Fn(u32) -> bool) -> bool {
        match read() {
            Some(now) if now == self.buffer => write(self.before),
            // Changed by someone else meanwhile: theirs is the one to keep.
            Some(_) => true,
            None => false,
        }
    }
}

/// Puts back what a session that was killed or crashed left behind. To be called at launch.
pub fn restore_left_over() {
    if note_path().exists() {
        open_note();
    }
}

fn note_path() -> PathBuf {
    crate::support::app_dir().join("pipewire-quantum")
}

/// Takes the note, once what it still holds is restored. `None` while another client has it.
fn open_note() -> Option<Note> {
    let mut note = Note::lock(&note_path())
        .inspect_err(|e| tracing::debug!("no note of the block size of PipeWire: {e}"))
        .ok()?;
    if let Some(change) = note.load() {
        if change.undo(read, write) {
            tracing::info!(?change, "block size of PipeWire cleaned up after a crash");
            note.clear();
        } else {
            tracing::warn!(?change, "cannot put the block size of PipeWire back");
        }
    }
    Some(note)
}

/// What to put back, in a file. The system releases its lock when the client dies, however
/// it does: a note that can be locked and is not empty was left by a crash, and the one of a
/// session under way in another client cannot be taken for it.
#[derive(Debug)]
struct Note(File);

impl Note {
    fn lock(path: &Path) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.try_lock()?;
        Ok(Self(file))
    }

    fn load(&mut self) -> Option<Change> {
        let mut text = String::new();
        self.0.rewind().ok()?;
        self.0.read_to_string(&mut text).ok()?;
        let (before, buffer) = text.trim().split_once(' ')?;
        Some(Change {
            before: before.parse().ok()?,
            buffer: buffer.parse().ok()?,
        })
    }

    fn save(&mut self, change: Change) -> io::Result<()> {
        self.0.set_len(0)?;
        self.0.rewind()?;
        writeln!(self.0, "{} {}", change.before, change.buffer)
    }

    /// Emptied, not deleted: another client may be about to lock this very file.
    fn clear(&mut self) {
        if let Err(e) = self.0.set_len(0) {
            tracing::warn!("cannot clear the note of the block size of PipeWire: {e}");
        }
    }
}

/// Does the computer (0: no) or its applications force a larger size than `buffer`?
fn in_the_way(computer: u32, applications: Option<u32>, buffer: u32) -> bool {
    match computer {
        0 => applications.is_some_and(|a| a > buffer),
        forced => forced > buffer,
    }
}

fn pw_metadata() -> Command {
    let mut command = Command::new("pw-metadata");
    command
        .args(["-n", "settings", "0", KEY])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn read() -> Option<u32> {
    let out = pw_metadata().output().ok()?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

fn write(frames: u32) -> bool {
    pw_metadata()
        .arg(frames.to_string())
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Reads `update: id:0 key:'clock.force-quantum' value:'1024' type:''`.
fn parse(output: &str) -> Option<u32> {
    let (_, after) = output.split_once(&format!("key:'{KEY}' value:'"))?;
    after.split('\'').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_forced_size() {
        let out = "Found \"settings\" metadata 32\n\
                   update: id:0 key:'clock.force-quantum' value:'1024' type:''\n";
        assert_eq!(parse(out), Some(1024));
        assert_eq!(parse("Found \"settings\" metadata 32\n"), None);
        assert_eq!(parse("key:'clock.force-quantum' value:'x'"), None);
    }

    #[test]
    fn only_a_larger_size_is_in_the_way() {
        assert!(in_the_way(1024, None, 128));
        assert!(in_the_way(0, Some(1024), 128));
        assert!(!in_the_way(0, None, 128));
        assert!(!in_the_way(0, Some(128), 128));
        assert!(!in_the_way(128, Some(1024), 128));
        // Replacing a smaller size would add latency.
        assert!(!in_the_way(64, None, 128));
        assert!(!in_the_way(0, Some(64), 128));
    }

    #[test]
    fn a_crash_leaves_what_to_put_back() {
        let dir = std::env::temp_dir().join(format!("epicjam-quantum-{}", std::process::id()));
        let path = dir.join("note");
        let change = Change {
            before: 1024,
            buffer: 128,
        };
        let mut session = Note::lock(&path).unwrap();
        assert_eq!(session.load(), None);
        session.save(change).unwrap();
        // Under way: another client must not take it for a crash.
        assert!(Note::lock(&path).is_err());
        drop(session);

        let mut next = Note::lock(&path).unwrap();
        assert_eq!(next.load(), Some(change));
        next.clear();
        assert_eq!(next.load(), None);
        // Shorter than the one before: nothing of it remains.
        next.save(change).unwrap();
        let short = Change {
            before: 0,
            buffer: 64,
        };
        next.save(short).unwrap();
        assert_eq!(next.load(), Some(short));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_its_own_change_is_undone() {
        let change = Change {
            before: 1024,
            buffer: 128,
        };
        let written = std::cell::Cell::new(None);
        let undo = |now, works| {
            written.set(None);
            let write = |frames| {
                written.set(Some(frames));
                works
            };
            (change.undo(|| now, write), written.get())
        };
        assert_eq!(undo(Some(128), true), (true, Some(1024)));
        assert_eq!(
            undo(Some(256), true),
            (true, None),
            "changed by someone else"
        );
        // To be tried again.
        assert_eq!(undo(Some(128), false), (false, Some(1024)));
        assert_eq!(undo(None, true), (false, None));
    }
}
