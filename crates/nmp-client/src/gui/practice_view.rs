//! Practice mode (`crate::practice`) in the window: starting and stopping it, and its
//! volume in the status bar, in every view.

use super::palette::*;
use super::widgets::{meter, row_text};
use super::{quality_color, ClientApp, State, MIN_STATUS_WIDTH};
use crate::audio;
use crate::practice::Practice;
use anyhow::anyhow;
use eframe::egui::{self, Align, Layout, RichText, Ui};
use std::sync::mpsc::{self, TryRecvError};

/// Why Connect and Practice wait for each other.
pub(super) const STOP_PRACTICE_FIRST: &str =
    "Stop practice first: practice and a session cannot use the sound card together.";
pub(super) const DISCONNECT_FIRST: &str =
    "Disconnect first: practice and a session cannot use the sound card together.";

impl ClientApp {
    /// Practice is on, or about to be.
    pub(super) fn practicing(&self) -> bool {
        matches!(
            self.state,
            State::StartingPractice(_) | State::Practicing(_)
        )
    }

    pub(super) fn start_practice(&mut self, ctx: &egui::Context) {
        self.error = None;
        let (tx, rx) = mpsc::channel();
        let mut options = self.audio_options();
        let ctx = ctx.clone();
        // On a helper thread, as for a session: a driver may take seconds, or hang.
        std::thread::spawn(move || {
            let _ = tx.send(audio::check_driver(&mut options).map(|()| options));
            ctx.request_repaint();
        });
        self.state = State::StartingPractice(rx);
        // Before the first sample.
        self.apply_monitor();
    }

    /// Opens the sound card once its driver has answered, closes it when it fails (called
    /// every frame).
    pub(super) fn poll_practice(&mut self) {
        let result = match &self.state {
            State::Practicing(practice) => {
                let Some(e) = practice.audio_error() else {
                    return;
                };
                tracing::error!("{e}: closing practice");
                self.error = Some(format!("{e}. Practice stopped: start it again."));
                self.state = State::Idle;
                return;
            }
            State::StartingPractice(rx) => match rx.try_recv() {
                Ok(options) => options,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err(anyhow!("practice could not start")),
            },
            _ => return,
        };
        self.state = match result.and_then(|o| Practice::start(&o, self.controls.clone())) {
            Ok(practice) => State::Practicing(Box::new(practice)),
            Err(e) => {
                tracing::error!("cannot start practice: {e:#}");
                self.error = Some(format!("{e:#}"));
                State::Idle
            }
        };
    }

    /// What the musician hears of their own inputs: in practice, everything, at a volume of
    /// its own (Local monitor is often at 0, for the direct monitoring of the interface).
    pub(super) fn apply_monitor(&self) {
        let s = &self.settings;
        let (gain, tails_only) = if self.practicing() {
            (s.practice_volume, false)
        } else {
            (s.monitor_gain, s.monitor_reverb_only)
        };
        self.controls.set_monitor_gain(gain);
        // Even without a reverb or echoes left to play: who chose that has direct monitoring
        // on, and would hear their inputs twice.
        self.controls.set_monitor_reverb_only(tails_only);
    }

    /// What the musician waits for to hear themselves (ms): the sound card's input and
    /// output, as the driver reports them, else its blocks; and the monitor between them.
    fn practice_delay_ms(&self) -> [f64; 2] {
        let (lat_in, lat_out) = self.controls.device_latencies();
        let (block_in, block_out) = self.controls.device_blocks();
        let [rate_in, rate_out] = self.device_rates();
        let ms = |latency_us: u32, block: u32, rate: u32| {
            if latency_us > 0 {
                latency_us as f64 / 1000.0
            } else {
                block as f64 * 1000.0 / rate as f64
            }
        };
        let card = ms(lat_in, block_in, rate_in) + ms(lat_out, block_out, rate_out);
        [card, self.controls.monitor_wait_us() as f64 / 1000.0]
    }

    /// The status bar in practice: there is no link to watch.
    pub(super) fn practice_items(&mut self, ui: &mut Ui) {
        let wide = ui.available_width() >= MIN_STATUS_WIDTH;
        ui.spacing_mut().item_spacing.x = 6.0;
        let name = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).size(12.0).color(MUTED));
        };
        // Its full name: it is neither the master of the amp nor the output of Setup.
        name(ui, "Practice volume");
        ui.spacing_mut().slider_width = if wide { 130.0 } else { 70.0 };
        let volume = egui::Slider::new(&mut self.settings.practice_volume, 0.0..=1.5)
            .trailing_fill(true)
            .show_value(false);
        let volume = ui.add(volume).on_hover_text(
            "How loud you hear yourself in practice, on headphones or speakers. The band \
             will not hear a difference, and Local monitor, for when you play with it, \
             does not change.",
        );
        if volume.changed() {
            self.apply_monitor();
        }
        ui.add_space(8.0);
        name(ui, "Level");
        ui.spacing_mut().slider_width = if wide { 120.0 } else { 70.0 };
        meter(ui, self.output_meter);
        ui.add_space(8.0);
        let [card, wait] = self.practice_delay_ms();
        let ms = card + wait;
        if wide {
            name(ui, "Delay");
        }
        let text = RichText::new(format!("{ms:.1} ms")).size(12.0).strong();
        ui.label(text.color(quality_color(ms, 12.0, 25.0)))
            .on_hover_text(format!(
                "Delay between playing and hearing yourself: {card:.1} ms for your sound \
                 card, input and output, and {wait:.1} ms between the two. A smaller buffer, \
                 in Setup, lowers it.",
            ));
        if wide {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                row_text(ui, "Use headphones: a mic near speakers howls.", WARN);
            });
        }
    }
}
