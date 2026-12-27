//! Sounds: all the effect settings of an input under one name. The ready-made ones of the
//! voice, the guitars and the bass (`ReadyMade`), and those the musician saves, kept with the
//! client's settings. Menu of the Effects view, and its two small dialogs.

use super::palette::*;
use super::{card_frame, online_amps, ClientApp, MIXER_STRIPS};
use crate::audio::ReverbSend;
use eframe::egui::{self, Align, Layout, RichText, Ui};
use nmp_core::effects::{Eq, InputEffects, ReadyMade, Source};
use nmp_core::instrument::Instrument;

const MAX_NAME: usize = 32;
/// More would not fit any menu.
const MAX_SAVED: usize = 100;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct SavedSound {
    name: String,
    /// Key of the instrument it was made for: they do not have the same effects.
    instrument: String,
    effects: InputEffects,
    reverb: ReverbSend,
    /// Cabinet file; empty: the built-in speaker.
    cabinet: String,
    /// Captured amp; empty: the built-in one.
    amp: String,
}

impl SavedSound {
    fn is(&self, name: &str, instrument: &str) -> bool {
        self.instrument == instrument && self.name.to_lowercase() == name.to_lowercase()
    }

    /// The same sound, whatever its name.
    fn sounds_like(&self, other: &Self) -> bool {
        (self.effects, self.reverb) == (other.effects, other.reverb)
            && self.cabinet == other.cabinet
            && self.amp == other.amp
    }
}

/// Question asked over the window.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum SoundDialog {
    /// The sound is taken when it is asked for: what is heard is what is saved.
    Save {
        sound: SavedSound,
        opened: bool,
    },
    Delete {
        name: String,
        instrument: String,
    },
}

/// What was chosen in the menu.
enum Choice {
    ReadyMade(ReadyMade),
    Saved(Box<SavedSound>),
    SaveAs,
    Delete(String),
}

fn ready_made(sound: ReadyMade) -> (InputEffects, ReverbSend) {
    let (effects, amount) = sound.settings();
    let default = ReverbSend::default();
    let on = amount > 0.0;
    let amount = if on { amount } else { default.amount };
    (effects, ReverbSend { on, amount })
}

/// The same sound with a real amp, included with EpicJam (`included_amps`) or that it can
/// download (`online_amps`): its name, and the effects around it. Set by measuring them next to the built-in version, for
/// the same loudness and about the same balance of lows, mids and highs. `None`: a sound
/// without an amp.
fn with_captured_amp(sound: ReadyMade) -> Option<(&'static str, InputEffects)> {
    // (file, drive, tone, level, EQ), the rest staying as it is.
    let (file, amount, tone, level_db, eq) = match sound {
        ReadyMade::Clean => ("1 Clean - Magnatone Super 59.nam", 0.45, 0.42, -0.5, None),
        ReadyMade::Jazz => (
            "1 Clean - Fender Twin.nam",
            0.3,
            0.05,
            -3.0,
            Some([3.0, 5.0, -12.0]),
        ),
        // Turned up, it hardly distorts, and answers better than an amp already at its edge.
        ReadyMade::Ambient => (
            "1 Clean - Marshall JCM2000.nam",
            0.85,
            0.4,
            -6.5,
            Some([3.0, 1.0, 0.0]),
        ),
        ReadyMade::Funk => (
            "1 Clean - Fender Twin.nam",
            0.4,
            0.35,
            -3.0,
            Some([0.0, 2.0, -2.0]),
        ),
        // It breaks up with the touch. The amp evens out the notes by itself: no compressor.
        ReadyMade::Blues => (
            "2 Edge - Sovtek MIG50.nam",
            0.4,
            0.25,
            -1.5,
            Some([4.0, 4.0, -2.0]),
        ),
        ReadyMade::Crunch => (
            "3 Crunch - Marshall JCM2000.nam",
            0.4,
            0.35,
            0.0,
            Some([2.0, 1.0, -1.0]),
        ),
        // The same amp as for crunch, turned up: one with more gain blurs the chords.
        ReadyMade::HardRock => (
            "3 Crunch - Marshall JCM2000.nam",
            0.6,
            0.45,
            -0.5,
            Some([1.0, 3.0, 0.0]),
        ),
        // Not an amp with more gain: it evens out the notes, and the palm mutes lose their punch.
        ReadyMade::PunkRock => (
            "3 Crunch - Marshall JCM2000.nam",
            0.4,
            0.45,
            -1.0,
            Some([3.0, 0.0, 2.0]),
        ),
        // It has gain to spare: the least of it already sustains, and keeps the strokes apart.
        ReadyMade::Metal => (
            "5 Metal - Peavey 5150.nam",
            0.1,
            0.35,
            4.0,
            // Heavy, but not more: the more lows, the later the body of the low E.
            Some([6.0, 1.0, 1.0]),
        ),
        ReadyMade::Lead => (
            "4 Rock - Marshall JCM2000 lead.nam",
            0.55,
            0.38,
            1.0,
            Some([0.0, 1.5, -1.0]),
        ),
        ReadyMade::BassClean => (
            "6 Bass - RiffSmith clean.nam",
            0.1,
            0.3,
            -7.0,
            Some([0.0, 5.0, -3.0]),
        ),
        // An old valve amp, pushed: hardly any distortion, but not none.
        ReadyMade::BassSixties => ("1 Clean - Magnatone Super 59.nam", 0.9, 0.2, -4.0, None),
        ReadyMade::BassFunk => (
            "1 Clean - Magnatone Super 59.nam",
            0.5,
            0.35,
            -11.0,
            Some([5.0, -3.0, 6.0]),
        ),
        ReadyMade::BassRock => (
            "6 Bass - RiffSmith driven.nam",
            0.35,
            0.35,
            -0.5,
            Some([-2.0, 9.0, -3.0]),
        ),
        // The same rig as for rock, pushed until it growls, with its lows forward.
        ReadyMade::BassMetal => (
            "6 Bass - RiffSmith driven.nam",
            0.6,
            0.42,
            6.0,
            Some([2.0, 5.0, 0.0]),
        ),
        // No more hiss behind the notes than the built-in version.
        ReadyMade::BassPunk => (
            "3 Crunch - Marshall JCM2000.nam",
            0.55,
            0.35,
            1.0,
            Some([5.0, 5.0, -4.0]),
        ),
        ReadyMade::Strumming
        | ReadyMade::Fingerpicking
        | ReadyMade::Ballad
        | ReadyMade::VoiceNatural
        | ReadyMade::VoicePop
        | ReadyMade::VoiceBallad
        | ReadyMade::VoiceSlap => return None,
    };
    let mut effects = sound.settings().0;
    let drive = &mut effects.drive;
    drive.on = true;
    (drive.amount, drive.tone, drive.level_db) = (amount, tone, level_db);
    if let Some([low_db, mid_db, high_db]) = eq {
        effects.eq = Eq {
            on: true,
            low_db,
            mid_db,
            high_db,
        };
    }
    match sound {
        ReadyMade::Jazz => effects.cabinet.bright = 0.0,
        ReadyMade::Funk => effects.cabinet.bright = 0.5,
        ReadyMade::Blues => effects.boost.on = false,
        // More open than the built-in version: with the same balance it sounded muffled.
        ReadyMade::PunkRock => effects.cabinet.bright = 0.6,
        ReadyMade::Metal => effects.cabinet.bright = 0.5,
        // Captured with its speaker, and the amp already evens out the notes.
        ReadyMade::BassClean => {
            effects.cabinet.on = false;
            effects.compressor.amount = 0.3;
            effects.compressor.level_db = 0.0;
        }
        // The level comes after the amp, not before it.
        ReadyMade::BassSixties => effects.compressor.level_db = 1.0,
        ReadyMade::BassRock => effects.cabinet.on = false,
        ReadyMade::BassMetal => {
            effects.cabinet.on = false;
            effects.compressor.amount = 0.25;
        }
        ReadyMade::BassPunk => effects.compressor.amount = 0.25,
        _ => {}
    }
    Some((file, effects))
}

/// Name as it is saved: one line, not too long.
fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    name.trim().chars().take(MAX_NAME).collect::<String>()
}

/// Ready-made sounds of an instrument (its key).
fn ready_made_for(instrument: &str) -> &'static [ReadyMade] {
    let source = [
        (Instrument::ElectricGuitar, Source::Guitar),
        (Instrument::Bass, Source::Bass),
        (Instrument::AcousticGuitar, Source::Acoustic),
        (Instrument::Voice, Source::Voice),
    ]
    .into_iter()
    .find(|(i, _)| i.key() == instrument);
    source.map_or(&[], |(_, source)| ReadyMade::of(source))
}

fn is_ready_made(name: &str, instrument: &str) -> bool {
    ready_made_for(instrument)
        .iter()
        .any(|s| s.name().eq_ignore_ascii_case(name))
}

impl ClientApp {
    /// The current sound of an input, without a name.
    fn sound_of(&mut self, input: usize) -> SavedSound {
        let instrument = self.input_instrument(input).key().to_owned();
        let (cabinet, amp) = if self.has_cabinet(input) {
            (self.cabinet_mut(input).clone(), self.amp_mut(input).clone())
        } else {
            Default::default()
        };
        let (effects, reverb) = self.effects_mut(input);
        let mut effects = *effects;
        // "All effects" is for comparing, not part of the sound.
        effects.bypass = false;
        SavedSound {
            name: String::new(),
            instrument,
            effects,
            reverb: *reverb,
            cabinet,
            amp,
        }
    }

    fn set_sound(&mut self, input: usize, effects: InputEffects, reverb: ReverbSend) {
        let (e, r) = self.effects_mut(input);
        (*e, *r) = (effects, reverb);
    }

    pub(super) fn load_sound(&mut self, input: usize, sound: SavedSound) {
        self.set_sound(input, sound.effects, sound.reverb);
        if self.has_cabinet(input) {
            *self.cabinet_mut(input) = sound.cabinet;
            self.reload_cabinet(input);
            self.set_amp(input, sound.amp);
        }
        self.last_sound = sound.name;
    }

    /// With the real amp it was set for; see [`Self::fit_ready_made`] when it cannot play.
    fn load_ready_made(&mut self, input: usize, sound: ReadyMade) {
        let (built_in, reverb) = ready_made(sound);
        match with_captured_amp(sound) {
            Some((amp, effects)) => {
                self.set_sound(input, effects, reverb);
                self.set_amp(input, amp.to_owned());
            }
            // The amp chosen here is the electric guitar's: left as it is.
            None => self.set_sound(input, built_in, reverb),
        }
        self.last_sound.clear();
    }

    /// The ready-made sounds whose real amp cannot play here become their built-in version:
    /// the settings made for one amp are wrong for another. Checked at every redraw: an
    /// amp's file can arrive or change after the sound was saved. An amp found too heavy may
    /// only have been measured at a bad time: that is no reason to change what is saved.
    /// `true` if there were some.
    pub(super) fn fit_ready_made(&mut self) -> bool {
        let mut changed = false;
        for input in 0..self.effect_inputs() {
            let amp = self.amp(input);
            if !self.has_cabinet(input) || amp.is_empty() || self.amps.too_heavy(amp) {
                continue;
            }
            let Some(mut problem) = self.amp_problem(input) else {
                continue;
            };
            if self.amps.get(self.amp(input)).is_some() {
                // Only the rate is wrong.
                problem += " Then choose this sound again.";
            }
            let Some(sound) = self.ready_made_of(input) else {
                continue;
            };
            let bypass = self.effects_mut(input).0.bypass;
            let (effects, reverb) = ready_made(sound);
            self.set_sound(input, InputEffects { bypass, ..effects }, reverb);
            self.set_amp(input, String::new());
            self.set_amp_notice(input, problem);
            changed = true;
        }
        changed
    }

    /// Real amps were just downloaded: the ready-made sounds that did without them, on any
    /// input, play them from now on. Only those left as they are: once a knob was turned, it is
    /// the musician's own sound.
    pub(super) fn upgrade_ready_made(&mut self) {
        let folder = self.amps.folder();
        let there = |amp: &str| online_amps::find(amp).is_some() && folder.join(amp).exists();
        let upgrade = |source, effects: &mut InputEffects, reverb: ReverbSend, amp: &mut String| {
            let bypass = effects.bypass;
            let now = InputEffects {
                bypass: false,
                ..*effects
            };
            let same = |s: &&ReadyMade| ready_made(**s) == (now, reverb);
            let sound = ReadyMade::of(source).iter().find(same);
            let real = sound.and_then(|s| with_captured_amp(*s));
            let Some((file, real)) = real.filter(|(file, _)| amp.is_empty() && there(file)) else {
                return false;
            };
            *effects = InputEffects { bypass, ..real };
            *amp = file.to_owned();
            true
        };
        let s = &mut self.settings;
        let mut upgraded = [false; MIXER_STRIPS];
        for (i, strip) in s.mixer_strips.iter_mut().enumerate() {
            let (effects, reverb) = (&mut strip.guitar_effects, strip.guitar_reverb);
            upgraded[i] |= upgrade(Source::Guitar, effects, reverb, &mut s.strip_amps[i]);
            let (effects, reverb) = (&mut strip.bass_effects, strip.bass_reverb);
            upgraded[i] |= upgrade(Source::Bass, effects, reverb, &mut s.strip_bass_amps[i]);
        }
        for (i, amp) in s.track_amps.iter_mut().enumerate() {
            let (effects, reverb) = (&mut s.track_guitar_effects[i], s.track_guitar_reverbs[i]);
            upgraded[i] |= upgrade(Source::Guitar, effects, reverb, amp);
            let (effects, reverb) = (&mut s.track_bass_effects[i], s.track_bass_reverbs[i]);
            upgraded[i] |= upgrade(Source::Bass, effects, reverb, &mut s.track_bass_amps[i]);
        }
        for (input, _) in upgraded.iter().enumerate().filter(|(_, &u)| u) {
            // "Download it": done.
            self.clear_amp_notice(input);
        }
    }

    /// The ready-made sound of an input, if it is exactly one, with either amp.
    fn ready_made_of(&mut self, input: usize) -> Option<ReadyMade> {
        let now = self.sound_of(input);
        let same = |s: &ReadyMade| {
            let (built_in, reverb) = ready_made(*s);
            let same_amp = if now.amp.is_empty() {
                now.effects == built_in
            } else {
                with_captured_amp(*s) == Some((&now.amp, now.effects))
            };
            same_amp && now.reverb == reverb
        };
        let mut known = ready_made_for(&now.instrument).iter().copied();
        known.find(same)
    }

    /// Adds a sound, or replaces the one of the same name.
    fn keep_sound(&mut self, sound: SavedSound) {
        self.last_sound = sound.name.clone();
        let sounds = &mut self.settings.saved_sounds;
        let same = |s: &&mut SavedSound| s.is(&sound.name, &sound.instrument);
        match sounds.iter_mut().find(same) {
            Some(old) => *old = sound,
            None => {
                sounds.push(sound);
                sounds.sort_by_key(|s| s.name.to_lowercase());
            }
        }
    }

    /// Name of the sound of an input, if it is exactly a known one.
    fn sound_name(&mut self, input: usize) -> Option<String> {
        let saved = self.saved_name(input);
        saved.or_else(|| self.ready_made_of(input).map(|s| s.name().to_owned()))
    }

    /// The same, among the musician's own sounds only.
    fn saved_name(&mut self, input: usize) -> Option<String> {
        let now = self.sound_of(input);
        let mut saved = (self.settings.saved_sounds.iter())
            .filter(|s| s.instrument == now.instrument && s.sounds_like(&now));
        // Two names for the same settings: the one that was chosen.
        let last = saved.clone().find(|s| s.name == self.last_sound);
        last.or_else(|| saved.next()).map(|s| s.name.clone())
    }

    pub(super) fn sounds_menu(&mut self, ui: &mut Ui, input: usize) {
        let current = self.sound_name(input);
        // A saved sound can have the name of a ready-made one that came later.
        let saved = self.saved_name(input);
        let instrument = self.input_instrument(input).key();
        let text = RichText::new(current.as_deref().unwrap_or("Sounds")).size(12.5);
        let mut choice = None;
        // The musician's own sounds come after the ready-made ones: in sight too, as far as the
        // window allows.
        let height = (ui.ctx().content_rect().height() - 120.0).clamp(200.0, 480.0);
        let mine = (self.settings.saved_sounds.iter()).filter(|s| s.instrument == instrument);
        egui::ComboBox::from_id_salt("sounds")
            .width(120.0)
            .truncate()
            .selected_text(text)
            .height(height)
            .show_ui(ui, |ui| {
                ui.set_min_width(170.0);
                // First: always in sight, however many sounds there are.
                if ui.button("Save as…").clicked() {
                    choice = Some(Choice::SaveAs);
                }
                for (i, &sound) in ready_made_for(instrument).iter().enumerate() {
                    if i == 0 {
                        ui.separator();
                    }
                    let shown = saved.is_none() && current.as_deref() == Some(sound.name());
                    if ui.selectable_label(shown, sound.name()).clicked() {
                        choice = Some(Choice::ReadyMade(sound));
                    }
                }
                for (i, sound) in mine.enumerate() {
                    if i == 0 {
                        ui.separator();
                    }
                    // One line high: such a layout takes all the height it is given.
                    let line = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
                    let layout = Layout::right_to_left(Align::Center);
                    ui.allocate_ui_with_layout(line, layout, |ui| {
                        let delete = ui.small_button("Delete");
                        if delete.on_hover_text("Asks before deleting.").clicked() {
                            choice = Some(Choice::Delete(sound.name.clone()));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let shown = saved.as_deref() == Some(&sound.name);
                            let label = egui::Button::selectable(shown, &sound.name).truncate();
                            if ui.add(label).clicked() {
                                choice = Some(Choice::Saved(Box::new(sound.clone())));
                            }
                        });
                    });
                }
            })
            .response
            .on_hover_text(
                "Sounds: all the settings of this input's effects. Choosing one replaces the \
                 current settings. \"Save as…\" keeps yours under a name.",
            );
        match choice {
            Some(Choice::ReadyMade(sound)) => self.load_ready_made(input, sound),
            Some(Choice::Saved(sound)) => self.load_sound(input, *sound),
            Some(Choice::SaveAs) => {
                let mut sound = self.sound_of(input);
                // Back to a sound to improve it: its name is proposed.
                let known = &self.settings.saved_sounds;
                if known.iter().any(|s| s.is(&self.last_sound, instrument)) {
                    sound.name = self.last_sound.clone();
                }
                self.sound_dialog = Some(SoundDialog::Save {
                    sound,
                    opened: false,
                });
            }
            Some(Choice::Delete(name)) => {
                let instrument = instrument.to_owned();
                self.sound_dialog = Some(SoundDialog::Delete { name, instrument });
            }
            None => {}
        }
    }

    /// The open dialog, if any, over the page.
    pub(super) fn show_sound_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.sound_dialog.take() else {
            return;
        };
        let mut done = false;
        let modal = egui::Modal::new(egui::Id::unique("sound-dialog"))
            .frame(card_frame())
            .show(ctx, |ui| {
                ui.set_width(300.0);
                done = match &mut dialog {
                    SoundDialog::Save { sound, opened } => self.save_dialog(ui, sound, opened),
                    SoundDialog::Delete { name, instrument } => {
                        self.delete_dialog(ui, name, instrument)
                    }
                };
            });
        if !done && !modal.should_close() {
            self.sound_dialog = Some(dialog);
        }
    }

    fn save_dialog(&mut self, ui: &mut Ui, sound: &mut SavedSound, opened: &mut bool) -> bool {
        ui.label(RichText::new("Save this sound as").size(15.0).color(FG));
        ui.add_space(6.0);
        let field = egui::TextEdit::singleline(&mut sound.name)
            .hint_text("Name, for example: American Idiot")
            .char_limit(MAX_NAME)
            .desired_width(f32::INFINITY);
        let field = ui.add(field);
        if !std::mem::replace(opened, true) {
            field.request_focus();
        }
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let name = clean_name(&sound.name);
        let saved = &self.settings.saved_sounds;
        let replaces = saved.iter().any(|s| s.is(&name, &sound.instrument));
        // One saved before EpicJam had a sound of that name can still be updated.
        let refused = if !replaces && is_ready_made(&name, &sound.instrument) {
            Some("This is the name of a ready-made sound.")
        } else if !replaces && saved.len() >= MAX_SAVED {
            Some("Too many sounds: delete one first.")
        } else {
            None
        };
        // Always one line: the dialog does not jump while typing.
        let (text, color) = match refused {
            Some(text) => (text, WARN),
            None if replaces => ("Replaces your sound of the same name.", WARN),
            None => ("All the effects, with their settings.", MUTED),
        };
        ui.label(RichText::new(text).size(12.0).color(color));
        ui.add_space(6.0);
        let ready = refused.is_none() && !name.is_empty();
        let action = if replaces { "Replace" } else { "Save" };
        let (accepted, cancelled) = dialog_buttons(ui, action, ready, ACCENT);
        if ready && (accepted || enter) {
            self.keep_sound(SavedSound {
                name,
                ..sound.clone()
            });
            return true;
        }
        if enter {
            field.request_focus();
        }
        cancelled
    }

    fn delete_dialog(&mut self, ui: &mut Ui, name: &str, instrument: &str) -> bool {
        let question = format!("Delete the sound \"{name}\"?");
        ui.label(RichText::new(question).size(15.0).color(FG));
        ui.add_space(4.0);
        let text = "The current settings of your effects do not change.";
        ui.label(RichText::new(text).size(12.0).color(MUTED));
        ui.add_space(6.0);
        let (accepted, cancelled) = dialog_buttons(ui, "Delete", true, BAD);
        if accepted {
            let sounds = &mut self.settings.saved_sounds;
            sounds.retain(|s| !s.is(name, instrument));
        }
        accepted || cancelled
    }
}

/// (accepted, cancelled)
fn dialog_buttons(ui: &mut Ui, action: &str, ready: bool, color: egui::Color32) -> (bool, bool) {
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        let button = egui::Button::new(RichText::new(action).color(BG)).fill(color);
        let accepted = ui.add_enabled(ready, button).clicked();
        (accepted, ui.button("Cancel").clicked())
    })
    .inner
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{Settings, View};
    use super::*;

    fn app() -> ClientApp {
        let mut settings = Settings::default();
        settings.instruments[0] = "electric-guitar".into();
        let mut app = ClientApp::with_settings(settings, false);
        app.view = View::Effects;
        app
    }

    fn save(app: &mut ClientApp, name: &str) {
        let mut sound = app.sound_of(0);
        sound.name = name.into();
        app.keep_sound(sound);
    }

    #[test]
    fn a_saved_sound_comes_back_as_it_was() {
        let mut app = app();
        let (mut effects, reverb) = ready_made(ReadyMade::PunkRock);
        app.set_sound(0, effects, reverb);
        assert_eq!(app.sound_name(0).as_deref(), Some("Punk rock"));
        effects.drive.amount = 0.42;
        app.set_sound(0, effects, reverb);
        assert_eq!(app.sound_name(0), None, "changed: no longer that one");
        *app.cabinet_mut(0) = "mine.wav".into();
        *app.amp_mut(0) = "plexi.nam".into();
        assert_eq!(app.sound_name(0), None);
        save(&mut app, "American Idiot");
        assert_eq!(app.sound_name(0).as_deref(), Some("American Idiot"));
        // Comparing with the plain sound does not make it another one.
        app.effects_mut(0).0.bypass = true;
        assert_eq!(app.sound_name(0).as_deref(), Some("American Idiot"));

        let (clean, reverb) = ready_made(ReadyMade::Clean);
        app.set_sound(0, clean, reverb);
        app.cabinet_mut(0).clear();
        assert_eq!(app.sound_name(0), None, "not with a captured amp");
        app.amp_mut(0).clear();
        assert_eq!(app.sound_name(0).as_deref(), Some("Clean"));
        let sound = app.settings.saved_sounds[0].clone();
        app.load_sound(0, sound);
        assert_eq!(app.effects_mut(0).0.drive.amount, 0.42);
        assert_eq!(app.cabinet_mut(0), "mine.wav");
        assert_eq!(app.amp_mut(0), "plexi.nam");
    }

    #[test]
    fn the_same_name_replaces_and_instruments_do_not_mix() {
        let mut app = app();
        save(&mut app, "Solo");
        app.effects_mut(0).0.drive.amount = 0.9;
        save(&mut app, "SOLO");
        save(&mut app, "Rhythm");
        let names = |app: &ClientApp| -> Vec<_> {
            let sounds = &app.settings.saved_sounds;
            sounds.iter().map(|s| s.name.clone()).collect()
        };
        assert_eq!(names(&app), ["Rhythm", "SOLO"]);
        assert_eq!(app.settings.saved_sounds[1].effects.drive.amount, 0.9);
        app.settings.instruments[0] = "voice".into();
        assert_eq!(app.sound_name(0), None, "sounds of the guitar");
        save(&mut app, "Solo");
        assert_eq!(app.settings.saved_sounds.len(), 3);
        assert!(app
            .settings
            .saved_sounds
            .iter()
            .any(|s| s.instrument == "voice"));
    }

    #[test]
    fn each_ready_made_sound_is_recognized_and_heard() {
        let mut app = app();
        for (key, names) in [
            (
                "electric-guitar",
                &[
                    "Clean",
                    "Jazz",
                    "Ambient",
                    "Funk",
                    "Blues",
                    "Crunch",
                    "Hard rock",
                    "Punk rock",
                    "Metal",
                    "Lead",
                ][..],
            ),
            (
                "bass",
                &["Clean", "Sixties", "Funk", "Rock", "Punk rock", "Metal"],
            ),
            ("acoustic-guitar", &["Strumming", "Fingerpicking", "Ballad"]),
            ("voice", &["Natural", "Pop / Rock", "Ballad", "Slap echo"]),
        ] {
            app.settings.instruments[0] = key.into();
            let sounds = ready_made_for(key);
            assert_eq!(sounds.iter().map(|s| s.name()).collect::<Vec<_>>(), names);
            for &sound in sounds {
                let (effects, reverb) = ready_made(sound);
                app.set_sound(0, effects, reverb);
                assert_eq!(app.sound_name(0).as_deref(), Some(sound.name()));
                let heard = app.input_effects()[0];
                let cabinet = matches!(key, "electric-guitar" | "bass");
                assert_eq!(heard.cabinet.on, cabinet, "{key}: {sound:?}");
                assert!(heard.eq.on || cabinet, "{key}: {sound:?}");
            }
        }
        // Each instrument kept its own.
        app.settings.instruments[0] = "electric-guitar".into();
        assert_eq!(app.sound_name(0).as_deref(), Some("Lead"));
        app.settings.instruments[0] = "bass".into();
        assert_eq!(app.sound_name(0).as_deref(), Some("Metal"));
    }

    #[test]
    fn an_acoustic_sound_leaves_the_amp_of_the_electric_guitar() {
        let mut app = app();
        app.settings.instruments[0] = "acoustic-guitar".into();
        *app.amp_mut(0) = "mine.nam".into();
        for &sound in ReadyMade::of(Source::Acoustic) {
            app.load_ready_made(0, sound);
            app.send_effects();
            assert_eq!(app.sound_name(0).as_deref(), Some(sound.name()));
            assert_eq!(app.amp_mut(0), "mine.nam");
            assert!(app.effects_of(0).1.on, "its reverb is heard");
        }
    }

    #[test]
    fn ready_made_sounds_use_real_amps() {
        use super::super::included_amps;
        // As if they had been downloaded: the real ones cannot be kept with the sources.
        let folder = std::env::temp_dir().join(format!("epicjam-ready-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut app = app();
        app.amps.folder = Some(folder.clone());
        let guitar = ReadyMade::of(Source::Guitar).iter();
        for &sound in guitar.chain(ReadyMade::of(Source::Bass)) {
            let bass = ReadyMade::of(Source::Bass).contains(&sound);
            let instrument = if bass { "bass" } else { "electric-guitar" };
            app.settings.instruments[0] = instrument.into();
            let (file, effects) = with_captured_amp(sound).unwrap();
            // One speaker: the one of the capture, or the cabinet.
            let speaker = file.starts_with("6 Bass - RiffSmith");
            assert!(effects.drive.on, "{sound:?}");
            assert_eq!(effects.cabinet.on, !speaker, "{sound:?}");
            if included_amps::find(file).is_none() {
                assert!(online_amps::find(file).is_some(), "{file}");
                // Not there yet: the built-in version, and how to get the real one.
                if !folder.join(file).exists() {
                    app.load_ready_made(0, sound);
                    app.send_effects();
                    assert_eq!(app.amp(0), "");
                    assert_eq!(*app.effects_mut(0).0, ready_made(sound).0);
                    let warning = app.amp_warning(0).unwrap();
                    assert!(warning.contains("download it"), "{warning}");
                }
                let any = crate::captured_amp::tests::standard_file();
                std::fs::write(folder.join(file), any).unwrap();
            }
            app.load_ready_made(0, sound);
            app.send_effects();
            assert_eq!(app.amp_mut(0), file);
            assert!(app.amps.get(file).is_some(), "{file} is not played");
            assert_eq!(app.effects_mut(0).0.drive, effects.drive);
            assert_eq!(app.sound_name(0).as_deref(), Some(sound.name()));
            // A capture made at another rate cannot play, whatever the interface runs at.
            // On disk and in the cache: choosing the sound again reads the file again.
            use super::super::amps::tests::as_captured_at;
            let other = crate::captured_amp::tests::standard_file_at(44_100);
            for choose_again in [false, true] {
                std::fs::write(folder.join(file), other.as_bytes()).unwrap();
                as_captured_at(&mut app, file, 44_100);
                if choose_again {
                    app.load_ready_made(0, sound);
                }
                app.effects_mut(0).0.bypass = true;
                app.send_effects();
                assert_eq!(app.amp(0), "");
                assert!(app.effects_mut(0).0.bypass, "still comparing");
                app.effects_mut(0).0.bypass = false;
                assert_eq!(*app.effects_mut(0).0, ready_made(sound).0);
                assert_eq!(app.sound_name(0).as_deref(), Some(sound.name()));
                assert!(app.amp_warning(0).unwrap().contains("44.1 kHz"));
                app.send_effects();
                assert!(app.amp_warning(0).is_some(), "still said");
            }
            std::fs::write(
                folder.join(file),
                crate::captured_amp::tests::standard_file(),
            )
            .unwrap();
            app.load_ready_made(0, sound);
            app.send_effects();
            assert_eq!((app.amp(0), app.amp_warning(0)), (file, None));
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_busy_computer_does_not_change_the_settings() {
        use super::super::amps::tests::refuse_as_too_heavy;
        let folder = std::env::temp_dir().join(format!("epicjam-busy-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut app = app();
        app.amps.folder = Some(folder.clone());
        app.settings.instruments[0] = "electric-guitar".into();
        let (file, effects) = with_captured_amp(ReadyMade::PunkRock).unwrap();
        let any = crate::captured_amp::tests::standard_file();
        std::fs::write(folder.join(file), any).unwrap();
        refuse_as_too_heavy(&mut app, file);
        *app.amp_mut(0) = file.into();
        app.set_sound(0, effects, ready_made(ReadyMade::PunkRock).1);
        app.send_effects();
        assert!(app.amp_warning(0).unwrap().contains("choose the same"));
        assert_eq!(app.amp(0), file);
        assert_eq!(*app.effects_mut(0).0, effects);
        assert_eq!(app.sound_name(0).as_deref(), Some("Punk rock"));
        // Chosen again, at a better time.
        app.load_ready_made(0, ReadyMade::PunkRock);
        app.send_effects();
        assert_eq!((app.amp(0), app.amp_warning(0)), (file, None));
        assert!(app.amps.get(file).is_some());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// After the download, the ready-made sounds change by themselves, on every input and for
    /// both instruments, and nothing else does.
    #[test]
    fn ready_made_sounds_take_their_real_amp_once_downloaded() {
        let folder = std::env::temp_dir().join(format!("epicjam-upgrade-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for mixer in [false, true] {
            let mut app = app();
            app.amps.folder = Some(folder.clone());
            app.settings.mixer = mixer;
            app.settings.input_mode = super::super::InputMode::Split;
            let instrument = |app: &mut ClientApp, input: usize, key: &str| {
                app.settings.instruments[input] = key.into();
                app.settings.strip_instruments[input] = key.into();
            };
            // Chosen before: the built-in versions.
            for (input, key, sound) in [
                (0, "bass", ReadyMade::BassSixties),
                (0, "electric-guitar", ReadyMade::PunkRock),
                (1, "electric-guitar", ReadyMade::Lead),
            ] {
                instrument(&mut app, input, key);
                app.load_ready_made(input, sound);
                app.send_effects();
                assert_eq!(app.amp(input), "", "{sound:?}");
            }
            assert!(app.amp_warning(0).is_some());
            app.effects_mut(0).0.bypass = true;
            // Changed by the musician.
            app.effects_mut(1).0.drive.amount = 0.33;
            app.upgrade_ready_made();
            assert_eq!(app.amp(0), "", "nothing was downloaded");

            for amp in online_amps::missing(&folder) {
                let any = crate::captured_amp::tests::standard_file();
                std::fs::write(folder.join(amp.name), any).unwrap();
            }
            app.upgrade_ready_made();
            app.send_effects();
            let real = |sound| with_captured_amp(sound).unwrap().0;
            assert_eq!(app.amp(0), real(ReadyMade::PunkRock));
            assert!(app.effects_mut(0).0.bypass, "still comparing");
            assert_eq!(app.sound_name(0).as_deref(), Some("Punk rock"));
            assert_eq!(app.amp_warning(0), None);
            assert_eq!(app.amp(1), "", "the musician's own sound");
            assert_eq!(app.effects_mut(1).0.drive.amount, 0.33);
            // The instrument that was not chosen at that time.
            instrument(&mut app, 0, "bass");
            assert_eq!(app.amp(0), real(ReadyMade::BassSixties));
            assert_eq!(app.sound_name(0).as_deref(), Some("Sixties"));
            std::fs::remove_dir_all(&folder).unwrap();
            std::fs::create_dir_all(&folder).unwrap();
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_sound_saved_before_a_ready_made_one_of_its_name_can_be_updated() {
        let mut app = app();
        let ctx = egui::Context::default();
        super::super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        app.effects_mut(0).0.drive.amount = 0.42;
        let mut old = app.sound_of(0);
        old.name = "Jazz".into();
        app.settings.saved_sounds.push(old.clone());
        app.last_sound = "Jazz".into();
        assert_eq!(app.saved_name(0).as_deref(), Some("Jazz"));
        app.effects_mut(0).0.drive.amount = 0.5;
        draw(&mut app, &ctx, Some("Sounds"));
        draw(&mut app, &ctx, Some("Save as…"));
        draw(&mut app, &ctx, Some("Replace"));
        assert_eq!(app.settings.saved_sounds.len(), 1);
        assert_eq!(app.settings.saved_sounds[0].effects.drive.amount, 0.5);
        // The ready-made one is still there, and is not taken for it.
        app.load_ready_made(0, ReadyMade::Jazz);
        assert_eq!(app.sound_name(0).as_deref(), Some("Jazz"));
        assert_eq!(app.saved_name(0), None);
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  My\nsound "), "Mysound");
        assert_eq!(clean_name(&"é".repeat(80)).chars().count(), MAX_NAME);
        assert_eq!(clean_name(" \t"), "");
        let ready = |name| is_ready_made(name, "electric-guitar");
        assert!(ready("punk ROCK") && ready("Funk") && !ready("Punk rock 2"));
        assert!(!is_ready_made("Lead", "bass") && !is_ready_made("Clean", "voice"));
    }

    /// Draws the page a few times, clicking on the text `click` if there is one.
    pub(in super::super) fn draw(app: &mut ClientApp, ctx: &egui::Context, click: Option<&str>) {
        let size = super::super::WINDOW;
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                app.page(ui);
            });
            out.textures_delta.clear();
            out.shapes
        };
        frame(vec![]);
        let shapes = frame(vec![]);
        let Some(text) = click else {
            return;
        };
        let at = shapes.iter().rev().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
            _ => None,
        });
        let at = at.unwrap_or_else(|| panic!("no \"{text}\" on the page"));
        assert!(at.max.x <= size.x && at.max.y <= size.y, "{text}: {at:?}");
        let pos = at.center();
        frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        frame(vec![]);
    }

    #[test]
    fn everything_can_be_done_from_the_menu() {
        let mut app = app();
        let ctx = egui::Context::default();
        super::super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        draw(&mut app, &ctx, Some("Sounds"));
        draw(&mut app, &ctx, Some("Punk rock"));
        assert_eq!(app.sound_name(0).as_deref(), Some("Punk rock"));
        app.effects_mut(0).0.drive.amount = 0.42;
        draw(&mut app, &ctx, Some("Sounds"));
        draw(&mut app, &ctx, Some("Save as…"));
        let Some(SoundDialog::Save { sound, .. }) = &mut app.sound_dialog else {
            panic!("no dialog");
        };
        sound.name = "Mine".into();
        draw(&mut app, &ctx, Some("Save"));
        assert_eq!(app.sound_dialog, None);
        assert_eq!(app.sound_name(0).as_deref(), Some("Mine"));

        // Another sound, back to it, then a better version under the same name.
        draw(&mut app, &ctx, Some("Mine"));
        draw(&mut app, &ctx, Some("Punk rock"));
        assert_eq!(app.sound_name(0).as_deref(), Some("Punk rock"));
        draw(&mut app, &ctx, Some("Punk rock"));
        draw(&mut app, &ctx, Some("Mine"));
        assert_eq!(app.effects_mut(0).0.drive.amount, 0.42);
        app.effects_mut(0).0.drive.amount = 0.5;
        draw(&mut app, &ctx, Some("Sounds"));
        draw(&mut app, &ctx, Some("Save as…"));
        draw(&mut app, &ctx, Some("Replace"));
        assert_eq!(app.settings.saved_sounds.len(), 1);
        assert_eq!(app.settings.saved_sounds[0].effects.drive.amount, 0.5);

        // Deleted only once confirmed.
        for (answer, left) in [("Cancel", 1), ("Delete", 0)] {
            draw(&mut app, &ctx, Some("Mine"));
            draw(&mut app, &ctx, Some("Delete"));
            assert_eq!(app.settings.saved_sounds.len(), 1);
            draw(&mut app, &ctx, Some(answer));
            assert_eq!(app.settings.saved_sounds.len(), left, "{answer}");
        }
        assert_eq!(app.effects_mut(0).0.drive.amount, 0.5, "still heard");
    }

    /// Types a name, then Enter: the sound is there, and survives a restart.
    #[test]
    fn saving_from_the_dialog() {
        let mut app = app();
        let sound = app.sound_of(0);
        app.sound_dialog = Some(SoundDialog::Save {
            sound,
            opened: false,
        });
        let ctx = egui::Context::default();
        let frame = |app: &mut ClientApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.show_sound_dialog(ui.ctx()));
            out.textures_delta.clear();
        };
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        frame(&mut app, vec![enter.clone()]);
        assert!(app.sound_dialog.is_some(), "no name yet");
        frame(&mut app, vec![]);
        frame(&mut app, vec![egui::Event::Text("My sound".into())]);
        frame(&mut app, vec![enter]);
        assert_eq!(app.sound_dialog, None);
        assert_eq!(app.settings.saved_sounds.len(), 1);
        assert_eq!(app.settings.saved_sounds[0].name, "My sound");
        let text = serde_json::to_string(&app.settings.saved_sounds).unwrap();
        let back: Vec<SavedSound> = serde_json::from_str(&text).unwrap();
        assert_eq!(back, app.settings.saved_sounds);
    }
}
