//! The input mixer, in "You send" while "Mixer" is chosen under Channels, in Setup: one strip
//! per input of the interface, then what their mix sends to the band. An input opens on its
//! effects (`effects`), with its strip beside them.

use super::mixer_strip::{self, fader_scale, mixer_strip, StripAction, StripView};
use super::widgets::{card, scope, title, title_row, EDGE, ROW_H, TITLE_H};
use super::{input_mode_label, ClientApp, CLIP_HOLD, GAP};
use crate::audio::{InputMode, MIXER_STRIPS};
use eframe::egui::{self, vec2, Ui};

/// From this width, the master gains stand next to the meters of what is sent.
pub(super) const TWO_COLUMNS_WIDTH: f32 = 640.0;

impl ClientApp {
    /// `height`: what the window offers. The strips take all of it but the master card,
    /// so a taller window gives longer faders and nothing scrolls.
    pub(super) fn mixer_view(&mut self, ui: &mut Ui, height: f32) {
        let mode = self.settings.input_mode;
        let width = ui.available_width();
        let gains = if mode == InputMode::Split { 2 } else { 1 };
        let meters = if mode == InputMode::Mono { 1 } else { 2 };
        let side_by_side = width >= TWO_COLUMNS_WIDTH;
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
            let (text, who) = self.who_hears();
            title_row(ui, t!("mixer.sent"), |ui| {
                scope(ui, text, who);
            });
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

    /// What strip `index` shows, besides its settings.
    fn strip_view(&self, index: usize, size: egui::Vec2, alone: bool) -> StripView {
        let tuned = self.tuner.as_ref().is_some_and(|t| t.input == index);
        StripView {
            index,
            level: (self.mixer_meters[index], self.mixer_holds[index].0),
            clip: self.mixer_clips[index].is_some_and(|at| at.elapsed() < CLIP_HOLD),
            mode: self.settings.input_mode,
            size,
            tuning: self.playing().then_some(tuned),
            effects: self.effects_on(index),
            alone,
        }
    }

    /// One strip per input of the interface, inputs 1 to [`MIXER_STRIPS`], mixed here into
    /// the channels sent. Levels are live.
    fn mixer_strips(&mut self, ui: &mut Ui) {
        let count = self.mixer_strip_count();
        let mode = self.settings.input_mode;
        let channels = self.input_channels();
        // More inputs than strips: say which ones are mixed.
        let mode = input_mode_label(mode).to_lowercase();
        let detail = if channels > count {
            t!(
                "mixer.some_sent_as",
                count = count,
                channels = channels,
                mode = mode
            )
        } else {
            t!("mixer.sent_as", mode = mode)
        };
        title(ui, t!("mixer.title"), &detail);
        let mut asked = None;
        let area = ui.available_rect_before_wrap();
        let strips_rect = area.with_min_x(area.left() + mixer_strip::SCALE_WIDTH);
        let size = vec2(
            mixer_strip::strip_width(strips_rect.width(), count),
            area.height(),
        );
        let views: Vec<_> = (0..count)
            .map(|i| self.strip_view(i, size, false))
            .collect();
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
                    for (view, (strip, instrument)) in views.iter().zip(strips) {
                        let (action, range) = mixer_strip(ui, view, strip, instrument);
                        if let Some(action) = action {
                            asked = Some((action, view.index));
                        }
                        fader = range;
                    }
                });
            });
        fader_scale(ui.painter(), strips_rect.left() - 4.0, fader);
        debug_assert!(count <= MIXER_STRIPS);
        match asked {
            Some((StripAction::Tune, i)) => self.toggle_tuner(i, self.tuner_name(i)),
            Some((StripAction::Open, i)) => self.open_effects(i),
            None => {}
        }
    }

    /// The strip of an input, beside its effects: `height` points high, its scale at its left.
    pub(super) fn strip_alone(&mut self, ui: &mut Ui, input: usize, height: f32) {
        let size = vec2(mixer_strip::MAX_WIDTH, height);
        let view = self.strip_view(input, size, true);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(mixer_strip::SCALE_WIDTH);
            let scale = ui.cursor().left() - 4.0;
            let strip = &mut self.settings.mixer_strips[input];
            let instrument = &mut self.settings.strip_instruments[input];
            let (_, fader) = mixer_strip(ui, &view, strip, instrument);
            fader_scale(ui.painter(), scale, fader);
        });
    }
}
