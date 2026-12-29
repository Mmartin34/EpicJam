//! The inputs of "You send" without the input mixer: one block per track sent (a single one in
//! mono and stereo) with its gain and its meters. A click on one shows its effects beside.

use super::mixer_strip::sent_level;
use super::palette::*;
use super::widgets::{meter, scope, title, EDGE, TITLE_H};
use super::ClientApp;
use crate::audio::InputMode;
use crate::instrument_pictures as pictures;
use crate::lang;
use eframe::egui::{
    self, vec2, Align, CornerRadius, DragValue, Layout, Rect, RichText, Slider, Stroke, Ui,
};
use nmp_core::loudness::{MAX_GAIN_DB, MIN_GAIN_DB};

const SCOPE_H: f32 = 28.0;
const NAME_H: f32 = 22.0;
const SLIDER_H: f32 = 20.0;
const METER_H: f32 = 17.0;
/// Inside a block, and between two.
const MARGIN: f32 = 9.0;
const SPACING: f32 = 8.0;
/// Name and value of a meter, on both sides of it.
const METER_NAME_W: f32 = 44.0;
const METER_VALUE_W: f32 = 44.0;

impl ClientApp {
    /// Meters of a block: as it comes in, then as it is sent (each side in stereo).
    fn meters(&self) -> usize {
        if self.settings.input_mode == InputMode::Stereo {
            3
        } else {
            2
        }
    }

    fn input_block_height(&self) -> f32 {
        2.0 * MARGIN + 2.0 * NAME_H + SLIDER_H + self.meters() as f32 * METER_H
    }

    /// Height the card of the inputs needs.
    pub(super) fn input_list_height(&self) -> f32 {
        let blocks = self.effect_inputs() as f32 * (self.input_block_height() + SPACING);
        2.0 * EDGE + TITLE_H + SCOPE_H + blocks - SPACING
    }

    pub(super) fn input_list(&mut self, ui: &mut Ui) {
        title(ui, t!("input.title"), "");
        let (text, who) = self.who_hears();
        let line = vec2(ui.available_width(), SCOPE_H);
        ui.allocate_ui_with_layout(line, Layout::left_to_right(Align::Min), |ui| {
            ui.set_min_height(SCOPE_H);
            scope(ui, text, who);
        });
        let size = vec2(ui.available_width(), self.input_block_height());
        for input in 0..self.effect_inputs() {
            if input > 0 {
                ui.add_space(SPACING);
            }
            // Before what is in it, which takes the pointer first.
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
            let alone = self.effect_inputs() == 1;
            let shown = input == self.effects_input;
            let line = if shown && !alone { ACCENT } else { LINE };
            ui.painter().rect(
                rect,
                CornerRadius::same(11),
                if shown || response.hovered() {
                    CARD_2
                } else {
                    CARD
                },
                Stroke::new(1.0, line),
                egui::StrokeKind::Inside,
            );
            let inner = rect.shrink(MARGIN);
            let builder = egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min));
            let mut block = ui.new_child(builder);
            block.spacing_mut().item_spacing.y = 0.0;
            self.input_block(&mut block, input);
            #[cfg(test)]
            super::fit_tests::note_overflow(inner, block.min_rect());
            if !alone
                && response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
            {
                self.open_effects(input);
            }
        }
    }

    fn input_block(&mut self, ui: &mut Ui, input: usize) {
        let instrument = self.input_instrument(input);
        let mut head = line(ui, NAME_H);
        head.spacing_mut().item_spacing.x = 6.0;
        head.add(egui::WidgetAtom::new(pictures::atom(instrument, 16.0)));
        let name = RichText::new(lang::instrument(instrument)).color(FG);
        // Not selectable: the text must not take the clicks of its block.
        head.add(egui::Label::new(name).selectable(false).truncate());
        self.input_gain_rows(ui, input);
        let [raw, sent] = self.input_levels(input);
        meter_row(ui, t!("input.in"), input, raw, t!("input.in_tip"));
        let tip = t!("input.sent_tip");
        if self.settings.input_mode == InputMode::Stereo {
            meter_row(ui, t!("input.left"), input, self.input_meter, tip);
            meter_row(ui, t!("input.right"), input, self.input_meter_2, tip);
        } else {
            meter_row(ui, t!("input.sent"), input, sent, tip);
        }
    }

    /// The gain of the track.
    fn input_gain_rows(&mut self, ui: &mut Ui, track: usize) {
        let hint = t!("input.gain_tip");
        let range = MIN_GAIN_DB..=MAX_GAIN_DB;
        let mut db = self.settings.input_gain_db[track];
        let value = DragValue::new(&mut db)
            .range(range.clone())
            .speed(0.1)
            .fixed_decimals(1)
            .suffix(" dB");
        let mut changed = name_row(ui, t!("input.gain"), value, hint);
        changed |= slider_row(ui, Slider::new(&mut db, range), hint);
        if changed {
            self.settings.input_gain_db[track] = db;
            self.controls.set_input_gain_db(track, db);
        }
    }

    /// Of an input: as it comes in, then as it is sent.
    pub(super) fn input_levels(&self, input: usize) -> [f32; 2] {
        let raw = self.raw_meters[input];
        if self.mixer_strip_count() > 0 {
            let tuned = self.tuner.as_ref().map(|t| t.input == input);
            let strip = &self.settings.mixer_strips[input];
            return [raw, self.mixer_meters[input] * sent_level(strip, tuned)];
        }
        match (self.settings.input_mode, input) {
            (InputMode::Stereo, _) => [
                raw.max(self.raw_meters[1]),
                self.input_meter.max(self.input_meter_2),
            ],
            (InputMode::Split, 1) => [raw, self.input_meter_2],
            _ => [raw, self.input_meter],
        }
    }

    /// Name of an input in the title of its tuner.
    pub(super) fn tuner_name(&self, input: usize) -> String {
        match (self.mixer_strip_count(), self.settings.input_mode) {
            (0, InputMode::Split) => t!("input.track", number = input + 1),
            (0, _) => t!("input.yours").to_owned(),
            _ => t!("input.number", number = input + 1),
        }
    }
}

/// A line of exactly `height`.
fn line(ui: &mut Ui, height: f32) -> Ui {
    let size = vec2(ui.available_width(), height);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let builder = egui::UiBuilder::new()
        .max_rect(rect)
        .layout(Layout::left_to_right(Align::Center));
    let mut ui = ui.new_child(builder);
    let s = ui.spacing_mut();
    s.item_spacing.x = 0.0;
    s.button_padding = vec2(6.0, 1.0);
    s.interact_size.y = height.min(20.0);
    ui
}

/// Name of the level and its value, which can be typed. Returns whether it changed.
fn name_row(ui: &mut Ui, name: &str, value: DragValue, hint: &str) -> bool {
    let mut ui = line(ui, NAME_H);
    let name = RichText::new(name).color(MUTED);
    ui.add(egui::Label::new(name).selectable(false));
    let right = Layout::right_to_left(Align::Center);
    let value = ui.with_layout(right, |ui| ui.add(value)).inner;
    value.on_hover_text(hint).changed()
}

fn slider_row(ui: &mut Ui, slider: Slider, hint: &str) -> bool {
    let mut ui = line(ui, SLIDER_H);
    ui.spacing_mut().slider_width = ui.available_width();
    let slider = slider.show_value(false).trailing_fill(true);
    ui.add(slider).on_hover_text(hint).changed()
}

fn meter_row(ui: &mut Ui, name: &str, input: usize, peak: f32, hint: &str) {
    let mut ui = line(ui, METER_H);
    let row = ui.max_rect();
    let name_rect = Rect::from_min_size(row.min, vec2(METER_NAME_W, METER_H));
    let label = egui::Label::new(RichText::new(name).size(12.0).color(MUTED)).selectable(false);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(name_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| ui.add(label),
    );
    let bar = egui::UiBuilder::new()
        .max_rect(row.with_min_x(name_rect.right()))
        .layout(Layout::left_to_right(Align::Center));
    let mut bar = ui.new_child(bar);
    bar.spacing_mut().item_spacing.x = 6.0;
    bar.spacing_mut().slider_width = row.width() - METER_NAME_W - METER_VALUE_W;
    meter(&mut bar, peak);
    #[cfg(test)]
    super::fit_tests::note_overflow(row, bar.min_rect());
    ui.interact(
        row,
        egui::Id::unique(("input-meter", name, input)),
        egui::Sense::hover(),
    )
    .on_hover_text(hint);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::{Settings, State};
    use crate::practice::Practice;

    fn app(input_mode: InputMode, mixer: bool) -> ClientApp {
        let settings = Settings {
            input_mode,
            mixer,
            instruments: ["electric-guitar".into(), "bass".into()],
            ..Settings::default()
        };
        let mut app = ClientApp::with_settings(settings, false);
        app.settings.strip_instruments.fill("bass".into());
        app.raw_meters = std::array::from_fn(|i| 0.1 * (i + 1) as f32);
        app.mixer_meters = [0.5; 8];
        (app.input_meter, app.input_meter_2) = (0.6, 0.7);
        app
    }

    #[test]
    fn the_meters_are_those_of_the_chosen_input() {
        assert_eq!(app(InputMode::Mono, false).input_levels(0), [0.1, 0.6]);
        // One source, two sides: the loudest.
        assert_eq!(app(InputMode::Stereo, false).input_levels(0), [0.2, 0.7]);
        let split = app(InputMode::Split, false);
        assert_eq!(split.input_levels(0), [0.1, 0.6]);
        assert_eq!(split.input_levels(1), [0.2, 0.7]);
    }

    #[test]
    fn a_strip_is_metered_after_its_fader_and_silent_while_tuned() {
        let mut app = app(InputMode::Stereo, true);
        app.settings.mixer_strips[0].gain = 0.5;
        assert_eq!(app.input_levels(0), [0.1, 0.25]);
        app.state = State::Practicing(Box::new(Practice::for_tests(app.controls.clone())));
        app.toggle_tuner(0, app.tuner_name(0));
        assert_eq!(
            app.input_levels(0),
            [0.1, 0.0],
            "it still shows what comes in"
        );
        app.toggle_tuner(0, app.tuner_name(0));
        app.settings.mixer_strips[0].mute = true;
        assert_eq!(app.input_levels(0), [0.1, 0.0]);
    }

    #[test]
    fn the_tuner_says_which_input_it_listens_to() {
        assert_eq!(app(InputMode::Stereo, false).tuner_name(0), "Your input");
        assert_eq!(app(InputMode::Split, false).tuner_name(1), "Track 2");
        assert_eq!(app(InputMode::Split, true).tuner_name(1), "Input 2");
    }
}
