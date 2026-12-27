//! "You send" and "You hear", two cards of the Setup view: what the band gets from this
//! musician, and what the musician gets in the headphones. Live: they work while playing.

use super::mixer_strip::{instrument_menu, tune_button};
use super::palette::*;
use super::widgets::{fit_slider, meter, row, row_text};
use super::{toggle, tuner_panel, ClientApp, State, View, MAX_JITTER_FRAMES};
use crate::audio::InputMode;
use crate::instrument_pictures as pictures;
use crate::session::{LocalClickState, Session};
use eframe::egui::{self, Color32, RichText, Ui};
use nmp_core::audio::FRAME_DURATION_MS;
use nmp_core::instrument::Instrument;
use nmp_core::loudness::{MAX_GAIN_DB, MIN_GAIN_DB};

impl ClientApp {
    /// Two separate tracks are sent.
    fn two_tracks(&self) -> bool {
        self.settings.input_mode == InputMode::Split
    }

    /// What the band gets from this musician.
    pub(super) fn send_card(&mut self, ui: &mut Ui) {
        let two = self.two_tracks();
        ui.spacing_mut().item_spacing.y = 0.0;
        self.instrument_rows(ui, two);
        self.tuner_row(ui);
        self.gain_rows(ui);
        self.sent_meters(ui);
        row(ui, "Test tone", |ui| {
            if toggle(ui, &mut self.test_tone, "440 Hz instead of input").changed() {
                self.controls.set_test_tone(self.test_tone);
            }
        });
    }

    /// Gain of each track; the master of the input mixer when it is on.
    pub(super) fn gain_rows(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let two = self.two_tracks();
        let mixer = self.mixer_strip_count() > 0;
        for t in 0..if two { 2 } else { 1 } {
            let name = match (two, mixer) {
                (true, _) => format!("Gain track {}", t + 1),
                (false, true) => "Master gain".to_owned(),
                (false, false) => "Input gain".to_owned(),
            };
            row(ui, &name, |ui| {
                let gain = &mut self.settings.input_gain_db[t];
                let slider = egui::Slider::new(gain, MIN_GAIN_DB..=MAX_GAIN_DB)
                    .suffix(" dB")
                    .fixed_decimals(1)
                    .trailing_fill(true);
                if ui
                    .add(slider)
                    .on_hover_text(
                        "Level sent to the band. Also the GAIN knob of your strip in the \
                         server's console: an admin or a soundcheck may set it for you.",
                    )
                    .changed()
                {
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
            InputMode::Mono => &[("Sent to band", self.input_meter)],
            InputMode::Stereo => &[
                ("Sent left", self.input_meter),
                ("Sent right", self.input_meter_2),
            ],
            InputMode::Split => &[
                ("Track 1", self.input_meter),
                ("Track 2", self.input_meter_2),
            ],
        };
        for (name, peak) in meters {
            row(ui, name, |ui| meter(ui, *peak));
        }
    }

    /// What the musician gets in the headphones.
    pub(super) fn hear_card(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let practicing = self.practicing();
        row(ui, "Local monitor", |ui| {
            // Chosen, it must stay in sight: the monitor may have nothing to play.
            if self.tails_in_use() || self.settings.monitor_reverb_only {
                monitor_menu(ui, &mut self.settings.monitor_reverb_only);
                fit_slider(ui);
            }
            let gain = &mut self.settings.monitor_gain;
            let slider = egui::Slider::new(gain, 0.0..=1.5).trailing_fill(true);
            if ui
                .add_enabled(!practicing, slider)
                .on_disabled_hover_text(
                    "For when you play with the band. Practice has its own volume, at the \
                     bottom of the window.",
                )
                .on_hover_text(
                    "Hear yourself locally without network delay. Prefer your \
                     interface's direct monitoring if it has one (0 here, or \
                     \"Reverb, delay\" if an input has one of them).",
                )
                .changed()
            {
                self.apply_monitor();
            }
        });
        row(ui, "Output", |ui| {
            let gain = &mut self.settings.output_gain;
            if ui
                .add(egui::Slider::new(gain, 0.0..=2.0).trailing_fill(true))
                .on_hover_text("Headphones level: the band's mix and your local monitor.")
                .changed()
            {
                self.controls.set_output_gain(self.settings.output_gain);
            }
        });
        row(ui, "Headphones", |ui| meter(ui, self.output_meter));
        row(ui, "Return mix", |ui| {
            if toggle(ui, &mut self.settings.stereo_mix, "Stereo")
                .on_hover_text(
                    "The band's mix in stereo (~1.6 Mbit/s download), or off: its mono \
                     fold-down, half the download (slow or shared connection, mono headphones).",
                )
                .changed()
            {
                if let State::Connected(s) = &self.state {
                    s.set_mono_mix(!self.settings.stereo_mix);
                }
            }
        });
        row(ui, "Jitter buffer", |ui| self.jitter_controls(ui));
        row(ui, "Local click", |ui| self.local_click_controls(ui));
    }

    fn jitter_controls(&mut self, ui: &mut Ui) {
        let live = self.session().map(Session::status);
        let mut changed = toggle(ui, &mut self.settings.auto_jitter, "Auto")
            .on_hover_text(
                "Grows the buffer after a dropout, shrinks it back after 30 s \
                 without one. Off: a fixed size of your choice.",
            )
            .changed();
        if self.settings.auto_jitter {
            // The size is the buffer's decision: show it, do not offer to edit it.
            let text = match &live {
                Some(s) => format!("{} frames · {:.1} ms", s.jb_target, s.jb_target_ms()),
                None => "sized while playing".to_owned(),
            };
            row_text(ui, text, FG).on_hover_text(format!(
                "Current size chosen by the automatic mode (between {} and {} \
                 frames; 1 frame = {FRAME_DURATION_MS:.2} ms).",
                self.settings.jitter_frames,
                crate::session::AUTO_JITTER_MAX.max(self.settings.jitter_frames)
            ));
        } else {
            let frames = egui::DragValue::new(&mut self.settings.jitter_frames)
                .range(1..=MAX_JITTER_FRAMES)
                .suffix(" frames");
            changed |= ui
                .add(frames)
                .on_hover_text("Raise it if you hear clicks or dropouts.")
                .changed();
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
    fn local_click_controls(&mut self, ui: &mut Ui) {
        // The words give way to the status in a narrow column.
        let text = if ui.available_width() > 280.0 {
            "Ahead of time"
        } else {
            ""
        };
        let mut changed = toggle(ui, &mut self.settings.local_click, text)
            .on_hover_text(
                "Ahead of time: plays the server's metronome here, early by your \
                 latency, so that what you play reaches the band exactly on the beat. \
                 The server then stops sending you its click. No added latency.",
            )
            .changed();
        if self.settings.local_click {
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.click_offset_ms)
                        .range(-100.0..=100.0)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" ms"),
                )
                .on_hover_text("Fine tuning: positive = later. Usually 0.")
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
            LocalClickState::Waiting => ("waiting".into(), WARN),
            LocalClickState::MetronomeOff => ("metronome off".into(), DIM),
            LocalClickState::Playing { lead_ms } => (format!("{lead_ms:.1} ms ahead"), OK),
        })
    }

    /// Instrument of each track: a picture on the musician's strip in the server console,
    /// and its effects if it has any. With the input mixer it is only shown: the
    /// instruments (and their effects) are chosen on the strips.
    fn instrument_rows(&mut self, ui: &mut Ui, two: bool) {
        let mixer = self.mixer_strip_count() > 0;
        let sent = self.sent_instruments();
        let mut open = None;
        for (t, instrument) in sent.into_iter().take(if two { 2 } else { 1 }).enumerate() {
            let name = if two {
                format!("Instrument {}", t + 1)
            } else {
                "Instrument".to_owned()
            };
            row(ui, &name, |ui| {
                if mixer {
                    mixed_instrument(ui, instrument);
                    return;
                }
                // Always the same width: the menu does not move when the effects appear.
                let width = (0.48 * ui.available_width()).min(160.0);
                let key = &mut self.settings.instruments[t];
                // Live: sent with the next ping.
                instrument_menu(
                    ui,
                    ("instrument", t),
                    key,
                    width,
                    false,
                    "Shown with this picture on your strip in the server's console.",
                );
                if let Some(on) = self.effects_on(t) {
                    if effects_button(ui, &on).clicked() {
                        open = Some(t);
                    }
                }
            });
        }
        if let Some(t) = open {
            self.open_effects(t);
        }
    }

    /// Tune button of each input that carries a guitar or a bass: the tracks sent, or the
    /// mixer's strips (which have the same button).
    fn tuner_row(&mut self, ui: &mut Ui) {
        let playing = self.playing();
        let strips = self.mixer_strip_count();
        let (inputs, what) = match (strips, self.two_tracks()) {
            (0, false) => (1, ""),
            (0, true) => (2, "Track"),
            _ => (strips, "Input"),
        };
        let tunable: Vec<usize> = (0..inputs)
            .filter(|&i| tuner_panel::is_tunable(self.input_instrument(i)))
            .collect();
        let mut clicked = None;
        row(ui, "Tuner", |ui| {
            // Up to 8 buttons: the numbers alone when the words do not fit.
            ui.spacing_mut().item_spacing.x = 4.0;
            let (width, word) = match tunable.len() {
                0..=2 => (86.0, "Tune "),
                3..=4 => (62.0, "Tune "),
                _ => (30.0, ""),
            };
            for &i in &tunable {
                let text = if inputs == 1 && strips == 0 {
                    "Tune".to_owned()
                } else if strips == 0 && tunable.len() > 1 {
                    format!("Tune track {}", i + 1)
                } else {
                    format!("{word}{}", i + 1)
                };
                let on = self.tuner.as_ref().is_some_and(|o| o.input == i);
                if tune_button(ui, width, &text, on, playing).clicked() {
                    clicked = Some(i);
                }
            }
            if tunable.is_empty() && strips == 0 {
                row_text(ui, "for a guitar or a bass", DIM)
                    .on_hover_text("Choose a guitar or a bass as your instrument to tune it.");
            } else if tunable.is_empty()
                && ui
                    .link("choose a guitar or a bass in Mixer")
                    .on_hover_text(
                        "Each input is tuned on its own: choose its instrument at the top of \
                         its strip, in the Mixer tab.",
                    )
                    .clicked()
            {
                self.view = View::Mixer;
            }
        });
        if let Some(i) = clicked {
            let name = if what.is_empty() {
                "Your input".to_owned()
            } else {
                format!("{what} {}", i + 1)
            };
            self.toggle_tuner(i, name);
        }
    }
}

/// Opens the effects of an input, and says which ones are on (`on`: their names).
fn effects_button(ui: &mut Ui, on: &str) -> egui::Response {
    let (text, fill, line) = if on.is_empty() {
        ("Effects".to_owned(), CARD_2, LINE)
    } else {
        (format!("FX: {on}"), ACCENT.gamma_multiply(0.3), ACCENT)
    };
    let button = egui::Button::new(RichText::new(text).size(12.5).color(FG))
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, line))
        .truncate()
        .min_size(egui::vec2(
            ui.available_width(),
            ui.spacing().interact_size.y,
        ));
    ui.add(button).on_hover_text(if on.is_empty() {
        "Effects of this input: opens the Effects tab.".to_owned()
    } else {
        format!("Effects of this input: {on}.\nOpens the Effects tab.")
    })
}

/// What the local monitor plays when an input has a reverb or a delay.
fn monitor_menu(ui: &mut Ui, reverb_only: &mut bool) {
    const ALL: &str = "Everything";
    const TAIL: &str = "Reverb, delay";
    egui::ComboBox::from_id_salt("monitor-source")
        .width(118.0)
        .selected_text(RichText::new(if *reverb_only { TAIL } else { ALL }).size(12.5))
        .show_ui(ui, |ui| {
            ui.selectable_value(reverb_only, false, format!("{ALL} (direct monitoring off)"));
            ui.selectable_value(
                reverb_only,
                true,
                format!("{TAIL} only (direct monitoring on)"),
            );
        })
        .response
        .on_hover_text(
            "What you hear of yourself; the band always hears your inputs with their effects.\n\
             Everything: your inputs with their effects. Switch off your interface's direct \
             monitoring, or you hear yourself twice.\n\
             Reverb, delay only: your interface's direct monitoring already gives you your \
             inputs, the reverb and the echoes are added to them. The others (EQ, drive…) \
             change the sound itself: only the band hears them.",
        );
}

/// The picture the band sees for a track of the input mixer.
fn mixed_instrument(ui: &mut Ui, instrument: Instrument) {
    const HINT: &str = "Picture of your strip in the server's console: it follows from the \
                        instruments chosen on the strips, in the Mixer tab.";
    let color = if instrument == Instrument::None {
        MUTED
    } else {
        FG
    };
    let name = RichText::new(instrument.label()).size(12.5).color(color);
    ui.add(egui::WidgetAtom::new((
        pictures::atom(instrument, 16.0),
        name,
    )))
    .on_hover_text(HINT);
    row_text(ui, "from the Mixer tab", DIM).on_hover_text(HINT);
}
