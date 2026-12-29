//! Rows of settings and meters: what is sent ("You send", with the input mixer), the
//! connection quality (Setup), and what "You hear" needs. Live: they work while playing.

use super::mixer_strip::{fader_gain, fader_pos, gain_readout};
use super::palette::*;
use super::widgets::{meter, row, row_text, setting, Scope};
use super::{toggle, ClientApp, State, MAX_JITTER_FRAMES};
use crate::audio::{InputMode, MIXER_MAX_GAIN};
use crate::session::{LocalClickState, Session};
use eframe::egui::{self, Color32, DragValue, RichText, Slider, Ui};
use nmp_core::audio::FRAME_DURATION_MS;
use nmp_core::loudness::{MAX_GAIN_DB, MIN_GAIN_DB};

/// Silence: "-inf" from there on, as on the strips ([`gain_readout`]).
const FADER_FLOOR_DB: f32 = -120.0;
/// The three settings of the connection quality fit side by side from this width.
const QUALITY_BESIDE_WIDTH: f32 = 720.0;

impl ClientApp {
    /// Two separate tracks are sent.
    fn two_tracks(&self) -> bool {
        self.settings.input_mode == InputMode::Split
    }

    /// Who hears what is sent, now.
    pub(super) fn who_hears(&self) -> (&'static str, Scope) {
        match &self.state {
            State::Connected(s) if s.status().muted_by_admin => (t!("send.muted"), Scope::Muted),
            State::Connected(_) => (t!("send.band"), Scope::Band),
            _ if self.practicing() => (t!("send.practice"), Scope::Own),
            _ => (t!("send.offline"), Scope::Nobody),
        }
    }

    /// Master gain of the input mixer, one for each track sent.
    pub(super) fn gain_rows(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let two = self.two_tracks();
        for t in 0..if two { 2 } else { 1 } {
            let name = if two {
                t!("send.gain_track", number = t + 1)
            } else {
                t!("send.master_gain").to_owned()
            };
            row(ui, &name, |ui| {
                let gain = &mut self.settings.input_gain_db[t];
                let slider = Slider::new(gain, MIN_GAIN_DB..=MAX_GAIN_DB)
                    .suffix(" dB")
                    .fixed_decimals(1)
                    .trailing_fill(true);
                if ui.add(slider).on_hover_text(t!("send.gain_tip")).changed() {
                    self.controls
                        .set_input_gain_db(t, self.settings.input_gain_db[t]);
                }
            });
        }
    }

    /// Level of each channel sent.
    pub(super) fn sent_meters(&self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let meters: &[(&str, f32)] = match self.settings.input_mode {
            InputMode::Mono => &[(t!("send.level"), self.input_meter)],
            InputMode::Stereo => &[
                (t!("send.left"), self.input_meter),
                (t!("send.right"), self.input_meter_2),
            ],
            InputMode::Split => &[
                (t!("send.track_1"), self.input_meter),
                (t!("send.track_2"), self.input_meter_2),
            ],
        };
        for (name, peak) in meters {
            row(ui, name, |ui| meter(ui, *peak));
        }
    }

    /// Setup: how the band's sound comes back. Its settings are side by side where they fit.
    pub(super) fn quality_card(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        if ui.available_width() < QUALITY_BESIDE_WIDTH {
            self.jitter_setting(ui, false);
            self.return_mix_setting(ui, false);
            self.hear_myself_setting(ui, false);
            return;
        }
        ui.columns(3, |ui| {
            self.jitter_setting(&mut ui[0], true);
            self.return_mix_setting(&mut ui[1], true);
            self.hear_myself_setting(&mut ui[2], true);
        });
    }

    fn jitter_setting(&mut self, ui: &mut Ui, stacked: bool) {
        let least = self.settings.jitter_frames;
        let tip = t!(
            "quality.jitter_tip",
            least = least,
            most = crate::session::AUTO_JITTER_MAX.max(least),
            ms = format_args!("{FRAME_DURATION_MS:.2}")
        );
        setting(ui, t!("quality.jitter"), &tip, stacked, |ui| {
            self.jitter_controls(ui)
        });
    }

    fn return_mix_setting(&mut self, ui: &mut Ui, stacked: bool) {
        let tip = t!("quality.return_mix_tip");
        setting(ui, t!("quality.return_mix"), tip, stacked, |ui| {
            if toggle(ui, &mut self.settings.stereo_mix, t!("quality.stereo")).changed() {
                if let State::Connected(s) = &self.state {
                    s.set_mono_mix(!self.settings.stereo_mix);
                }
            }
        });
    }

    fn hear_myself_setting(&mut self, ui: &mut Ui, stacked: bool) {
        let tip = t!("quality.hear_myself_tip");
        setting(ui, t!("quality.hear_myself"), tip, stacked, |ui| {
            let on = &mut self.settings.self_monitor;
            if toggle(ui, on, t!("quality.hear_myself_toggle")).changed() {
                self.tell_hear();
            }
        });
    }

    /// Diagnostics: a sound to send without playing.
    pub(super) fn test_card(&mut self, ui: &mut Ui) {
        row(ui, t!("test_tone.name"), |ui| {
            if toggle(ui, &mut self.test_tone, t!("test_tone.toggle"))
                .on_hover_text(t!("test_tone.toggle_tip"))
                .changed()
            {
                self.controls.set_test_tone(self.test_tone);
            }
        });
    }

    fn jitter_controls(&mut self, ui: &mut Ui) {
        let live = self.session().map(Session::status);
        let mut changed = toggle(ui, &mut self.settings.auto_jitter, t!("quality.auto")).changed();
        if self.settings.auto_jitter {
            // The size is the buffer's decision: show it, do not offer to edit it.
            let text = match &live {
                Some(s) => t!(
                    "quality.frames_and_ms",
                    frames = s.jb_target,
                    ms = format_args!("{:.1}", s.jb_target_ms())
                ),
                None => t!("quality.sized_live").to_owned(),
            };
            row_text(ui, text, FG);
        } else {
            let frames = DragValue::new(&mut self.settings.jitter_frames)
                .range(1..=MAX_JITTER_FRAMES)
                .suffix(t!("quality.frames"));
            changed |= ui.add(frames).changed();
            let ms = self.settings.jitter_frames as f64 * FRAME_DURATION_MS;
            row_text(ui, format!("{ms:.1} ms"), DIM);
        }
        if changed {
            if let State::Connected(s) = &self.state {
                s.set_jitter_target(self.settings.jitter_frames, self.settings.auto_jitter);
            }
        }
    }

    /// Latency-compensated metronome: toggle, fine tuning, and what it is doing.
    pub(super) fn local_click_controls(&mut self, ui: &mut Ui) {
        // The words give way to the status in a narrow column.
        let text = if ui.available_width() > 280.0 {
            t!("click.ahead")
        } else {
            ""
        };
        let mut changed = toggle(ui, &mut self.settings.local_click, text)
            .on_hover_text(t!("click.ahead_tip"))
            .changed();
        if self.settings.local_click {
            changed |= ui
                .add(
                    DragValue::new(&mut self.settings.click_offset_ms)
                        .range(-100.0..=100.0)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" ms"),
                )
                .on_hover_text(t!("click.offset_tip"))
                .changed();
        }
        if changed {
            if let State::Connected(s) = &self.state {
                s.set_local_click(self.settings.local_click, self.settings.click_offset_ms);
            }
        }
        if let Some((text, color)) = self.local_click_status() {
            row_text(ui, text, color);
        }
    }

    /// What the latency-compensated click is doing, while connected with it on.
    fn local_click_status(&self) -> Option<(String, Color32)> {
        Some(match self.session()?.status().local_click {
            LocalClickState::Off => return None,
            LocalClickState::Waiting => (t!("click.waiting").into(), WARN),
            LocalClickState::MetronomeOff => (t!("click.metronome_off").into(), DIM),
            LocalClickState::Playing { lead_ms } => {
                (t!("click.lead", ms = format_args!("{lead_ms:.1}")), OK)
            }
        })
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

/// Volume in a [`row`]: a slider with the taper of the faders, and its value in dB, which can
/// be typed. Returns whether it changed.
pub(super) fn gain_slider(ui: &mut Ui, gain: &mut f32, hint: &str) -> bool {
    // Fine around 0 dB.
    let mut pos = fader_pos(*gain);
    let slider = Slider::new(&mut pos, 0.0..=1.0)
        .show_value(false)
        .trailing_fill(true);
    let slid = ui.add(slider).on_hover_text(hint).changed();
    if slid {
        *gain = fader_gain(pos);
    }
    let mut db = to_db(*gain);
    let value = DragValue::new(&mut db)
        .range(FADER_FLOOR_DB..=to_db(MIXER_MAX_GAIN))
        .speed(0.1)
        .custom_formatter(|db, _| gain_readout(from_db(db as f32)))
        .suffix(" dB");
    let typed = ui.add(value).on_hover_text(hint).changed();
    if typed {
        *gain = from_db(db);
    }
    slid || typed
}

/// What the local monitor plays when an input has a reverb or a delay.
pub(super) fn monitor_menu(ui: &mut Ui, reverb_only: &mut bool) {
    let shown = if *reverb_only {
        t!("monitor.tail")
    } else {
        t!("monitor.all")
    };
    egui::ComboBox::from_id_salt("monitor-source")
        .width(118.0)
        .selected_text(RichText::new(shown).size(12.5))
        .show_ui(ui, |ui| {
            ui.selectable_value(reverb_only, false, t!("monitor.all_choice"));
            ui.selectable_value(reverb_only, true, t!("monitor.tail_choice"));
        })
        .response
        .on_hover_text(t!("monitor.menu_tip"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fader_goes_from_silence_to_its_maximum() {
        assert_eq!(from_db(to_db(0.0)), 0.0);
        assert_eq!(from_db(to_db(1.0)), 1.0);
        assert!((from_db(to_db(MIXER_MAX_GAIN)) - MIXER_MAX_GAIN).abs() < 1e-4);
        assert!((from_db(to_db(0.25)) - 0.25).abs() < 1e-4);
        assert_eq!(from_db(f32::INFINITY), MIXER_MAX_GAIN);
        // Nearly closed, it reads as on a strip.
        for gain in [0.0, 0.0005, 0.01, 1.0, MIXER_MAX_GAIN] {
            assert_eq!(gain_readout(from_db(to_db(gain))), gain_readout(gain));
        }
    }
}
