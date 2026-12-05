//! Native desktop UI (egui/eframe).
//!
//! The UI thread never touches audio samples: it writes live settings into
//! [`AudioControls`] atomics, reads meters/counters, and owns the [`Session`]
//! (cpal streams must stay on the thread that created them). The blocking
//! handshake runs on a helper thread so the window stays responsive.

use crate::audio::{self, AudioControls, AudioOptions, DeviceInfo, DeviceList};
use crate::net::Connection;
use crate::session::{Session, SessionStatus};
use anyhow::{anyhow, Result};
use eframe::egui::{self, Color32, RichText};
use nmp_core::audio::FRAME_DURATION_MS;
use nmp_core::dsp::to_dbfs;
use nmp_core::protocol::FLAG_SELF_MONITOR;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Redraw rate while audio is running (meters, counters).
const LIVE_REFRESH: Duration = Duration::from_millis(50);
/// Meter fall-off per redraw, for a readable peak meter.
const METER_DECAY: f32 = 0.85;
/// No mix packet for this long means the link is down (server gone, kicked...).
const LINK_LOST_AFTER: Duration = Duration::from_secs(1);
const BUFFER_CHOICES: [u32; 5] = [0, 64, 128, 256, 512];
const MAX_JITTER_FRAMES: u32 = 32;

/// Persisted user settings (restored at next launch).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    server: String,
    name: String,
    /// `None` = system default device.
    input_device: Option<String>,
    output_device: Option<String>,
    input_channel: usize,
    /// Device buffer in frames, 0 = driver default.
    buffer: u32,
    jitter_frames: u32,
    input_gain: f32,
    monitor_gain: f32,
    self_monitor: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server: "127.0.0.1:7400".into(),
            name: "musician".into(),
            input_device: None,
            output_device: None,
            input_channel: 0,
            buffer: 128,
            jitter_frames: 2,
            input_gain: 1.0,
            monitor_gain: 0.0,
            self_monitor: false,
        }
    }
}

enum State {
    Idle,
    Connecting(Receiver<Result<Connection>>),
    Connected(Box<Session>),
}

pub struct ClientApp {
    settings: Settings,
    devices: DeviceList,
    controls: Arc<AudioControls>,
    test_tone: bool,
    state: State,
    error: Option<String>,
    input_meter: f32,
    output_meter: f32,
}

/// Opens the window and blocks until it is closed.
pub fn run() -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EpicJam")
            .with_inner_size([460.0, 720.0])
            .with_min_inner_size([400.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "EpicJam",
        options,
        Box::new(|cc| Ok(Box::new(ClientApp::new(cc)))),
    )
    .map_err(|e| anyhow!("GUI error: {e}"))
}

impl ClientApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        let controls = Arc::new(AudioControls::new(
            settings.input_gain,
            settings.monitor_gain,
            false,
        ));
        let mut app = Self {
            settings,
            devices: DeviceList::default(),
            controls,
            test_tone: false,
            state: State::Idle,
            error: None,
            input_meter: 0.0,
            output_meter: 0.0,
        };
        app.refresh_devices();
        app
    }

    fn refresh_devices(&mut self) {
        match audio::enumerate_devices() {
            Ok(list) => self.devices = list,
            Err(e) => self.error = Some(format!("Cannot list audio devices: {e}")),
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        self.error = None;
        let (tx, rx) = mpsc::channel();
        let server = self.settings.server.trim().to_owned();
        let name = self.settings.name.trim().to_owned();
        let flags = if self.settings.self_monitor {
            FLAG_SELF_MONITOR
        } else {
            0
        };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Connection::connect(&server, &name, flags, CONNECT_TIMEOUT));
            ctx.request_repaint();
        });
        self.state = State::Connecting(rx);
    }

    /// Advances the connection state machine (called every frame).
    fn poll_connection(&mut self) {
        let State::Connecting(rx) = &self.state else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow!("connection attempt aborted")),
        };
        self.state = match result.and_then(|conn| {
            Session::start(
                conn,
                &self.audio_options(),
                self.controls.clone(),
                self.settings.jitter_frames,
            )
        }) {
            Ok(session) => State::Connected(Box::new(session)),
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                State::Idle
            }
        };
    }

    fn audio_options(&self) -> AudioOptions {
        AudioOptions {
            input_device: self.settings.input_device.clone(),
            output_device: self.settings.output_device.clone(),
            input_channel: self.settings.input_channel,
            buffer_frames: (self.settings.buffer > 0).then_some(self.settings.buffer),
        }
    }

    fn selected_input(&self) -> Option<&DeviceInfo> {
        let name = self.settings.input_device.as_ref()?;
        self.devices.inputs.iter().find(|d| &d.name == name)
    }

    fn update_meters(&mut self) {
        self.input_meter = (self.input_meter * METER_DECAY).max(self.controls.take_input_peak());
        self.output_meter = (self.output_meter * METER_DECAY).max(self.controls.take_output_peak());
    }

    fn session_ui(&mut self, ui: &mut egui::Ui) {
        let idle = matches!(self.state, State::Idle);
        ui.add_enabled_ui(idle, |ui| {
            egui::Grid::new("session")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Server");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.server)
                            .hint_text("host:7400"),
                    );
                    ui.end_row();
                    ui.label("Name");
                    ui.text_edit_singleline(&mut self.settings.name);
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(
                        &mut self.settings.self_monitor,
                        "Hear myself from the server",
                    )
                    .on_hover_text("Adds your own delayed signal to your mix (for tests).");
                    ui.end_row();
                });
        });
        ui.add_space(6.0);
        let ctx = ui.ctx().clone();
        match &self.state {
            State::Idle => {
                if ui
                    .add_sized([120.0, 28.0], egui::Button::new("Connect"))
                    .clicked()
                {
                    self.connect(&ctx);
                }
            }
            State::Connecting(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Connecting...");
                    if ui.button("Cancel").clicked() {
                        self.state = State::Idle;
                    }
                });
            }
            State::Connected(_) => {
                if ui
                    .add_sized([120.0, 28.0], egui::Button::new("Disconnect"))
                    .clicked()
                {
                    self.state = State::Idle;
                }
            }
        }
    }

    fn devices_ui(&mut self, ui: &mut egui::Ui) {
        let idle = matches!(self.state, State::Idle);
        ui.add_enabled_ui(idle, |ui| {
            egui::Grid::new("devices")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Input");
                    device_combo(
                        ui,
                        "input",
                        &mut self.settings.input_device,
                        &self.devices.inputs,
                    );
                    ui.end_row();

                    ui.label("Input channel");
                    let channels = self.selected_input().map_or(2, |d| d.channels.max(1));
                    self.settings.input_channel =
                        self.settings.input_channel.min(channels as usize - 1);
                    let mut shown = self.settings.input_channel + 1;
                    ui.add(egui::DragValue::new(&mut shown).range(1..=channels as usize))
                        .on_hover_text("Channel of your audio interface carrying the instrument.");
                    self.settings.input_channel = shown - 1;
                    ui.end_row();

                    ui.label("Output");
                    device_combo(
                        ui,
                        "output",
                        &mut self.settings.output_device,
                        &self.devices.outputs,
                    );
                    ui.end_row();

                    ui.label("Device buffer");
                    egui::ComboBox::from_id_salt("buffer")
                        .selected_text(buffer_label(self.settings.buffer))
                        .show_ui(ui, |ui| {
                            for b in BUFFER_CHOICES {
                                ui.selectable_value(&mut self.settings.buffer, b, buffer_label(b));
                            }
                        })
                        .response
                        .on_hover_text("Smaller = less latency, more risk of crackles.");
                    ui.end_row();
                });
            if ui.button("Refresh devices").clicked() {
                self.refresh_devices();
            }
        });
    }

    fn mix_ui(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("mix")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label("Input gain");
                if ui
                    .add(egui::Slider::new(&mut self.settings.input_gain, 0.0..=4.0))
                    .changed()
                {
                    self.controls.set_input_gain(self.settings.input_gain);
                }
                ui.end_row();

                ui.label("Input level");
                meter(ui, self.input_meter);
                ui.end_row();

                ui.label("Local monitor");
                if ui
                    .add(egui::Slider::new(
                        &mut self.settings.monitor_gain,
                        0.0..=1.5,
                    ))
                    .on_hover_text(
                        "Hear yourself locally without network delay. Prefer your \
                         interface's direct monitoring if it has one (0 here).",
                    )
                    .changed()
                {
                    self.controls.set_monitor_gain(self.settings.monitor_gain);
                }
                ui.end_row();

                ui.label("Headphones level");
                meter(ui, self.output_meter);
                ui.end_row();

                ui.label("Jitter buffer");
                ui.horizontal(|ui| {
                    let changed = ui
                        .add(
                            egui::DragValue::new(&mut self.settings.jitter_frames)
                                .range(1..=MAX_JITTER_FRAMES)
                                .suffix(" frames"),
                        )
                        .on_hover_text("Raise it if you hear clicks or dropouts.")
                        .changed();
                    ui.weak(format!(
                        "{:.1} ms",
                        self.settings.jitter_frames as f64 * FRAME_DURATION_MS
                    ));
                    if changed {
                        if let State::Connected(s) = &self.state {
                            s.set_jitter_target(self.settings.jitter_frames);
                        }
                    }
                });
                ui.end_row();

                ui.label("");
                if ui
                    .checkbox(&mut self.test_tone, "Send a 440 Hz test tone")
                    .changed()
                {
                    self.controls.set_test_tone(self.test_tone);
                }
                ui.end_row();
            });
    }

    fn status_ui(ui: &mut egui::Ui, s: &SessionStatus, blocks: (u32, u32)) {
        if s.since_last_rx.is_none_or(|d| d > LINK_LOST_AFTER) {
            ui.colored_label(
                Color32::from_rgb(255, 92, 92),
                "No audio from the server (link lost or kicked).",
            );
        }
        egui::Grid::new("status")
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                ui.label("Client id");
                ui.label(format!("#{}", s.client_id));
                ui.end_row();
                ui.label("Device blocks in / out");
                let ms = |n: u32| n as f64 * 1000.0 / nmp_core::audio::SAMPLE_RATE as f64;
                ui.label(format!(
                    "{} / {} samples ({:.1} / {:.1} ms)",
                    blocks.0,
                    blocks.1,
                    ms(blocks.0),
                    ms(blocks.1)
                ))
                .on_hover_text(
                    "What the driver really delivers. Blocks much larger than the requested \
                     buffer mean the driver ignored it, adding latency and bursty sending.",
                );
                ui.end_row();
                ui.label("Round trip");
                match s.rtt_ms {
                    Some(rtt) => {
                        ui.colored_label(quality_color(rtt, 40.0, 80.0), format!("{rtt:.1} ms"))
                    }
                    None => ui.weak("measuring..."),
                };
                ui.end_row();
                ui.label("Jitter buffer");
                ui.label(format!(
                    "{} / {} frames ({:.1} ms)",
                    s.jb_depth,
                    s.jb_target,
                    s.jb_target_ms()
                ));
                ui.end_row();
                ui.label("Packets sent / received");
                ui.label(format!("{} / {}", s.tx_packets, s.rx_packets));
                ui.end_row();
                ui.label("Lost / late");
                ui.label(format!("{} / {}", s.jitter.lost, s.jitter.late));
                ui.end_row();
                ui.label("Underruns / dropped");
                ui.colored_label(
                    quality_color(s.jitter.underruns as f64, 1.0, 20.0),
                    format!("{} / {}", s.jitter.underruns, s.jitter.dropped),
                );
                ui.end_row();
            });
    }
}

impl eframe::App for ClientApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_connection();
        self.update_meters();
        if !matches!(self.state, State::Idle) {
            ui.ctx().request_repaint_after(LIVE_REFRESH);
        }

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("EpicJam");
                    let (text, color) = match self.state {
                        State::Idle => ("offline", Color32::GRAY),
                        State::Connecting(_) => ("connecting", Color32::from_rgb(245, 166, 35)),
                        State::Connected(_) => ("live", Color32::from_rgb(62, 207, 142)),
                    };
                    status_dot(ui, color);
                    ui.label(RichText::new(text).color(color));
                });
                ui.add_space(4.0);

                section(ui, "Session", |ui| self.session_ui(ui));
                if let Some(err) = &self.error {
                    ui.colored_label(Color32::from_rgb(255, 92, 92), err);
                }
                section(ui, "Audio devices", |ui| self.devices_ui(ui));
                section(ui, "Mix & monitoring", |ui| self.mix_ui(ui));
                if let State::Connected(session) = &self.state {
                    let status = session.status();
                    let blocks = self.controls.device_blocks();
                    section(ui, "Link quality", |ui| {
                        Self::status_ui(ui, &status, blocks)
                    });
                }
                ui.add_space(6.0);
                ui.weak("Tips: wired Ethernet, headphones, close other uploads/streams.");
            });
        });
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}

fn section(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong());
        ui.add_space(2.0);
        add_contents(ui);
    });
}

fn device_combo(
    ui: &mut egui::Ui,
    id: &str,
    selected: &mut Option<String>,
    devices: &[DeviceInfo],
) {
    let label = selected.as_deref().unwrap_or("System default").to_owned();
    egui::ComboBox::from_id_salt(id)
        .width(260.0)
        .selected_text(label)
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, "System default");
            for d in devices {
                let text = format!("{}  ({} ch)", d.name, d.channels);
                ui.selectable_value(selected, Some(d.name.clone()), text);
            }
        });
}

fn buffer_label(frames: u32) -> String {
    if frames == 0 {
        "Driver default".into()
    } else {
        format!(
            "{frames} samples ({:.1} ms)",
            frames as f64 * 1000.0 / nmp_core::audio::SAMPLE_RATE as f64
        )
    }
}

/// Peak meter on a -60..0 dBFS scale; red when close to clipping.
fn meter(ui: &mut egui::Ui, peak: f32) {
    let db = to_dbfs(peak);
    let fill = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let color = if db > -3.0 {
        Color32::from_rgb(255, 92, 92)
    } else if db > -12.0 {
        Color32::from_rgb(245, 166, 35)
    } else {
        Color32::from_rgb(62, 207, 142)
    };
    let text = if db <= -60.0 {
        "-inf".to_owned()
    } else {
        format!("{db:.0} dB")
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(200.0, 14.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    if fill > 0.0 {
        let mut bar = rect;
        bar.set_width(rect.width() * fill);
        painter.rect_filled(bar, 3.0, color);
    }
    painter.text(
        rect.right_center() - egui::vec2(4.0, 0.0),
        egui::Align2::RIGHT_CENTER,
        text,
        egui::FontId::proportional(11.0),
        ui.visuals().text_color(),
    );
}

fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

fn quality_color(value: f64, warn: f64, bad: f64) -> Color32 {
    if value >= bad {
        Color32::from_rgb(255, 92, 92)
    } else if value >= warn {
        Color32::from_rgb(245, 166, 35)
    } else {
        Color32::from_rgb(62, 207, 142)
    }
}
