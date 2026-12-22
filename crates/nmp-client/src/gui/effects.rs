//! The Effects view: the inputs on the left, the effects of the chosen one on the right,
//! one card per effect (switch and knobs), in the order the sound goes through them.
//!
//! Which effects an input has depends on its instrument ([`effects_for`]). To add one: a
//! variant of [`Effect`], its settings and sound in `nmp_core::effects`, and its card in
//! `effect_card`. An effect must not delay the sound: no lookahead, no waiting for a block.

use super::palette::*;
use super::widgets::{card, title, EDGE, TITLE_H};
use super::{amps, cabinets, included_amps, online_amps, toggle, ClientApp, View, GAP};
use crate::audio::{InputMode, ReverbSend, MIXER_STRIPS};
use crate::instrument_pictures as pictures;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, CornerRadius, FontId, Layout, Pos2, Rect, RichText, Stroke, Ui,
};
use nmp_core::effects::{
    self as fx, AmpChannel, Boost, Cabinet, Chorus, Compressor, Delay, DelaySync, Drive, Gate,
    InputEffects, LowCut, Octave, Source, Wah,
};
use nmp_core::instrument::Instrument;

/// Width of the list of inputs; it goes above the effects in a narrower window.
const LIST_W: f32 = 200.0;
const SIDE_BY_SIDE_WIDTH: f32 = 560.0;
const INPUT_H: f32 = 44.0;
const HEAD_H: f32 = 38.0;
/// Card of an effect: at least this wide, room for three knobs.
const EFFECT_MIN_W: f32 = 142.0;
const EFFECT_H: f32 = 150.0;
const TIP_H: f32 = 44.0;
/// Offer to download the captured amps.
const OFFER_H: f32 = 42.0;
const KNOB_R: f32 = 18.0;
/// A knob with its value and name.
const KNOB_W: f32 = 40.0;
const KNOB_H: f32 = 2.0 * KNOB_R + 30.0;
const UNIT: (f32, f32) = (0.0, 1.0);
const EQ_RANGE: (f32, f32) = (-fx::MAX_EQ_DB, fx::MAX_EQ_DB);
/// The knob's range; the band's tempo can give more.
const DELAY_MS: (f32, f32) = (50.0, 800.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    Gate,
    LowCut,
    Octaver,
    AutoWah,
    Compressor,
    Gain,
    Drive,
    Cabinet,
    Eq,
    Chorus,
    Delay,
    Reverb,
}

impl Effect {
    fn name(self) -> &'static str {
        match self {
            Self::Gate => "Noise gate",
            Self::LowCut => "Low cut",
            Self::Octaver => "Octaver",
            Self::AutoWah => "Auto-wah",
            Self::Compressor => "Compressor",
            Self::Gain => "Gain",
            Self::Drive => "Amp",
            Self::Cabinet => "Cabinet",
            Self::Eq => "EQ",
            Self::Chorus => "Chorus",
            Self::Delay => "Delay",
            Self::Reverb => "Reverb",
        }
    }
}

/// Effects of an instrument, in the order the sound goes through them. Empty: the
/// instrument has no effects button.
pub(super) fn effects_for(instrument: Instrument) -> &'static [Effect] {
    match instrument {
        Instrument::Voice => &[
            Effect::LowCut,
            Effect::Compressor,
            Effect::Eq,
            Effect::Delay,
            Effect::Reverb,
        ],
        Instrument::ElectricGuitar => &[
            Effect::Gate,
            Effect::Gain,
            Effect::Drive,
            Effect::Cabinet,
            Effect::Eq,
            Effect::Chorus,
            Effect::Delay,
            Effect::Reverb,
        ],
        Instrument::Bass => &[
            Effect::Gate,
            Effect::Octaver,
            Effect::AutoWah,
            Effect::Compressor,
            Effect::Drive,
            Effect::Cabinet,
            Effect::Eq,
        ],
        Instrument::AcousticGuitar => &[
            Effect::LowCut,
            Effect::Compressor,
            Effect::Eq,
            Effect::Chorus,
            Effect::Reverb,
        ],
        _ => &[],
    }
}

impl ClientApp {
    /// Inputs that can have effects: the mixer's strips, else the tracks sent.
    pub(super) fn effect_inputs(&self) -> usize {
        match (self.mixer_strip_count(), self.settings.input_mode) {
            (0, InputMode::Split) => 2,
            (0, _) => 1,
            (strips, _) => strips,
        }
    }

    pub(super) fn source(&self, input: usize) -> Source {
        match self.input_instrument(input) {
            Instrument::ElectricGuitar => Source::Guitar,
            Instrument::Bass => Source::Bass,
            Instrument::AcousticGuitar => Source::Acoustic,
            _ => Source::Voice,
        }
    }

    /// Its instrument is played through a speaker cabinet.
    pub(super) fn has_cabinet(&self, input: usize) -> bool {
        effects_for(self.input_instrument(input)).contains(&Effect::Cabinet)
    }

    /// Settings of the effects of an input, as the musician left them. Each instrument
    /// has its own.
    pub(super) fn effects_mut(&mut self, input: usize) -> (&mut InputEffects, &mut ReverbSend) {
        let source = self.source(input);
        let strips = self.mixer_strip_count() > 0;
        let s = &mut self.settings;
        let strip = &mut s.mixer_strips[input];
        match (strips, source) {
            (true, Source::Voice) => (&mut strip.voice_effects, &mut strip.voice_reverb),
            (true, Source::Guitar) => (&mut strip.guitar_effects, &mut strip.guitar_reverb),
            (true, Source::Bass) => (&mut strip.bass_effects, &mut strip.bass_reverb),
            (true, Source::Acoustic) => (&mut strip.acoustic_effects, &mut strip.acoustic_reverb),
            (false, Source::Voice) => (&mut s.track_effects[input], &mut s.track_reverbs[input]),
            (false, Source::Guitar) => (
                &mut s.track_guitar_effects[input],
                &mut s.track_guitar_reverbs[input],
            ),
            (false, Source::Bass) => (
                &mut s.track_bass_effects[input],
                &mut s.track_bass_reverbs[input],
            ),
            (false, Source::Acoustic) => (
                &mut s.track_acoustic_effects[input],
                &mut s.track_acoustic_reverbs[input],
            ),
        }
    }

    /// Effects of an input as they are applied: off when its instrument has none (the
    /// settings are kept for when it has some again) or when all are switched off.
    pub(super) fn effects_of(&self, input: usize) -> (InputEffects, ReverbSend) {
        let source = self.source(input);
        let s = &self.settings;
        let strip = &s.mixer_strips[input];
        let (mut effects, mut reverb) = match (self.mixer_strip_count() > 0, source) {
            (true, Source::Voice) => (strip.voice_effects, strip.voice_reverb),
            (true, Source::Guitar) => (strip.guitar_effects, strip.guitar_reverb),
            (true, Source::Bass) => (strip.bass_effects, strip.bass_reverb),
            (true, Source::Acoustic) => (strip.acoustic_effects, strip.acoustic_reverb),
            (false, Source::Voice) => (s.track_effects[input], s.track_reverbs[input]),
            (false, Source::Guitar) => {
                (s.track_guitar_effects[input], s.track_guitar_reverbs[input])
            }
            (false, Source::Bass) => (s.track_bass_effects[input], s.track_bass_reverbs[input]),
            (false, Source::Acoustic) => (
                s.track_acoustic_effects[input],
                s.track_acoustic_reverbs[input],
            ),
        };
        effects.source = source;
        let offered = effects_for(self.input_instrument(input));
        if effects.bypass || offered.is_empty() {
            effects = effects.switched_off();
        }
        // Not every instrument with effects has a reverb.
        reverb.on &= !effects.bypass && offered.contains(&Effect::Reverb);
        (effects, reverb)
    }

    pub(super) fn reverb_of(&self, input: usize) -> ReverbSend {
        self.effects_of(input).1
    }

    /// Input whose effects go to slot `slot` of the audio callback: strips of the mixer,
    /// else the two channels sent, which are a single source in mono and stereo.
    pub(super) fn input_of_slot(&self, slot: usize) -> Option<usize> {
        let count = self.effect_inputs();
        let second = slot == 1 && self.mixer_strip_count() == 0;
        (slot < count || second).then(|| slot.min(count - 1))
    }

    /// Name of the cabinet file chosen for an input.
    pub(super) fn cabinet_mut(&mut self, input: usize) -> &mut String {
        let bass = self.source(input) == Source::Bass;
        let strips = self.mixer_strip_count() > 0;
        let s = &mut self.settings;
        match (strips, bass) {
            (true, false) => &mut s.strip_cabinets[input],
            (true, true) => &mut s.strip_bass_cabinets[input],
            (false, false) => &mut s.track_cabinets[input],
            (false, true) => &mut s.track_bass_cabinets[input],
        }
    }

    /// Hands the chosen cabinet files to the audio callback, when they change.
    pub(super) fn send_cabinets(&mut self) {
        for slot in 0..MIXER_STRIPS {
            let input = self.input_of_slot(slot).filter(|&i| self.has_cabinet(i));
            let name = input.map_or("", |i| self.cabinet_mut(i)).to_owned();
            if self.cabinets_sent[slot].as_ref() == Some(&name) {
                continue;
            }
            let read = cabinets::load(&cabinets::SHELF.folder(), &name);
            if let Some(input) = input {
                self.cabinet_errors[input] = read.as_ref().err().map(|e| {
                    tracing::warn!("cabinet file: {e}");
                    let text = format!("Built-in cabinet used instead. {e}.");
                    (self.source(input), text)
                });
            }
            self.controls.set_cabinet(slot, &read.unwrap_or_default());
            // Even if it failed: the file is not read again at every redraw, but when the
            // musician asks for it (`reload_cabinet`).
            self.cabinets_sent[slot] = Some(name);
        }
    }

    /// The cabinet of an input was chosen: its file is read again, even if it is the same
    /// one. It may have been missing or damaged the last time.
    pub(super) fn reload_cabinet(&mut self, input: usize) {
        for slot in 0..MIXER_STRIPS {
            if self.input_of_slot(slot) == Some(input) {
                self.cabinets_sent[slot] = None;
            }
        }
        self.cabinet_errors[input] = None;
    }

    /// Why the chosen cabinet or amp of an input is not heard, or may not be heard well.
    pub(super) fn sound_problem(&self, input: usize) -> Option<String> {
        if !self.has_cabinet(input) {
            return None;
        }
        let source = self.source(input);
        let cabinet = self.cabinet_errors[input].as_ref();
        let cabinet = cabinet.filter(|(s, _)| *s == source);
        match (cabinet, self.amp_warning(input)) {
            (Some((_, cabinet)), Some(amp)) => Some(format!("{cabinet} {amp}")),
            (Some((_, cabinet)), None) => Some(cabinet.clone()),
            (None, amp) => amp,
        }
    }

    /// A cabinet or a captured amp dropped on the window goes to the guitar or bass that is
    /// shown.
    fn take_dropped_files(&mut self, ui: &Ui) {
        let input = self.effects_input;
        if !self.has_cabinet(input) {
            return;
        }
        let dropped = ui.input(|i| i.raw.dropped_files.clone());
        let files: Vec<_> = dropped.iter().map(|f| f.path().to_path_buf()).collect();
        if let Some(file) = files.iter().find(|f| amps::SHELF.takes(f)) {
            self.drop_amp(input, file);
        }
        let Some(file) = files.iter().find(|f| cabinets::SHELF.takes(f)) else {
            return;
        };
        match cabinets::import(&cabinets::SHELF.folder(), file) {
            Ok(name) => {
                *self.cabinet_mut(input) = name;
                self.effects_mut(input).0.cabinet.on = true;
                self.reload_cabinet(input);
            }
            Err(e) => self.cabinet_errors[input] = Some((self.source(input), e)),
        }
    }

    /// Hands the levels, effects, cabinets and amps of the inputs to the audio callback.
    pub(super) fn send_effects(&mut self) {
        // Reading and measuring an amp takes a while, during which nothing changes: the amp
        // still playing must not be heard with the settings of the next one.
        let mut amps = self.read_amps();
        if self.fit_ready_made() {
            amps.extend(self.read_amps());
        }
        self.send_cabinets();
        self.controls.set_amps(amps);
        self.controls.set_input_mix(&self.input_mix());
        self.controls.set_input_effects(&self.input_effects());
    }

    /// What the audio callback applies to each input it reads.
    pub(super) fn input_effects(&self) -> [InputEffects; MIXER_STRIPS] {
        let mut out = [InputEffects::default(); MIXER_STRIPS];
        let beat = self.beat_ms();
        for (i, slot) in out.iter_mut().enumerate() {
            if let Some(input) = self.input_of_slot(i) {
                *slot = self.effects_of(input).0;
                slot.delay.time_ms = slot.delay.effective_ms(beat);
                slot.cabinet.on |= slot.drive.on && self.needs_cabinet(input);
            }
        }
        out
    }

    /// The band's tempo, once connected.
    fn beat_ms(&self) -> Option<f32> {
        self.session().and_then(|s| s.beat_ms())
    }

    /// At least one input has something that is added to it: a reverb or a delay. Muted, or
    /// with its level at 0, it still counts: the monitor would go from the tails to every
    /// input, which the musician already hears through the interface.
    pub(super) fn tails_in_use(&self) -> bool {
        (0..self.effect_inputs()).any(|i| {
            let (effects, reverb) = self.effects_of(i);
            effects.delay.on || reverb.on
        })
    }

    /// Names of the effects switched on for an input; `None`: its instrument has none.
    pub(super) fn effects_on(&self, input: usize) -> Option<String> {
        let effects = effects_for(self.input_instrument(input));
        let (fx, reverb) = self.effects_of(input);
        let on = |e: &&Effect| match e {
            Effect::Gate => fx.gate.on,
            Effect::LowCut => fx.low_cut.on,
            Effect::Octaver => fx.octave.on,
            Effect::AutoWah => fx.wah.on,
            Effect::Compressor => fx.compressor.on,
            Effect::Gain => fx.boost.on,
            Effect::Drive => fx.drive.on,
            Effect::Cabinet => fx.cabinet.on,
            Effect::Eq => fx.eq.on,
            Effect::Chorus => fx.chorus.on,
            Effect::Delay => fx.delay.on,
            Effect::Reverb => reverb.on,
        };
        let names: Vec<_> = effects.iter().filter(on).map(|e| e.name()).collect();
        (!effects.is_empty()).then(|| names.join(", "))
    }

    pub(super) fn open_effects(&mut self, input: usize) {
        self.effects_input = input;
        self.view = View::Effects;
    }

    /// `height`: what the window offers; both cards take all of it.
    pub(super) fn effects_view(&mut self, ui: &mut Ui, height: f32) {
        let count = self.effect_inputs();
        // An input can go away: another interface, or other channels.
        self.effects_input = self.effects_input.min(count - 1);
        self.take_dropped_files(ui);
        let width = ui.available_width();
        let list = 2.0 * EDGE + TITLE_H + count as f32 * INPUT_H;
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        if width >= SIDE_BY_SIDE_WIDTH {
            let room = width - LIST_W - GAP;
            let height = height.max(list).max(self.effects_height(room));
            ui.horizontal_top(|ui| {
                card(ui, vec2(LIST_W, height), |ui| self.input_list(ui, count));
                card(ui, vec2(room, height), |ui| self.effect_cards(ui));
            });
        } else {
            card(ui, vec2(width, list), |ui| self.input_list(ui, count));
            let height = (height - list - GAP).max(self.effects_height(width));
            card(ui, vec2(width, height), |ui| self.effect_cards(ui));
        }
    }

    /// Height the effects of the chosen input need in a card of this width.
    fn effects_height(&self, width: f32) -> f32 {
        let effects = effects_for(self.input_instrument(self.effects_input)).len();
        let rows = effects.div_ceil(columns(width - 2.0 * EDGE)) as f32;
        2.0 * EDGE + HEAD_H + rows * (EFFECT_H + GAP) + TIP_H
    }

    fn input_list(&mut self, ui: &mut Ui, count: usize) {
        title(ui, "Inputs", "");
        for input in 0..count {
            let size = vec2(ui.available_width(), INPUT_H);
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
            let shown = input == self.effects_input;
            let fill = if shown {
                CARD_2
            } else if response.hovered() {
                HOVER
            } else {
                CARD
            };
            let line = if shown { ACCENT } else { fill };
            let frame = rect.shrink2(vec2(0.0, 2.0));
            ui.painter().rect(
                frame,
                CornerRadius::same(9),
                fill,
                Stroke::new(1.0, line),
                egui::StrokeKind::Inside,
            );
            let instrument = self.input_instrument(input);
            let names = match self.effects_on(input) {
                None => "no effects".to_owned(),
                Some(on) if on.is_empty() => "none on".to_owned(),
                Some(on) => on,
            };
            let builder = egui::UiBuilder::new()
                .max_rect(frame.shrink2(vec2(8.0, 4.0)))
                .layout(Layout::left_to_right(Align::Center));
            let mut ui = ui.new_child(builder);
            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
            ui.add(egui::WidgetAtom::new(pictures::atom(instrument, 16.0)));
            ui.vertical(|ui| {
                let name = format!("{} {}", input + 1, instrument.label());
                for (text, size, color) in [(name, 13.0, FG), (names, 11.0, DIM)] {
                    let text = RichText::new(text).size(size).color(color);
                    // Not selectable: the text must not take the clicks of its line.
                    ui.add(egui::Label::new(text).selectable(false).truncate());
                }
            });
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                self.effects_input = input;
            }
        }
    }

    fn effect_cards(&mut self, ui: &mut Ui) {
        let input = self.effects_input;
        let instrument = self.input_instrument(input);
        let kind = if self.mixer_strip_count() > 0 {
            "Input"
        } else {
            "Track"
        };
        let area = ui.available_rect_before_wrap();
        let head = area.with_max_y(area.top() + HEAD_H - GAP);
        let mut head_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(head)
                .layout(Layout::left_to_right(Align::Center)),
        );
        head_ui.add(egui::WidgetAtom::new(pictures::atom(instrument, 18.0)));
        let name = format!("{kind} {} · {}", input + 1, instrument.label());
        let effects = effects_for(instrument);
        if !effects.is_empty() {
            head_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut all = !self.effects_mut(input).0.bypass;
                let switch = toggle(ui, &mut all, "All effects");
                if switch.changed() {
                    self.effects_mut(input).0.bypass = !all;
                }
                switch.on_hover_text(
                    "Off: the plain sound, to compare. The effects keep their settings.",
                );
                self.sounds_menu(ui, input);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(name).size(15.0).color(FG)).truncate());
                });
            });
        } else {
            head_ui.add(egui::Label::new(RichText::new(name).size(15.0).color(FG)).truncate());
        }

        if effects.is_empty() {
            let text = "No effects for this instrument yet.\n\
                        Voice, guitars and Bass have some.";
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(13.0),
                MUTED,
            );
            return;
        }
        let columns = columns(area.width());
        let width = (area.width() - GAP * (columns - 1) as f32) / columns as f32;
        for (i, &effect) in effects.iter().enumerate() {
            let (row, column) = ((i / columns) as f32, (i % columns) as f32);
            let corner = vec2(column * (width + GAP), HEAD_H + row * (EFFECT_H + GAP));
            let rect = Rect::from_min_size(area.min + corner, vec2(width, EFFECT_H));
            self.effect_card(ui, rect, effect, input);
        }
        let rows = effects.len().div_ceil(columns) as f32;
        let free = area
            .with_min_y(area.top() + HEAD_H + rows * (EFFECT_H + GAP))
            .with_max_y(area.bottom() - TIP_H);
        let tip = area.with_min_y(area.bottom() - TIP_H + GAP);
        let problem = self.sound_problem(input);
        if self.has_cabinet(input) && self.offers_download() {
            if free.height() >= OFFER_H {
                self.download_offer(ui, free.with_max_y(free.top() + OFFER_H));
            } else if problem.is_none() {
                // A low window: in place of the tip, rather than having to scroll.
                self.download_offer(ui, tip);
                return;
            }
        }
        let mut tip_ui = ui.new_child(egui::UiBuilder::new().max_rect(tip));
        let (text, color) = match &problem {
            Some(e) => (e.as_str(), WARN),
            None => self.effects_tip(),
        };
        tip_ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).wrap());
    }

    fn effect_card(&mut self, ui: &mut Ui, rect: Rect, effect: Effect, input: usize) {
        let beat = self.beat_ms();
        let source = self.source(input);
        let mut cabinet_file = self.cabinet_mut(input).clone();
        let mut cabinet_chosen = false;
        let amp = self.amp_mut(input).clone();
        let mut amp_chosen = None;
        let amp_load = self.amps.get(&amp).map(|f| f.load);
        let amp_folder = self.amps.folder();
        let (settings, reverb) = self.effects_mut(input);
        let live = !settings.bypass;
        let name = effect.name();
        let id = egui::Id::unique((name, input));
        match effect {
            Effect::Gate => {
                let gate = &mut settings.gate;
                let hint = "Silence between the notes.";
                effect_frame(ui, rect, name, live, &mut gate.on, note(hint), |ui, row| {
                    let about = "Under this level the input is silenced. Raise it until the \
                                 noise stops when you do not play.";
                    let default = Gate::default().threshold_db;
                    let k = Knob::new("Threshold", fx::GATE_DB, default, decibels, about);
                    row.knobs(ui, id, [(k, &mut gate.threshold_db)]);
                });
            }
            Effect::Gain => {
                let boost = &mut settings.boost;
                let hint = "In front of the amp.";
                effect_frame(
                    ui,
                    rect,
                    name,
                    live,
                    &mut boost.on,
                    note(hint),
                    |ui, row| {
                        let default = Boost::default();
                        let about = "Pushes the amp harder: for a quiet guitar, or for a solo.";
                        let range = (0.0, fx::MAX_BOOST_DB);
                        let gain = Knob::new("Gain", range, default.db, decibels, about);
                        let about = "Evens out the notes and makes them last. For clean sounds: a \
                                 distorted amp already does it, and noise comes up with it.";
                        let compress =
                            Knob::new("Compress", UNIT, default.compress, percent, about);
                        let values = [(gain, &mut boost.db), (compress, &mut boost.compress)];
                        row.knobs(ui, id, values);
                    },
                );
            }
            Effect::Drive => {
                let drive = &mut settings.drive;
                let channel = &mut drive.channel;
                let menu = |ui: &mut Ui| {
                    amp_chosen = amp_menu(ui, id, channel, source, &amp_folder, (&amp, amp_load));
                };
                effect_frame(ui, rect, name, live, &mut drive.on, menu, |ui, row| {
                    let default = Drive::default();
                    let about = if !amp.is_empty() {
                        "How hard the amp is played: 50 % as it was captured, less for a cleaner \
                         sound, more for a dirtier one. The loudness stays about the same."
                    } else if source == Source::Bass {
                        "How much the amp distorts. The lows go around it, clean."
                    } else {
                        "How much the amp distorts. Less than one thinks for power chords: \
                         the notes stay clear."
                    };
                    let amount = Knob::new("Drive", UNIT, default.amount, percent, about);
                    let about = "Dark to bright.";
                    let tone = Knob::new("Tone", UNIT, default.tone, percent, about);
                    let about = "Loudness after the amp.";
                    let level = Knob::new("Level", EQ_RANGE, default.level_db, decibels, about);
                    let values = [
                        (amount, &mut drive.amount),
                        (tone, &mut drive.tone),
                        (level, &mut drive.level_db),
                    ];
                    row.knobs(ui, id, values);
                });
            }
            Effect::Cabinet => {
                let cabinet = &mut settings.cabinet;
                let (file, chosen) = (&mut cabinet_file, &mut cabinet_chosen);
                let menu = |ui: &mut Ui| *chosen = cabinet_menu(ui, id, source, file);
                effect_frame(ui, rect, name, live, &mut cabinet.on, menu, |ui, row| {
                    let about = "Dark to bright. Keep the cabinet on with the amp, which buzzes \
                                 without it, and off if your own amp or pedalboard has one.";
                    let default = Cabinet::default().bright;
                    let k = Knob::new("Bright", UNIT, default, percent, about);
                    row.knobs(ui, id, [(k, &mut cabinet.bright)]);
                });
            }
            Effect::Chorus => {
                let chorus = &mut settings.chorus;
                let hint = "Wider, slightly moving.";
                effect_frame(
                    ui,
                    rect,
                    name,
                    live,
                    &mut chorus.on,
                    note(hint),
                    |ui, row| {
                        let default = Chorus::default();
                        let about = "How fast it moves.";
                        let rate =
                            Knob::new("Rate", fx::CHORUS_HZ, default.rate_hz, slow_hertz, about);
                        let about = "How much the second guitar is heard, and out of tune.";
                        let depth = Knob::new("Depth", UNIT, default.depth, percent, about);
                        let values = [(rate, &mut chorus.rate_hz), (depth, &mut chorus.depth)];
                        row.knobs(ui, id, values);
                    },
                );
            }
            Effect::LowCut => {
                let cut = &mut settings.low_cut;
                let hint = "Removes pops and rumble.";
                effect_frame(ui, rect, name, live, &mut cut.on, note(hint), |ui, row| {
                    let about = "Everything below this is removed. Raise it until the sound \
                                 gets thin, then come back a little.";
                    let range = fx::LOW_CUT_HZ;
                    let k = Knob::new("Frequency", range, LowCut::default().hz, hertz, about);
                    row.knobs(ui, id, [(k, &mut cut.hz)]);
                });
            }
            Effect::Octaver => {
                let octave = &mut settings.octave;
                let hint = "One octave below. Single notes.";
                effect_frame(
                    ui,
                    rect,
                    name,
                    live,
                    &mut octave.on,
                    note(hint),
                    |ui, row| {
                        let default = Octave::default();
                        let about = "Loudness of the octave below. It follows one note at a \
                                     time: chords make it growl.";
                        let sub = Knob::new("Octave", UNIT, default.sub, percent, about);
                        let about = "Loudness of the bass itself.";
                        let dry = Knob::new("Bass", UNIT, default.dry, percent, about);
                        row.knobs(ui, id, [(sub, &mut octave.sub), (dry, &mut octave.dry)]);
                    },
                );
            }
            Effect::AutoWah => {
                let wah = &mut settings.wah;
                let hint = "Opens with each note: funk.";
                effect_frame(ui, rect, name, live, &mut wah.on, note(hint), |ui, row| {
                    let default = Wah::default();
                    let about = "How easily it opens. Set it so that only your hardest notes \
                                 open it fully.";
                    let sense = Knob::new("Sense", UNIT, default.sense, percent, about);
                    let about = "How much it sings.";
                    let peak = Knob::new("Peak", UNIT, default.peak, percent, about);
                    row.knobs(ui, id, [(sense, &mut wah.sense), (peak, &mut wah.peak)]);
                });
            }
            Effect::Compressor => {
                let comp = &mut settings.compressor;
                let hint = "Evens out soft and loud notes.";
                effect_frame(ui, rect, name, live, &mut comp.on, note(hint), |ui, row| {
                    let default = Compressor::default();
                    let about = "How much loud notes are held back and soft ones brought up.";
                    let amount = Knob::new("Amount", UNIT, default.amount, percent, about);
                    let about = "Loudness after the compressor.";
                    let level = Knob::new("Level", EQ_RANGE, default.level_db, decibels, about);
                    let values = [(amount, &mut comp.amount), (level, &mut comp.level_db)];
                    row.knobs(ui, id, values);
                });
            }
            Effect::Eq => {
                let eq = &mut settings.eq;
                let hint = "Low, mid and high tones.";
                effect_frame(ui, rect, name, live, &mut eq.on, note(hint), |ui, row| {
                    let band = |name, about| Knob::new(name, EQ_RANGE, 0.0, decibels, about);
                    let [low, mid, high] = match source {
                        Source::Guitar => [
                            "Below 160 Hz: weight, or mud next to the bass.",
                            "Around 750 Hz: body; less of it for a scooped sound.",
                            "Above 2.8 kHz: bite, or harshness.",
                        ],
                        Source::Bass => [
                            "Below 90 Hz: weight, or boom.",
                            "Around 500 Hz: growl, what is heard on small speakers; less of \
                             it for a scooped sound.",
                            "Above 2.2 kHz: strings and pick.",
                        ],
                        Source::Acoustic => [
                            "Below 150 Hz: boom of the body, or weight when alone.",
                            "Around 700 Hz: less of it for a less boxy sound.",
                            "Above 5 kHz: shine of the strings, or hiss.",
                        ],
                        Source::Voice => [
                            "Below 200 Hz: warmth, or boom when singing very close.",
                            "Around 1.2 kHz: presence, or a nasal sound.",
                            "Above 6 kHz: air and clarity, or hiss.",
                        ],
                    };
                    let (low, mid, high) = (band("Low", low), band("Mid", mid), band("High", high));
                    let values = [
                        (low, &mut eq.low_db),
                        (mid, &mut eq.mid_db),
                        (high, &mut eq.high_db),
                    ];
                    row.knobs(ui, id, values);
                });
            }
            Effect::Delay => {
                let delay = &mut settings.delay;
                // In time with the band: the knob shows the time that gives.
                let shown = delay.effective_ms(beat);
                let mut ms = shown;
                let sync = &mut delay.sync;
                let menu = |ui: &mut Ui| sync_menu(ui, id, sync, beat);
                effect_frame(ui, rect, name, live, &mut delay.on, menu, |ui, row| {
                    let default = Delay::default();
                    let about = "Time between two echoes. Turning it leaves the band's tempo.";
                    let time = Knob::new("Time", DELAY_MS, default.time_ms, millis, about);
                    let about = "How many times the echo comes back.";
                    let most = (0.0, fx::MAX_REPEAT);
                    let repeat = Knob::new("Repeat", most, default.repeat, percent, about);
                    let about = "Loudness of the echoes behind the sound.";
                    let mix = Knob::new("Mix", UNIT, default.mix, percent, about);
                    let (repeats, mixed) = (&mut delay.repeat, &mut delay.mix);
                    row.knobs(ui, id, [(time, &mut ms), (repeat, repeats), (mix, mixed)]);
                });
                if ms != shown {
                    delay.time_ms = ms;
                    delay.sync = DelaySync::Free;
                }
            }
            Effect::Reverb => {
                let hint = "The sound of a room.";
                effect_frame(
                    ui,
                    rect,
                    name,
                    live,
                    &mut reverb.on,
                    note(hint),
                    |ui, row| {
                        let about = "Loudness of the reverb behind the sound.";
                        let default = ReverbSend::default().amount;
                        let mix = Knob::new("Mix", UNIT, default, percent, about);
                        row.knobs(ui, id, [(mix, &mut reverb.amount)]);
                    },
                );
            }
        }
        match amp_chosen {
            Some(AmpChoice::Amp(name)) => self.choose_amp(input, name),
            Some(AmpChoice::Download) => self.open_download(),
            None => {}
        }
        if cabinet_chosen {
            *self.cabinet_mut(input) = cabinet_file;
            self.reload_cabinet(input);
        }
    }

    /// What the musician hears of the effects: the usual reason for "it does nothing".
    fn effects_tip(&self) -> (&'static str, egui::Color32) {
        let source = self.source(self.effects_input);
        let amp = self.has_cabinet(self.effects_input);
        if self.settings.monitor_gain <= 0.0 {
            let text = if amp {
                "The band hears your effects. To hear them too, raise Local monitor in Setup \
                 and switch off your interface's direct monitoring."
            } else {
                "The band hears your effects. To hear them too, raise Local monitor in Setup."
            };
            (text, WARN)
        } else if self.settings.monitor_reverb_only {
            if amp {
                // An amp that is not heard is not what a guitarist expects.
                let text = "You only hear the reverb and delay from here. To hear the amp, \
                            choose Everything next to Local monitor, in Setup, and switch off \
                            your interface's direct monitoring.";
                return (text, WARN);
            }
            if !self.tails_in_use() {
                let text = "You hear nothing of yourself from here: Local monitor, in Setup, \
                            plays the reverb and delay alone, and none is on. Your interface's \
                            direct monitoring gives you your sound.";
                return (text, MUTED);
            }
            let text = "You hear the reverb and delay alone from here, over your interface's \
                        direct monitoring. The other effects are for the band.";
            (text, MUTED)
        } else if amp {
            let text = if source == Source::Bass {
                "The band hears your effects, and so do you in your local monitor. Switch off \
                 your interface's direct monitoring, or the plain bass covers them."
            } else {
                "The band hears your effects, and so do you in your local monitor. Switch off \
                 your interface's direct monitoring, or the plain guitar covers them."
            };
            (text, MUTED)
        } else {
            let text = if source == Source::Acoustic {
                "The band hears your effects, and so do you in your local monitor. Your guitar \
                 is not delayed by them."
            } else {
                "The band hears your effects, and so do you in your local monitor. Your voice \
                 is not delayed by them."
            };
            (text, MUTED)
        }
    }
}

/// Effect cards side by side in `width`: the size of a card does not depend on how many
/// effects there are.
fn columns(width: f32) -> usize {
    (((width + GAP) / (EFFECT_MIN_W + GAP)) as usize).max(1)
}

/// What an effect does, in one or two short lines under its name.
fn note(text: &'static str) -> impl FnOnce(&mut Ui) {
    move |ui| {
        ui.add(egui::Label::new(RichText::new(text).size(11.0).color(MUTED)).wrap());
    }
}

/// Menu that takes the place of an effect's note, as wide as its card.
fn card_menu(
    ui: &mut Ui,
    id: egui::Id,
    text: RichText,
    items: impl FnOnce(&mut Ui),
) -> egui::Response {
    ui.spacing_mut().interact_size.y = 22.0;
    egui::ComboBox::from_id_salt(id.with("menu"))
        .width(ui.available_width())
        .truncate()
        // Room for a folder full of files.
        .height(400.0)
        .selected_text(text.size(11.5))
        .show_ui(ui, items)
        .response
}

/// What was chosen in the menu of the amps.
enum AmpChoice {
    /// The same or another; empty: the built-in one.
    Amp(String),
    /// Those that are not included.
    Download,
}

/// The built-in amp, with its channels for a guitar, and the captured ones, included or in
/// `folder`.
/// `captured`: name of the current one, empty for the built-in amp, and `load` its share of a
/// processor core.
fn amp_menu(
    ui: &mut Ui,
    id: egui::Id,
    channel: &mut AmpChannel,
    source: Source,
    folder: &std::path::Path,
    (captured, load): (&str, Option<f32>),
) -> Option<AmpChoice> {
    let name = |c: AmpChannel| match c {
        AmpChannel::Clean => "Clean",
        AmpChannel::Crunch => "Crunch",
        AmpChannel::Lead => "Lead",
    };
    let bass = source == Source::Bass;
    let built_in = captured.is_empty();
    let shown = match (built_in, bass) {
        (false, _) => amps::title(captured),
        (true, true) => "Built-in bass amp",
        (true, false) => name(*channel),
    };
    let text = RichText::new(shown).color(FG);
    let mut chosen = None;
    let menu = card_menu(ui, id, text, |ui| {
        if bass {
            if ui.selectable_label(built_in, "Built-in bass amp").clicked() {
                chosen = Some(AmpChoice::Amp(String::new()));
            }
        } else {
            for c in AmpChannel::ALL {
                let selected = built_in && *channel == c;
                if ui.selectable_label(selected, name(c)).clicked() {
                    *channel = c;
                    // Only another channel: the cabinet stays as it is.
                    chosen = (!built_in).then(|| AmpChoice::Amp(String::new()));
                }
            }
        }
        ui.separator();
        // First: in sight without scrolling.
        let missing = online_amps::missing(folder).len();
        if missing > 0 {
            let text = format!("Download {missing} more amps…");
            if ui.button(text).clicked() {
                chosen = Some(AmpChoice::Download);
            }
        }
        for file in amps::list(folder, source, captured) {
            let label = ui.selectable_label(file == captured, amps::title(&file));
            if label.clicked() {
                chosen = Some(AmpChoice::Amp(file));
            }
        }
        if ui.button("Open the folder…").clicked() {
            amps::SHELF.open();
        }
    });
    menu.on_hover_ui(|ui| {
        if !built_in {
            // The card is too narrow for most names.
            ui.strong(amps::title(captured));
            if let Some(amp) = included_amps::find(captured) {
                ui.label(format!(
                    "Included with EpicJam, captured by {}.",
                    amp.author
                ));
            } else if let Some(amp) = online_amps::find(captured) {
                ui.label(format!("Captured by {}, licence GNU GPL v3.", amp.author));
            }
        }
        ui.label(if bass {
            "The built-in amp keeps the lows clean."
        } else {
            "Clean: hardly distorts.\nCrunch: British rock amp, for power chords.\n\
             Lead: high gain, for solos."
        });
        ui.label(
            "Captured amps (Neural Amp Modeler, .nam files): drop them on this window or put \
             them in the folder. Many are free, for example on tone3000.com.",
        );
        if let Some(load) = load {
            let percent = (load * 100.0).max(1.0);
            ui.label(format!(
                "This one takes {percent:.0} % of a processor core."
            ));
        }
    });
    chosen
}

/// `file`: name in the musician's folder, empty for the built-in speaker. `true` when one
/// was chosen, the same or another.
fn cabinet_menu(ui: &mut Ui, id: egui::Id, source: Source, file: &mut String) -> bool {
    let mut chosen = false;
    let built_in = if source == Source::Bass {
        "Built-in 8x10"
    } else {
        "Built-in 4x12"
    };
    let shown = if file.is_empty() {
        built_in
    } else {
        file.as_str()
    };
    let text = RichText::new(shown).color(FG);
    card_menu(ui, id, text, |ui| {
        chosen |= (ui.selectable_value(file, String::new(), built_in)).clicked();
        for name in cabinets::SHELF.list(&cabinets::SHELF.folder()) {
            chosen |= (ui.selectable_value(file, name.clone(), name)).clicked();
        }
        ui.separator();
        if ui.button("Open the folder…").clicked() {
            cabinets::SHELF.open();
        }
    })
    .on_hover_text(
        "The speaker. To use your own cabinet responses (IR, WAV files), drop them on \
         this window or put them in the folder.",
    );
    chosen
}

/// Whether the echoes follow the band's tempo (`beat`, if it is known).
fn sync_menu(ui: &mut Ui, id: egui::Id, sync: &mut DelaySync, beat: Option<f32>) {
    let name = |s: DelaySync| match s {
        DelaySync::Free => "Free time",
        DelaySync::Quarter => "1/4 note",
        DelaySync::DottedEighth => "Dotted 1/8 note",
        DelaySync::Eighth => "1/8 note",
    };
    let waiting = *sync != DelaySync::Free && beat.is_none();
    let color = if waiting { WARN } else { FG };
    let tempo = match beat {
        Some(ms) => format!("The band's tempo is {:.0} BPM.", 60_000.0 / ms),
        None => "The band's tempo is not known yet: connect, with \"Local click\" on. The \
                 free time is used until then."
            .to_owned(),
    };
    let text = RichText::new(name(*sync)).color(color);
    card_menu(ui, id, text, |ui| {
        for s in DelaySync::ALL {
            ui.selectable_value(sync, s, name(s));
        }
    })
    .on_hover_text(format!("Echoes on the band's tempo, or free.\n{tempo}"));
}

/// Card of an effect: name and switch, what it does (`about`), then its knobs. `live`: the
/// effects of this input are not all switched off.
fn effect_frame(
    ui: &mut Ui,
    rect: Rect,
    name: &str,
    live: bool,
    on: &mut bool,
    about: impl FnOnce(&mut Ui),
    knobs: impl FnOnce(&mut Ui, KnobRow),
) {
    ui.painter().rect(
        rect,
        CornerRadius::same(12),
        CARD_2,
        Stroke::new(1.0, if *on && live { ACCENT } else { LINE }),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink(10.0);
    let mut card = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    card.spacing_mut().item_spacing = vec2(4.0, 6.0);
    card.horizontal(|ui| {
        ui.label(RichText::new(name).size(14.0).strong().color(FG));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            toggle(ui, on, "");
        });
    });
    about(&mut card);
    let row = KnobRow {
        area: inner.with_min_y(inner.bottom() - KNOB_H),
        on: *on && live,
    };
    #[cfg(test)]
    super::fit_tests::note_overflow(inner.with_max_y(row.area.top()), card.min_rect());
    knobs(&mut card, row);
    #[cfg(test)]
    super::fit_tests::note_overflow(inner, card.min_rect());
}

fn percent(amount: f32) -> String {
    format!("{:.0} %", amount * 100.0)
}

fn decibels(db: f32) -> String {
    // No "-0".
    let db = db.round() + 0.0;
    if db == 0.0 {
        "0 dB".to_owned()
    } else {
        format!("{db:+.0} dB")
    }
}

fn hertz(hz: f32) -> String {
    format!("{hz:.0} Hz")
}

fn slow_hertz(hz: f32) -> String {
    format!("{hz:.1} Hz")
}

fn millis(ms: f32) -> String {
    format!("{ms:.0} ms")
}

/// Range, default and display of a setting turned with a knob.
struct Knob {
    name: &'static str,
    range: (f32, f32),
    default: f32,
    show: fn(f32) -> String,
    about: &'static str,
}

impl Knob {
    fn new(
        name: &'static str,
        range: (f32, f32),
        default: f32,
        show: fn(f32) -> String,
        about: &'static str,
    ) -> Self {
        Self {
            name,
            range,
            default,
            show,
            about,
        }
    }
}

/// Where the knobs of a card go, and whether its effect is heard.
struct KnobRow {
    area: Rect,
    on: bool,
}

impl KnobRow {
    /// Side by side, centred.
    fn knobs<const N: usize>(self, ui: &mut Ui, id: egui::Id, knobs: [(Knob, &mut f32); N]) {
        let step = (self.area.width() / N as f32).min(64.0);
        let left = self.area.center().x - step * (N - 1) as f32 / 2.0;
        for (i, (spec, value)) in knobs.into_iter().enumerate() {
            let center = pos2(left + step * i as f32, self.area.top() + KNOB_R);
            knob(ui, id.with(spec.name), center, &spec, value, self.on);
        }
    }
}

/// Rotary knob, with its value and name under it. Dragging up or down turns it from where
/// it is; double-click: default. Dimmed while its effect is off, but it still turns.
fn knob(ui: &mut Ui, id: egui::Id, center: Pos2, spec: &Knob, value: &mut f32, on: bool) {
    /// Points of drag for the whole range.
    const TRAVEL: f32 = 140.0;
    let (min, max) = spec.range;
    let top = center - vec2(KNOB_W / 2.0, KNOB_R);
    let zone = Rect::from_min_size(top, vec2(KNOB_W, KNOB_H));
    let response = ui
        .interact(zone, id, egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(format!(
            "{}\nDrag up or down. Double-click: {}.",
            spec.about,
            (spec.show)(spec.default)
        ));
    if response.double_clicked() {
        *value = spec.default;
    } else if response.dragged() && response.drag_delta().y != 0.0 {
        *value = (*value - response.drag_delta().y / TRAVEL * (max - min)).clamp(min, max);
    }
    let turn = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    // A setting that goes both ways is drawn from its middle.
    let from = if min < 0.0 && max > 0.0 {
        -min / (max - min)
    } else {
        0.0
    };
    // From bottom left, clockwise over the top, to bottom right.
    let at = |turn: f32, radius: f32| {
        let angle = (135.0 + 270.0 * turn).to_radians();
        center + radius * vec2(angle.cos(), angle.sin())
    };
    let arc = |from: f32, to: f32| {
        let point = |i| at(egui::lerp(from..=to, i as f32 / 32.0), KNOB_R);
        (0..=32).map(point).collect()
    };
    let p = ui.painter();
    p.circle_filled(center, KNOB_R - 5.0, HOVER);
    p.add(egui::Shape::line(arc(0.0, 1.0), Stroke::new(3.0, LINE)));
    let color = if on { ACCENT } else { DIM };
    p.add(egui::Shape::line(arc(from, turn), Stroke::new(3.0, color)));
    let hand = [at(turn, 4.0), at(turn, KNOB_R - 6.0)];
    p.line_segment(hand, Stroke::new(2.0, if on { FG } else { MUTED }));
    let below = |y: f32| center + vec2(0.0, KNOB_R + y);
    let texts = [
        (4.0, (spec.show)(*value), FG),
        (17.0, spec.name.to_owned(), MUTED),
    ];
    for (y, text, color) in texts {
        p.text(
            below(y),
            Align2::CENTER_TOP,
            text,
            FontId::proportional(11.0),
            color,
        );
    }
}
