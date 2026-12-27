//! Level, meters and tuner of the input chosen in the Effects view, under the list of
//! inputs: what a musician reaches for while preparing a sound, without going back to Setup
//! or to the Mixer. The same settings as there, not copies.

use super::mixer_strip::{fader_gain, fader_pos, gain_readout, sent_level, tune_button};
use super::palette::*;
use super::widgets::{meter, row_text, EDGE};
use super::{tuner_panel, ClientApp};
use crate::audio::{InputMode, MIXER_MAX_GAIN};
use eframe::egui::{self, vec2, Align, DragValue, Layout, Rect, RichText, Slider, Ui};
use nmp_core::loudness::{MAX_GAIN_DB, MIN_GAIN_DB};

const NAME_H: f32 = 22.0;
const SLIDER_H: f32 = 20.0;
const METER_H: f32 = 17.0;
const TUNE_H: f32 = 30.0;
/// Name and value of a meter, on both sides of it.
const METER_NAME_W: f32 = 26.0;
const METER_VALUE_W: f32 = 44.0;
/// Silence: "-inf" from there on, as on the strips of the mixer ([`gain_readout`]).
const FADER_FLOOR_DB: f32 = -120.0;

/// Of the card, whatever the input: the page does not move from one to the other.
pub(super) const HEIGHT: f32 = 2.0 * EDGE + NAME_H + SLIDER_H + 2.0 * METER_H + TUNE_H;

impl ClientApp {
    pub(super) fn input_panel(&mut self, ui: &mut Ui, input: usize) {
        if self.mixer_strip_count() > 0 {
            self.fader_rows(ui, input);
        } else {
            self.input_gain_rows(ui, input);
        }
        let [raw, sent] = self.input_levels(input);
        meter_row(
            ui,
            "In",
            raw,
            "Level of this input as it comes from your audio interface, before the effects. In \
             the red: lower the gain of the interface, nothing here can repair it.",
        );
        meter_row(
            ui,
            "Out",
            sent,
            "Level of this input after its effects and the gain above (nothing while you \
             tune it).",
        );
        self.tune_line(ui, input);
    }

    /// Without the mixer: the gain of the track, as in Setup.
    fn input_gain_rows(&mut self, ui: &mut Ui, track: usize) {
        const HINT: &str =
            "Level sent to the band, after the effects: it does not change how much \
                            the amp distorts (Drive does). The same as in Setup, and as the GAIN \
                            knob of your strip in the server's console.";
        let range = MIN_GAIN_DB..=MAX_GAIN_DB;
        let mut db = self.settings.input_gain_db[track];
        let value = DragValue::new(&mut db)
            .range(range.clone())
            .speed(0.1)
            .fixed_decimals(1)
            .suffix(" dB");
        let mut changed = name_row(ui, "Input gain", value, HINT);
        changed |= slider_row(ui, Slider::new(&mut db, range), HINT);
        if changed {
            self.settings.input_gain_db[track] = db;
            self.controls.set_input_gain_db(track, db);
        }
    }

    /// With the mixer: the fader of the strip. The master gain is for all the inputs: it
    /// stays in Setup and Mixer.
    fn fader_rows(&mut self, ui: &mut Ui, input: usize) {
        const HINT: &str = "Level of this input in your mix, after its effects: its fader in the \
                            Mixer tab.";
        let gain = &mut self.settings.mixer_strips[input].gain;
        let mut db = to_db(*gain);
        let value = DragValue::new(&mut db)
            .range(FADER_FLOOR_DB..=to_db(MIXER_MAX_GAIN))
            .speed(0.1)
            .custom_formatter(|db, _| gain_readout(from_db(db as f32)))
            .suffix(" dB");
        if name_row(ui, "Fader", value, HINT) {
            *gain = from_db(db);
        }
        // The taper of the strip: fine around 0 dB.
        let mut pos = fader_pos(*gain);
        if slider_row(ui, Slider::new(&mut pos, 0.0..=1.0), HINT) {
            *gain = fader_gain(pos);
        }
    }

    /// Of an input: as it comes in, then as it is sent.
    fn input_levels(&self, input: usize) -> [f32; 2] {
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

    fn tune_line(&mut self, ui: &mut Ui, input: usize) {
        let size = vec2(ui.available_width(), TUNE_H);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let builder = egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::bottom_up(Align::Min));
        let mut ui = ui.new_child(builder);
        if !tuner_panel::is_tunable(self.input_instrument(input)) {
            row_text(&mut ui, "Tuner: guitar or bass only", DIM);
            return;
        }
        let on = self.tuner.as_ref().is_some_and(|t| t.input == input);
        if tune_button(&mut ui, size.x, "Tune", on, self.playing()).clicked() {
            self.toggle_tuner(input, self.tuner_name(input));
        }
    }

    /// Name of an input in the title of its tuner.
    pub(super) fn tuner_name(&self, input: usize) -> String {
        match (self.mixer_strip_count(), self.settings.input_mode) {
            (0, InputMode::Split) => format!("Track {}", input + 1),
            (0, _) => "Your input".to_owned(),
            _ => format!("Input {}", input + 1),
        }
    }
}

fn to_db(gain: f32) -> f32 {
    (20.0 * gain.max(1e-6).log10()).max(FADER_FLOOR_DB)
}

fn from_db(db: f32) -> f32 {
    if db <= FADER_FLOOR_DB {
        0.0
    } else {
        10f32.powf(db / 20.0).min(MIXER_MAX_GAIN)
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
    ui.label(RichText::new(name).color(MUTED));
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

fn meter_row(ui: &mut Ui, name: &str, peak: f32, hint: &str) {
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
        egui::Id::unique(("input-meter", name)),
        egui::Sense::hover(),
    )
    .on_hover_text(hint);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::{Settings, State};
    use crate::practice::Practice;

    #[test]
    fn a_fader_goes_from_silence_to_its_maximum() {
        assert_eq!(from_db(to_db(0.0)), 0.0);
        assert_eq!(from_db(to_db(1.0)), 1.0);
        assert!((from_db(to_db(MIXER_MAX_GAIN)) - MIXER_MAX_GAIN).abs() < 1e-4);
        assert!((from_db(to_db(0.25)) - 0.25).abs() < 1e-4);
        assert_eq!(from_db(f32::INFINITY), MIXER_MAX_GAIN);
        // Nearly closed, it reads as in the Mixer view.
        for gain in [0.0, 0.0005, 0.01, 1.0, MIXER_MAX_GAIN] {
            assert_eq!(gain_readout(from_db(to_db(gain))), gain_readout(gain));
        }
    }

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
