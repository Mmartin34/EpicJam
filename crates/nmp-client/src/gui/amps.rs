//! Captured amps (`.nam` files of Neural Amp Modeler) of the guitars and basses: those
//! included with EpicJam, the musician's files (downloaded ones are among them), and which one
//! each input plays. They are read, measured and built here, on the UI thread; the audio callback only takes them (`AudioControls::set_amp`).

use super::files::Shelf;
use super::{included_amps, online_amps};
use super::{ClientApp, InputMode, MIXER_STRIPS};
use crate::captured_amp::{AmpFile, Refused, MAX_FILE_BYTES};
use nmp_core::audio::SAMPLE_RATE;
use nmp_core::effects::{Drive, Source};
use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

pub(super) const SHELF: Shelf = Shelf {
    folder: "amps",
    extension: "nam",
    max_bytes: MAX_FILE_BYTES,
    notes: &[
        (
            "Put your captured amps here.txt",
            "Captured amps and pedals: .nam files of Neural Amp Modeler. Many are free to \
             download, for example on tone3000.com.\r\n\
             They then appear in EpicJam: Effects, electric guitar or bass, click the picture \
             of the amp.\r\n\
             EpicJam includes two, which are not in this folder, and can download others \
             here: same place.\r\n\
             Your own picture of an amp takes the place of the drawing: put it here under the \
             same name, for example My amp.nam and My amp.jpg (or .png).\r\n",
        ),
        ("Credits of the captured amps.txt", included_amps::CREDITS),
    ],
};

/// Whether a capture that EpicJam includes or downloads was made for a bass (their names say it);
/// `None`: one of the musician's own files, which could be for anything.
fn for_bass(name: &str) -> Option<bool> {
    known(name).map(|name| name.starts_with("6 Bass"))
}

/// The name itself, if it is one of a capture that EpicJam includes or downloads.
fn known(name: &str) -> Option<&'static str> {
    let included = included_amps::find(name).map(|amp| amp.name);
    included.or_else(|| online_amps::find(name).map(|amp| amp.name))
}

/// Whether an amp is offered for an instrument.
pub(super) fn suits(name: &str, source: Source) -> bool {
    for_bass(name).is_none_or(|bass| bass == (source == Source::Bass))
}

/// Kind of sound of a capture that EpicJam includes or downloads, as its name says ("3 Crunch -
/// Marshall JCM2000"); `None`: one of the musician's own files.
pub(super) fn style(name: &str) -> Option<&'static str> {
    let (style, _) = known(name)?.split_once(" - ")?;
    Some(style.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' '))
}

/// The amps to choose from for an instrument: the included ones and those of `folder`, but not
/// those made for the other instrument, unless it is the `current` one.
pub(super) fn list(folder: &Path, source: Source, current: &str) -> Vec<String> {
    let mut names = SHELF.list(folder);
    let included = included_amps::ALL.iter().map(|amp| amp.name.to_owned());
    names.extend(included);
    names.retain(|name| suits(name, source) || name == current);
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    names
}

/// Share of a processor core that all the captured amps can take together without a warning.
const MAX_TOTAL_LOAD: f32 = 0.6;

/// Name of a capture as it is shown.
pub(super) fn title(name: &str) -> &str {
    let end = name.len().saturating_sub(SHELF.extension.len() + 1);
    if SHELF.takes(Path::new(name)) {
        name.get(..end).unwrap_or(name)
    } else {
        name
    }
}

/// The same without the kind of sound, which is shown apart: "Marshall JCM2000".
pub(super) fn short_title(name: &str) -> &str {
    let title = title(name);
    match title.split_once(" - ") {
        Some((_, short)) if style(name).is_some() => short,
        _ => title,
    }
}

/// Whether the speaker was captured too, from what the file says or else from its name: many
/// older files say nothing, and nearly all of those are an amp alone, which buzzes without a
/// cabinet.
fn has_cabinet(file: &AmpFile, name: &str) -> bool {
    file.has_cabinet.unwrap_or_else(|| names_cabinet(name))
}

/// Whether a name says "cab", but not "no cab", "without a cab", "w/o cab" nor "cab-less".
fn names_cabinet(name: &str) -> bool {
    let name = name.to_lowercase();
    let words = name.split(|c: char| !c.is_alphanumeric());
    let words: Vec<&str> = words.filter(|w| !w.is_empty()).collect();
    let cabinet = |w: &&str| matches!(*w, "cab" | "cabs" | "cabinet");
    words.iter().position(cabinet).is_some_and(|at| {
        let before = words[..at].strip_suffix(&["a"]).unwrap_or(&words[..at]);
        let without = matches!(
            before,
            [.., "no" | "non" | "not" | "without"] | [.., "w", "o"]
        );
        !without && !matches!(words.get(at + 1), Some(&("less" | "free")))
    })
}

/// Not there, but the client can download it.
pub(super) fn missing(folder: &Path, name: &str) -> bool {
    online_amps::find(name).is_some() && !folder.join(name).exists()
}

fn load(folder: &Path, name: &str) -> Result<Arc<AmpFile>, Refused> {
    // The musician's own file first, if both have the same name.
    let bytes = match (SHELF.read(folder, name), included_amps::find(name)) {
        (Ok(bytes), _) => Cow::Owned(bytes),
        (Err(_), Some(amp)) => Cow::Borrowed(amp.bytes),
        (Err(_), None) if missing(folder, name) => {
            return Err(format!(
                "{} is not on this computer: click the picture of the amp to download it.",
                title(name)
            )
            .into());
        }
        (Err(e), None) => return Err(e.into()),
    };
    let file = AmpFile::from_bytes(&bytes).map_err(|e| e.about(name))?;
    tracing::info!(name, load = file.load, "captured amp");
    Ok(Arc::new(file))
}

/// Captured amps in use.
#[derive(Default)]
pub(super) struct Amps {
    /// Those that were read, by name, or why they cannot be played: never measured again
    /// unless the musician asks for it.
    files: Vec<(String, Result<Arc<AmpFile>, Refused>)>,
    /// Handed to the audio callback; empty: the built-in amp.
    sent: [Option<String>; MIXER_STRIPS],
    /// What else there is to say about the amp of an input, for the instrument it had.
    notices: [Option<(Source, String)>; MIXER_STRIPS],
    #[cfg(test)]
    pub folder: Option<std::path::PathBuf>,
}

impl Amps {
    pub fn folder(&self) -> std::path::PathBuf {
        // Tests never depend on the musician's own files.
        #[cfg(test)]
        return self.folder.clone().unwrap_or("no such folder".into());
        #[cfg(not(test))]
        SHELF.folder()
    }

    fn read(&self, name: &str) -> Option<&Result<Arc<AmpFile>, Refused>> {
        self.files.iter().find(|(n, _)| n == name).map(|(_, f)| f)
    }

    pub fn get(&self, name: &str) -> Option<&Arc<AmpFile>> {
        self.read(name)?.as_ref().ok()
    }

    /// Why a file cannot be played, once it was read.
    fn refused(&self, name: &str) -> Option<&Refused> {
        self.read(name)?.as_ref().err()
    }

    /// Refused for the time it took, perhaps only because the computer was busy.
    pub fn too_heavy(&self, name: &str) -> bool {
        self.refused(name).is_some_and(|e| e.too_heavy)
    }
}

impl ClientApp {
    /// Name of the captured amp chosen for an input; empty: the built-in amp.
    pub(super) fn amp(&self, input: usize) -> &str {
        let bass = self.source(input) == Source::Bass;
        let s = &self.settings;
        match (self.mixer_strip_count() > 0, bass) {
            (true, false) => &s.strip_amps[input],
            (true, true) => &s.strip_bass_amps[input],
            (false, false) => &s.track_amps[input],
            (false, true) => &s.track_bass_amps[input],
        }
    }

    pub(super) fn amp_mut(&mut self, input: usize) -> &mut String {
        let bass = self.source(input) == Source::Bass;
        let strips = self.mixer_strip_count() > 0;
        let s = &mut self.settings;
        match (strips, bass) {
            (true, false) => &mut s.strip_amps[input],
            (true, true) => &mut s.strip_bass_amps[input],
            (false, false) => &mut s.track_amps[input],
            (false, true) => &mut s.track_bass_amps[input],
        }
    }

    /// The captured amps to hand to the audio callback: those that changed, now read.
    pub(super) fn read_amps(&mut self) -> Vec<(usize, Option<Arc<AmpFile>>)> {
        let mut changed = Vec::new();
        for slot in 0..MIXER_STRIPS {
            // An amp and its cabinet go together.
            let input = self.input_of_slot(slot).filter(|&i| self.has_cabinet(i));
            let name = input.map_or("", |i| self.amp(i)).to_owned();
            if self.amps.sent[slot].as_ref() == Some(&name) {
                continue;
            }
            changed.push((slot, self.amp_file(&name)));
            self.amps.sent[slot] = Some(name);
        }
        if !changed.is_empty() {
            let sent = &self.amps.sent;
            let used = |(name, _): &(String, _)| sent.iter().flatten().any(|n| n == name);
            self.amps.files.retain(used);
        }
        changed
    }

    /// The capture `name`, read if it was not already.
    fn amp_file(&mut self, name: &str) -> Option<Arc<AmpFile>> {
        if name.is_empty() {
            return None;
        }
        if self.amps.read(name).is_none() {
            let read = load(&self.amps.folder(), name);
            if let Err(e) = &read {
                tracing::warn!("captured amp: {e}");
            }
            self.amps.files.push((name.to_owned(), read));
        }
        self.amps.get(name).cloned()
    }

    /// Why the built-in amp plays in place of the captured one chosen for an input.
    pub(super) fn amp_problem(&self, input: usize) -> Option<String> {
        let file = match self.amps.read(self.amp(input))? {
            Ok(file) => file,
            Err(e) if e.too_heavy => {
                return Some(format!(
                    "Built-in amp used instead. {e}. If the computer was only busy with \
                     something else, choose the same amp or sound again."
                ));
            }
            Err(e) => return Some(format!("Built-in amp used instead. {e}")),
        };
        // The input is converted to 48 kHz before the effects, so the interface's rate
        // does not matter: only a capture made at another rate cannot play.
        (file.rate != SAMPLE_RATE).then(|| {
            format!(
                "Built-in amp used instead: this one was captured at {} kHz and EpicJam \
                 plays every capture at 48 kHz.",
                file.rate as f32 / 1000.0
            )
        })
    }

    /// Whether the cabinet was switched off for a capture that has its own, and that the
    /// built-in amp replaces: it would buzz without one. The settings stay as they are, for
    /// when the capture plays again.
    pub(super) fn needs_cabinet(&self, input: usize) -> bool {
        let name = self.amp(input);
        self.has_cabinet(input)
            && self.amp_problem(input).is_some()
            && self.amps.get(name).is_none_or(|f| has_cabinet(f, name))
    }

    pub(super) fn clear_amp_notice(&mut self, input: usize) {
        self.amps.notices[input] = None;
    }

    /// New files came: the amps that could not be read are read again.
    pub(super) fn retry_amps(&mut self) {
        for input in 0..self.effect_inputs() {
            if self.amps.refused(self.amp(input)).is_some() {
                self.reload_amp(input);
            }
        }
    }

    pub(super) fn set_amp_notice(&mut self, input: usize, text: String) {
        self.amps.notices[input] = Some((self.source(input), text));
    }

    /// Another sound was chosen: its amp is read, or read again if it could not be.
    pub(super) fn set_amp(&mut self, input: usize, amp: String) {
        self.amps.notices[input] = None;
        if self.amps.refused(&amp).is_some() || self.amp(input) != amp {
            *self.amp_mut(input) = amp;
            self.reload_amp(input);
        }
    }

    /// The amp of an input changed: its file is read again, even if it is the same one.
    pub(super) fn reload_amp(&mut self, input: usize) {
        let name = self.amp_mut(input).clone();
        // The other inputs that wait for this file get it too. If it already plays there, it is
        // not interrupted.
        let refused = self.amps.refused(&name).is_some();
        self.amps.files.retain(|(n, _)| *n != name);
        for slot in 0..MIXER_STRIPS {
            let waits = refused && self.amps.sent[slot].as_ref() == Some(&name);
            if waits || self.input_of_slot(slot) == Some(input) {
                self.amps.sent[slot] = None;
            }
        }
        self.amps.notices[input] = None;
    }

    /// The musician chose an amp: a captured one, or the built-in one (empty `name`). It is
    /// switched on, and the cabinet with it unless it was captured too. The knobs, set for
    /// the built-in amp, mean nothing for a capture: it is first heard as it was captured.
    pub(super) fn choose_amp(&mut self, input: usize, name: String) {
        let before = std::mem::replace(self.amp_mut(input), name.clone());
        self.reload_amp(input);
        let file = self.amp_file(&name);
        let effects = self.effects_mut(input).0;
        effects.drive.on = true;
        if before.is_empty() && file.is_some() {
            effects.drive = Drive {
                on: true,
                channel: effects.drive.channel,
                ..Drive::default()
            };
        }
        effects.cabinet.on = !file.is_some_and(|f| has_cabinet(&f, &name));
    }

    pub(super) fn drop_amp(&mut self, input: usize, source: &Path) {
        // Measured once it is chosen, like the others.
        let check = |bytes: &[u8]| match AmpFile::from_bytes(bytes) {
            Ok(_) => Ok(()),
            Err(e) => Err(e.to_string()),
        };
        match SHELF.import(&SHELF.folder(), source, check) {
            Ok(name) => self.choose_amp(input, name),
            Err(e) => self.set_amp_notice(input, e),
        }
    }

    /// Why the captured amp of an input is not heard, or may not be heard well.
    pub(super) fn amp_warning(&self, input: usize) -> Option<String> {
        let source = self.source(input);
        let notice = self.amps.notices[input].as_ref();
        if let Some((_, text)) = notice.filter(|(s, _)| *s == source) {
            return Some(text.clone());
        }
        if let Some(problem) = self.amp_problem(input) {
            return Some(problem);
        }
        // Only where there is one.
        self.amps.get(self.amp(input))?;
        let load = self.amps_load();
        (load > MAX_TOTAL_LOAD).then(|| {
            let percent = load * 100.0;
            format!(
                "Your captured amps take {percent:.0} % of a processor core together: if the \
                 sound breaks up, use fewer of them or lighter ones."
            )
        })
    }

    /// Share of a processor core that the captured amps switched on take.
    fn amps_load(&self) -> f32 {
        let sides = match (self.mixer_strip_count(), self.settings.input_mode) {
            (0, InputMode::Stereo) => 2.0,
            _ => 1.0,
        };
        let mut load = 0.0;
        for input in 0..self.effect_inputs() {
            if self.has_cabinet(input) && self.effects_of(input).0.drive.on {
                load += self
                    .amps
                    .get(self.amp(input))
                    .map_or(0.0, |f| sides * f.load);
            }
        }
        load
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{Settings, View};
    use super::*;
    use crate::captured_amp::tests::{plain, rig_file, standard, standard_file};
    use nmp_core::effects::AmpChannel;

    fn guitar(mixer: bool) -> ClientApp {
        let mut settings = Settings::default();
        settings.instruments[0] = "electric-guitar".into();
        settings.mixer = mixer;
        let mut app = ClientApp::with_settings(settings, false);
        app.view = View::Effects;
        app
    }

    /// As if the computer had been busy while the file was measured.
    pub(in super::super) fn refuse_as_too_heavy(app: &mut ClientApp, name: &str) {
        let refused = Refused::too_heavy("60 % of a processor core").about(name);
        app.amps.files.retain(|(n, _)| n != name);
        app.amps.files.push((name.into(), Err(refused)));
    }

    /// As if the file had been a capture made at `rate`.
    pub(in super::super) fn as_captured_at(app: &mut ClientApp, name: &str, rate: u32) {
        let file = Arc::new(plain(rate));
        app.amps.files.retain(|(n, _)| n != name);
        app.amps.files.push((name.into(), Ok(file)));
    }

    /// As if the file had been read.
    fn put(app: &mut ClientApp, name: &str, file: AmpFile) {
        app.amps.files.push((name.into(), Ok(Arc::new(file))));
        *app.amp_mut(0) = name.into();
    }

    #[test]
    fn titles_have_no_extension() {
        assert_eq!(title("Plexi 1968.nam"), "Plexi 1968");
        assert_eq!(title("Plexi.NAM"), "Plexi");
        assert_eq!(title("é.wav"), "é.wav");
        assert_eq!(title(""), "");
    }

    #[test]
    fn known_amps_say_their_kind_of_sound() {
        let known = "3 Crunch - Marshall JCM2000.nam";
        assert_eq!(
            (style(known), short_title(known)),
            (Some("Crunch"), "Marshall JCM2000")
        );
        let bass = "6 Bass - RiffSmith clean.nam";
        assert_eq!(
            (style(bass), short_title(bass)),
            (Some("Bass"), "RiffSmith clean")
        );
        // The musician's own names are left as they are.
        let own = "3 Loud - Plexi.nam";
        assert_eq!((style(own), short_title(own)), (None, "3 Loud - Plexi"));
    }

    #[test]
    fn the_name_tells_when_the_file_does_not() {
        let mut silent = plain(48_000);
        silent.has_cabinet = None;
        assert!(has_cabinet(&silent, "Bug333-Clean-Cab-ESR0,007.nam"));
        assert!(!has_cabinet(&silent, "Cabaret 50.nam"));
        for (name, there) in [
            ("JCM800 (no cab).nam", false),
            ("JCM800 without a cab.nam", false),
            ("JCM800 w/o cab.nam", false),
            ("JCM800_NO_CAB.nam", false),
            ("JCM800 cab-less.nam", false),
            ("cab.nam", true),
            ("JCM800 no boost + cab.nam", true),
            ("JCM800 with a cabinet.nam", true),
        ] {
            assert_eq!(has_cabinet(&silent, name), there, "{name}");
        }
        silent.has_cabinet = Some(false);
        assert!(!has_cabinet(&silent, "Amp for my cab.nam"));
    }

    #[test]
    fn a_missing_file_gives_the_built_in_amp() {
        let mut app = guitar(false);
        let folder = std::env::temp_dir().join(format!("epicjam-missing-{}", std::process::id()));
        app.amps.folder = Some(folder.clone());
        app.choose_amp(0, "no such amp.nam".into());
        app.send_effects();
        let warning = app.amp_warning(0).unwrap();
        assert!(warning.contains("no such amp"), "{warning}");
        assert!(app.effects_of(0).0.drive.on && app.effects_of(0).0.cabinet.on);
        // Both sides of the source; read once, not at every redraw.
        let name = Some("no such amp.nam".to_owned());
        assert_eq!(
            app.amps.sent[..3],
            [name.clone(), name, Some(String::new())]
        );
        // It comes back: played once it is asked for again, by any sound that has it.
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("no such amp.nam"), rig_file()).unwrap();
        app.send_effects();
        assert!(app.amp_warning(0).is_some(), "not read at every redraw");
        app.set_amp(0, "no such amp.nam".into());
        app.send_effects();
        assert_eq!(app.amp_warning(0), None);
        std::fs::remove_dir_all(&folder).unwrap();
        // Never a file from elsewhere.
        app.choose_amp(0, "../settings.nam".into());
        assert!(app.amp_warning(0).unwrap().contains("not a file name"));
        app.choose_amp(0, String::new());
        assert_eq!(app.amp_warning(0), None);
    }

    #[test]
    fn included_amps_need_no_file_and_the_musicians_come_first() {
        let folder = std::env::temp_dir().join(format!("epicjam-included-{}", std::process::id()));
        let name = included_amps::ALL[0].name;
        let bass = |folder: &Path| list(folder, Source::Bass, "");
        assert_eq!(bass(&folder).len(), included_amps::ALL.len());
        assert_ne!(load(&folder, name).unwrap().has_cabinet, Some(false));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(name), standard_file()).unwrap();
        std::fs::write(folder.join("Mine.nam"), rig_file()).unwrap();
        assert_eq!(bass(&folder).len(), included_amps::ALL.len() + 1);
        assert_eq!(load(&folder, name).unwrap().has_cabinet, Some(false));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn each_instrument_has_its_own_amps() {
        let folder = std::env::temp_dir().join(format!("epicjam-lists-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        const BASS: &str = "6 Bass - Tech21 dUg DP3X.nam";
        const GUITAR: &str = "4 Rock - Marshall JVM.nam";
        const MINE: &str = "6 Bass amp of mine.nam";
        for name in [BASS, GUITAR, MINE] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        assert_eq!(list(&folder, Source::Guitar, ""), [GUITAR, MINE]);
        let bass = list(&folder, Source::Bass, "");
        assert_eq!(bass.len(), included_amps::ALL.len() + 2);
        assert!(bass.contains(&BASS.into()) && bass.contains(&MINE.into()));
        assert!(!bass.contains(&GUITAR.into()));
        // Chosen before: it stays in sight.
        assert_eq!(list(&folder, Source::Guitar, BASS), [GUITAR, BASS, MINE]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_dropped_file_is_checked_and_copied() {
        let root = std::env::temp_dir().join(format!("epicjam-amps-{}", std::process::id()));
        let (folder, elsewhere) = (root.join("amps"), root.join("downloads"));
        std::fs::create_dir_all(&elsewhere).unwrap();
        let source = elsewhere.join("Plexi.nam");
        let check = |bytes: &[u8]| {
            let read = AmpFile::from_bytes(bytes);
            read.map(|_| ()).map_err(|e| e.to_string())
        };
        std::fs::write(&source, "not a capture").unwrap();
        assert!(SHELF.import(&folder, &source, check).is_err());
        assert!(SHELF.list(&folder).is_empty());
        std::fs::write(&source, standard_file()).unwrap();
        assert_eq!(SHELF.import(&folder, &source, check).unwrap(), "Plexi.nam");
        assert_eq!(SHELF.list(&folder), ["Plexi.nam"]);
        assert_eq!(load(&folder, "Plexi.nam").unwrap().has_cabinet, Some(false));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_capture_is_first_heard_as_it_was_captured() {
        let mut app = guitar(false);
        let settings = |app: &ClientApp| {
            let e = app.effects_of(0).0;
            (e.drive.amount, e.drive.level_db, e.cabinet.on)
        };
        let drive = &mut app.effects_mut(0).0.drive;
        (drive.amount, drive.level_db) = (0.3, 5.0);
        // `choose_amp` reads its file again: from this folder only while testing.
        let folder = std::env::temp_dir().join(format!("epicjam-choose-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (name, text) in [("Amp.nam", standard_file()), ("Rig.nam", rig_file())] {
            std::fs::write(folder.join(name), text).unwrap();
        }
        app.amps.folder = Some(folder.clone());
        app.choose_amp(0, "Rig.nam".into());
        assert_eq!(settings(&app), (0.5, 0.0, false), "its speaker is in it");
        app.effects_mut(0).0.drive.amount = 0.7;
        app.choose_amp(0, "Amp.nam".into());
        assert_eq!(
            settings(&app),
            (0.7, 0.0, true),
            "from a capture to another"
        );
        app.choose_amp(0, String::new());
        assert_eq!(settings(&app), (0.7, 0.0, true));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn amps_are_chosen_from_the_menu() {
        use super::super::sounds::tests::draw;
        // First of the captured ones: in sight without scrolling.
        const NAME: &str = "0 Marshall";
        let folder = std::env::temp_dir().join(format!("epicjam-amp-menu-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{NAME}.nam")), standard_file()).unwrap();
        for (key, built_in) in [("electric-guitar", "Crunch"), ("bass", "Built-in bass amp")] {
            let mut app = guitar(false);
            app.settings.instruments[0] = key.into();
            app.amps.folder = Some(folder.clone());
            app.effects_mut(0).0.drive.channel = AmpChannel::Crunch;
            let ctx = eframe::egui::Context::default();
            super::super::apply_style(&ctx);
            crate::instrument_pictures::install(&ctx);
            draw(&mut app, &ctx, Some(built_in));
            draw(&mut app, &ctx, Some(NAME));
            assert_eq!(*app.amp_mut(0), format!("{NAME}.nam"), "{key}");
            app.send_effects();
            assert!(app.effects_of(0).0.drive.on && app.amp_warning(0).is_none());
            draw(&mut app, &ctx, Some(NAME));
            draw(&mut app, &ctx, Some(built_in));
            assert_eq!(app.amp_mut(0), "", "{key}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// A capture made at 44.1 kHz cannot play at the 48 kHz the chain runs at, whatever
    /// the interface runs at; a 48 kHz one plays whatever that is.
    #[test]
    fn a_wrong_rate_is_explained() {
        let mut app = guitar(false);
        put(&mut app, "Other.nam", plain(44_100));
        assert!(app.amp_warning(0).unwrap().contains("44.1 kHz"));
        put(&mut app, "Mine.nam", plain(48_000));
        assert_eq!(app.amp_warning(0), None);
    }

    #[test]
    fn a_guitar_and_a_bass_have_their_own_amp() {
        let mut app = guitar(false);
        *app.amp_mut(0) = "guitar.nam".into();
        app.settings.instruments[0] = "bass".into();
        assert_eq!(app.amp_mut(0), "");
        *app.amp_mut(0) = "bass.nam".into();
        app.settings.instruments[0] = "electric-guitar".into();
        assert_eq!(app.amp_mut(0), "guitar.nam");
        // A voice has no amp, whatever was chosen for the guitar.
        app.settings.instruments[0] = "voice".into();
        app.send_effects();
        assert_eq!(app.amps.sent[0].as_deref(), Some(""));
        assert!(app.amps.files.is_empty());
    }

    /// The built-in amp in place of a capture that had its speaker gets one, whatever the
    /// reason, and the capture is found again as it was.
    #[test]
    fn the_built_in_amp_is_never_without_a_cabinet_by_mistake() {
        let mut app = guitar(false);
        put(&mut app, "Rig.nam", plain(48_000));
        let effects = app.effects_mut(0).0;
        (effects.drive.on, effects.cabinet.on) = (true, false);
        let cabinet = |app: &ClientApp| app.input_effects()[0].cabinet.on;
        // A 48 kHz capture plays whatever the interface runs at: the cabinet stays off.
        assert!(!cabinet(&app), "the capture plays");
        app.effects_mut(0).0.drive.on = false;
        assert!(!cabinet(&app), "no amp at all");
        app.effects_mut(0).0.drive.on = true;
        assert!(!cabinet(&app) && !app.effects_of(0).0.cabinet.on);
        // A capture made at another rate is refused: the built-in amp gets the speaker
        // the capture had.
        put(&mut app, "Other.nam", plain(44_100));
        app.send_effects();
        assert!(app.amp_problem(0).is_some() && cabinet(&app));
        // A 48 kHz one is found again as it was, the cabinet left off on purpose.
        put(&mut app, "Amp.nam", standard());
        app.send_effects();
        assert!(app.amp_problem(0).is_none() && !cabinet(&app));
        // The file is gone.
        *app.amp_mut(0) = "Gone.nam".into();
        app.send_effects();
        assert!(cabinet(&app));
    }

    #[test]
    fn a_file_that_comes_is_played_by_every_input_that_waited_for_it() {
        let folder = std::env::temp_dir().join(format!("epicjam-shared-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for retry in [(|app| app.retry_amps()) as fn(&mut ClientApp), |app| {
            app.set_amp(0, "Shared.nam".into())
        }] {
            let mut app = guitar(false);
            app.settings.instruments[1] = "electric-guitar".into();
            app.settings.input_mode = InputMode::Split;
            app.amps.folder = Some(folder.clone());
            for input in 0..2 {
                *app.amp_mut(input) = "Shared.nam".into();
            }
            app.send_effects();
            assert!(app.amp_warning(0).is_some() && app.amp_warning(1).is_some());
            std::fs::write(folder.join("Shared.nam"), rig_file()).unwrap();
            retry(&mut app);
            let sent = app.read_amps();
            let playing = sent.iter().filter(|(_, file)| file.is_some());
            assert!(playing.map(|(slot, _)| *slot).eq([0, 1]));
            assert_eq!((app.amp_warning(0), app.amp_warning(1)), (None, None));
            // Chosen again by one of them: the other one goes on playing.
            app.reload_amp(0);
            let sent = app.read_amps();
            assert_eq!(sent.iter().map(|(slot, _)| *slot).collect::<Vec<_>>(), [0]);
            std::fs::remove_file(folder.join("Shared.nam")).unwrap();
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_problem_is_only_shown_for_its_input() {
        let settings = Settings {
            instruments: ["electric-guitar".into(), "bass".into()],
            input_mode: InputMode::Split,
            ..Settings::default()
        };
        let mut app = ClientApp::with_settings(settings, false);
        app.choose_amp(1, "Gone.nam".into());
        app.send_effects();
        assert_eq!(app.amp_warning(0), None);
        assert!(app.amp_warning(1).unwrap().contains("Gone"));
        app.drop_amp(0, Path::new("nowhere/Dropped.nam"));
        assert!(app.amp_warning(0).unwrap().contains("Dropped"));
        assert!(app.amp_warning(1).unwrap().contains("Gone"));
        // Another sound with the same amp as before: the refused file is forgotten.
        app.set_amp(0, String::new());
        assert_eq!(app.amp_warning(0), None);
        // Another instrument on this input has nothing to do with it.
        app.settings.instruments[1] = "electric-guitar".into();
        assert_eq!(app.amp_warning(1), None);
    }
}
