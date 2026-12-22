//! Captured amps inside the executable, so that the ready-made sounds play real amps without
//! downloading anything. Their authors and licences, which are not EpicJam's, are in
//! `CREDITS.txt` next to the files and go wherever the executable goes.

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
    "1 Clean - Fender Twin.nam" by "Tim R",
    "1 Clean - Magnatone Super 59.nam" by "Tim R",
    "1 Clean - Marshall JCM2000.nam" by "Tim R",
    "2 Edge - Marshall JCM900.nam" by "Tim R",
    "2 Edge - Sovtek MIG50.nam" by "Mikhail K",
    "2 Edge - Vox AC15 Top Boost.nam" by "Phillipe P",
    "3 Crunch - Friedman Dirty Shirley.nam" by "Sascha S",
    "3 Crunch - Magnatone Super 59 pushed.nam" by "Tim R",
    "3 Crunch - Marshall JCM2000.nam" by "Tim R",
    "4 Rock - Jet City.nam" by "Tim R",
    "4 Rock - Marshall JCM2000 lead.nam" by "Tim R",
    "4 Rock - Marshall JVM.nam" by "Phillipe P",
    "4 Rock - Splawn Pro Mod.nam" by "Tim R",
    "5 Metal - Mesa Mark IV.nam" by "Roman A",
    "5 Metal - Peavey 5150.nam" by "Helga B",
    "6 Bass - RiffSmith clean.nam" by "Matt Hartman",
    "6 Bass - RiffSmith driven.nam" by "Matt Hartman",
    "6 Bass - Tech21 dUg DP3X.nam" by "Jason Z",
];

/// What must come with them: who made them, and the text of both licences.
pub(super) const CREDITS: &str = concat!(
    include_str!("../../amps/CREDITS.txt"),
    include_str!("../../amps/MIT-RiffSmith.txt"),
    "\n\n",
    include_str!("../../amps/GPL-3.0.txt"),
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
        assert!(CREDITS.contains("GNU GENERAL PUBLIC LICENSE"));
    }
}
