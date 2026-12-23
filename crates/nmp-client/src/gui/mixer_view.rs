//! The Mixer view: one strip per input of the interface, then what their mix sends to
//! the band. It can only be opened while "Mixer" is chosen under Channels, in Setup.

use super::mixer_strip::{self, fader_scale, mixer_strip, StripAction, StripView};
use super::widgets::{card, title, EDGE, ROW_H, TITLE_H};
use super::{input_mode_label, ClientApp, CLIP_HOLD, GAP};
use crate::audio::{InputMode, MIXER_STRIPS};
use eframe::egui::{self, vec2, Ui};

/// From this width, the master gains stand next to the meters of what is sent.
const MASTER_COLUMNS_WIDTH: f32 = 640.0;

impl ClientApp {
    /// `height`: what the window offers. The strips take all of it but the master card,
    /// so a taller window gives longer faders and nothing scrolls.
    pub(super) fn mixer_view(&mut self, ui: &mut Ui, height: f32) {
        let mode = self.settings.input_mode;
        let width = ui.available_width();
        let gains = if mode == InputMode::Split { 2 } else { 1 };
        let meters = if mode == InputMode::Mono { 1 } else { 2 };
        let side_by_side = width >= MASTER_COLUMNS_WIDTH;
        let rows = if side_by_side {
            meters.max(gains)
        } else {
            meters + gains
        };
        let master = 2.0 * EDGE + TITLE_H + rows as f32 * ROW_H;
        let strips = 2.0 * EDGE + TITLE_H + mixer_strip::min_height(mode);
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        let size = vec2(width, (height - GAP - master).max(strips));
        card(ui, size, |ui| self.mixer_strips(ui));
        card(ui, vec2(width, master), |ui| {
            title(ui, "Sent to the band", "");
            if side_by_side {
                ui.spacing_mut().item_spacing.x = 2.0 * GAP;
                ui.columns(2, |columns| {
                    self.gain_rows(&mut columns[0]);
                    self.sent_meters(&mut columns[1]);
                });
            } else {
                self.gain_rows(ui);
                self.sent_meters(ui);
            }
        });
    }

    /// Input mixer: one strip per input of the interface, inputs 1 to [`MIXER_STRIPS`],
    /// mixed here into the channels sent. Levels are live.
    fn mixer_strips(&mut self, ui: &mut Ui) {
        let count = self.mixer_strip_count();
        let mode = self.settings.input_mode;
        let channels = self.input_channels();
        // More inputs than strips: say which ones are mixed.
        let which = if channels > count {
            format!("inputs 1 to {count} of {channels}, ")
        } else {
            String::new()
        };
        title(
            ui,
            "Input mixer",
            &format!("{which}sent as {}", input_mode_label(mode).to_lowercase()),
        );
        let connected = self.session().is_some();
        let tuned = self.tuner.as_ref().map(|t| t.input);
        let effects: Vec<_> = (0..count).map(|i| self.effects_on(i)).collect();
        let clips = self
            .mixer_clips
            .map(|at| at.is_some_and(|at| at.elapsed() < CLIP_HOLD));
        let mut asked = None;
        let area = ui.available_rect_before_wrap();
        let strips_rect = area.with_min_x(area.left() + mixer_strip::SCALE_WIDTH);
        let size = vec2(
            mixer_strip::strip_width(strips_rect.width(), count),
            area.height(),
        );
        let mut fader = area.y_range();
        // Strips share the card's width; they only scroll in a narrow window.
        let mut strips_ui = ui.new_child(egui::UiBuilder::new().max_rect(strips_rect));
        egui::ScrollArea::horizontal()
            .id_salt("mixer-strips")
            .show(&mut strips_ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = mixer_strip::GAP;
                    let strips = self.settings.mixer_strips[..count]
                        .iter_mut()
                        .zip(&mut self.settings.strip_instruments);
                    for (index, ((strip, instrument), effects)) in strips.zip(effects).enumerate() {
                        let view = StripView {
                            index,
                            level: (self.mixer_meters[index], self.mixer_holds[index].0),
                            clip: clips[index],
                            mode,
                            size,
                            tuning: connected.then_some(tuned == Some(index)),
                            effects,
                        };
                        let (action, range) = mixer_strip(ui, &view, strip, instrument);
                        if let Some(action) = action {
                            asked = Some((action, index));
                        }
                        fader = range;
                    }
                });
            });
        fader_scale(ui.painter(), strips_rect.left() - 4.0, fader);
        debug_assert!(count <= MIXER_STRIPS);
        match asked {
            Some((StripAction::Tune, i)) => self.toggle_tuner(i, format!("Input {}", i + 1)),
            Some((StripAction::Effects, i)) => self.open_effects(i),
            None => {}
        }
    }
}
