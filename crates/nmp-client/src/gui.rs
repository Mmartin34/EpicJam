//! Native desktop UI (egui/eframe), "dark bento" style: rounded cards of different
//! sizes on a near-black canvas, big tabular numbers, one accent colour. The palette
//! matches the server web panel (`crates/nmp-server/web/index.html`).
//!
//! The UI thread never touches audio samples: it writes live settings into
//! [`AudioControls`] atomics, reads meters/counters, and owns the [`Session`]
//! (cpal streams must stay on the thread that created them). The blocking
//! handshake runs on a helper thread so the window stays responsive.

use crate::audio::{
    self, AudioControls, AudioOptions, DeviceInfo, DeviceList, InputMode, MixerStrip,
    MIXER_MAX_GAIN, MIXER_STRIPS,
};
use crate::history::{format_bytes, format_rate, History, SPAN_S, WINDOW_S};
use crate::instrument_pictures as pictures;
use crate::launcher::Invite;
use crate::net::Connection;
use crate::session::{LocalClickState, Session, SessionStatus};
use anyhow::{anyhow, Result};
use eframe::egui::{
    self, vec2, Align, AtomExt, Color32, CornerRadius, Layout, Margin, RichText, Stroke, Ui,
};
use layout::{Card, CardLayout, Zone};
use nmp_core::audio::{FRAME_DURATION_MS, SAMPLE_RATE};
use nmp_core::diag::{Analysis, LatencyReport, Path};
use nmp_core::dsp::to_dbfs;
use nmp_core::instrument::Instrument;
use nmp_core::loudness::{MAX_GAIN_DB, MIN_GAIN_DB};
use nmp_core::protocol::{SoundcheckInfo, SOUNDCHECK_RUNNING};
use nmp_core::protocol::{DEFAULT_AUDIO_PORT, FLAG_MONO_MIX, FLAG_SELF_MONITOR, FLAG_SPLIT_TRACKS};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tuner_panel::OpenTuner;

mod layout;
mod tuner_head;
mod tuner_panel;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Redraw rate while audio is running (meters, counters).
const LIVE_REFRESH: Duration = Duration::from_millis(50);
/// Meter fall-off per redraw, for a readable peak meter.
const METER_DECAY: f32 = 0.85;
/// No mix packet for this long means the link is down (server gone, kicked...).
const LINK_LOST_AFTER: Duration = Duration::from_secs(1);
const BUFFER_CHOICES: [u32; 6] = [0, 32, 64, 128, 256, 512];
const MAX_JITTER_FRAMES: u32 = 32;

mod palette {
    use eframe::egui::Color32;
    pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0d, 0x10);
    pub const CARD: Color32 = Color32::from_rgb(0x14, 0x17, 0x1c);
    pub const CARD_2: Color32 = Color32::from_rgb(0x19, 0x1d, 0x23);
    pub const HOVER: Color32 = Color32::from_rgb(0x22, 0x27, 0x31);
    pub const INSET: Color32 = Color32::from_rgb(0x0c, 0x0e, 0x12);
    pub const LINE: Color32 = Color32::from_rgb(0x23, 0x27, 0x2f);
    pub const FG: Color32 = Color32::from_rgb(0xe8, 0xea, 0xed);
    pub const MUTED: Color32 = Color32::from_rgb(0x8b, 0x93, 0xa1);
    pub const DIM: Color32 = Color32::from_rgb(0x5b, 0x62, 0x70);
    pub const ACCENT: Color32 = Color32::from_rgb(0x8b, 0x7c, 0xff);
    pub const OK: Color32 = Color32::from_rgb(0x3e, 0xcf, 0x8e);
    pub const WARN: Color32 = Color32::from_rgb(0xf5, 0xa6, 0x23);
    pub const BAD: Color32 = Color32::from_rgb(0xff, 0x5c, 0x5c);
}
use palette::*;

/// Gap between bento cards and card inner padding.
const GAP: f32 = 12.0;
const PAD: i8 = 16;
/// Below this width per card, a bento row stacks its cards vertically.
const MIN_CARD_WIDTH: f32 = 330.0;
/// Same for small stat tiles, which stay side by side much longer.
const MIN_TILE_WIDTH: f32 = 170.0;

/// Format of the saved settings; older files are upgraded by [`Settings::migrate`].
const SETTINGS_VERSION: u32 = 3;

/// Persisted user settings (restored at next launch).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Format of the file (0 = saved before the field existed).
    #[serde(default)]
    version: u32,
    server: String,
    name: String,
    /// Audio host ("ASIO", "WASAPI", ...); `None` = automatic (ASIO when available).
    host: Option<String>,
    /// `None` = system default device.
    input_device: Option<String>,
    output_device: Option<String>,
    input_channel: usize,
    /// Second channel (stereo pair right side, or track 2).
    input_channel_2: usize,
    /// Mono, stereo pair or two separate tracks.
    input_mode: InputMode,
    /// "Mixer" in the Channels menu: mix several inputs here before sending (interfaces
    /// with more than 2 inputs); the result is sent in `input_mode` ("Send as").
    mixer: bool,
    /// Before v3: the Input mixer card was folded (now in `layout`). Read, never written.
    #[serde(skip_serializing)]
    mixer_collapsed: bool,
    /// Place of each card in the window, and the folded ones.
    layout: CardLayout,
    mixer_strips: [MixerStrip; MIXER_STRIPS],
    /// Instrument of each mixer strip (`Instrument::key`): a label for the musician
    /// only, the server shows the track instruments (`instruments`).
    strip_instruments: [String; MIXER_STRIPS],
    /// Device buffer in frames, 0 = driver default.
    buffer: u32,
    jitter_frames: u32,
    /// Grow the jitter buffer after underruns, shrink back to `jitter_frames` when stable.
    auto_jitter: bool,
    /// Input gain of tracks 1 and 2 (dB): the GAIN knobs of the server's console.
    input_gain_db: [f32; 2],
    monitor_gain: f32,
    /// Headphones level (linear).
    output_gain: f32,
    self_monitor: bool,
    /// Latency-compensated local metronome click, and its fine tuning (ms).
    local_click: bool,
    click_offset_ms: f32,
    /// Receive the band's mix in stereo (else its mono fold-down, half the download).
    stereo_mix: bool,
    /// Instrument of tracks 1 and 2 (`Instrument::key`, "" = not set), shown on the
    /// server console.
    instruments: [String; 2],
    /// Tuner: strings tuned one semitone lower (E flat tuning).
    tuner_half_step_down: bool,
    /// Tuner: the bass has 5 strings (low B).
    tuner_five_string_bass: bool,
}

impl Settings {
    /// Upgrades settings saved by an older client.
    fn migrate(mut self) -> Self {
        if self.version < 2 {
            // v2: the latency-compensated click is on by default, and frames are
            // 64 samples (1.33 ms): a fixed jitter buffer keeps its duration.
            self.local_click = true;
            if !self.auto_jitter {
                self.jitter_frames = (self.jitter_frames * 2).min(MAX_JITTER_FRAMES);
            }
        }
        if self.version < 3 {
            // v3: every card folds, the mixer's fold moved into the layout.
            self.layout.set_collapsed(Card::Mixer, self.mixer_collapsed);
        }
        self.layout = std::mem::take(&mut self.layout).sanitized();
        self.version = SETTINGS_VERSION;
        self
    }

    fn instruments(&self) -> [Instrument; 2] {
        [0, 1].map(|t| Instrument::from_key(&self.instruments[t]).unwrap_or_default())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            server: format!("127.0.0.1:{DEFAULT_AUDIO_PORT}"),
            name: "musician".into(),
            host: None,
            input_device: None,
            output_device: None,
            input_channel: 0,
            input_channel_2: 1,
            input_mode: InputMode::Mono,
            mixer: false,
            mixer_collapsed: false,
            layout: CardLayout::default(),
            mixer_strips: [MixerStrip::default(); MIXER_STRIPS],
            strip_instruments: Default::default(),
            buffer: 128,
            jitter_frames: 2,
            auto_jitter: true,
            input_gain_db: [0.0; 2],
            monitor_gain: 0.0,
            output_gain: 1.0,
            self_monitor: false,
            local_click: true,
            click_offset_ms: 0.0,
            stereo_mix: true,
            instruments: Default::default(),
            tuner_half_step_down: false,
            tuner_five_string_bass: false,
        }
    }
}

/// Window size and place before it grew for the mixer, to go back to them.
struct WindowRestore {
    /// Inner size and outer position before growing.
    size: egui::Vec2,
    position: egui::Pos2,
    /// Inner size after growing: if the window no longer has it, the user resized it.
    grown: egui::Vec2,
    /// Where the window was moved to keep it on screen, if it was.
    moved_to: Option<egui::Pos2>,
}

/// Frames to wait for the window's geometry before giving up on fitting it.
const FIT_ATTEMPTS: u8 = 10;

/// The window's geometry, from the viewport info.
#[derive(Clone, Copy)]
struct WindowGeometry {
    inner: egui::Rect,
    outer: egui::Rect,
    /// Size of the window's current monitor. egui gives no origin for it.
    monitor: egui::Vec2,
}

impl WindowGeometry {
    /// `None` when the platform does not tell: on the first frames, while minimized,
    /// and always on Wayland (where a window cannot know its position).
    fn read(ctx: &egui::Context) -> Option<Self> {
        let (inner, outer, monitor) = ctx.input(|i| {
            let v = i.viewport();
            (v.inner_rect, v.outer_rect, v.monitor_size)
        });
        Some(Self {
            inner: inner?,
            outer: outer?,
            monitor: monitor?,
        })
    }

    /// Title bar and borders.
    fn frame(&self) -> egui::Vec2 {
        self.outer.size() - self.inner.size()
    }

    /// Largest inner size that fits the monitor, with the taskbar kept clear.
    fn max_inner(&self) -> egui::Vec2 {
        self.monitor - vec2(0.0, TASKBAR) - self.frame()
    }

    /// Where to move the window so that it ends above the taskbar with an inner
    /// `size`, if it would go past it. Vertical only, and only while its top is within
    /// the monitor's height: the window's position is in desktop coordinates but egui
    /// gives the monitor's size, not its origin. Monitors side by side share their top
    /// edge in usual setups, so moving up stays on the same monitor; moving sideways
    /// could throw the window onto the neighbour (a 2560 px screen right of a 1920 px
    /// one), so the window is never moved sideways.
    fn keep_bottom_on_screen(&self, size: egui::Vec2) -> Option<egui::Pos2> {
        let top = self.outer.top();
        if top < 0.0 || top >= self.monitor.y {
            return None;
        }
        let limit = self.monitor.y - TASKBAR;
        let bottom = top + size.y + self.frame().y;
        (bottom > limit).then(|| {
            egui::pos2(
                self.outer.left(),
                (limit - size.y - self.frame().y).max(0.0),
            )
        })
    }
}

enum State {
    Idle,
    Connecting(Receiver<Result<Connection>>),
    Connected(Box<Session>),
}

/// Latency diagnosis running on a helper thread, or its outcome.
enum Diagnosis {
    Running {
        rx: Receiver<Result<LatencyReport>>,
        started: Instant,
    },
    Done(Box<Analysis>),
    Failed(String),
}

/// Troubleshooting archive being written on a helper thread, or its outcome.
enum ReportState {
    Writing(Receiver<Result<PathBuf>>),
    Done(PathBuf),
    Failed(String),
}

pub struct ClientApp {
    settings: Settings,
    /// Never persisted: typed at each launch.
    password: String,
    /// The password field shows its text (eye button).
    show_password: bool,
    hosts: Vec<String>,
    preferred_host: String,
    devices: DeviceList,
    controls: Arc<AudioControls>,
    test_tone: bool,
    state: State,
    error: Option<String>,
    input_meter: f32,
    input_meter_2: f32,
    output_meter: f32,
    mixer_meters: [f32; MIXER_STRIPS],
    /// Peak hold of each mixer strip's meter: level and when it was reached.
    mixer_holds: [(f32, Instant); MIXER_STRIPS],
    /// The mixer was shown at the last window fit: the window grows when it appears
    /// and goes back to its size when it disappears.
    mixer_shown: bool,
    /// The window was fitted to the page once at launch.
    fitted_at_launch: bool,
    /// Frames the window geometry has been unknown while a fit is pending.
    fit_attempts: u8,
    /// Page size at the last frame: the window follows the page when it grows.
    last_content: egui::Vec2,
    /// How to undo the last growth for the mixer.
    window_restore: Option<WindowRestore>,
    diagnosis: Option<Diagnosis>,
    /// The tuner window, while open (only while connected).
    tuner: Option<OpenTuner>,
    /// Per-second dropouts and traffic of the current session.
    history: History,
    report: Option<ReportState>,
    /// The previous run did not end normally: offer a troubleshooting archive.
    previous_crashed: bool,
    /// Card being dragged by its grip.
    drag: Option<Card>,
    /// Where the dragged card can land, from the last drawn page.
    drop_slots: Vec<DropSlot>,
    /// Server and user came from an `epicjam://` link (until the first connection).
    invited: bool,
}

/// Window icon size (the window manager scales it down for the title bar).
const ICON_SIZE: u32 = 64;

/// Opens the window and blocks until it is closed. previous_crashed: the last run
/// did not end normally (see support::init_logging). invite: server and user from an
/// `epicjam://` link, filled in over the saved ones.
pub fn run(previous_crashed: bool, invite: Option<Invite>) -> Result<()> {
    crate::launcher::register_in_background();
    let icon = egui::IconData {
        rgba: crate::icon::rgba(ICON_SIZE),
        width: ICON_SIZE,
        height: ICON_SIZE,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EpicJam")
            .with_app_id("epicjam")
            .with_icon(icon)
            .with_inner_size([880.0, 720.0])
            .with_min_inner_size([420.0, 480.0]),
        // Only user settings are persisted, not window geometry: a saved minimized or
        // off-screen position would make the window reopen invisibly.
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        // Storage name (settings file location). eframe still *loads* window geometry
        // saved by older builds, so this name must never have stored any.
        "epicjam-client",
        options,
        Box::new(move |cc| Ok(Box::new(ClientApp::new(cc, previous_crashed, invite)))),
    )
    .map_err(|e| anyhow!("GUI error: {e}"))
}

/// Dark bento theme applied to every egui widget.
fn apply_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.extreme_bg_color = INSET;
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, FG);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, FG);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        let radius = CornerRadius::same(8);
        for (w, fill) in [
            (&mut v.widgets.inactive, CARD_2),
            (&mut v.widgets.hovered, HOVER),
            (&mut v.widgets.active, HOVER),
            (&mut v.widgets.open, HOVER),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, LINE);
            w.corner_radius = radius;
            w.fg_stroke = Stroke::new(1.0, FG);
        }
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x34, 0x3a, 0x45));
        v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.slider_width = 170.0;
    });
}

impl ClientApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        previous_crashed: bool,
        invite: Option<Invite>,
    ) -> Self {
        apply_style(&cc.egui_ctx);
        pictures::install(&cc.egui_ctx);
        let mut settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value::<Settings>(s, eframe::APP_KEY))
            .map(Settings::migrate)
            .unwrap_or_default();
        let invited = invite.is_some();
        if let Some(invite) = invite {
            tracing::info!(server = %invite.server, "server filled in from an epicjam:// link");
            settings.server = invite.server;
            if let Some(user) = invite.user {
                settings.name = user;
            }
        }
        let controls = Arc::new(AudioControls::new(
            settings.input_gain_db,
            settings.monitor_gain,
            false,
        ));
        controls.set_output_gain(settings.output_gain);
        let mut app = Self {
            settings,
            password: String::new(),
            show_password: false,
            hosts: audio::host_names(),
            preferred_host: audio::preferred_host(),
            devices: DeviceList::default(),
            controls,
            test_tone: false,
            state: State::Idle,
            error: None,
            input_meter: 0.0,
            input_meter_2: 0.0,
            output_meter: 0.0,
            mixer_meters: [0.0; MIXER_STRIPS],
            mixer_holds: [(0.0, Instant::now()); MIXER_STRIPS],
            mixer_shown: false,
            fitted_at_launch: false,
            fit_attempts: 0,
            last_content: egui::Vec2::ZERO,
            window_restore: None,
            diagnosis: None,
            tuner: None,
            history: History::default(),
            report: None,
            previous_crashed,
            drag: None,
            drop_slots: Vec::new(),
            invited,
        };
        app.refresh_devices();
        app
    }

    /// Starts a latency diagnosis on a helper thread (the session keeps playing).
    fn start_diagnosis(&mut self, ctx: &egui::Context) {
        let Some(session) = self.session() else {
            return;
        };
        let handle = match session.diag_handle() {
            Ok(h) => h,
            Err(e) => {
                self.diagnosis = Some(Diagnosis::Failed(format!("{e:#}")));
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::diag::run(handle));
            ctx.request_repaint();
        });
        self.diagnosis = Some(Diagnosis::Running {
            rx,
            started: Instant::now(),
        });
    }

    /// Writes a troubleshooting archive on a helper thread: what the window knows
    /// (settings, audio setup, session, diagnosis) plus the machine and the logs.
    fn start_report(&mut self, ctx: &egui::Context) {
        if matches!(self.report, Some(ReportState::Writing(_))) {
            return;
        }
        let sections = self.report_sections();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::support::write_report(&sections, None));
            ctx.request_repaint();
        });
        self.report = Some(ReportState::Writing(rx));
    }

    fn poll_report(&mut self) {
        let Some(ReportState::Writing(rx)) = &self.report else {
            return;
        };
        self.report = match rx.try_recv() {
            Ok(Ok(path)) => Some(ReportState::Done(path)),
            Ok(Err(e)) => Some(ReportState::Failed(format!("{e:#}"))),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Some(ReportState::Failed("aborted".into())),
        };
    }

    /// Text parts of a troubleshooting archive. Cheap: no driver is opened (a running
    /// ASIO driver must not be disturbed), the device list is the one shown.
    fn report_sections(&self) -> Vec<(&'static str, String)> {
        let mut audio = format!(
            "hosts: {}\npreferred: {}\nused: {}\n\n{}",
            self.hosts.join(", "),
            self.preferred_host,
            self.effective_host(),
            self.devices.describe()
        );
        let (block_in, block_out) = self.controls.device_blocks();
        let (lat_in, lat_out) = self.controls.device_latencies();
        audio += &format!(
            "\ndevice blocks: in {block_in} / out {block_out} samples\n\
             driver latency: in {lat_in} / out {lat_out} us\n"
        );
        let mut sections = vec![
            ("settings.txt", format!("{:#?}\n", self.settings)),
            ("audio.txt", audio),
        ];
        if let Some(session) = self.session() {
            let mut text = format!("{:#?}\n", session.status());
            if let Some(info) = session.stream_info() {
                text += &format!("\n{info:#?}\n");
            }
            text += &format!(
                "\ndropouts per second (last {} s, oldest first):\n{:?}\n",
                SPAN_S,
                self.history.per_second()
            );
            sections.push(("session.txt", text));
        }
        if let Some(Diagnosis::Done(a)) = &self.diagnosis {
            sections.push(("diagnosis.txt", format!("{a:#?}\n")));
        }
        if let Some(e) = &self.error {
            sections.push(("last-error.txt", format!("{e}\n")));
        }
        sections
    }

    fn poll_diagnosis(&mut self) {
        let Some(Diagnosis::Running { rx, .. }) = &self.diagnosis else {
            return;
        };
        self.diagnosis = match rx.try_recv() {
            Ok(Ok(report)) => Some(Diagnosis::Done(Box::new(report.analyze()))),
            Ok(Err(e)) => Some(Diagnosis::Failed(format!("{e:#}"))),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Some(Diagnosis::Failed("diagnosis aborted".into())),
        };
    }

    /// Host actually used: the user's choice, or ASIO/platform default when automatic.
    fn effective_host(&self) -> String {
        self.settings
            .host
            .clone()
            .unwrap_or_else(|| self.preferred_host.clone())
    }

    fn refresh_devices(&mut self) {
        match audio::enumerate_devices(Some(&self.effective_host())) {
            Ok(list) => {
                // Forget selections that do not exist on this host anymore.
                let keep = |sel: &mut Option<String>, list: &[DeviceInfo]| {
                    if sel
                        .as_ref()
                        .is_some_and(|n| !list.iter().any(|d| &d.name == n))
                    {
                        *sel = None;
                    }
                };
                keep(&mut self.settings.input_device, &list.inputs);
                keep(&mut self.settings.output_device, &list.outputs);
                self.devices = list;
            }
            Err(e) => self.error = Some(format!("Cannot list audio devices: {e}")),
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        self.error = None;
        self.invited = false;
        let (tx, rx) = mpsc::channel();
        let server = self.settings.server.trim().to_owned();
        let name = self.settings.name.trim().to_owned();
        let password = self.password.clone();
        let mut flags = 0;
        if self.settings.self_monitor {
            flags |= FLAG_SELF_MONITOR;
        }
        if self.settings.input_mode == InputMode::Split {
            flags |= FLAG_SPLIT_TRACKS;
        }
        if !self.settings.stereo_mix {
            flags |= FLAG_MONO_MIX;
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Connection::connect(
                &server,
                &name,
                &password,
                flags,
                CONNECT_TIMEOUT,
            ));
            ctx.request_repaint();
        });
        self.state = State::Connecting(rx);
    }

    /// Advances the connection state machine (called every frame).
    fn poll_connection(&mut self) {
        if let Some(e) = self.session().and_then(|s| s.status().audio_error) {
            // Dropping the session closes the driver cleanly (no streaming after a reset
            // request, which crashes some ASIO drivers).
            tracing::error!("{e}: closing the session");
            self.state = State::Idle;
            self.error = Some(format!("{e}. Session closed: connect again."));
            return;
        }
        if let Some(why) = self.session().and_then(|s| s.status().closed) {
            tracing::warn!("{why}: session closed");
            self.state = State::Idle;
            self.error = Some(format!("{why}. Session closed."));
            return;
        }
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
                self.settings.auto_jitter,
            )
        }) {
            Ok(session) => {
                session.set_local_click(self.settings.local_click, self.settings.click_offset_ms);
                session.set_mono_mix(!self.settings.stereo_mix);
                session.set_instruments(self.settings.instruments());
                self.history = History::default();
                State::Connected(Box::new(session))
            }
            Err(e) => {
                tracing::error!("cannot start the session: {e:#}");
                self.error = Some(format!("{e:#}"));
                State::Idle
            }
        };
    }

    fn audio_options(&self) -> AudioOptions {
        AudioOptions {
            host: Some(self.effective_host()),
            input_device: self.settings.input_device.clone(),
            output_device: self.settings.output_device.clone(),
            input_channel: self.settings.input_channel,
            input_channel_2: self.settings.input_channel_2,
            input_mode: self.settings.input_mode,
            // Strip i is input i.
            mixer: (0..self.mixer_strip_count()).collect(),
            buffer_frames: (self.settings.buffer > 0).then_some(self.settings.buffer),
        }
    }

    fn selected_input(&self) -> Option<&DeviceInfo> {
        match &self.settings.input_device {
            Some(name) => self.devices.inputs.iter().find(|d| &d.name == name),
            None => self.devices.inputs.first(),
        }
    }

    /// Input channels of the selected device (2 when unknown).
    fn input_channels(&self) -> usize {
        self.selected_input().map_or(2, |d| d.channels.max(1)) as usize
    }

    /// Strips of the input mixer: one per input, at most [`MIXER_STRIPS`]; 0 when the
    /// mixer is off.
    fn mixer_strip_count(&self) -> usize {
        mixer_strips_for(self.settings.mixer, self.input_channels())
    }

    fn update_meters(&mut self) {
        self.input_meter = (self.input_meter * METER_DECAY).max(self.controls.take_input_peak());
        self.input_meter_2 =
            (self.input_meter_2 * METER_DECAY).max(self.controls.take_input_peak_2());
        self.output_meter = (self.output_meter * METER_DECAY).max(self.controls.take_output_peak());
        let now = Instant::now();
        for (i, (m, hold)) in self
            .mixer_meters
            .iter_mut()
            .zip(&mut self.mixer_holds)
            .enumerate()
        {
            let peak = self.controls.take_mixer_peak(i);
            *m = (*m * METER_DECAY).max(peak);
            if peak >= hold.0 || now.duration_since(hold.1) > PEAK_HOLD {
                *hold = (peak, now);
            }
        }
        // Mixer levels are applied live: a few atomic stores per redraw.
        let strips = &self.settings.mixer_strips[..self.mixer_strip_count()];
        self.controls
            .set_mixer(&audio::mixer_coefficients(strips, self.settings.input_mode));
        // The gains may be set remotely (console GAIN knob, soundcheck): show and save
        // what is actually applied.
        for t in 0..2 {
            self.settings.input_gain_db[t] = self.controls.input_gain_db(t);
        }
    }

    /// Soundcheck news from the server: running (play now), then the results.
    fn soundcheck_card(&self, ui: &mut Ui, info: &SoundcheckInfo) {
        let running = info.phase == SOUNDCHECK_RUNNING;
        for (i, line) in crate::session::soundcheck_text(info).iter().enumerate() {
            let warn = line.contains("·") || line.contains("no signal");
            let color = if running || warn { WARN } else { OK };
            let size = if running && i == 0 { 18.0 } else { 14.0 };
            ui.label(RichText::new(line).color(color).size(size));
        }
    }

    fn session(&self) -> Option<&Session> {
        match &self.state {
            State::Connected(s) => Some(s),
            _ => None,
        }
    }

    // ---------- Cards ----------

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Epic").size(22.0).strong().color(FG));
            ui.add_space(-8.0);
            ui.label(RichText::new("Jam").size(22.0).strong().color(ACCENT));
            ui.add_space(8.0);
            let (text, color) = match self.state {
                State::Idle => ("offline", DIM),
                State::Connecting(_) => ("connecting", WARN),
                State::Connected(_) => ("live", OK),
            };
            pill(ui, text, color);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.settings.layout != CardLayout::default()
                    && ui
                        .small_button("Reset layout")
                        .on_hover_text("Put every card back in its place and unfold them all.")
                        .clicked()
                {
                    self.settings.layout = CardLayout::default();
                }
                let host = self.effective_host();
                let auto = if self.settings.host.is_none() {
                    " (auto)"
                } else {
                    ""
                };
                ui.label(
                    RichText::new(format!("{host}{auto} · {} kHz network", SAMPLE_RATE / 1000))
                        .color(MUTED)
                        .size(12.0),
                );
                ui.label(
                    RichText::new(format!(
                        "v{} · id {}",
                        crate::build_info::VERSION,
                        crate::build_info::fingerprint()
                    ))
                    .color(DIM)
                    .size(12.0)
                    .monospace(),
                )
                .on_hover_text(format!(
                    "EpicJam client {}\nCompare the id with the one shown under the download \
                     on the server's \"Join the jam\" page.",
                    crate::build_info::summary()
                ));
            });
        });
        ui.add_space(GAP);
    }

    fn session_card(&mut self, ui: &mut Ui) {
        let idle = matches!(self.state, State::Idle);
        let mut submit = false;
        ui.add_enabled_ui(idle, |ui| {
            egui::Grid::new("session")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Server").color(MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.server)
                            .hint_text(format!("host or host:{DEFAULT_AUDIO_PORT}"))
                            .desired_width(f32::INFINITY),
                    );
                    ui.end_row();
                    ui.label(RichText::new("User").color(MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.name)
                            .desired_width(f32::INFINITY),
                    );
                    ui.end_row();
                    ui.label(RichText::new("Password").color(MUTED));
                    let pw = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let pw = ui.add(
                                egui::TextEdit::singleline(&mut self.password)
                                    .password(!self.show_password)
                                    .desired_width((ui.available_width() - 34.0).max(60.0)),
                            );
                            if eye_button(ui, self.show_password).clicked() {
                                self.show_password = !self.show_password;
                            }
                            pw
                        })
                        .inner;
                    // Enter in the password field connects.
                    if pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit = true;
                    }
                    ui.end_row();
                });
            ui.checkbox(
                &mut self.settings.self_monitor,
                "Hear myself through the server (delayed, for tests)",
            )
            .on_hover_text(
                "The server adds your own signal to the mix it sends you: you hear \
                 yourself after the whole round trip (network and buffers), as the band \
                 hears you. Handy to check your sound and the delay, not to play: for \
                 that, use Local monitor (no delay) or your interface's direct \
                 monitoring. The S button of your strip in the server's console turns \
                 it on or off while playing.",
            );
        });
        ui.add_space(4.0);
        if self.invited {
            // A link can come from any web page: the musician checks where they connect.
            ui.label(
                RichText::new(
                    "Server and user filled in from the control room's link: check the \
                     address, type your password, then Connect.",
                )
                .size(12.0)
                .color(WARN),
            );
        }
        let ctx = ui.ctx().clone();
        match &self.state {
            State::Idle => {
                if accent_button(ui, "Connect").clicked() || submit {
                    self.connect(&ctx);
                }
            }
            State::Connecting(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Connecting...").color(MUTED));
                    if ui.button("Cancel").clicked() {
                        self.state = State::Idle;
                    }
                });
            }
            State::Connected(session) => {
                let s = session.status();
                let running = matches!(self.diagnosis, Some(Diagnosis::Running { .. }));
                let mut diagnose = false;
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([140.0, 32.0], egui::Button::new("Disconnect"))
                        .clicked()
                    {
                        self.state = State::Idle;
                    }
                    diagnose = ui
                        .add_enabled(
                            !running,
                            egui::Button::new("Diagnose latency").min_size(vec2(140.0, 32.0)),
                        )
                        .on_hover_text(
                            "Measures for a few seconds where the latency comes from: sound \
                             card, your Ethernet/Wi-Fi link, internet, server.",
                        )
                        .clicked();
                });
                if diagnose {
                    self.start_diagnosis(&ctx);
                }
                ui.label(
                    RichText::new(format!(
                        "Connected as {} · session #{}",
                        self.settings.name.trim(),
                        s.client_id
                    ))
                    .size(12.0)
                    .color(MUTED),
                )
                .on_hover_text(
                    "Session number given by the server to this connection: your strip \
                     in the server's console and its logs show the same number.",
                );
                let [up, down] = self.history.rates_bps();
                ui.label(
                    RichText::new(format!(
                        "sent {} ({}) · received {} ({})",
                        format_bytes(s.tx_bytes),
                        format_rate(up),
                        format_bytes(s.rx_bytes),
                        format_rate(down)
                    ))
                    .size(12.0)
                    .color(MUTED),
                )
                .on_hover_text(format!(
                    "Audio data since you connected, and its rate over the last second \
                     ({} packets sent, {} received).\nSilence frames: {:.0} % sent, \
                     {:.0} % received. While nobody plays (200 ms below -70 dBFS), a \
                     packet carries no sound, just a few bytes; the first note goes \
                     out at once (no added latency).",
                    s.tx_packets,
                    s.rx_packets,
                    percent(s.tx_silent, s.tx_packets),
                    percent(s.rx_silent, s.rx_packets)
                ));
            }
        }
        if let Some(err) = &self.error {
            ui.add_space(4.0);
            ui.label(RichText::new(err).color(BAD));
        }
    }

    fn audio_card(&mut self, ui: &mut Ui) {
        let idle = matches!(self.state, State::Idle);
        let mut host_changed = false;
        // Sizes the input driver accepted when the list was made (ASIO drivers often
        // accept only the one of their control panel).
        let accepted = self.selected_input().and_then(|d| d.buffer_range);
        ui.add_enabled_ui(idle, |ui| {
            egui::Grid::new("devices")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Driver").color(MUTED));
                    let auto = format!("Auto ({})", self.preferred_host);
                    let shown = self.settings.host.clone().unwrap_or(auto.clone());
                    egui::ComboBox::from_id_salt("host")
                        .width(220.0)
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            host_changed |= ui
                                .selectable_value(&mut self.settings.host, None, auto)
                                .changed();
                            for h in &self.hosts {
                                host_changed |= ui
                                    .selectable_value(&mut self.settings.host, Some(h.clone()), h)
                                    .changed();
                            }
                        })
                        .response
                        .on_hover_text(
                            "ASIO = audio interface driver, lowest latency (Windows). \
                             WASAPI shared mode works with any device but uses 10 ms blocks.",
                        );
                    ui.end_row();

                    ui.label(RichText::new("Input").color(MUTED));
                    device_combo(
                        ui,
                        "input",
                        &mut self.settings.input_device,
                        &self.devices.inputs,
                    );
                    ui.end_row();

                    ui.label(RichText::new("Channels").color(MUTED));
                    let channels = self.input_channels();
                    self.channel_row(ui, channels);
                    ui.end_row();

                    ui.label(RichText::new("Output").color(MUTED));
                    if audio::is_single_driver_host(&self.effective_host()) {
                        ui.label(RichText::new("Same ASIO driver as input").color(DIM));
                    } else {
                        device_combo(
                            ui,
                            "output",
                            &mut self.settings.output_device,
                            &self.devices.outputs,
                        );
                    }
                    ui.end_row();

                    ui.label(RichText::new("Buffer").color(MUTED));
                    egui::ComboBox::from_id_salt("buffer")
                        .width(220.0)
                        .selected_text(buffer_label(self.settings.buffer))
                        .show_ui(ui, |ui| {
                            for b in BUFFER_CHOICES {
                                let refused = b != 0
                                    && accepted.is_some_and(|(lo, hi)| !(lo..=hi).contains(&b));
                                let text = if refused {
                                    format!("{} · not accepted now", buffer_label(b))
                                } else {
                                    buffer_label(b)
                                };
                                ui.selectable_value(&mut self.settings.buffer, b, text);
                            }
                        })
                        .response
                        .on_hover_text(match accepted {
                            Some((lo, hi)) => format!(
                                "Smaller = less latency, more risk of crackles. The driver \
                                 accepted {lo} to {hi} samples when the devices were listed \
                                 (an ASIO driver may accept only the size set in its control \
                                 panel). Another size is brought into that range."
                            ),
                            None => "Smaller = less latency, more risk of crackles.".into(),
                        });
                    ui.end_row();
                });
            if ui.button("Refresh devices").clicked() {
                self.refresh_devices();
            }
        });
        if host_changed {
            self.refresh_devices();
        }
        if let Some(info) = self.session().and_then(Session::stream_info) {
            ui.add_space(4.0);
            let rates = if info.input_rate == info.output_rate {
                format!("{:.1} kHz", info.input_rate as f64 / 1000.0)
            } else {
                format!(
                    "in {:.1} / out {:.1} kHz",
                    info.input_rate as f64 / 1000.0,
                    info.output_rate as f64 / 1000.0
                )
            };
            let (text, color) = if info.resampling() {
                (
                    format!("{} · {rates}, resampled to 48 kHz", info.host),
                    WARN,
                )
            } else {
                (format!("{} · {rates} native", info.host), OK)
            };
            ui.label(RichText::new(text).color(color).size(12.0));
            if let Some(note) = info.buffer_note() {
                ui.label(RichText::new(note).color(WARN).size(12.0));
            }
        }
    }

    /// Input mode and the channel(s) it uses, for a device with `channels` inputs.
    /// "Mixer" is offered whatever the number of inputs.
    fn channel_row(&mut self, ui: &mut Ui, channels: usize) {
        let mixer = self.mixer_strip_count() > 0;
        let s = &mut self.settings;
        // The mixer can still send one input as stereo (panned) or 2 tracks.
        if channels < 2 && !mixer {
            s.input_mode = InputMode::Mono;
        }
        s.input_channel = s.input_channel.min(channels - 1);
        s.input_channel_2 = s.input_channel_2.min(channels - 1);
        ui.horizontal(|ui| {
            {
                let shown = if mixer {
                    MIXER_LABEL
                } else {
                    input_mode_label(s.input_mode)
                };
                egui::ComboBox::from_id_salt("input-mode")
                    .width(130.0)
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for m in [InputMode::Mono, InputMode::Stereo, InputMode::Split] {
                            let on = !mixer && s.input_mode == m;
                            let possible = channels >= 2 || m == InputMode::Mono;
                            let item = ui.add_enabled(
                                possible,
                                egui::Button::selectable(on, input_mode_label(m)),
                            );
                            if item.clicked() {
                                s.input_mode = m;
                                s.mixer = false;
                            }
                        }
                        // The mixer keeps the last mode as its "Send as" format.
                        if ui.selectable_label(mixer, MIXER_LABEL).clicked() {
                            s.mixer = true;
                        }
                    })
                    .response
                    .on_hover_text(
                        "Mono: one channel. Stereo: two channels as one stereo source \
                         (keyboards, stereo effects). 2 tracks: two channels sent as \
                         separate tracks (e.g. voice + guitar), each with its own fader \
                         on the server. Stereo and 2 tracks double your upload.\n\
                         Mixer: mix inputs 1 to 8 here, one strip each (faders, pan, mute, \
                         meter) and send the result in mono, stereo or 2 tracks. No added \
                         latency, no extra upload.",
                    );
            }
            if mixer {
                ui.label(RichText::new("see Input mixer").color(DIM));
                return;
            }
            let (first, second) = match s.input_mode {
                InputMode::Mono => ("", ""),
                InputMode::Stereo => ("L", "R"),
                InputMode::Split => ("1", "2"),
            };
            channel_value(ui, first, &mut s.input_channel, channels);
            if s.input_mode.two_channels() {
                if s.input_channel_2 == s.input_channel {
                    s.input_channel_2 = (s.input_channel + 1) % channels;
                }
                channel_value(ui, second, &mut s.input_channel_2, channels);
            }
        });
    }

    fn levels_card(&mut self, ui: &mut Ui) {
        ui.spacing_mut().slider_width = (ui.available_width() - 240.0).clamp(80.0, 220.0);
        egui::Grid::new("mix")
            .num_columns(2)
            .spacing([12.0, 10.0])
            .show(ui, |ui| {
                let two = self.settings.input_mode == InputMode::Split;
                let mixer = self.mixer_strip_count() > 0;
                self.instrument_rows(ui, two);
                if !mixer {
                    self.tuner_row(ui, two);
                }
                for t in 0..if two { 2 } else { 1 } {
                    // With the input mixer this gain is its master fader (per track).
                    let name = match (two, mixer) {
                        (true, _) => format!("Gain track {}", t + 1),
                        (false, true) => "Master gain".to_owned(),
                        (false, false) => "Input gain".to_owned(),
                    };
                    ui.label(RichText::new(name).color(MUTED));
                    if ui
                        .add(
                            egui::Slider::new(
                                &mut self.settings.input_gain_db[t],
                                MIN_GAIN_DB..=MAX_GAIN_DB,
                            )
                            .suffix(" dB")
                            .fixed_decimals(1)
                            .trailing_fill(true),
                        )
                        .on_hover_text(
                            "Level sent to the band. Also the GAIN knob of your strip in the \
                             server's console: an admin or a soundcheck may set it for you.",
                        )
                        .changed()
                    {
                        self.controls
                            .set_input_gain_db(t, self.settings.input_gain_db[t]);
                    }
                    ui.end_row();
                }

                match self.settings.input_mode {
                    InputMode::Mono => {
                        ui.label(RichText::new("Sent to band").color(MUTED));
                        meter(ui, self.input_meter);
                    }
                    mode => {
                        let (a, b) = if mode == InputMode::Split {
                            ("Track 1", "Track 2")
                        } else {
                            ("Sent left", "Sent right")
                        };
                        ui.label(RichText::new(a).color(MUTED));
                        meter(ui, self.input_meter);
                        ui.end_row();
                        ui.label(RichText::new(b).color(MUTED));
                        meter(ui, self.input_meter_2);
                    }
                }
                ui.end_row();

                ui.label(RichText::new("Local monitor").color(MUTED));
                if ui
                    .add(
                        egui::Slider::new(&mut self.settings.monitor_gain, 0.0..=1.5)
                            .trailing_fill(true),
                    )
                    .on_hover_text(
                        "Hear yourself locally without network delay. Prefer your \
                         interface's direct monitoring if it has one (0 here).",
                    )
                    .changed()
                {
                    self.controls.set_monitor_gain(self.settings.monitor_gain);
                }
                ui.end_row();

                ui.label(RichText::new("Output").color(MUTED));
                if ui
                    .add(
                        egui::Slider::new(&mut self.settings.output_gain, 0.0..=2.0)
                            .trailing_fill(true),
                    )
                    .on_hover_text("Headphones level: the band's mix and your local monitor.")
                    .changed()
                {
                    self.controls.set_output_gain(self.settings.output_gain);
                }
                ui.end_row();

                ui.label(RichText::new("Headphones").color(MUTED));
                meter(ui, self.output_meter);
                ui.end_row();

                ui.label(RichText::new("Return mix").color(MUTED));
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
                ui.end_row();

                ui.label(RichText::new("Jitter buffer").color(MUTED));
                let live = self.session().map(Session::status);
                ui.horizontal(|ui| {
                    let mut changed = toggle(ui, &mut self.settings.auto_jitter, "Auto")
                        .on_hover_text(
                            "Grows the buffer after a dropout, shrinks it back after 30 s \
                             without one. Off: a fixed size of your choice.",
                        )
                        .changed();
                    if self.settings.auto_jitter {
                        // The size is the buffer's decision: show it, do not offer to edit it.
                        let text = match &live {
                            Some(s) => format!(
                                "{} frames · {:.1} ms now",
                                s.jb_target,
                                s.jb_target_ms()
                            ),
                            None => "sized while playing".to_owned(),
                        };
                        ui.label(RichText::new(text).color(FG)).on_hover_text(format!(
                            "Current size chosen by the automatic mode (between {} and {} \
                             frames; 1 frame = {FRAME_DURATION_MS:.2} ms).",
                            self.settings.jitter_frames,
                            crate::session::AUTO_JITTER_MAX.max(self.settings.jitter_frames)
                        ));
                    } else {
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.settings.jitter_frames)
                                    .range(1..=MAX_JITTER_FRAMES)
                                    .suffix(" frames"),
                            )
                            .on_hover_text("Raise it if you hear clicks or dropouts.")
                            .changed();
                        ui.label(
                            RichText::new(format!(
                                "{:.1} ms",
                                self.settings.jitter_frames as f64 * FRAME_DURATION_MS
                            ))
                            .color(DIM),
                        );
                    }
                    if changed {
                        if let State::Connected(s) = &self.state {
                            s.set_jitter_target(
                                self.settings.jitter_frames,
                                self.settings.auto_jitter,
                            );
                        }
                    }
                });
                ui.end_row();

                ui.label(RichText::new("Test tone").color(MUTED));
                if toggle(ui, &mut self.test_tone, "440 Hz instead of input").changed() {
                    self.controls.set_test_tone(self.test_tone);
                }
                ui.end_row();

                ui.label(RichText::new("Local click").color(MUTED));
                self.local_click_row(ui);
                ui.end_row();
                // Its own row: next to the controls, a status that appears once
                // connected would widen the grid's column, and the whole page, past
                // the window.
                if let Some((text, color)) = self.local_click_status() {
                    ui.label("");
                    ui.label(RichText::new(text).color(color).size(12.0));
                    ui.end_row();
                }
            });
    }

    /// Input mixer: one strip per input of the interface, inputs 1 to [`MIXER_STRIPS`],
    /// mixed here into the channels sent. Levels are live.
    fn mixer_card(&mut self, ui: &mut Ui) {
        let count = self.mixer_strip_count();
        let channels = self.input_channels();
        let idle = matches!(self.state, State::Idle);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Send as").color(MUTED));
            // Fixed for the session, like the Channels choice (it changes the stream).
            ui.add_enabled_ui(idle, |ui| {
                egui::ComboBox::from_id_salt("mixer-send-as")
                    .width(110.0)
                    .selected_text(input_mode_label(self.settings.input_mode))
                    .show_ui(ui, |ui| {
                        for m in [InputMode::Mono, InputMode::Stereo, InputMode::Split] {
                            ui.selectable_value(
                                &mut self.settings.input_mode,
                                m,
                                input_mode_label(m),
                            );
                        }
                    })
                    .response
                    .on_hover_text(
                        "How your mix is sent to the band. Mono: one source. Stereo: one \
                         stereo source, each input placed with its pan. 2 tracks: two \
                         sources with their own strip on the server, each input sent to T1 \
                         or T2. Stereo and 2 tracks double your upload.",
                    );
            });
        });
        let mode = self.settings.input_mode;
        // More inputs than strips: say which ones are mixed.
        let which = if channels > count {
            format!("Inputs 1 to {count} of {channels}")
        } else {
            format!("All {count} inputs")
        };
        ui.label(
            RichText::new(format!(
                "{which} mixed here: no added latency, same upload as without the mixer. \
                 Master level and meters: Levels card. Double-click a fader or a pan to reset it."
            ))
            .size(12.0)
            .color(MUTED),
        );
        ui.add_space(4.0);
        // Strips share the card's width; they only scroll on a very narrow window.
        let width = strip_width(ui.available_width(), count);
        let connected = self.session().is_some();
        let tuned = self.tuner.as_ref().map(|t| t.input);
        let mut tune = None;
        egui::ScrollArea::horizontal()
            .id_salt("mixer-strips")
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = STRIP_GAP;
                    let strips = self.settings.mixer_strips[..count]
                        .iter_mut()
                        .zip(&mut self.settings.strip_instruments);
                    for (i, (strip, instrument)) in strips.enumerate() {
                        let level = (self.mixer_meters[i], self.mixer_holds[i].0);
                        let tuning = connected.then_some(tuned == Some(i));
                        if mixer_strip(ui, i, (strip, instrument), level, mode, width, tuning) {
                            tune = Some(i);
                        }
                    }
                });
            });
        if let Some(i) = tune {
            self.toggle_tuner(i, format!("Input {}", i + 1));
        }
    }

    /// What a folded card still says: the mixer keeps mixing while folded.
    fn folded_summary(&self, card: Card) -> Option<String> {
        if card != Card::Mixer {
            return None;
        }
        let count = self.mixer_strip_count();
        let muted = match self.settings.mixer_strips[..count]
            .iter()
            .filter(|s| s.mute)
            .count()
        {
            0 => String::new(),
            n => format!(" · {n} muted"),
        };
        let inputs = if count == 1 { "input" } else { "inputs" };
        Some(format!(
            "{count} {inputs} mixed, sent as {}{muted}. Still mixing: open it to see the faders.",
            input_mode_label(self.settings.input_mode)
        ))
    }

    /// At launch, and when the mixer appears (chosen in Channels, or unfolded), the window
    /// grows so that the whole page fits, within the screen; when the mixer disappears
    /// the window goes back to its previous size and place, when it is folded the window
    /// fits the page. `content` is the page's size. Returns true when it sent a size or
    /// position this frame.
    fn fit_window_to(&mut self, ctx: &egui::Context, content: egui::Vec2) -> bool {
        let shown = self.mixer_strip_count() > 0 && !self.settings.layout.is_collapsed(Card::Mixer);
        if self.fitted_at_launch && shown == self.mixer_shown {
            return false;
        }
        let Some(g) = WindowGeometry::read(ctx) else {
            // Unknown on the first frames: try again a few times. Never known on
            // Wayland (nor while minimized): then give up and keep the window as it
            // is, rather than repaint at every frame on the machine running the audio.
            self.fit_attempts += 1;
            if self.fit_attempts < FIT_ATTEMPTS {
                ctx.request_repaint();
                return false;
            }
            self.fit_attempts = 0;
            self.fitted_at_launch = true;
            self.mixer_shown = shown;
            self.window_restore = None;
            return false;
        };
        self.fit_attempts = 0;
        self.mixer_shown = shown;
        if !self.fitted_at_launch {
            // The default size cannot know the page's height (cards, mixer): fit it
            // once. Nothing to undo afterwards: this is the window's starting size.
            self.fitted_at_launch = true;
            let sent = self.grow_window(ctx, content, g);
            self.window_restore = None;
            sent
        } else if shown {
            self.grow_window(ctx, content, g)
        } else if self.settings.layout.is_collapsed(Card::Mixer) {
            self.shrink_to_folded(ctx, content, g)
        } else if let Some(r) = self.window_restore.take() {
            // Only if the user did not resize it meanwhile: their size wins.
            if (g.inner.size() - r.grown).length() >= 2.0 {
                return false;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(r.size));
            if r.moved_to.is_some_and(|p| (g.outer.min - p).length() < 2.0) {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(r.position));
            }
            true
        } else {
            false
        }
    }

    /// When the page grows (stat tiles once connected, a soundcheck or diagnosis card)
    /// and no longer fits, the window grows with it, within the screen. Only on growth
    /// of the page: a window the user made smaller stays as they made it. Not called
    /// in a frame where `fit_window_to` sent a size: the page's width does not include
    /// the strips (they scroll), so this would undo the width asked for them.
    fn follow_content(&mut self, ctx: &egui::Context, content: egui::Vec2) {
        let grew = content.x > self.last_content.x + 1.0 || content.y > self.last_content.y + 1.0;
        self.last_content = content;
        if !grew {
            return;
        }
        // Unknown geometry (Wayland, minimized): leave the window alone.
        let Some(g) = WindowGeometry::read(ctx) else {
            return;
        };
        // The page's margins (20 on each side), as in `grow_window`.
        let size = g
            .inner
            .size()
            .max((content + vec2(40.0, 40.0)).min(g.max_inner()));
        if size.x <= g.inner.width() + 4.0 && size.y <= g.inner.height() + 4.0 {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        if let Some(pos) = g.keep_bottom_on_screen(size) {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
        }
    }

    /// Mixer folded: the window fits the page's height (no empty space under it) and
    /// gets back the width it had before growing for the strips, unless the user
    /// resized it meanwhile. Unfolding grows it again. Returns true when it sent a
    /// size or position.
    fn shrink_to_folded(
        &mut self,
        ctx: &egui::Context,
        content: egui::Vec2,
        g: WindowGeometry,
    ) -> bool {
        let mut sent = false;
        let width = match self.window_restore.take() {
            Some(r) if (g.inner.size() - r.grown).length() < 2.0 => {
                // Moved up to fit the strips on screen: back where it was.
                if r.moved_to.is_some_and(|p| (g.outer.min - p).length() < 2.0) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(r.position));
                    sent = true;
                }
                r.size.x
            }
            _ => g.inner.width(),
        };
        let size = vec2(width, (content.y + 40.0).min(g.max_inner().y));
        if (size - g.inner.size()).length() > 2.0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            sent = true;
        }
        sent
    }

    /// Grows the window for the page and its mixer (never shrinks one the user
    /// enlarged) and remembers how to undo it. Returns true when it sent a size.
    fn grow_window(&mut self, ctx: &egui::Context, content: egui::Vec2, g: WindowGeometry) -> bool {
        // Big enough already: nothing to undo when the mixer goes.
        self.window_restore = None;
        // A folded mixer needs no width.
        let count = if self.settings.layout.is_collapsed(Card::Mixer) {
            0.0
        } else {
            self.mixer_strip_count() as f32
        };
        // Strips at full width, plus the card margins; twice that and the gap when the
        // mixer sits in one of the two columns. Then the window margins.
        let strips = count * STRIP_MAX_WIDTH + (count - 1.0).max(0.0) * STRIP_GAP;
        let card = strips + 2.0 * (PAD as f32 + 1.0);
        let page = if self.settings.layout.zone_of(Card::Mixer) == Some(Zone::Wide) {
            card
        } else {
            2.0 * card + GAP
        };
        let wanted = vec2(page + 2.0 * 20.0 + 12.0, content.y + 40.0);
        let size = g.inner.size().max(wanted.min(g.max_inner()));
        if size.x <= g.inner.width() + 1.0 && size.y <= g.inner.height() + 1.0 {
            return false;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        let moved_to = g.keep_bottom_on_screen(size);
        if let Some(pos) = moved_to {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
        }
        self.window_restore = Some(WindowRestore {
            size: g.inner.size(),
            position: g.outer.min,
            grown: size,
            moved_to,
        });
        true
    }

    /// Instrument of each track: a picture on the musician's strip in the server console.
    /// Live: sent with the next ping.
    fn instrument_rows(&mut self, ui: &mut Ui, two: bool) {
        let mut changed = false;
        let tracks = if two { 2 } else { 1 };
        for (t, key) in self.settings.instruments[..tracks].iter_mut().enumerate() {
            let name = if two {
                format!("Instrument {}", t + 1)
            } else {
                "Instrument".to_owned()
            };
            ui.label(RichText::new(name).color(MUTED));
            changed |= instrument_menu(
                ui,
                ("instrument", t),
                key,
                180.0,
                false,
                "Shown with this picture on your strip in the server's console.",
            );
            ui.end_row();
        }
        if changed {
            if let State::Connected(s) = &self.state {
                s.set_instruments(self.settings.instruments());
            }
        }
    }

    /// Tune button of each track that carries a guitar or a bass; with the input mixer
    /// they are on its strips instead.
    fn tuner_row(&mut self, ui: &mut Ui, two: bool) {
        ui.label(RichText::new("Tuner").color(MUTED));
        let connected = self.session().is_some();
        let instruments = self.settings.instruments();
        let tunable: Vec<usize> = (0..if two { 2 } else { 1 })
            .filter(|&t| tuner_panel::is_tunable(instruments[t]))
            .collect();
        let mut clicked = None;
        ui.horizontal(|ui| {
            for &t in &tunable {
                let text = if tunable.len() > 1 {
                    format!("Tune track {}", t + 1)
                } else {
                    "Tune".to_owned()
                };
                let on = self.tuner.as_ref().is_some_and(|o| o.input == t);
                if tune_button(ui, 86.0, &text, on, connected).clicked() {
                    clicked = Some(t);
                }
            }
            if tunable.is_empty() {
                ui.label(RichText::new("for a guitar or a bass").color(DIM))
                    .on_hover_text("Choose a guitar or a bass as your instrument to tune it.");
            }
        });
        ui.end_row();
        if let Some(t) = clicked {
            let name = if two {
                format!("Track {}", t + 1)
            } else {
                "Your input".to_owned()
            };
            self.toggle_tuner(t, name);
        }
    }

    /// Latency-compensated metronome: toggle and fine tuning (status: ocal_click_status).
    fn local_click_row(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let mut changed = toggle(ui, &mut self.settings.local_click, "Ahead of time")
                .on_hover_text(
                    "Plays the server's metronome here, early by your latency, so that \
                     what you play reaches the band exactly on the beat. The server then \
                     stops sending you its click. No added latency.",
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
        });
    }

    /// What the latency-compensated click is doing, while connected with it on.
    fn local_click_status(&self) -> Option<(String, Color32)> {
        Some(match self.session()?.status().local_click {
            LocalClickState::Off => return None,
            LocalClickState::Waiting => ("waiting for the server".into(), WARN),
            LocalClickState::MetronomeOff => ("metronome off".into(), DIM),
            LocalClickState::Playing { lead_ms } => (format!("{lead_ms:.1} ms ahead"), OK),
        })
    }

    fn stat_tiles(&self, ui: &mut Ui, s: &SessionStatus) {
        let rate = self
            .session()
            .and_then(Session::stream_info)
            .map_or(SAMPLE_RATE, |i| i.input_rate);
        let (block_in, _) = self.controls.device_blocks();
        let link_lost = s.since_last_rx.is_none_or(|d| d > LINK_LOST_AFTER);

        // 4 tiles per row, or 2 rows of 2 on narrow windows.
        let per_row = if ui.available_width() / 4.0 < MIN_TILE_WIDTH {
            2
        } else {
            4
        };
        for (row, first) in (0..4).step_by(per_row).enumerate() {
            if row > 0 {
                ui.add_space(GAP);
            }
            bento_row_framed(
                ui,
                &vec![1.0; per_row],
                110.0,
                0.0,
                tile_frame,
                TILE_PAD,
                |i, ui| self.stat_tile(ui, s, first + i, rate, block_in, link_lost),
            );
            // The row's trailing gap: the card's own padding is enough below the last row.
            ui.add_space(-GAP);
        }
    }

    fn stat_tile(
        &self,
        ui: &mut Ui,
        s: &SessionStatus,
        index: usize,
        rate: u32,
        block_in: u32,
        link_lost: bool,
    ) {
        let block_ms = block_in as f64 * 1000.0 / rate as f64;
        let rtt = s.rtt_ms.map_or("-".to_owned(), |r| format!("{r:.1}"));
        let rtt_color = s.rtt_ms.map_or(MUTED, |r| quality_color(r, 40.0, 80.0));
        match index {
            0 => stat(
                ui,
                "Round trip",
                &rtt,
                "ms",
                rtt_color,
                // Plain words: egui's bundled fonts have no arrow glyphs.
                &format!("to the server · up {} · down {}", s.up_codec, s.down_codec),
            ),
            1 => stat(
                ui,
                "Jitter buffer",
                &format!("{:.1}", s.jb_target_ms()),
                "ms",
                FG,
                &format!(
                    "depth {}/{}{} · {} mix · drift {:+.0} ppm",
                    s.jb_depth,
                    s.jb_target,
                    if s.jb_auto { " auto" } else { "" },
                    if s.stereo { "stereo" } else { "mono" },
                    s.drift_ppm
                ),
            ),
            2 => stat(
                ui,
                "Device block",
                &format!("{block_ms:.1}"),
                "ms",
                quality_color(block_ms, 4.0, 8.0),
                &format!("{block_in} samples @ {:.1} kHz", rate as f64 / 1000.0),
            ),
            _ => {
                // A total since the start hides whether a problem is still going on:
                // show the recent window and the per-second curve.
                let recent = self.history.recent(WINDOW_S);
                label(ui, "Dropouts");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let color = if link_lost {
                        BAD
                    } else {
                        quality_color(recent as f64, 1.0, 20.0)
                    };
                    ui.label(
                        RichText::new(recent.to_string())
                            .size(30.0)
                            .strong()
                            .color(color),
                    );
                    ui.label(
                        RichText::new(format!("in the last {WINDOW_S} s"))
                            .size(13.0)
                            .color(MUTED),
                    );
                });
                sparkline(ui, self.history.per_second());
                let sub = if link_lost {
                    "no audio from server".to_owned()
                } else {
                    format!("total {} since connected", s.dropouts())
                };
                ui.label(RichText::new(sub).size(12.0).color(MUTED))
                    .on_hover_text(format!(
                        "Frames replaced by concealment. Lost {} (never arrived) · \
                         underruns {} (not there in time) · late {} · recovered {} \
                         (rebuilt from redundant copies, not counted).",
                        s.jitter.lost, s.jitter.underruns, s.jitter.late, s.jitter.recovered
                    ));
            }
        }
    }

    /// The previous run ended without its clean-exit mark (crash or forced stop).
    fn crash_card(&mut self, ui: &mut Ui) {
        label(ui, "Last run");
        ui.label(
            RichText::new(
                "EpicJam did not close normally last time (crash or forced stop). A \
                 troubleshooting report contains its log: send it to whoever helps you.",
            )
            .color(WARN),
        );
        ui.horizontal(|ui| {
            if ui.button("Create troubleshooting report").clicked() {
                self.start_report(ui.ctx());
                self.previous_crashed = false;
            }
            if ui.button("Dismiss").clicked() {
                self.previous_crashed = false;
            }
        });
    }

    /// Troubleshooting archive: logs, machine, audio setup and session in one file.
    fn troubleshooting_card(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let writing = matches!(self.report, Some(ReportState::Writing(_)));
            if ui
                .add_enabled(!writing, egui::Button::new("Create troubleshooting report"))
                .on_hover_text(
                    "Writes a .zip with the client's log files, this machine's \
                     description, your audio setup and settings (no password) and the \
                     session's statistics, to send to whoever helps you.",
                )
                .clicked()
            {
                self.start_report(ui.ctx());
            }
            let mut reveal = None;
            match &self.report {
                None => {
                    ui.label(
                        RichText::new(format!(
                            "Logs: {}",
                            crate::support::log_target().dir().display()
                        ))
                        .size(12.0)
                        .color(DIM),
                    );
                }
                Some(ReportState::Writing(_)) => {
                    ui.spinner();
                }
                Some(ReportState::Done(path)) => {
                    ui.label(
                        RichText::new(format!("Saved: {}", path.display()))
                            .size(12.0)
                            .color(OK),
                    );
                    if ui.button("Show in folder").clicked() {
                        reveal = Some(path.clone());
                    }
                }
                Some(ReportState::Failed(e)) => {
                    ui.label(RichText::new(e).size(12.0).color(BAD));
                }
            }
            if let Some(path) = reveal {
                crate::support::reveal(&path);
            }
        });
    }

    fn diagnosis_card(&self, ui: &mut Ui) {
        match &self.diagnosis {
            None => {}
            Some(Diagnosis::Running { started, .. }) => {
                let left = crate::diag::DURATION.saturating_sub(started.elapsed());
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(format!(
                            "Measuring... {} s (keep playing, the session goes on)",
                            left.as_secs() + 1
                        ))
                        .color(MUTED),
                    );
                });
            }
            Some(Diagnosis::Failed(e)) => {
                ui.label(RichText::new(e).color(BAD));
            }
            Some(Diagnosis::Done(a)) => diagnosis_view(ui, a),
        }
    }
}

// ---------- Card layout: columns, folding, drag and drop ----------

/// Where a dragged card can land: before or after a drawn card, or at the end of a zone.
struct DropSlot {
    zone: Zone,
    /// Index of the card in its zone (hidden cards included), or the zone's length.
    index: usize,
    rect: egui::Rect,
    /// The card drawn there; `None` for the end-of-zone placeholder.
    card: Option<Card>,
}

/// What the cards show this frame (read once, before drawing).
struct PageView {
    status: Option<SessionStatus>,
    /// Running, or results less than a minute old.
    soundcheck: Option<SoundcheckInfo>,
}

impl ClientApp {
    fn page_view(&self) -> PageView {
        let status = self.session().map(Session::status);
        // Running: while news keep coming; results: for a minute.
        let soundcheck = status
            .as_ref()
            .and_then(|s| s.soundcheck)
            .filter(|(info, age)| {
                if info.phase == SOUNDCHECK_RUNNING {
                    *age < Duration::from_secs(2)
                } else {
                    *age < Duration::from_secs(60)
                }
            })
            .map(|(info, _)| info);
        PageView { status, soundcheck }
    }

    /// Cards with nothing to show are left out (their place is kept).
    fn card_shown(&self, card: Card, view: &PageView) -> bool {
        match card {
            Card::Mixer => self.mixer_strip_count() > 0,
            Card::Soundcheck => view.soundcheck.is_some(),
            Card::Diagnosis => self.diagnosis.is_some(),
            _ => true,
        }
    }

    /// The two top columns (one under the other on a narrow window), then the
    /// full-width cards.
    fn cards(&mut self, ui: &mut Ui) {
        let view = self.page_view();
        self.drop_slots.clear();
        let avail = ui.available_width();
        let width = (avail - GAP) / 2.0;
        if width >= MIN_CARD_WIDTH {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for zone in [Zone::Left, Zone::Right] {
                    ui.allocate_ui_with_layout(
                        vec2(width, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| self.zone(ui, zone, width, &view),
                    );
                }
            });
        } else {
            self.zone(ui, Zone::Left, avail, &view);
            self.zone(ui, Zone::Right, avail, &view);
        }
        self.zone(ui, Zone::Wide, avail, &view);
    }

    fn zone(&mut self, ui: &mut Ui, zone: Zone, width: f32, view: &PageView) {
        let cards = self.settings.layout.cards(zone);
        for (index, &card) in cards.iter().enumerate() {
            if !self.card_shown(card, view) {
                continue;
            }
            let rect = card_frame()
                .show(ui, |ui| {
                    ui.set_width(width - 2.0 * PAD as f32 - 2.0);
                    self.card(ui, card, view);
                })
                .response
                .rect;
            ui.add_space(GAP);
            self.drop_slots.push(DropSlot {
                zone,
                index,
                rect,
                card: Some(card),
            });
        }
        if let Some(dragged) = self.drag {
            // A landing place at the end of every zone, also when it is empty.
            let (rect, _) = ui.allocate_exact_size(vec2(width, 36.0), egui::Sense::hover());
            ui.add_space(GAP);
            let p = ui.painter();
            p.rect_stroke(
                rect,
                CornerRadius::same(12),
                Stroke::new(1.0, LINE),
                egui::StrokeKind::Inside,
            );
            let text = match zone {
                Zone::Wide => "full width",
                _ => "this column",
            };
            p.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("Drop {} here: {text}", dragged.title()),
                egui::FontId::proportional(12.0),
                DIM,
            );
            self.drop_slots.push(DropSlot {
                zone,
                index: cards.len(),
                rect,
                card: None,
            });
        }
    }

    /// Title row (grip, title, fold chevron), then the card's content unless folded.
    fn card(&mut self, ui: &mut Ui, card: Card, view: &PageView) {
        let folded = self.settings.layout.is_collapsed(card);
        let (fold, grip) = card_title(ui, card, folded);
        if fold {
            self.settings.layout.set_collapsed(card, !folded);
        }
        if grip.drag_started() {
            self.drag = Some(card);
        }
        if folded {
            if let Some(text) = self.folded_summary(card) {
                ui.label(RichText::new(text).size(12.0).color(MUTED));
            }
            return;
        }
        match card {
            Card::Session => self.session_card(ui),
            Card::Audio => self.audio_card(ui),
            Card::Levels => self.levels_card(ui),
            Card::Mixer => self.mixer_card(ui),
            Card::Soundcheck => {
                if let Some(info) = &view.soundcheck {
                    self.soundcheck_card(ui, info);
                }
            }
            Card::Stats => match &view.status {
                Some(s) => self.stat_tiles(ui, s),
                None => {
                    ui.label(
                        RichText::new("Connect to see round trip, buffers and dropouts here.")
                            .color(DIM),
                    );
                }
            },
            Card::Diagnosis => self.diagnosis_card(ui),
            Card::Troubleshooting => self.troubleshooting_card(ui),
        }
    }

    /// While a card is dragged near the top or bottom of the page, the page scrolls.
    fn scroll_while_dragging(&self, ui: &mut Ui) {
        const EDGE: f32 = 48.0;
        const SPEED: f32 = 12.0;
        if self.drag.is_none() {
            return;
        }
        let Some(p) = ui.ctx().pointer_latest_pos() else {
            return;
        };
        let clip = ui.clip_rect();
        let delta = if p.y < clip.top() + EDGE {
            SPEED
        } else if p.y > clip.bottom() - EDGE {
            -SPEED
        } else {
            return;
        };
        ui.scroll_with_delta(vec2(0.0, delta));
        ui.ctx().request_repaint();
    }

    /// Follows a card being dragged by its grip: shows where it would land, and moves it
    /// there on release. Drawn over the page, after it.
    fn drag_and_drop(&mut self, ctx: &egui::Context) {
        let Some(card) = self.drag else {
            return;
        };
        let pointer = ctx.pointer_latest_pos();
        let target = pointer.and_then(|p| {
            let slot = self.drop_slots.iter().min_by(|a, b| {
                a.rect
                    .distance_sq_to_pos(p)
                    .total_cmp(&b.rect.distance_sq_to_pos(p))
            })?;
            let after = slot.card.is_some() && p.y > slot.rect.center().y;
            Some((slot, after))
        });
        if !ctx.input(|i| i.pointer.primary_down()) {
            if let Some((slot, after)) = target {
                let index = slot.index + usize::from(after);
                self.settings.layout.move_card(card, slot.zone, index);
            }
            self.drag = None;
            ctx.request_repaint();
            return;
        }
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("card-drag"),
        ));
        if let Some(own) = self.drop_slots.iter().find(|s| s.card == Some(card)) {
            painter.rect_filled(
                own.rect,
                CornerRadius::same(16),
                Color32::from_black_alpha(140),
            );
        }
        if let Some((slot, after)) = target {
            if slot.card.is_none() {
                painter.rect_stroke(
                    slot.rect,
                    CornerRadius::same(12),
                    Stroke::new(2.0, ACCENT),
                    egui::StrokeKind::Inside,
                );
            } else {
                let y = if after {
                    slot.rect.bottom() + GAP / 2.0
                } else {
                    slot.rect.top() - GAP / 2.0
                };
                painter.line_segment(
                    [
                        egui::pos2(slot.rect.left(), y),
                        egui::pos2(slot.rect.right(), y),
                    ],
                    Stroke::new(3.0, ACCENT),
                );
            }
        }
        if let Some(p) = pointer {
            let galley = painter.layout_no_wrap(
                card.title().to_uppercase(),
                egui::FontId::proportional(11.0),
                FG,
            );
            let rect = egui::Rect::from_min_size(p + vec2(14.0, 10.0), galley.size())
                .expand2(vec2(10.0, 6.0));
            painter.rect_filled(rect, CornerRadius::same(8), ACCENT.gamma_multiply(0.85));
            painter.galley(rect.min + vec2(10.0, 6.0), galley, FG);
        }
        ctx.request_repaint();
    }
}

/// Stage bars and findings of a finished diagnosis.
fn diagnosis_view(ui: &mut Ui, a: &Analysis) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(
            RichText::new(format!("{:.1}", a.total_us as f64 / 1000.0))
                .size(30.0)
                .strong()
                .color(FG),
        );
        ui.label(RichText::new("ms mouth-to-ear (estimate)").color(MUTED));
    });
    ui.label(
        RichText::new(format!(
            "uplink {} · {:.1} % loss   ·   downlink {} · {:.1} % loss",
            a.up_codec, a.up_loss_pct, a.down_codec, a.down_loss_pct
        ))
        .size(12.0)
        .color(MUTED),
    );
    ui.add_space(6.0);
    let max = a
        .stages
        .iter()
        .filter_map(|s| s.us)
        .max()
        .unwrap_or(1)
        .max(1);
    let bar_width = (ui.available_width() - 330.0).clamp(60.0, 320.0);
    egui::Grid::new("diag-stages")
        .num_columns(4)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            for s in &a.stages {
                let color = if s.warn { WARN } else { FG };
                let arrow = if s.path == Path::Up { "up" } else { "down" };
                ui.label(RichText::new(arrow).color(MUTED))
                    .on_hover_text(if s.path == Path::Up {
                        "you -> server"
                    } else {
                        "server -> you"
                    });
                ui.label(RichText::new(s.name).color(color));
                let (rect, _) = ui.allocate_exact_size(vec2(bar_width, 8.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(3), INSET);
                let frac = s.us.unwrap_or(0) as f32 / max as f32;
                let mut fill = rect;
                fill.set_width((rect.width() * frac).max(2.0));
                p.rect_filled(
                    fill,
                    CornerRadius::same(3),
                    if s.warn { WARN } else { ACCENT },
                );
                let value = s.us.map_or("—".to_owned(), |us| {
                    format!("{:.1} ms", us as f64 / 1000.0)
                });
                ui.label(RichText::new(value).color(color).monospace());
                ui.end_row();
            }
        });
    ui.add_space(6.0);
    for f in &a.findings {
        ui.label(RichText::new(format!("•  {f}")).color(MUTED));
    }
}

impl eframe::App for ClientApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.poll_connection();
        self.poll_diagnosis();
        self.poll_report();
        self.update_meters();
        if let Some(s) = self.session().map(Session::status) {
            if let Some(window) = self.history.update(Instant::now(), s.totals()) {
                crate::log_dropout_window(window, &s);
            }
        }
        if !matches!(self.state, State::Idle)
            || matches!(self.diagnosis, Some(Diagnosis::Running { .. }))
        {
            ui.ctx().request_repaint_after(LIVE_REFRESH);
        }

        let page = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .show(ui, |ui| {
                        self.header(ui);
                        if self.previous_crashed {
                            bento_row(ui, &[1.0], 0.0, |_, ui| self.crash_card(ui));
                        }
                        self.scroll_while_dragging(ui);
                        self.cards(ui);
                        ui.label(
                            RichText::new(
                                "Tips: wired Ethernet · headphones · ASIO driver · close other uploads",
                            )
                            .color(DIM)
                            .size(12.0),
                        );
                    })
                    .content_size
            });
        self.tuner_window(ui.ctx());
        self.drag_and_drop(ui.ctx());
        if self.fit_window_to(ui.ctx(), page.inner) {
            self.last_content = page.inner;
        } else {
            self.follow_content(ui.ctx(), page.inner);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}

// ---------- Bento building blocks ----------

fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(PAD))
}

/// One row of cards with relative widths and a common minimum height.
fn bento_row(ui: &mut Ui, weights: &[f32], min_height: f32, cell: impl FnMut(usize, &mut Ui)) {
    bento_row_with(ui, weights, min_height, MIN_CARD_WIDTH, cell);
}

/// Inner tile of a card (stat tiles of the Link & dropouts card).
fn tile_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD_2)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(TILE_PAD))
}

const TILE_PAD: i8 = 12;

fn bento_row_with(
    ui: &mut Ui,
    weights: &[f32],
    min_height: f32,
    min_card_width: f32,
    cell: impl FnMut(usize, &mut Ui),
) {
    bento_row_framed(
        ui,
        weights,
        min_height,
        min_card_width,
        card_frame,
        PAD,
        cell,
    );
}

/// [`bento_row_with`] with cells drawn in `frame()`, whose inner margin is `pad`.
fn bento_row_framed(
    ui: &mut Ui,
    weights: &[f32],
    min_height: f32,
    min_card_width: f32,
    frame: fn() -> egui::Frame,
    pad: i8,
    mut cell: impl FnMut(usize, &mut Ui),
) {
    let card_frame = frame;
    let total: f32 = weights.iter().sum();
    let avail = ui.available_width() - GAP * (weights.len() as f32 - 1.0);
    let inner = |w: f32| w - 2.0 * pad as f32 - 2.0;
    if weights.len() > 1 && avail / (weights.len() as f32) < min_card_width {
        // Narrow window: one card per line, full width.
        let width = ui.available_width();
        for i in 0..weights.len() {
            card_frame().show(ui, |ui| {
                ui.set_width(inner(width));
                cell(i, ui);
            });
            ui.add_space(GAP);
        }
        return;
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        for (i, w) in weights.iter().enumerate() {
            let width = avail * w / total;
            ui.allocate_ui_with_layout(
                vec2(width, min_height),
                Layout::top_down(Align::Min),
                |ui| {
                    card_frame().show(ui, |ui| {
                        ui.set_width(inner(width));
                        ui.set_min_height((min_height - 2.0 * pad as f32 - 2.0).max(0.0));
                        cell(i, ui);
                    });
                },
            );
        }
    });
    ui.add_space(GAP);
}

/// Small uppercase card title.
fn label(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(11.0)
            .color(MUTED)
            .extra_letter_spacing(1.2),
    );
    ui.add_space(4.0);
}

/// Card title row: a grip at the left to drag the card elsewhere, the title (as
/// [`label`]), and a chevron at the right; a click on the row folds or unfolds the
/// card. Returns (fold clicked, grip). Grip and chevron are painted: egui's bundled
/// fonts have neither glyph.
fn card_title(ui: &mut Ui, card: Card, folded: bool) -> (bool, egui::Response) {
    let (grip_rect, row) = ui
        .horizontal(|ui| {
            let (grip, _) = ui.allocate_exact_size(vec2(10.0, 16.0), egui::Sense::hover());
            ui.label(
                RichText::new(card.title().to_uppercase())
                    .size(11.0)
                    .color(MUTED)
                    .extra_letter_spacing(1.2),
            );
            let chevron = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover())
                        .0
                })
                .inner;
            (grip, chevron)
        })
        .inner;
    let header = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), row.y_range());
    let fold = ui
        .interact(
            header,
            egui::Id::unique(("card-fold", card.key())),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if folded { "Show" } else { "Fold" });
    // Registered after the row: the grip wins the pointer over it.
    let grip = ui
        .interact(
            grip_rect.expand(4.0),
            egui::Id::unique(("card-grip", card.key())),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::Grab)
        .on_hover_text("Drag to move this card");
    let p = ui.painter();
    let dots = if grip.hovered() || grip.dragged() {
        FG
    } else {
        DIM
    };
    for (col, row_i) in (0..2).flat_map(|c| (0..3).map(move |r| (c, r))) {
        let c = grip_rect.center() + vec2(-2.5 + 5.0 * col as f32, -5.0 + 5.0 * row_i as f32);
        p.circle_filled(c, 1.3, dots);
    }
    // Down when open, right when folded.
    let c = row.center();
    let points = if folded {
        vec![
            c + vec2(-2.5, -5.0),
            c + vec2(2.5, 0.0),
            c + vec2(-2.5, 5.0),
        ]
    } else {
        vec![
            c + vec2(-5.0, -2.5),
            c + vec2(0.0, 2.5),
            c + vec2(5.0, -2.5),
        ]
    };
    let color = if fold.hovered() { FG } else { MUTED };
    p.add(egui::Shape::line(points, Stroke::new(1.8, color)));
    ui.add_space(4.0);
    (fold.clicked(), grip)
}

/// Bento stat tile: label, big number with unit, sub-line.
fn stat(ui: &mut Ui, title: &str, value: &str, unit: &str, color: Color32, sub: &str) {
    label(ui, title);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new(value).size(30.0).strong().color(color));
        if !unit.is_empty() {
            ui.label(RichText::new(unit).size(13.0).color(MUTED));
        }
    });
    ui.label(RichText::new(sub).size(12.0).color(MUTED));
}

fn pill(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, color);
                ui.label(RichText::new(text).size(12.0).color(MUTED));
            });
        });
}

fn accent_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add_sized(
        [140.0, 32.0],
        egui::Button::new(RichText::new(text).strong().color(BG))
            .fill(ACCENT)
            .corner_radius(CornerRadius::same(10)),
    )
}

/// Pill-shaped on/off switch.
fn toggle(ui: &mut Ui, on: &mut bool, text: &str) -> egui::Response {
    ui.horizontal(|ui| {
        let (rect, mut response) = ui.allocate_exact_size(vec2(36.0, 20.0), egui::Sense::click());
        if response.clicked() {
            *on = !*on;
            response.mark_changed();
        }
        let t = ui.ctx().animate_bool(response.id, *on);
        let p = ui.painter();
        p.rect_filled(
            rect,
            CornerRadius::same(10),
            if *on { ACCENT } else { CARD_2 },
        );
        p.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, LINE),
            egui::StrokeKind::Inside,
        );
        let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
        p.circle_filled(egui::pos2(x, rect.center().y), 7.0, FG);
        ui.label(RichText::new(text).color(MUTED));
        response
    })
    .inner
}

/// Show / hide password toggle, drawn with the painter (egui's bundled fonts have no
/// eye glyph). Slashed eye = the password is hidden.
fn eye_button(ui: &mut Ui, shown: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 24.0), egui::Sense::click());
    let color = if shown || response.hovered() {
        FG
    } else {
        MUTED
    };
    let stroke = Stroke::new(1.5, color);
    let c = rect.center();
    let (w, h) = (9.0, 5.5);
    // Almond outline: upper and lower curves of a sine lens.
    let points: Vec<egui::Pos2> = (0..=32)
        .map(|i| {
            let t = i as f32 / 16.0; // 0..2
            let (x, side) = if t <= 1.0 { (t, -1.0) } else { (2.0 - t, 1.0) };
            egui::pos2(
                c.x - w + 2.0 * w * x,
                c.y + side * h * (std::f32::consts::PI * x).sin(),
            )
        })
        .collect();
    let p = ui.painter();
    p.add(egui::Shape::closed_line(points, stroke));
    p.circle_stroke(c, 2.6, stroke);
    if !shown {
        p.line_segment([c + vec2(-8.0, 7.0), c + vec2(8.0, -7.0)], stroke);
    }
    response.on_hover_text(if shown {
        "Hide password"
    } else {
        "Show password"
    })
}

fn device_combo(ui: &mut Ui, id: &str, selected: &mut Option<String>, devices: &[DeviceInfo]) {
    let label = selected.as_deref().unwrap_or("System default").to_owned();
    egui::ComboBox::from_id_salt(id)
        .width((ui.available_width() - 10.0).clamp(160.0, 340.0))
        .selected_text(label)
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, "System default");
            for d in devices {
                let text = format!("{}  ({} ch)", d.name, d.channels);
                ui.selectable_value(selected, Some(d.name.clone()), text);
            }
        });
}

/// Entry of the Channels menu that opens the input mixer.
const MIXER_LABEL: &str = "Mixer";

fn input_mode_label(mode: InputMode) -> &'static str {
    match mode {
        InputMode::Mono => "Mono",
        InputMode::Stereo => "Stereo",
        InputMode::Split => "2 tracks",
    }
}

/// 1-based channel picker with a short prefix ("L", "R", "1", "2" or none).
fn channel_value(ui: &mut Ui, prefix: &str, channel: &mut usize, channels: usize) {
    if !prefix.is_empty() {
        ui.label(RichText::new(prefix).color(DIM));
    }
    let mut shown = *channel + 1;
    ui.add(egui::DragValue::new(&mut shown).range(1..=channels))
        .on_hover_text("Input channel of your audio interface.");
    *channel = shown - 1;
}

// ---------- Input mixer strips (same look as the server's web console) ----------

/// Strip width range: strips share the card's width, and scroll below the minimum.
const STRIP_MIN_WIDTH: f32 = 88.0;
const STRIP_MAX_WIDTH: f32 = 108.0;
const STRIP_GAP: f32 = 10.0;
/// Height kept free for the taskbar when the window grows for the mixer.
const TASKBAR: f32 = 56.0;
/// Height of the fader zone (scale, fader, meter).
const FADER_ZONE: f32 = 190.0;
/// Fader cap, as on the web console (26 x 34 px).
const CAP: egui::Vec2 = vec2(26.0, 34.0);
/// Meter floor (dBFS) and peak hold time, as on the web console.
const METER_FLOOR_DB: f32 = -60.0;
const PEAK_HOLD: Duration = Duration::from_millis(1500);
/// Web console colours that the client palette does not have.
const STRIP_INSET: Color32 = Color32::from_rgb(0x0c, 0x0e, 0x12);
const STRIP_TRACK: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x38);

/// Strips of the input mixer for a device with `channels` inputs: one per input, at
/// most [`MIXER_STRIPS`]; none when the mixer is off. Offered whatever the number of
/// inputs: with one or two it is still a console (fader, pan, mute, meter per input).
fn mixer_strips_for(mixer: bool, channels: usize) -> usize {
    if mixer {
        channels.clamp(1, MIXER_STRIPS)
    } else {
        0
    }
}

/// Width of each of `count` strips in `avail` points.
fn strip_width(avail: f32, count: usize) -> f32 {
    let n = count.max(1) as f32;
    ((avail - STRIP_GAP * (n - 1.0)) / n).clamp(STRIP_MIN_WIDTH, STRIP_MAX_WIDTH)
}

/// Fader taper of the web console: cubic, fine resolution around 0 dB.
fn fader_pos(gain: f32) -> f32 {
    (gain.max(0.0) / MIXER_MAX_GAIN).cbrt().min(1.0)
}

fn fader_gain(pos: f32) -> f32 {
    MIXER_MAX_GAIN * pos.clamp(0.0, 1.0).powi(3)
}

/// "+1.5", "0.0", "-12.0", "-inf" (the web console's readout).
fn gain_readout(gain: f32) -> String {
    if gain <= 1e-6 {
        return "-inf".into();
    }
    let db = 20.0 * gain.log10();
    if db.abs() < 0.05 {
        "0.0".into()
    } else if db > 0.0 {
        format!("+{db:.1}")
    } else {
        format!("{db:.1}")
    }
}

/// Strip name colour: `hsl((id * 67) % 360, 70%, 62%)`, like the web console's musicians.
fn strip_color(id: usize) -> Color32 {
    let (h, s, l) = (((id * 67) % 360) as f32, 0.70f32, 0.62f32);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let u = |v: f32| ((v + m) * 255.0).round() as u8;
    Color32::from_rgb(u(r), u(g), u(b))
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), 255)
}

/// Vertical gradient filling `rect` from its bottom up to `level` (0..=1 of its height).
/// `stops`: (fraction from the bottom, colour), increasing.
fn vertical_gradient(p: &egui::Painter, rect: egui::Rect, stops: &[(f32, Color32)], level: f32) {
    let mut mesh = egui::Mesh::default();
    let y = |f: f32| rect.bottom() - f * rect.height();
    for w in stops.windows(2) {
        let ((f0, c0), (f1, c1)) = (w[0], w[1]);
        if f0 >= level {
            break;
        }
        let top = f1.min(level);
        let ct = lerp_color(c0, c1, (top - f0) / (f1 - f0).max(1e-6));
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(egui::pos2(rect.left(), y(f0)), c0);
        mesh.colored_vertex(egui::pos2(rect.right(), y(f0)), c0);
        mesh.colored_vertex(egui::pos2(rect.right(), y(top)), ct);
        mesh.colored_vertex(egui::pos2(rect.left(), y(top)), ct);
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i, i + 2, i + 3);
    }
    p.add(egui::Shape::mesh(mesh));
}

/// Small strip button (M, S, T1...): `on` fills it with `on_fill`.
fn strip_button(ui: &mut Ui, width: f32, text: &str, on: bool, on_fill: Color32) -> egui::Response {
    let (fill, color) = if on {
        (on_fill, if on_fill == BAD { Color32::WHITE } else { BG })
    } else {
        (CARD_2, FG)
    };
    ui.add_sized(
        [width, 22.0],
        egui::Button::new(RichText::new(text).size(11.0).strong().color(color))
            .fill(fill)
            .stroke(Stroke::new(1.0, if on { on_fill } else { LINE }))
            .corner_radius(CornerRadius::same(6)),
    )
}

/// Opens or closes the tuner on an input.
fn tune_button(ui: &mut Ui, width: f32, text: &str, on: bool, connected: bool) -> egui::Response {
    ui.add_enabled_ui(connected, |ui| strip_button(ui, width, text, on, ACCENT))
        .inner
        .on_hover_text("Tune your instrument. The band does not hear this input meanwhile.")
        .on_disabled_hover_text("Tuner: connect first.")
}

/// Vertical fader (web console look). Dragging moves it from where it is (a click
/// never makes it jump); double-click: 0 dB.
fn fader(ui: &mut Ui, id: egui::Id, gain: &mut f32, height: f32) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(CAP.x, height), egui::Sense::hover());
    let response = ui
        .interact(rect, id, egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical);
    // The cap's centre travels inside the zone, so the cap never leaves it.
    let travel = rect.shrink2(vec2(0.0, CAP.y / 2.0));
    if response.double_clicked() {
        *gain = 1.0;
    } else if response.dragged() {
        let pos = fader_pos(*gain) - response.drag_delta().y / travel.height();
        *gain = fader_gain(pos);
    }
    let p = ui.painter();
    let track = egui::Rect::from_center_size(rect.center(), vec2(4.0, rect.height()));
    p.rect_filled(track, CornerRadius::same(2), STRIP_INSET);
    p.rect_stroke(
        track,
        CornerRadius::same(2),
        Stroke::new(1.0, STRIP_TRACK),
        egui::StrokeKind::Inside,
    );
    let y = travel.bottom() - fader_pos(*gain) * travel.height();
    let cap = egui::Rect::from_center_size(egui::pos2(rect.center().x, y), CAP);
    p.rect_filled(
        cap.translate(vec2(0.0, 2.0)),
        CornerRadius::same(6),
        Color32::from_black_alpha(150),
    );
    p.rect_filled(
        cap,
        CornerRadius::same(6),
        Color32::from_rgb(0x3a, 0x40, 0x4b),
    );
    vertical_gradient(
        p,
        cap.shrink2(vec2(1.0, 3.0)),
        &[
            (0.0, Color32::from_rgb(0x44, 0x4b, 0x57)),
            (0.45, Color32::from_rgb(0x2a, 0x2f, 0x38)),
            (0.55, Color32::from_rgb(0x3a, 0x40, 0x4b)),
            (1.0, Color32::from_rgb(0x5d, 0x64, 0x72)),
        ],
        1.0,
    );
    p.rect_stroke(
        cap,
        CornerRadius::same(6),
        Stroke::new(1.0, Color32::from_rgb(0x62, 0x6a, 0x78)),
        egui::StrokeKind::Inside,
    );
    p.line_segment(
        [
            egui::pos2(cap.left() + 3.0, cap.center().y),
            egui::pos2(cap.right() - 3.0, cap.center().y),
        ],
        Stroke::new(2.0, FG),
    );
    response
}

/// dB marks of the fader (+6 ... -48), aligned with its taper.
fn fader_scale(ui: &mut Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(22.0, height), egui::Sense::hover());
    let travel = rect.shrink2(vec2(0.0, CAP.y / 2.0));
    for db in [6, 0, -6, -12, -24, -48] {
        let g = 10f32.powf(db as f32 / 20.0);
        if g > MIXER_MAX_GAIN + 1e-6 {
            continue;
        }
        let y = travel.bottom() - fader_pos(g) * travel.height();
        let text = if db > 0 {
            format!("+{db}")
        } else {
            db.to_string()
        };
        ui.painter().text(
            egui::pos2(rect.right(), y),
            egui::Align2::RIGHT_CENTER,
            text,
            egui::FontId::proportional(9.0),
            DIM,
        );
    }
}

/// Vertical meter of the web console: gradient level and a peak-hold line.
fn strip_meter(ui: &mut Ui, peak: f32, hold: f32, height: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(10.0, height), egui::Sense::hover());
    let frac = |v: f32| ((to_dbfs(v) - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), STRIP_INSET);
    vertical_gradient(
        p,
        rect.shrink(1.0),
        &[
            (0.0, Color32::from_rgb(0x2f, 0xbf, 0x71)),
            (0.70, OK),
            (0.82, WARN),
            (0.95, BAD),
            (1.0, BAD),
        ],
        frac(peak),
    );
    if hold > 0.0 && frac(hold) > 0.0 {
        let y = rect.bottom() - frac(hold) * rect.height();
        p.line_segment(
            [
                egui::pos2(rect.left(), y + 1.0),
                egui::pos2(rect.right(), y + 1.0),
            ],
            Stroke::new(2.0, FG.gamma_multiply(0.85)),
        );
    }
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, STRIP_TRACK),
        egui::StrokeKind::Inside,
    );
    response
}

/// Horizontal pan control: drag from where it is, double-click: centre.
fn pan_control(ui: &mut Ui, id: egui::Id, pan: &mut f32, width: f32) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 16.0), egui::Sense::hover());
    let response = ui
        .interact(rect, id, egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let travel = rect.shrink2(vec2(7.0, 0.0));
    if response.double_clicked() {
        *pan = 0.0;
    } else if response.dragged() {
        *pan = (*pan + 2.0 * response.drag_delta().x / travel.width()).clamp(-1.0, 1.0);
    }
    let p = ui.painter();
    let line = egui::Rect::from_center_size(rect.center(), vec2(travel.width(), 4.0));
    p.rect_filled(line, CornerRadius::same(2), STRIP_INSET);
    let x = travel.left() + (*pan + 1.0) / 2.0 * travel.width();
    let filled = egui::Rect::from_x_y_ranges(
        x.min(rect.center().x)..=x.max(rect.center().x),
        line.y_range(),
    );
    p.rect_filled(filled, CornerRadius::same(2), ACCENT);
    p.circle_filled(egui::pos2(x, rect.center().y), 7.0, ACCENT);
    response
}

/// One input mixer strip (input `index`), as on the server's web console: mute, pan
/// (stereo) or track (2 tracks), dB scale, fader, meter, readout, name. `tuning`: the
/// tuner is open on this input (`None`: not connected). Returns true on a click on Tune
/// (guitars and basses only).
fn mixer_strip(
    ui: &mut Ui,
    index: usize,
    (s, instrument): (&mut MixerStrip, &mut String),
    level: (f32, f32),
    mode: InputMode,
    width: f32,
    tuning: Option<bool>,
) -> bool {
    let inner = width - 18.0;
    let mut tune = false;
    egui::Frame::new()
        .fill(CARD_2)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            // The strip sits in a horizontal row: stack its parts top-down.
            ui.vertical(|ui| {
                ui.set_width(inner);
                ui.spacing_mut().item_spacing = vec2(4.0, 6.0);

                // What this input is, with its picture: as the instrument row of the
                // server console's strips.
                instrument_menu(
                    ui,
                    ("mixer-instrument", index),
                    instrument,
                    inner,
                    true,
                    "What is plugged into this input (for you only: the server shows \
                     the instrument chosen in the Levels card)",
                );

                let half = (inner - 4.0) / 2.0;
                let tunable = Instrument::from_key(instrument).is_some_and(tuner_panel::is_tunable);
                ui.horizontal(|ui| {
                    if !tunable {
                        // Centred: the only button of the strip.
                        ui.add_space((inner - half) / 2.0);
                    }
                    // "Tune" fits half a strip at its narrowest.
                    ui.spacing_mut().button_padding.x = 2.0;
                    // The height of the buttons: a taller row would stagger them.
                    ui.spacing_mut().interact_size.y = 22.0;
                    if strip_button(ui, half, "M", s.mute, BAD)
                        .on_hover_text("Mute")
                        .clicked()
                    {
                        s.mute = !s.mute;
                    }
                    if tunable {
                        let on = tuning == Some(true);
                        tune = tune_button(ui, half, "Tune", on, tuning.is_some()).clicked();
                    }
                });

                // Pan (stereo), track (2 tracks) or nothing (mono): same height, so the
                // faders of every strip stay aligned.
                ui.horizontal(|ui| {
                    ui.set_height(22.0);
                    match mode {
                        InputMode::Mono => {}
                        InputMode::Stereo => {
                            pan_control(
                                ui,
                                egui::Id::unique(("mixer-pan", index)),
                                &mut s.pan,
                                inner - 30.0,
                            )
                            .on_hover_text("Pan (double-click: centre)");
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(pan_label(s.pan))
                                        .size(10.0)
                                        .strong()
                                        .color(FG),
                                );
                            });
                        }
                        InputMode::Split => {
                            for t in 0..2 {
                                if strip_button(
                                    ui,
                                    half,
                                    &format!("T{}", t + 1),
                                    s.track == t,
                                    ACCENT,
                                )
                                .on_hover_text(format!("Send this input on track {}", t + 1))
                                .clicked()
                                {
                                    s.track = t;
                                }
                            }
                        }
                    }
                });

                // Scale, fader and meter, centred.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.add_space(((inner - 68.0) / 2.0).max(0.0));
                    fader_scale(ui, FADER_ZONE);
                    fader(
                        ui,
                        egui::Id::unique(("mixer-fader", index)),
                        &mut s.gain,
                        FADER_ZONE,
                    )
                    .on_hover_text("Level of this input in your mix (double-click: 0 dB)");
                    strip_meter(ui, level.0, level.1, FADER_ZONE)
                        .on_hover_text("Input level, before the fader");
                });

                // Readout and name, as on the web console.
                let (readout, _) = ui.allocate_exact_size(vec2(inner, 22.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(readout, CornerRadius::same(6), STRIP_INSET);
                p.rect_stroke(
                    readout,
                    CornerRadius::same(6),
                    Stroke::new(1.0, LINE),
                    egui::StrokeKind::Inside,
                );
                p.text(
                    readout.center(),
                    egui::Align2::CENTER_CENTER,
                    gain_readout(s.gain),
                    egui::FontId::proportional(12.0),
                    FG,
                );
                let (name, _) = ui.allocate_exact_size(vec2(inner, 26.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(name, CornerRadius::same(7), strip_color(index + 1));
                p.text(
                    name.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("Input {}", index + 1),
                    egui::FontId::proportional(12.0),
                    BG,
                );
            });
        });
    tune
}

/// Instrument menu with pictures, as on the server console: `key` is an
/// `Instrument::key`. `text_size` sizes the label, the picture is twice as tall.
/// Returns true when the musician picked another instrument.
fn instrument_menu(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    key: &mut String,
    width: f32,
    strip: bool,
    hint: &str,
) -> bool {
    let mut current = Instrument::from_key(key).unwrap_or_default();
    // "Not set" is dimmed, as the web console's unset strips.
    let color = if current == Instrument::None {
        MUTED
    } else {
        FG
    };
    let mut picked = false;
    ui.scope(|ui| {
        // On a strip the label takes up to 2 lines, as on the web console, next to a
        // smaller arrow; the button keeps one height whatever the name, so that the
        // faders of every strip stay aligned. The menu keeps the usual spacing.
        let menu_spacing = ui.spacing().clone();
        let (picture, text_size, wrap) = if strip {
            let s = ui.spacing_mut();
            s.icon_width = 7.0;
            s.button_padding.x = 4.0;
            s.item_spacing.x = 4.0;
            s.interact_size.y = 34.0;
            (18.0, 10.0, egui::TextWrapMode::Wrap)
        } else {
            (22.0, 12.5, egui::TextWrapMode::Truncate)
        };
        egui::ComboBox::from_id_salt(id_salt)
            .width(width)
            .wrap_mode(wrap)
            .selected_text((
                pictures::atom(current, picture),
                RichText::new(current.label())
                    .size(text_size)
                    .color(color)
                    .atom_shrink(true),
            ))
            // Every instrument without scrolling.
            .height(640.0)
            .show_ui(ui, |ui| {
                *ui.spacing_mut() = menu_spacing;
                for i in Instrument::ALL {
                    let entry = (pictures::atom(i, 20.0), i.label());
                    picked |= ui.selectable_value(&mut current, i, entry).changed();
                }
            })
            .response
            .on_hover_text(format!("{}\n{hint}", current.label()));
    });
    if picked {
        *key = current.key().to_owned();
    }
    picked
}

/// "C", "L40", "R100": pan position in percent, as on the web console.
fn pan_label(pan: f32) -> String {
    let p = (pan.clamp(-1.0, 1.0) * 100.0).round() as i32;
    match p {
        0 => "C".into(),
        p if p < 0 => format!("L{}", -p),
        p => format!("R{p}"),
    }
}
fn buffer_label(frames: u32) -> String {
    if frames == 0 {
        "Driver default".into()
    } else {
        format!(
            "{frames} samples ({:.1} ms)",
            frames as f64 * 1000.0 / SAMPLE_RATE as f64
        )
    }
}

/// Segmented peak meter on a -60..0 dBFS scale (green, amber above -12, red above -3).
fn meter(ui: &mut Ui, peak: f32) {
    const SEGMENTS: usize = 30;
    let db = to_dbfs(peak);
    let fill = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let width = ui.spacing().slider_width + 50.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 14.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), INSET);
    let seg_w = rect.width() / SEGMENTS as f32;
    let lit = (fill * SEGMENTS as f32).round() as usize;
    for i in 0..SEGMENTS {
        let seg_db = -60.0 + 60.0 * (i as f32 + 1.0) / SEGMENTS as f32;
        let color = if seg_db > -3.0 {
            BAD
        } else if seg_db > -12.0 {
            WARN
        } else {
            OK
        };
        let color = if i < lit {
            color
        } else {
            color.gamma_multiply(0.12)
        };
        let x0 = rect.left() + i as f32 * seg_w + 1.0;
        let seg = egui::Rect::from_min_max(
            egui::pos2(x0, rect.top() + 2.0),
            egui::pos2(x0 + seg_w - 2.0, rect.bottom() - 2.0),
        );
        p.rect_filled(seg, CornerRadius::same(1), color);
    }
    let text = if db <= -60.0 {
        "-inf".to_owned()
    } else {
        format!("{db:.0} dB")
    };
    ui.label(RichText::new(text).size(11.0).color(MUTED));
}

/// Dropouts of each second (oldest first), newest on the right; a line marks the
/// recent window.
fn sparkline(ui: &mut Ui, per_second: &VecDeque<u32>) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 22.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), INSET);
    let bar = rect.width() / SPAN_S as f32;
    let peak = per_second.iter().copied().max().unwrap_or(0).max(4) as f32;
    let first = SPAN_S - per_second.len();
    for (i, &n) in per_second.iter().enumerate().filter(|(_, n)| **n > 0) {
        let x = rect.left() + (first + i) as f32 * bar;
        // Square root: a single dropout stays visible next to a burst.
        let h = (rect.height() - 2.0) * ((n as f32).sqrt() / peak.sqrt()).clamp(0.2, 1.0);
        p.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x, rect.bottom() - 1.0 - h),
                egui::pos2(x + bar.max(1.5), rect.bottom() - 1.0),
            ),
            CornerRadius::ZERO,
            if n >= 10 { BAD } else { WARN },
        );
    }
    let window = rect.right() - WINDOW_S as f32 * bar;
    p.line_segment(
        [
            egui::pos2(window, rect.top()),
            egui::pos2(window, rect.bottom()),
        ],
        Stroke::new(1.0, LINE),
    );
    response.on_hover_text(format!(
        "Dropouts per second over the last {} minutes, newest on the right. The line \
         marks the last {WINDOW_S} s.",
        SPAN_S / 60
    ));
}

/// `part` as a percentage of `whole` (0 when `whole` is 0).
fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

fn quality_color(value: f64, warn: f64, bad: f64) -> Color32 {
    if value >= bad {
        BAD
    } else if value >= warn {
        WARN
    } else {
        OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_mixer_strip_per_input_up_to_eight() {
        // On demand whatever the number of inputs (a device always has at least one).
        assert_eq!(mixer_strips_for(true, 0), 1);
        for channels in 1..=8 {
            assert_eq!(mixer_strips_for(true, channels), channels);
        }
        assert_eq!(mixer_strips_for(true, 18), MIXER_STRIPS);
        assert_eq!(mixer_strips_for(false, 6), 0);
    }

    #[test]
    fn fader_taper_and_readout_match_the_web_console() {
        assert_eq!(fader_gain(0.0), 0.0);
        assert_eq!(fader_gain(1.0), MIXER_MAX_GAIN);
        for g in [0.0, 0.01, 0.5, 1.0, 1.7, MIXER_MAX_GAIN] {
            assert!((fader_gain(fader_pos(g)) - g).abs() < 1e-5, "{g}");
        }
        assert_eq!(fader_pos(10.0), 1.0);
        assert_eq!(gain_readout(0.0), "-inf");
        assert_eq!(gain_readout(1.0), "0.0");
        assert_eq!(gain_readout(2.0), "+6.0");
        assert_eq!(gain_readout(0.5), "-6.0");
        assert_eq!(pan_label(0.0), "C");
        assert_eq!(pan_label(-0.3), "L30");
        assert_eq!(pan_label(1.0), "R100");
    }

    #[test]
    fn strips_share_the_width_within_limits() {
        // 8 strips fit the default window's card (~800 points) without scrolling.
        let w = strip_width(800.0, 8);
        assert!(8.0 * w + 7.0 * STRIP_GAP <= 800.0 && w >= STRIP_MIN_WIDTH);
        assert_eq!(strip_width(2000.0, 3), STRIP_MAX_WIDTH);
        assert_eq!(strip_width(300.0, 8), STRIP_MIN_WIDTH);
        // Same colours as the web console's hsl((id * 67) % 360, 70%, 62%).
        assert_eq!(strip_color(1), Color32::from_rgb(0xd2, 0xe2, 0x5a));
    }

    #[test]
    fn old_settings_get_the_local_click_and_keep_their_buffer_duration() {
        let old = Settings {
            version: 0,
            local_click: false,
            auto_jitter: false,
            jitter_frames: 3,
            ..Settings::default()
        }
        .migrate();
        assert!(old.local_click);
        assert_eq!((old.jitter_frames, old.version), (6, SETTINGS_VERSION));
        let current = Settings {
            local_click: false,
            ..Settings::default()
        }
        .migrate();
        assert!(
            !current.local_click,
            "a choice saved by this version is kept"
        );
    }
}
