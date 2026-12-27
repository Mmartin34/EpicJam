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
//! Runs `pw-metadata` (part of PipeWire): only when a session starts and ends, never
//! from an audio callback.

use std::process::{Command, Stdio};

const KEY: &str = "clock.force-quantum";

/// Puts the computer's setting back when dropped: to be dropped after the streams.
#[derive(Debug)]
pub struct SessionQuantum {
    before: u32,
    buffer: u32,
}

impl SessionQuantum {
    /// Forces `buffer`, the size chosen in the client, if the computer forces a larger one.
    /// `applications`: the size its applications are told to force, if any. Without
    /// `pw-metadata`, the session goes on with the computer's setting.
    pub fn force(buffer: u32, applications: Option<u32>) -> Option<Self> {
        let before = read()?;
        if !in_the_way(before, applications, buffer) {
            return None;
        }
        if !write(buffer) {
            tracing::warn!(before, buffer, "cannot change the block size of PipeWire");
            return None;
        }
        tracing::info!(
            before,
            buffer,
            "block size of PipeWire forced for the session"
        );
        Some(Self { before, buffer })
    }
}

impl Drop for SessionQuantum {
    fn drop(&mut self) {
        // Changed by someone else meanwhile: theirs is the one to keep.
        if read() == Some(self.buffer) && !write(self.before) {
            tracing::warn!(
                before = self.before,
                "cannot put the block size of PipeWire back"
            );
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
}
