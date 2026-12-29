//! The page of an input in "You send": on the left the inputs with their level (`input_panel`),
//! or the strip of the chosen one with the input mixer; on the right its effects, one card per
//! effect (switch and knobs), in the order the sound goes through them.
//!
//! Which effects an input has depends on its instrument ([`effects_for`]). To add one: a
//! variant of [`Effect`], its settings and sound in `nmp_core::effects`, and its card in
//! `effect_card`. An effect must not delay the sound: no lookahead, no waiting for a block.

use super::mixer_strip::{self, instrument_menu, tune_button};
use super::palette::*;
use super::widgets::{card, text_width, EDGE};
use super::{amp_block, amps, cabinets, toggle, tuner_panel, ClientApp, State, View, GAP};
use crate::audio::{InputMode, ReverbSend, MIXER_STRIPS};
use crate::lang;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, CornerRadius, FontId, Layout, Pos2, Rect, RichText, Stroke, Ui,
};
use nmp_core::effects::{
    self as fx, Boost, Cabinet, Chorus, Compressor, Delay, DelaySync, Gate, InputEffects, LowCut,
    Octave, Source, Wah,
};
use nmp_core::instrument::Instrument;

/// Width of the list of inputs; it goes above the effects in a narrower window.
const LIST_W: f32 = 220.0;
const SIDE_BY_SIDE_WIDTH: f32 = 560.0;
/// Line above the effects: which input, then its sounds and tuner; two lines when they do not
/// fit in one.
const HEAD_LINE_H: f32 = 28.0;
/// Without the words that depend on the language ([`ClientApp::head_width`]).
const HEAD_W: f32 = 398.0;
const MIXER_HEAD_W: f32 = 414.0;
/// Card of an effect: at least this wide, room for three knobs.
const EFFECT_MIN_W: f32 = 142.0;
const EFFECT_H: f32 = 150.0;
const TIP_H: f32 = 44.0;
const KNOB_R: f32 = 18.0;
/// A knob with its value and name.
const KNOB_W: f32 = 40.0;
pub(super) const UNIT: (f32, f32) = (0.0, 1.0);
pub(super) const EQ_RANGE: (f32, f32) = (-fx::MAX_EQ_DB, fx::MAX_EQ_DB);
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
            Self::Gate => t!("effect.gate"),
            Self::LowCut => t!("effect.low_cut"),
            Self::Octaver => t!("effect.octaver"),
            Self::AutoWah => t!("effect.wah"),
            Self::Compressor => t!("effect.compressor"),
            Self::Gain => t!("effect.boost"),
            Self::Drive => t!("effect.amp"),
            Self::Cabinet => t!("effect.cabinet"),
            Self::Eq => t!("effect.eq"),
            Self::Chorus => t!("effect.chorus"),
            Self::Delay => t!("effect.delay"),
            Self::Reverb => t!("effect.reverb"),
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

/// Those shown as cards: the amp has a larger place of its own above them (`amp_block`).
fn cards_for(instrument: Instrument) -> Vec<Effect> {
    let effects = effects_for(instrument).iter().copied();
    effects.filter(|e| *e != Effect::Drive).collect()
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
                    let text = t!("cabinet.failed", error = e);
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
        let strips = &self.settings.mixer_strips[..self.mixer_strip_count()];
        self.controls.set_strip_gains(strips);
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

    /// Shows the page of an input: its effects.
    pub(super) fn open_effects(&mut self, input: usize) {
        self.effects_input = input;
        self.input_open = true;
        self.view = View::Send;
        self.close_gallery();
    }

    /// "You send": with the input mixer its strips, until an input is opened; else the inputs
    /// and the effects of the chosen one.
    pub(super) fn send_view(&mut self, ui: &mut Ui, height: f32) {
        if self.mixer_strip_count() > 0 && !self.input_open {
            self.mixer_view(ui, height);
        } else {
            self.effects_view(ui, height);
        }
    }

    /// `height`: what the window offers; both columns take all of it.
    fn effects_view(&mut self, ui: &mut Ui, height: f32) {
        // An input can go away: another interface, or other channels.
        self.effects_input = self.effects_input.min(self.effect_inputs() - 1);
        self.take_dropped_files(ui);
        let width = ui.available_width();
        let mixer = self.mixer_strip_count() > 0;
        let (left, needs) = if mixer {
            let strip = mixer_strip::min_height(self.settings.input_mode);
            (mixer_strip::SCALE_WIDTH + mixer_strip::MAX_WIDTH, strip)
        } else {
            (LIST_W, self.input_list_height())
        };
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        let side_by_side = width >= SIDE_BY_SIDE_WIDTH;
        let room = if side_by_side {
            width - left - GAP
        } else {
            width
        };
        if side_by_side {
            let height = height.max(needs).max(self.effects_height(ui, room));
            ui.horizontal_top(|ui| {
                self.chosen_input(ui, vec2(left, height));
                // After the inputs: it is for the one just chosen there.
                card(ui, vec2(room, height), |ui| self.effect_cards(ui));
            });
        } else {
            self.chosen_input(ui, vec2(width, needs));
            let height = (height - needs - GAP).max(self.effects_height(ui, room));
            card(ui, vec2(room, height), |ui| self.effect_cards(ui));
        }
    }

    /// Beside the effects: the strip of their input, or the inputs without the mixer.
    fn chosen_input(&mut self, ui: &mut Ui, size: egui::Vec2) {
        if self.mixer_strip_count() > 0 {
            let input = self.effects_input;
            ui.allocate_ui(size, |ui| self.strip_alone(ui, input, size.y));
        } else {
            card(ui, size, |ui| self.input_list(ui));
        }
    }

    /// Height the effects of the chosen input need in a card of this width.
    fn effects_height(&self, ui: &Ui, width: f32) -> f32 {
        let cards = cards_for(self.input_instrument(self.effects_input)).len();
        let width = width - 2.0 * EDGE;
        let rows = cards.div_ceil(columns(width)) as f32;
        2.0 * EDGE
            + self.head_height(ui, width)
            + self.amp_height(width)
            + rows * (EFFECT_H + GAP)
            + TIP_H
    }

    /// Height of the amp of the chosen input above the cards, gap included.
    fn amp_height(&self, width: f32) -> f32 {
        if self.has_cabinet(self.effects_input) {
            amp_block::height(width) + GAP
        } else {
            0.0
        }
    }

    fn head_height(&self, ui: &Ui, width: f32) -> f32 {
        if width >= self.head_width(ui) {
            HEAD_LINE_H + GAP
        } else {
            2.0 * HEAD_LINE_H + 4.0 + GAP
        }
    }

    /// Width the head needs on one line.
    fn head_width(&self, ui: &Ui) -> f32 {
        let switch = all_effects_width(ui);
        if self.mixer_strip_count() > 0 {
            MIXER_HEAD_W + switch + back_width(ui)
        } else {
            HEAD_W + switch
        }
    }

    fn effect_cards(&mut self, ui: &mut Ui) {
        if self.gallery_open(self.effects_input) {
            self.amp_gallery(ui, self.effects_input);
            return;
        }
        let area = ui.available_rect_before_wrap();
        self.effects_head(ui, area);
        // The one just chosen in the head.
        let input = self.effects_input;
        let instrument = self.input_instrument(input);
        let effects = cards_for(instrument);
        let head = self.head_height(ui, area.width());
        if effects.is_empty() {
            let text = t!("effects.none");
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
        let amp_height = self.amp_height(area.width());
        let top = head + amp_height;
        if amp_height > 0.0 {
            let rect = area
                .with_min_y(area.top() + head)
                .with_max_y(area.top() + top - GAP);
            self.amp_block(ui, rect, input);
        }
        for (i, &effect) in effects.iter().enumerate() {
            let (row, column) = ((i / columns) as f32, (i % columns) as f32);
            let corner = vec2(column * (width + GAP), top + row * (EFFECT_H + GAP));
            let rect = Rect::from_min_size(area.min + corner, vec2(width, EFFECT_H));
            self.effect_card(ui, rect, effect, input);
        }
        let tip = area.with_min_y(area.bottom() - TIP_H + GAP);
        let problem = self.sound_problem(input);
        let mut tip_ui = ui.new_child(egui::UiBuilder::new().max_rect(tip));
        let (text, color) = match &problem {
            Some(e) => (e.as_str(), WARN),
            None => self.effects_tip(),
        };
        tip_ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).wrap());
    }

    /// Which input this is, its sounds, its tuner, and the switch of all its effects.
    fn effects_head(&mut self, ui: &mut Ui, area: Rect) {
        let line = |n: f32| {
            let top = area.top() + n * (HEAD_LINE_H + 4.0);
            let rect = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), HEAD_LINE_H));
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center))
        };
        let one_line = area.width() >= self.head_width(ui);
        let mut left = ui.new_child(line(0.0));
        if self.mixer_strip_count() > 0 {
            self.input_numbers(&mut left);
        } else {
            self.track_menu(&mut left);
        }
        let mut second;
        let right = if one_line {
            &mut left
        } else {
            second = ui.new_child(line(1.0));
            &mut second
        };
        let input = self.effects_input;
        let instrument = self.input_instrument(input);
        right.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if tuner_panel::is_tunable(instrument) {
                let on = self.tuner.as_ref().is_some_and(|t| t.input == input);
                if tune_button(ui, 56.0, t!("effects.tune"), on, self.playing()).clicked() {
                    self.toggle_tuner(input, self.tuner_name(input));
                }
            }
            if effects_for(instrument).is_empty() {
                return;
            }
            self.sounds_menu(ui, input);
            let mut all = !self.effects_mut(input).0.bypass;
            ui.spacing_mut().item_spacing.x = 6.0;
            // Its text comes after it, also from the right.
            let switch = ui
                .allocate_ui_with_layout(
                    vec2(all_effects_width(ui), HEAD_LINE_H),
                    Layout::left_to_right(Align::Center),
                    |ui| toggle(ui, &mut all, t!("effects.all")),
                )
                .inner;
            if switch.changed() {
                self.effects_mut(input).0.bypass = !all;
            }
            switch.on_hover_text(t!("effects.all_tip"));
        });
        #[cfg(test)]
        super::fit_tests::note_overflow(area, left.min_rect());
    }

    /// Without the mixer: which track, and its instrument.
    fn track_menu(&mut self, ui: &mut Ui) {
        let track = self.effects_input;
        if self.settings.input_mode == InputMode::Split {
            let name = RichText::new(t!("input.track", number = track + 1)).size(15.0);
            ui.label(name.color(FG));
        }
        ui.spacing_mut().button_padding.y = 2.0;
        // Live: sent with the next ping.
        instrument_menu(
            ui,
            ("instrument", track),
            &mut self.settings.instruments[track],
            150.0,
            false,
            t!("effects.instrument_tip"),
        );
    }

    /// With the mixer: back to all the strips, or to another input.
    fn input_numbers(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.spacing_mut().button_padding = vec2(4.0, 2.0);
        let size = vec2(back_width(ui), HEAD_LINE_H - 4.0);
        let back = ui
            .add(egui::Button::new("").min_size(size))
            .on_hover_text(t!("effects.all_inputs_tip"));
        ui.painter().text(
            pos2(back.rect.left() + CHEVRON_W, back.rect.center().y),
            egui::Align2::LEFT_CENTER,
            t!("effects.all_inputs"),
            egui::FontId::proportional(12.5),
            FG,
        );
        // The chevron is painted: egui's bundled fonts have no such glyph.
        let c = pos2(back.rect.left() + 11.0, back.rect.center().y);
        let chevron = [vec2(2.0, -4.5), vec2(-2.5, 0.0), vec2(2.0, 4.5)].map(|v| c + v);
        let line = egui::Shape::line(chevron.to_vec(), Stroke::new(1.6, FG));
        ui.painter().add(line);
        if back.clicked() {
            self.input_open = false;
            self.close_gallery();
        }
        ui.add_space(6.0);
        for i in 0..self.mixer_strip_count() {
            let shown = i == self.effects_input;
            let text = RichText::new((i + 1).to_string()).size(12.5).strong();
            let button = egui::Button::new(text.color(if shown { BG } else { FG }))
                .fill(if shown { ACCENT } else { CARD_2 })
                .min_size(vec2(23.0, HEAD_LINE_H - 4.0));
            let name = lang::instrument(self.input_instrument(i));
            if ui
                .add(button)
                .on_hover_text(t!(
                    "strip.input_instrument",
                    number = i + 1,
                    instrument = name
                ))
                .clicked()
            {
                self.open_effects(i);
            }
        }
    }

    fn effect_card(&mut self, ui: &mut Ui, rect: Rect, effect: Effect, input: usize) {
        let beat = self.beat_ms();
        let source = self.source(input);
        let mut cabinet_file = self.cabinet_mut(input).clone();
        let mut cabinet_chosen = false;
        let (settings, reverb) = self.effects_mut(input);
        let live = !settings.bypass;
        let name = effect.name();
        let id = egui::Id::unique((name, input));
        match effect {
            Effect::Gate => {
                let gate = &mut settings.gate;
                let hint = t!("gate.about");
                effect_frame(ui, rect, name, live, &mut gate.on, note(hint), |ui, row| {
                    let about = t!("gate.threshold_tip");
                    let default = Gate::default().threshold_db;
                    let k = Knob::new(t!("gate.threshold"), fx::GATE_DB, default, decibels, about);
                    row.knobs(ui, id, [(k, &mut gate.threshold_db)]);
                });
            }
            Effect::Gain => {
                let boost = &mut settings.boost;
                let hint = t!("boost.about");
                effect_frame(
                    ui,
                    rect,
                    name,
                    live,
                    &mut boost.on,
                    note(hint),
                    |ui, row| {
                        let default = Boost::default();
                        let about = t!("boost.gain_tip");
                        let range = (0.0, fx::MAX_BOOST_DB);
                        let gain = Knob::new(t!("boost.gain"), range, default.db, decibels, about);
                        let about = t!("boost.compress_tip");
                        let compress =
                            Knob::new(t!("boost.compress"), UNIT, default.compress, percent, about);
                        let values = [(gain, &mut boost.db), (compress, &mut boost.compress)];
                        row.knobs(ui, id, values);
                    },
                );
            }
            // It has its own place: `amp_block`.
            Effect::Drive => {}
            Effect::Cabinet => {
                let cabinet = &mut settings.cabinet;
                let (file, chosen) = (&mut cabinet_file, &mut cabinet_chosen);
                let menu = |ui: &mut Ui| *chosen = cabinet_menu(ui, id, source, file);
                effect_frame(ui, rect, name, live, &mut cabinet.on, menu, |ui, row| {
                    let about = t!("cabinet.bright_tip");
                    let default = Cabinet::default().bright;
                    let k = Knob::new(t!("cabinet.bright"), UNIT, default, percent, about);
                    row.knobs(ui, id, [(k, &mut cabinet.bright)]);
                });
            }
            Effect::Chorus => {
                let chorus = &mut settings.chorus;
                let hint = t!("chorus.about");
                effect_frame(
                    ui,
                    rect,
                    name,
                    live,
                    &mut chorus.on,
                    note(hint),
                    |ui, row| {
                        let default = Chorus::default();
                        let about = t!("chorus.rate_tip");
                        let rate = Knob::new(
                            t!("chorus.rate"),
                            fx::CHORUS_HZ,
                            default.rate_hz,
                            slow_hertz,
                            about,
                        );
                        let about = t!("chorus.depth_tip");
                        let depth =
                            Knob::new(t!("chorus.depth"), UNIT, default.depth, percent, about);
                        let values = [(rate, &mut chorus.rate_hz), (depth, &mut chorus.depth)];
                        row.knobs(ui, id, values);
                    },
                );
            }
            Effect::LowCut => {
                let cut = &mut settings.low_cut;
                let hint = t!("low_cut.about");
                effect_frame(ui, rect, name, live, &mut cut.on, note(hint), |ui, row| {
                    let about = t!("low_cut.frequency_tip");
                    let range = fx::LOW_CUT_HZ;
                    let k = Knob::new(
                        t!("low_cut.frequency"),
                        range,
                        LowCut::default().hz,
                        hertz,
                        about,
                    );
                    row.knobs(ui, id, [(k, &mut cut.hz)]);
                });
            }
            Effect::Octaver => {
                let octave = &mut settings.octave;
                let hint = t!("octaver.about");
                effect_frame(
                    ui,
                    rect,
                    name,
                    live,
                    &mut octave.on,
                    note(hint),
                    |ui, row| {
                        let default = Octave::default();
                        let about = t!("octaver.octave_tip");
                        let sub =
                            Knob::new(t!("octaver.octave"), UNIT, default.sub, percent, about);
                        let about = t!("octaver.dry_tip");
                        let dry = Knob::new(t!("octaver.dry"), UNIT, default.dry, percent, about);
                        row.knobs(ui, id, [(sub, &mut octave.sub), (dry, &mut octave.dry)]);
                    },
                );
            }
            Effect::AutoWah => {
                let wah = &mut settings.wah;
                let hint = t!("wah.about");
                effect_frame(ui, rect, name, live, &mut wah.on, note(hint), |ui, row| {
                    let default = Wah::default();
                    let about = t!("wah.sense_tip");
                    let sense = Knob::new(t!("wah.sense"), UNIT, default.sense, percent, about);
                    let about = t!("wah.peak_tip");
                    let peak = Knob::new(t!("wah.peak"), UNIT, default.peak, percent, about);
                    row.knobs(ui, id, [(sense, &mut wah.sense), (peak, &mut wah.peak)]);
                });
            }
            Effect::Compressor => {
                let comp = &mut settings.compressor;
                let hint = t!("compressor.about");
                effect_frame(ui, rect, name, live, &mut comp.on, note(hint), |ui, row| {
                    let default = Compressor::default();
                    let about = t!("compressor.amount_tip");
                    let amount = Knob::new(
                        t!("compressor.amount"),
                        UNIT,
                        default.amount,
                        percent,
                        about,
                    );
                    let about = t!("compressor.level_tip");
                    let level = Knob::new(
                        t!("compressor.level"),
                        EQ_RANGE,
                        default.level_db,
                        decibels,
                        about,
                    );
                    let values = [(amount, &mut comp.amount), (level, &mut comp.level_db)];
                    row.knobs(ui, id, values);
                });
            }
            Effect::Eq => {
                let eq = &mut settings.eq;
                let hint = t!("eq.about");
                effect_frame(ui, rect, name, live, &mut eq.on, note(hint), |ui, row| {
                    let band = |name, about| Knob::new(name, EQ_RANGE, 0.0, decibels, about);
                    let [low, mid, high] = match source {
                        Source::Guitar => [
                            t!("eq.guitar_low"),
                            t!("eq.guitar_mid"),
                            t!("eq.guitar_high"),
                        ],
                        Source::Bass => [t!("eq.bass_low"), t!("eq.bass_mid"), t!("eq.bass_high")],
                        Source::Acoustic => [
                            t!("eq.acoustic_low"),
                            t!("eq.acoustic_mid"),
                            t!("eq.acoustic_high"),
                        ],
                        Source::Voice => {
                            [t!("eq.voice_low"), t!("eq.voice_mid"), t!("eq.voice_high")]
                        }
                    };
                    let (low, mid, high) = (
                        band(t!("eq.low"), low),
                        band(t!("eq.mid"), mid),
                        band(t!("eq.high"), high),
                    );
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
                    let about = t!("delay.time_tip");
                    let time =
                        Knob::new(t!("delay.time"), DELAY_MS, default.time_ms, millis, about);
                    let about = t!("delay.repeat_tip");
                    let most = (0.0, fx::MAX_REPEAT);
                    let repeat =
                        Knob::new(t!("delay.repeat"), most, default.repeat, percent, about);
                    let about = t!("delay.mix_tip");
                    let mix = Knob::new(t!("delay.mix"), UNIT, default.mix, percent, about);
                    let (repeats, mixed) = (&mut delay.repeat, &mut delay.mix);
                    row.knobs(ui, id, [(time, &mut ms), (repeat, repeats), (mix, mixed)]);
                });
                if ms != shown {
                    delay.time_ms = ms;
                    delay.sync = DelaySync::Free;
                }
            }
            Effect::Reverb => {
                let hint = t!("reverb.about");
                effect_frame(
                    ui,
                    rect,
                    name,
                    live,
                    &mut reverb.on,
                    note(hint),
                    |ui, row| {
                        let about = t!("reverb.mix_tip");
                        let default = ReverbSend::default().amount;
                        let mix = Knob::new(t!("reverb.mix"), UNIT, default, percent, about);
                        row.knobs(ui, id, [(mix, &mut reverb.amount)]);
                    },
                );
            }
        }
        if cabinet_chosen {
            *self.cabinet_mut(input) = cabinet_file;
            self.reload_cabinet(input);
        }
    }

    /// Something is open over the page, and Escape is for it.
    pub(super) fn dialog_open(&self) -> bool {
        self.download.open
            || self.credits_open
            || self.sound_dialog.is_some()
            || self.tuner.is_some()
    }

    /// What the musician hears of the effects: the usual reason for "it does nothing".
    fn effects_tip(&self) -> (&'static str, egui::Color32) {
        let source = self.source(self.effects_input);
        let amp = self.has_cabinet(self.effects_input);
        if matches!(self.state, State::Idle) {
            let text = t!("effects_tip.idle");
            return (text, MUTED);
        }
        if self.practicing() {
            let text = if !amp {
                t!("effects_tip.practice")
            } else if source == Source::Bass {
                t!("effects_tip.practice_bass")
            } else {
                t!("effects_tip.practice_guitar")
            };
            return (text, MUTED);
        }
        if self.settings.monitor_gain <= 0.0 || self.settings.monitor_mute {
            let text = if amp {
                t!("effects_tip.not_heard_amp")
            } else {
                t!("effects_tip.not_heard")
            };
            (text, WARN)
        } else if self.settings.monitor_reverb_only {
            if amp {
                // An amp that is not heard is not what a guitarist expects.
                let text = t!("effects_tip.tail_amp");
                return (text, WARN);
            }
            if !self.tails_in_use() {
                let text = t!("effects_tip.tail_none");
                return (text, MUTED);
            }
            let text = t!("effects_tip.tail");
            (text, MUTED)
        } else if amp {
            let text = if source == Source::Bass {
                t!("effects_tip.heard_bass")
            } else {
                t!("effects_tip.heard_guitar")
            };
            (text, MUTED)
        } else {
            let text = if source == Source::Acoustic {
                t!("effects_tip.heard_acoustic")
            } else {
                t!("effects_tip.heard_voice")
            };
            (text, MUTED)
        }
    }
}

/// Room for the chevron of the button back to all the inputs, before its text.
const CHEVRON_W: f32 = 20.0;

fn back_width(ui: &Ui) -> f32 {
    CHEVRON_W + text_width(ui, t!("effects.all_inputs"), 12.5) + 6.0
}

/// The switch, its text, and the space between them.
fn all_effects_width(ui: &Ui) -> f32 {
    let size = egui::TextStyle::Body.resolve(ui.style()).size;
    36.0 + 8.0 + text_width(ui, t!("effects.all"), size) + 4.0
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

/// `file`: name in the musician's folder, empty for the built-in speaker. `true` when one
/// was chosen, the same or another.
fn cabinet_menu(ui: &mut Ui, id: egui::Id, source: Source, file: &mut String) -> bool {
    let mut chosen = false;
    let built_in = if source == Source::Bass {
        t!("cabinet.built_in_bass")
    } else {
        t!("cabinet.built_in_guitar")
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
        if ui.button(t!("files.open_folder")).clicked() {
            cabinets::SHELF.open();
        }
    })
    .on_hover_text(t!("cabinet.menu_tip"));
    chosen
}

/// Whether the echoes follow the band's tempo (`beat`, if it is known).
fn sync_menu(ui: &mut Ui, id: egui::Id, sync: &mut DelaySync, beat: Option<f32>) {
    let name = |s: DelaySync| match s {
        DelaySync::Free => t!("delay.free"),
        DelaySync::Quarter => t!("delay.quarter"),
        DelaySync::DottedEighth => t!("delay.dotted_eighth"),
        DelaySync::Eighth => t!("delay.eighth"),
    };
    let waiting = *sync != DelaySync::Free && beat.is_none();
    let color = if waiting { WARN } else { FG };
    let tempo = match beat {
        Some(ms) => t!("delay.tempo", bpm = format_args!("{:.0}", 60_000.0 / ms)),
        None => t!("delay.tempo_unknown").to_owned(),
    };
    let text = RichText::new(name(*sync)).color(color);
    card_menu(ui, id, text, |ui| {
        for s in DelaySync::ALL {
            ui.selectable_value(sync, s, name(s));
        }
    })
    .on_hover_text(t!("delay.sync_tip", tempo = tempo));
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
        area: inner.with_min_y(inner.bottom() - KnobRow::height(KNOB_R)),
        on: *on && live,
        radius: KNOB_R,
    };
    #[cfg(test)]
    super::fit_tests::note_overflow(inner.with_max_y(row.area.top()), card.min_rect());
    knobs(&mut card, row);
    #[cfg(test)]
    super::fit_tests::note_overflow(inner, card.min_rect());
}

pub(super) fn percent(amount: f32) -> String {
    format!("{:.0} %", amount * 100.0)
}

pub(super) fn decibels(db: f32) -> String {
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
pub(super) struct Knob {
    name: &'static str,
    range: (f32, f32),
    default: f32,
    show: fn(f32) -> String,
    about: &'static str,
}

impl Knob {
    pub fn new(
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
pub(super) struct KnobRow {
    pub area: Rect,
    pub on: bool,
    pub radius: f32,
}

impl KnobRow {
    /// With the value and the name under the knobs.
    pub const fn height(radius: f32) -> f32 {
        2.0 * radius + 30.0
    }

    /// Side by side, centred.
    pub fn knobs<const N: usize>(self, ui: &mut Ui, id: egui::Id, knobs: [(Knob, &mut f32); N]) {
        let step = (self.area.width() / N as f32).min(64.0);
        let left = self.area.center().x - step * (N - 1) as f32 / 2.0;
        for (i, (spec, value)) in knobs.into_iter().enumerate() {
            let center = pos2(left + step * i as f32, self.area.top() + self.radius);
            let place = (center, self.radius);
            knob(ui, id.with(spec.name), place, &spec, value, self.on);
        }
    }
}

/// Rotary knob, with its value and name under it. Dragging up or down turns it from where
/// it is; double-click: default. Dimmed while its effect is off, but it still turns.
fn knob(
    ui: &mut Ui,
    id: egui::Id,
    (center, radius): (Pos2, f32),
    spec: &Knob,
    value: &mut f32,
    on: bool,
) {
    /// Points of drag for the whole range.
    const TRAVEL: f32 = 140.0;
    let (min, max) = spec.range;
    let width = KNOB_W.max(2.0 * radius + 4.0);
    let top = center - vec2(width / 2.0, radius);
    let zone = Rect::from_min_size(top, vec2(width, KnobRow::height(radius)));
    let response = ui
        .interact(zone, id, egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(t!(
            "knob.tip",
            about = spec.about,
            value = (spec.show)(spec.default)
        ));
    if response.double_clicked() {
        *value = spec.default;
    } else if response.dragged() && response.drag_delta().y != 0.0 {
        *value = (*value - response.drag_delta().y / TRAVEL * (max - min)).clamp(min, max);
    }
    let p = ui.painter();
    knob_dial(p, (center, radius), spec.range, *value, on);
    let below = |y: f32| center + vec2(0.0, radius + y);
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

/// The knob itself. Dimmed unless `on`.
pub(super) fn knob_dial(
    p: &egui::Painter,
    (center, radius): (Pos2, f32),
    (min, max): (f32, f32),
    value: f32,
    on: bool,
) {
    let turn = ((value - min) / (max - min)).clamp(0.0, 1.0);
    // A setting that goes both ways is drawn from its middle.
    let from = if min < 0.0 && max > 0.0 {
        -min / (max - min)
    } else {
        0.0
    };
    // From bottom left, clockwise over the top, to bottom right.
    let at = |turn: f32, distance: f32| {
        let angle = (135.0 + 270.0 * turn).to_radians();
        center + distance * vec2(angle.cos(), angle.sin())
    };
    let arc = |from: f32, to: f32| {
        let point = |i| at(egui::lerp(from..=to, i as f32 / 32.0), radius);
        (0..=32).map(point).collect()
    };
    p.circle_filled(center, radius - 5.0, HOVER);
    p.add(egui::Shape::line(arc(0.0, 1.0), Stroke::new(3.0, LINE)));
    let color = if on { ACCENT } else { DIM };
    p.add(egui::Shape::line(arc(from, turn), Stroke::new(3.0, color)));
    let hand = [at(turn, 4.0), at(turn, radius - 6.0)];
    p.line_segment(hand, Stroke::new(2.0, if on { FG } else { MUTED }));
}
