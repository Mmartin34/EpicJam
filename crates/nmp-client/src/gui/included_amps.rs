//! Captured amps inside the executable: only those whose licence lets anyone do so freely, the
//! others are downloaded (`online_amps`). Their authors and licences, which are not EpicJam's,
//! are in `CREDITS.txt` next to the files and go wherever the executable goes.

macro_rules! amps {
    ($($name:literal by $author:literal),* $(,)?) => {
        &[$(IncludedAmp {
            name: $name,
            author: $author,
            bytes: include_bytes!(concat!("../../amps/", $name)),
        }),*]
    };
}

pub(super) struct IncludedAmp {
    /// As a file name, like the musician's own ones.
    pub name: &'static str,
    pub author: &'static str,
    pub bytes: &'static [u8],
}

pub(super) static ALL: &[IncludedAmp] = amps![
    "6 Bass - RiffSmith clean.nam" by "Matt Hartman",
    "6 Bass - RiffSmith driven.nam" by "Matt Hartman",
];

/// What must come with them: who made them, and their licence. Also names the authors of the
/// downloaded ones.
pub(super) const CREDITS: &str = concat!(
    include_str!("../../amps/CREDITS.txt"),
    include_str!("../../amps/MIT-RiffSmith.txt"),
);

pub(super) fn find(name: &str) -> Option<&'static IncludedAmp> {
    ALL.iter().find(|amp| amp.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::captured_amp::AmpFile;

    #[test]
    fn they_all_play_and_are_credited() {
        for amp in ALL {
            // Refused if it were late or too heavy.
            let file =
                AmpFile::from_bytes(amp.bytes).unwrap_or_else(|e| panic!("{}: {e}", amp.name));
            assert_eq!(file.rate, nmp_core::audio::SAMPLE_RATE, "{}", amp.name);
            assert!(
                CREDITS.contains(amp.name) && CREDITS.contains(amp.author),
                "{}",
                amp.name
            );
        }
        assert!(CREDITS.contains("Copyright (c) 2026 Matt Hartman"));
    }
}
