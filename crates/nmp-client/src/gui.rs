//! Native desktop UI (egui/eframe), "dark bento" style: rounded cards of different
//! sizes on a near-black canvas, big tabular numbers, one accent colour. The palette
//! matches the server web panel (`crates/nmp-server/web/index.html`).
//!
//! Four views, so that nothing needs scrolling: **Setup** (server, sound card, connection
//! quality), **You send** (`effects`: the inputs and their effects, or the input mixer,
//! `mixer_view`), which the whole band hears, **You hear** (`hear_view`: the volume of each
//! musician and source), which only this musician hears, and **Diagnostics**. The connection stays in the
//! header and the link's health in the status bar, in every view; so does practice, without
//! a server (`practice_view`). The cards of Setup and
//! Diagnostics fold and move as the user likes (`layout`).
//!
//! The UI thread never touches audio samples: it writes live settings into
//! [`AudioControls`] atomics, reads meters/counters, and owns the [`Session`]
//! (cpal streams must stay on the thread that created them). The blocking
//! handshake runs on a helper thread so the window stays responsive.

use crate::audio::{
    self, AudioControls, AudioOptions, DeviceInfo, DeviceList, InputMix, InputMode, Listing,
    MixerStrip, ReverbSend, StreamInfo, MIXER_STRIPS,
};
use crate::hear::HearPrefs;
use crate::history::{format_bytes, format_rate, History, SPAN_S, WINDOW_S};
use crate::instrument_pictures as pictures;
use crate::lang;
use crate::launcher::Invite;
use crate::net::Connection;
use crate::practice::Practice;
use crate::session::{Session, SessionStatus};
use anyhow::{anyhow, Result};
use eframe::egui::{
    self, vec2, Align, Color32, CornerRadius, Layout, Margin, RichText, Stroke, Ui,
};
use hear_view::BandMeter;
use layout::{Card, CardLayout, Zone};
use nmp_core::audio::SAMPLE_RATE;
use nmp_core::diag::{Analysis, LatencyReport, Path};
use nmp_core::effects::{InputEffects, Source};
use nmp_core::instrument::Instrument;
use nmp_core::loudness::CLIP_PEAK;
use nmp_core::protocol::{SoundcheckInfo, SOUNDCHECK_RUNNING};
use nmp_core::protocol::{DEFAULT_AUDIO_PORT, FLAG_MONO_MIX, FLAG_SELF_MONITOR, FLAG_SPLIT_TRACKS};
use serde::{Deserialize, Serialize};
use sounds::{SavedSound, SoundDialog};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tuner_panel::OpenTuner;

mod amp_block;
mod amp_drawings;
mod amp_photos;
mod amps;
mod cabinets;
mod credits;
mod effects;
mod files;
#[cfg(test)]
mod fit_tests;
mod hear_view;
mod included_amps;
mod input_panel;
mod language_menu;
mod layout;
mod levels;
mod mixer_strip;
mod mixer_view;
mod online_amps;
mod practice_view;
mod sounds;
mod tuner_head;
mod tuner_panel;
mod widgets;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Redraw rate while audio is running (meters, counters).
const LIVE_REFRESH: Duration = Duration::from_millis(50);
/// Meter fall-off per redraw, for a readable peak meter.
const METER_DECAY: f32 = 0.85;
/// Peak hold time of the strips' meters, as on the web console.
const PEAK_HOLD: Duration = Duration::from_millis(1500);
/// How long a strip's CLIP light stays on, as on the web console.
const CLIP_HOLD: Duration = Duration::from_secs(2);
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
    /// Between the page and its cards.
    pub const STATUS_BAR: Color32 = Color32::from_rgb(0x10, 0x13, 0x18);
}
use palette::*;

/// Inner size of the window at launch, and the smallest one.
const WINDOW: egui::Vec2 = vec2(880.0, 640.0);
const MIN_WINDOW: egui::Vec2 = vec2(420.0, 480.0);
/// Margin of the page, gap between bento cards and card inner padding.
const MARGIN: f32 = 12.0;
const GAP: f32 = 10.0;
const PAD: i8 = 12;
/// Height of the header's controls, and of the status bar.
const HEADER_H: f32 = 32.0;
const STATUS_H: f32 = 28.0;
/// Below these widths the tabs go under the logo, and the status bar is abridged.
const MIN_HEADER_WIDTH: f32 = 760.0;
const MIN_STATUS_WIDTH: f32 = 640.0;
/// The state of the connection is shown from this width, cut if it is longer.
const MIN_PILL_WIDTH: f32 = 110.0;
/// How long the results of a soundcheck stay in the header.
const SOUNDCHECK_SHOWN: Duration = Duration::from_secs(60);
/// Last line of the views with cards.
const FOOTER_H: f32 = 24.0;
/// Connect, Cancel and Disconnect share one place in the header, Practice, Cancel and Stop
/// practice the one next to it: clicks are ignored this
/// long (seconds) after one replaced another, or the second click of a double-click
/// would undo the first.
const CONNECTION_BUTTON_GUARD: f64 = 0.5;
/// Below this width per column, the second one goes under the first.
const MIN_CARD_WIDTH: f32 = 380.0;
/// Height of the stat tiles: that of the tallest one (dropouts), so that they line up.
const TILE_H: f32 = 138.0;
/// Below this width, the stat tiles take two rows.
const MIN_TILE_WIDTH: f32 = 170.0;

/// Format of the saved settings; older files are upgraded by [`Settings::migrate`].
const SETTINGS_VERSION: u32 = 5;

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
    /// The chosen input that is not offered anymore, until it is back or the musician chooses
    /// again: without a word, the band would hear the default microphone.
    forgotten_input: Option<String>,
    output_device: Option<String>,
    input_channel: usize,
    /// Second channel (stereo pair right side, or track 2).
    input_channel_2: usize,
    /// Mono, stereo pair or two separate tracks.
    input_mode: InputMode,
    /// "Mixer" in the Channels menu: mix inputs here before sending; the result is
    /// sent in `input_mode` ("sent as").
    mixer: bool,
    /// Place of each card in the window, and the folded ones.
    layout: CardLayout,
    mixer_strips: [MixerStrip; MIXER_STRIPS],
    /// Instrument of each mixer strip (`Instrument::key`): the server shows what
    /// stands for them all (`ClientApp::sent_instruments`).
    strip_instruments: [String; MIXER_STRIPS],
    /// Cabinet file of the electric guitars (`cabinets`), per track and per strip; empty:
    /// the built-in speaker. Then the same for the basses.
    track_cabinets: [String; 2],
    strip_cabinets: [String; MIXER_STRIPS],
    track_bass_cabinets: [String; 2],
    strip_bass_cabinets: [String; MIXER_STRIPS],
    /// The same for their captured amps (`amps`); empty: the built-in amp.
    track_amps: [String; 2],
    strip_amps: [String; MIXER_STRIPS],
    track_bass_amps: [String; 2],
    strip_bass_amps: [String; MIXER_STRIPS],
    /// Sounds saved by the musician (`sounds`).
    saved_sounds: Vec<SavedSound>,
    /// Device buffer in frames, 0 = driver default.
    buffer: u32,
    jitter_frames: u32,
    /// Grow the jitter buffer after underruns, shrink back to `jitter_frames` when stable.
    auto_jitter: bool,
    /// Input gain of tracks 1 and 2 (dB), which a soundcheck may set.
    input_gain_db: [f32; 2],
    /// Volumes given to the others and to the server's sources ("You hear").
    hear: HearPrefs,
    /// Hearing oneself straight from this computer (0: off), and its mute.
    monitor_gain: f32,
    monitor_mute: bool,
    /// Reverb and other effects of tracks 1 and 2 (the strips of the input mixer have their
    /// own) while they are a voice, then while they are an electric guitar, a bass, an
    /// acoustic guitar.
    track_reverbs: [ReverbSend; 2],
    track_effects: [InputEffects; 2],
    track_guitar_reverbs: [ReverbSend; 2],
    track_guitar_effects: [InputEffects; 2],
    track_bass_reverbs: [ReverbSend; 2],
    track_bass_effects: [InputEffects; 2],
    track_acoustic_reverbs: [ReverbSend; 2],
    track_acoustic_effects: [InputEffects; 2],
    /// The local monitor plays the reverb and the echoes alone, while there are some.
    monitor_reverb_only: bool,
    /// Level of what one hears of oneself in practice.
    practice_volume: f32,
    /// Headphones level (linear).
    output_gain: f32,
    /// Hear oneself come back from the server.
    self_monitor: bool,
    /// Latency-compensated local metronome click, and its fine tuning (ms).
    local_click: bool,
    click_offset_ms: f32,
    /// Receive the band's mix in stereo (else its mono fold-down, half the download).
    stereo_mix: bool,
    /// Instrument of tracks 1 and 2 (`Instrument::key`, "" = not set), shown to the band.
    instruments: [String; 2],
    /// Tuner: strings tuned one semitone lower (E flat tuning).
    tuner_half_step_down: bool,
    /// Tuner: the bass has 5 strings (low B).
    tuner_five_string_bass: bool,
    /// Language of the window (`lang`), once chosen; empty: that of the computer.
    language: String,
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
        let layout = std::mem::take(&mut self.layout);
        // v4: "You send" and "You hear" are views, no longer cards of Setup.
        self.layout = match self.version {
            0..4 => layout.without_the_levels(),
            // v5: the connection quality takes the whole width.
            4 => layout.with_the_quality_below(),
            _ => layout.sanitized(),
        };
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
            forgotten_input: None,
            output_device: None,
            input_channel: 0,
            input_channel_2: 1,
            input_mode: InputMode::Mono,
            mixer: false,
            layout: CardLayout::default(),
            mixer_strips: [MixerStrip::default(); MIXER_STRIPS],
            strip_instruments: Default::default(),
            track_cabinets: Default::default(),
            strip_cabinets: Default::default(),
            track_bass_cabinets: Default::default(),
            strip_bass_cabinets: Default::default(),
            track_amps: Default::default(),
            strip_amps: Default::default(),
            track_bass_amps: Default::default(),
            strip_bass_amps: Default::default(),
            saved_sounds: Vec::new(),
            buffer: 128,
            jitter_frames: 2,
            auto_jitter: true,
            input_gain_db: [0.0; 2],
            hear: HearPrefs::default(),
            monitor_gain: 0.0,
            monitor_mute: false,
            track_reverbs: Default::default(),
            track_effects: Default::default(),
            track_guitar_reverbs: Default::default(),
            track_guitar_effects: Default::default(),
            track_bass_reverbs: Default::default(),
            track_bass_effects: Default::default(),
            track_acoustic_reverbs: Default::default(),
            track_acoustic_effects: Default::default(),
            monitor_reverb_only: false,
            // Not full: the first click may be with speakers on.
            practice_volume: 0.5,
            output_gain: 1.0,
            self_monitor: false,
            local_click: true,
            click_offset_ms: 0.0,
            stereo_mix: true,
            instruments: Default::default(),
            tuner_half_step_down: false,
            tuner_five_string_bass: false,
            language: String::new(),
        }
    }
}

/// What the window shows under its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Setup,
    Send,
    Hear,
    Diagnostics,
}

enum State {
    Idle,
    Connecting(Receiver<Result<Connection>>),
    Connected(Box<Session>),
    /// The sound card's driver is being tried.
    StartingPractice(Receiver<Result<AudioOptions>>),
    Practicing(Box<Practice>),
}

/// What a click asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Session,
    Practice,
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

/// Devices being listed on a helper thread: a driver may take seconds, or hang.
struct PendingListing {
    rx: Receiver<Result<Listing>>,
    /// The musician chose another host: its devices have other names.
    host_changed: bool,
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
    /// The devices are being looked for.
    listing: Option<PendingListing>,
    /// Clicked before the chosen device was known to be there.
    start_when_listed: Option<Start>,
    controls: Arc<AudioControls>,
    test_tone: bool,
    /// Not saved: the window opens on Setup, where one connects.
    view: View,
    /// Input whose effects are shown in You send.
    effects_input: usize,
    /// With the input mixer: that input is open, in place of all the strips.
    input_open: bool,
    /// Cabinet files handed to the audio callback.
    cabinets_sent: [Option<String>; MIXER_STRIPS],
    /// Why the one of an input could not be, for the instrument it had.
    cabinet_errors: [Option<(Source, String)>; MIXER_STRIPS],
    amps: amps::Amps,
    gallery: amp_block::Gallery,
    /// Saved sound chosen last: the name proposed by "Save as…".
    last_sound: String,
    sound_dialog: Option<SoundDialog>,
    credits_open: bool,
    /// Of the captured amps that are not included.
    download: online_amps::Download,
    state: State,
    error: Option<String>,
    input_meter: f32,
    input_meter_2: f32,
    output_meter: f32,
    /// Of each input, as it comes from the interface.
    raw_meters: [f32; MIXER_STRIPS],
    /// Of the mixer's strips: after the effects, before the fader (applied when drawn, so
    /// that the meter follows it at once).
    mixer_meters: [f32; MIXER_STRIPS],
    /// Peak hold of each mixer strip's meter: level and when it was reached.
    mixer_holds: [(f32, Instant); MIXER_STRIPS],
    /// When each strip's input last clipped.
    mixer_clips: [Option<Instant>; MIXER_STRIPS],
    /// Of the strips of You hear.
    band_meters: HashMap<u32, BandMeter>,
    diagnosis: Option<Diagnosis>,
    /// The tuner window, while open (only while connected or in practice).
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
    /// Height of each card's own content, from the last time it was drawn.
    card_heights: HashMap<Card, f32>,
    /// Server and user came from an `epicjam://` link (until the first connection).
    invited: bool,
    /// State shown by the connection button, and when it changed (egui time, seconds).
    connection_shown: (std::mem::Discriminant<State>, f64),
}

/// Window icon size (the window manager scales it down for the title bar).
const ICON_SIZE: u32 = 64;

/// Opens the window and blocks until it is closed. previous_crashed: the last run
/// did not end normally (see support::init_logging). invite: server and user from an
/// `epicjam://` link, filled in over the saved ones.
pub fn run(previous_crashed: bool, invite: Option<Invite>) -> Result<()> {
    crate::launcher::register_in_background();
    let icon = egui::IconData {
        rgba: nmp_icon::rgba(nmp_icon::App::Client, ICON_SIZE),
        width: ICON_SIZE,
        height: ICON_SIZE,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EpicJam")
            .with_app_id("epicjam")
            .with_icon(icon)
            .with_inner_size(WINDOW)
            .with_min_inner_size(MIN_WINDOW),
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
        // Menus open in full up to this height (400 by default: the instruments were cut).
        s.spacing.default_area_size.y = WINDOW.y;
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
        lang::choose(&settings.language);
        let mut app = Self::with_settings(settings, previous_crashed);
        app.invited = invited;
        app.hosts = audio::host_names();
        app.refresh_devices(&cc.egui_ctx, false);
        app
    }

    /// The window's state, without looking for audio devices.
    fn with_settings(settings: Settings, previous_crashed: bool) -> Self {
        let controls = Arc::new(AudioControls::new(
            settings.input_gain_db,
            settings.monitor_gain,
            false,
        ));
        controls.set_output_gain(settings.output_gain);
        Self {
            settings,
            password: String::new(),
            show_password: false,
            hosts: Vec::new(),
            preferred_host: String::new(),
            devices: DeviceList::default(),
            listing: None,
            start_when_listed: None,
            controls,
            test_tone: false,
            view: View::Setup,
            effects_input: 0,
            input_open: false,
            cabinets_sent: Default::default(),
            cabinet_errors: Default::default(),
            amps: Default::default(),
            gallery: Default::default(),
            last_sound: String::new(),
            sound_dialog: None,
            credits_open: false,
            download: Default::default(),
            state: State::Idle,
            error: None,
            input_meter: 0.0,
            input_meter_2: 0.0,
            output_meter: 0.0,
            raw_meters: [0.0; MIXER_STRIPS],
            mixer_meters: [0.0; MIXER_STRIPS],
            mixer_holds: [(0.0, Instant::now()); MIXER_STRIPS],
            mixer_clips: [None; MIXER_STRIPS],
            band_meters: HashMap::new(),
            diagnosis: None,
            tuner: None,
            history: History::default(),
            report: None,
            previous_crashed,
            drag: None,
            drop_slots: Vec::new(),
            card_heights: HashMap::new(),
            invited: false,
            connection_shown: (std::mem::discriminant(&State::Idle), f64::NEG_INFINITY),
        }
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
            Err(TryRecvError::Disconnected) => {
                Some(ReportState::Failed(t!("report.aborted").into()))
            }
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
        if let Some(info) = self.stream_info() {
            sections.push(("streams.txt", format!("{info:#?}\n")));
        }
        if let Some(session) = self.session() {
            let mut text = format!("{:#?}\n", session.status());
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
            Err(TryRecvError::Disconnected) => {
                Some(Diagnosis::Failed(t!("diagnosis.aborted").into()))
            }
        };
    }

    /// Host actually used: the user's choice, or ASIO/platform default when automatic.
    fn effective_host(&self) -> String {
        self.settings
            .host
            .clone()
            .unwrap_or_else(|| self.preferred_host.clone())
    }

    /// Looks for the audio devices; `poll_listing` gets them.
    fn refresh_devices(&mut self, ctx: &egui::Context, host_changed: bool) {
        let (tx, rx) = mpsc::channel();
        let host = self.settings.host.clone();
        let ctx = ctx.clone();
        let list = move || {
            let _ = tx.send(audio::list_for_window(host.as_deref()));
            ctx.request_repaint();
        };
        self.await_listing(rx, host_changed);
        // Only the ASIO drivers of Windows can take long, or hang.
        if cfg!(windows) {
            std::thread::spawn(list);
        } else {
            list();
            self.poll_listing();
        }
    }

    /// Waits for this list instead of the one that may be under way, whose change of host
    /// still counts: the selections are those of the host before it.
    fn await_listing(&mut self, rx: Receiver<Result<Listing>>, host_changed: bool) {
        let pending = self.listing.as_ref().is_some_and(|l| l.host_changed);
        let host_changed = host_changed || pending;
        if !host_changed && self.settings.input_device.is_none() {
            // It may be back: the choice again, unless this list says otherwise.
            self.settings.input_device = self.settings.forgotten_input.take();
        }
        self.listing = Some(PendingListing { rx, host_changed });
    }

    /// Takes the listed devices. Returns what waited for them.
    fn poll_listing(&mut self) -> Option<Start> {
        let pending = self.listing.as_ref()?;
        let result = match pending.rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(anyhow!(t!("devices.aborted"))),
        };
        let host_changed = pending.host_changed;
        self.listing = None;
        // Only if nothing was started meanwhile (Enter in the password field connects at once).
        let idle = matches!(self.state, State::Idle);
        let start = self.start_when_listed.take().filter(|_| idle);
        match result {
            Ok(listing) => self.set_devices(listing, host_changed, is_asio_driver),
            Err(e) => {
                if host_changed {
                    // Names of the host before: they mean nothing on this one.
                    self.settings.input_device = None;
                    self.settings.output_device = None;
                    self.settings.forgotten_input = None;
                    self.devices = DeviceList::default();
                }
                self.error = Some(t!("devices.cannot_list", error = format!("{e:#}")));
                return None;
            }
        }
        // The default microphone has just taken the place of the chosen input: the musician
        // must be told before anyone hears it.
        start.filter(|_| self.settings.forgotten_input.is_none())
    }

    fn set_devices(
        &mut self,
        listing: Listing,
        host_changed: bool,
        is_asio_driver: impl Fn(&str) -> bool,
    ) {
        self.preferred_host = listing.preferred;
        // Forget selections that do not exist on this host anymore, except an audio
        // interface that is only switched off: it is still the musician's choice.
        let keep = |sel: &mut Option<String>, list: &[DeviceInfo]| {
            let gone = sel.as_ref().is_some_and(|n| {
                !list.iter().any(|d| &d.name == n) && (host_changed || !is_asio_driver(n))
            });
            if gone {
                *sel = None;
            }
        };
        let input = self.settings.input_device.clone();
        keep(&mut self.settings.input_device, &listing.devices.inputs);
        if host_changed {
            // The names of another host mean nothing here: nothing to tell.
            self.settings.forgotten_input = None;
        } else if self.settings.input_device.is_none() && input.is_some() {
            self.settings.forgotten_input = input;
        }
        keep(&mut self.settings.output_device, &listing.devices.outputs);
        self.devices = listing.devices;
    }

    /// The chosen input, when it is not among the devices found.
    fn missing_input(&self) -> Option<&str> {
        let name = self.settings.input_device.as_deref()?;
        let found = self.devices.inputs.iter().any(|d| d.name == name);
        (!found && self.listing.is_none()).then_some(name)
    }

    /// What to know about the audio devices before connecting. An input no longer offered
    /// must not hide a driver left out: that may be why it is gone.
    fn device_notice(&self) -> Option<String> {
        if !matches!(self.state, State::Idle) || self.listing.is_some() {
            return None;
        }
        let forgotten = self
            .settings
            .forgotten_input
            .as_ref()
            .map(|name| t!("devices.forgotten", name = name));
        match (forgotten, self.interface_notice()) {
            (Some(forgotten), Some(interface)) => Some(format!("{forgotten} {interface}")),
            (forgotten, interface) => forgotten.or(interface),
        }
    }

    /// Why the audio interface is not there, and what to do.
    fn interface_notice(&self) -> Option<String> {
        let asio = audio::is_single_driver_host(&self.effective_host());
        let problem = self.devices.problem.as_deref();
        let mut text = match self.missing_input() {
            Some(name) => audio::not_found(name),
            // A driver left out matters only if nothing better is used.
            None if !asio && self.settings.host.is_none() => String::new(),
            None => return None,
        };
        if let Some(problem) = problem {
            text = format!("{text} {problem}").trim().to_owned();
        }
        if text.is_empty() {
            return None;
        }
        if !asio && cfg!(windows) {
            text += t!("devices.or_computer_sound");
        }
        Some(text)
    }

    /// Connect or Practice was clicked: at once, or after another look if the chosen device
    /// was not there (it may have been switched on since).
    fn start_clicked(&mut self, ctx: &egui::Context, start: Start) {
        if self.listing.is_none() && self.missing_input().is_none() {
            return self.start(ctx, start);
        }
        self.error = None;
        self.start_when_listed = Some(start);
        if self.listing.is_none() {
            self.refresh_devices(ctx, false);
        }
    }

    fn start(&mut self, ctx: &egui::Context, start: Start) {
        match start {
            Start::Session => self.connect(ctx),
            Start::Practice => self.start_practice(ctx),
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        self.error = None;
        // A click on Practice that still waits must not end this session later.
        self.start_when_listed = None;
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
        let mut audio = self.audio_options();
        std::thread::spawn(move || {
            // The driver first: nobody joins the band with an audio interface that is off.
            let result = audio::check_driver(&mut audio).and_then(|()| {
                Connection::connect(&server, &name, &password, flags, CONNECT_TIMEOUT)
            });
            let _ = tx.send(result);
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
            self.error = Some(t!("header.closed_reconnect", reason = e));
            return;
        }
        if let Some(why) = self.session().and_then(|s| s.status().closed) {
            tracing::warn!("{why}: session closed");
            self.state = State::Idle;
            self.error = Some(t!("header.closed", reason = why));
            return;
        }
        let State::Connecting(rx) = &self.state else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow!(t!("header.connect_aborted"))),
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
                session.set_instruments(self.sent_instruments());
                session.set_hear(&self.settings.hear, self.settings.self_monitor);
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

    /// Input channels of the selected device. Unknown while it is looked for or switched
    /// off: enough for the saved channels, which must still be there when it is back.
    fn input_channels(&self) -> usize {
        if let Some(device) = self.selected_input() {
            return device.channels.max(1) as usize;
        }
        let s = &self.settings;
        let strips = if s.mixer { MIXER_STRIPS } else { 0 };
        (s.input_channel.max(s.input_channel_2) + 1)
            .max(strips)
            .max(2)
    }

    /// Strips of the input mixer: one per input, at most [`MIXER_STRIPS`]; 0 when the
    /// mixer is off.
    fn mixer_strip_count(&self) -> usize {
        mixer_strips_for(self.settings.mixer, self.input_channels())
    }

    /// Instrument of each track, as the server's console shows it. With the input mixer
    /// it follows from the instruments of the strips sent to that track, muted or not (a
    /// mute must not change the musician's picture).
    fn sent_instruments(&self) -> [Instrument; 2] {
        let count = self.mixer_strip_count();
        if count == 0 {
            return self.settings.instruments();
        }
        let split = self.settings.input_mode == InputMode::Split;
        let strips = &self.settings.mixer_strips[..count];
        [0, 1].map(|track| {
            let sent = |s: &MixerStrip| !split || usize::from(s.track == 1) == track;
            let inputs = strips.iter().zip(&self.settings.strip_instruments);
            Instrument::of_mix(
                inputs
                    .filter(|(s, _)| sent(s))
                    .map(|(_, key)| Instrument::from_key(key).unwrap_or_default()),
            )
        })
    }

    /// Level of each input in what is sent and in its reverb, if its instrument has one.
    fn input_mix(&self) -> InputMix {
        let mode = self.settings.input_mode;
        let count = self.mixer_strip_count();
        if count == 0 {
            return audio::reverb_coefficients([0, 1].map(|t| self.reverb_of(t)), mode);
        }
        let mut reverbs = [ReverbSend::default(); MIXER_STRIPS];
        for (i, r) in reverbs[..count].iter_mut().enumerate() {
            *r = self.reverb_of(i);
        }
        audio::mixer_coefficients(&self.settings.mixer_strips[..count], &reverbs, mode)
    }

    fn update_meters(&mut self) {
        self.input_meter = (self.input_meter * METER_DECAY).max(self.controls.take_input_peak());
        self.input_meter_2 =
            (self.input_meter_2 * METER_DECAY).max(self.controls.take_input_peak_2());
        self.output_meter = (self.output_meter * METER_DECAY).max(self.controls.take_output_peak());
        let now = Instant::now();
        // The CLIP lights are those of the strips: without them, nothing to remember.
        let mixer = self.mixer_strip_count() > 0;
        for (i, (m, hold)) in self
            .mixer_meters
            .iter_mut()
            .zip(&mut self.mixer_holds)
            .enumerate()
        {
            let [input, peak] = self.controls.take_mixer_peak(i);
            if mixer && input >= CLIP_PEAK {
                self.mixer_clips[i] = Some(now);
            }
            let raw = &mut self.raw_meters[i];
            *raw = (*raw * METER_DECAY).max(input);
            *m = (*m * METER_DECAY).max(peak);
            if peak >= hold.0 || now.duration_since(hold.1) > PEAK_HOLD {
                *hold = (peak, now);
            }
        }
        // Mixer levels and effects are applied live: a few atomic stores per redraw.
        self.send_effects();
        self.apply_monitor();
        // What the band sees follows the strips and their tracks.
        if let Some(session) = self.session() {
            session.set_instruments(self.sent_instruments());
        }
        let band = self.session().and_then(|s| s.band());
        self.update_band_meters(band.as_ref(), now);
        // The gains may be set remotely (soundcheck): show and save what is actually
        // applied.
        for t in 0..2 {
            self.settings.input_gain_db[t] = self.controls.input_gain_db(t);
        }
    }

    fn session(&self) -> Option<&Session> {
        match &self.state {
            State::Connected(s) => Some(s),
            _ => None,
        }
    }

    /// The sound card is open: with the band, or in practice.
    fn playing(&self) -> bool {
        matches!(self.state, State::Connected(_) | State::Practicing(_))
    }

    fn stream_info(&self) -> Option<&StreamInfo> {
        match &self.state {
            State::Connected(s) => s.stream_info(),
            State::Practicing(p) => p.stream_info(),
            _ => None,
        }
    }

    /// Sample rates of the input and the output.
    fn device_rates(&self) -> [u32; 2] {
        self.stream_info()
            .map_or([SAMPLE_RATE; 2], |i| [i.input_rate, i.output_rate])
    }

    // ---------- Header and status bar ----------

    /// Logo, views, and the connection: the same in every view.
    fn header(&mut self, ui: &mut Ui) {
        let wide = ui.available_width() >= MIN_HEADER_WIDTH;
        ui.horizontal(|ui| {
            ui.set_min_height(HEADER_H);
            logo(ui);
            if wide {
                ui.add_space(4.0);
                self.tabs(ui);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.connection(ui);
            });
        });
        if !wide {
            ui.horizontal(|ui| self.tabs(ui));
        }
        self.notices(ui);
    }

    fn tabs(&mut self, ui: &mut Ui) {
        egui::Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (view, name) in [
                    (View::Setup, t!("tab.setup")),
                    (View::Send, t!("tab.send")),
                    (View::Hear, t!("tab.hear")),
                    (View::Diagnostics, t!("tab.diagnostics")),
                ] {
                    let on = self.view == view;
                    let tab =
                        egui::Button::new(RichText::new(name).color(if on { FG } else { MUTED }))
                            .fill(if on { HOVER } else { Color32::TRANSPARENT })
                            .stroke(Stroke::NONE)
                            .min_size(vec2(0.0, HEADER_H - 6.0));
                    let about = match view {
                        View::Setup => t!("tab.setup_tip"),
                        View::Send => t!("tab.send_tip"),
                        View::Hear => t!("tab.hear_tip"),
                        View::Diagnostics => t!("tab.diagnostics_tip"),
                    };
                    if ui.add(tab).on_hover_text(about).clicked() {
                        self.view = view;
                    }
                }
            });
    }

    /// Connect / Disconnect, Practice, and who is connected where, from the right. Practice
    /// and a session share the sound card: one waits for the end of the other. A soundcheck,
    /// or an admin's mute, takes the place of the names: it must be seen while playing, and it moves
    /// nothing under the musician's mouse.
    fn connection(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let size = vec2(104.0, HEADER_H);
        let now = ui.input(|i| i.time);
        let shown = std::mem::discriminant(&self.state);
        if shown != self.connection_shown.0 {
            self.connection_shown = (shown, now);
        }
        let armed = now - self.connection_shown.1 >= CONNECTION_BUTTON_GUARD;
        let (text, color) = match &self.state {
            State::Idle => {
                let connect =
                    egui::Button::new(RichText::new(t!("header.connect")).strong().color(BG))
                        .fill(ACCENT)
                        .corner_radius(CornerRadius::same(10))
                        .min_size(size);
                if ui.add(connect).clicked() && armed {
                    self.start_clicked(&ctx, Start::Session);
                }
                if ui
                    .add(egui::Button::new(t!("header.practice")).min_size(size))
                    .on_hover_text(t!("header.practice_tip"))
                    .clicked()
                    && armed
                {
                    self.start_clicked(&ctx, Start::Practice);
                }
                if self.listing.is_some() {
                    ui.spinner();
                    (t!("header.looking").to_owned(), WARN)
                } else {
                    (t!("header.offline").to_owned(), DIM)
                }
            }
            State::Connecting(_) => {
                if ui
                    .add(egui::Button::new(t!("header.cancel")).min_size(size))
                    .clicked()
                    && armed
                {
                    self.state = State::Idle;
                }
                ui.spinner();
                (t!("header.connecting").to_owned(), WARN)
            }
            State::Connected(_) => {
                if ui
                    .add(egui::Button::new(t!("header.disconnect")).min_size(size))
                    .clicked()
                    && armed
                {
                    self.state = State::Idle;
                }
                let s = &self.settings;
                let text = t!(
                    "header.who_where",
                    name = s.name.trim(),
                    server = s.server.trim()
                );
                // Names and soundcheck news matter more than a button that waits.
                let news = self.soundcheck().filter(|n| n.in_header);
                let shown = match &news {
                    _ if self.muted_by_admin() => t!("header.muted"),
                    Some(n) => &n.text,
                    None => &text,
                };
                let room = pill_width(ui, shown);
                if ui.available_width() >= size.x + room + 2.0 * ui.spacing().item_spacing.x {
                    ui.add_enabled(
                        false,
                        egui::Button::new(t!("header.practice")).min_size(size),
                    )
                    .on_disabled_hover_text(t!("practice.disconnect_first"));
                }
                (text, OK)
            }
            State::StartingPractice(_) | State::Practicing(_) => {
                ui.add_enabled(
                    false,
                    egui::Button::new(t!("header.connect")).min_size(size),
                )
                .on_disabled_hover_text(t!("practice.stop_first"));
                let starting = matches!(self.state, State::StartingPractice(_));
                let stop = if starting {
                    egui::Button::new(t!("header.cancel"))
                } else {
                    egui::Button::new(RichText::new(t!("header.stop_practice")).strong().color(BG))
                        .fill(WARN)
                        .corner_radius(CornerRadius::same(10))
                };
                if ui.add(stop.min_size(size)).clicked() && armed {
                    self.state = State::Idle;
                }
                if starting {
                    ui.spinner();
                    (t!("header.opening").to_owned(), WARN)
                } else {
                    (t!("header.practicing").to_owned(), WARN)
                }
            }
        };
        match self.soundcheck() {
            _ if self.muted_by_admin() => {
                pill(ui, t!("header.muted"), BAD, BAD).on_hover_text(t!("header.muted_tip"))
            }
            Some(news) if news.in_header => {
                pill(ui, &news.text, news.color, news.color).on_hover_text(news.lines.join("\n"))
            }
            // Two buttons leave no room for it next to the logo of a narrow window; they say
            // enough.
            _ if ui.available_width() < pill_width(ui, &text).min(MIN_PILL_WIDTH) => return,
            _ => pill(ui, &text, color, MUTED),
        };
    }

    fn muted_by_admin(&self) -> bool {
        self.session().is_some_and(|s| s.status().muted_by_admin)
    }

    /// Soundcheck news from the server: running (play now), then the results.
    fn soundcheck(&self) -> Option<SoundcheckNews> {
        let (info, age) = self.session()?.status().soundcheck?;
        SoundcheckNews::new(&info, age)
    }

    /// What must be read whatever the view: errors, and soundcheck results that ask
    /// the musician to do something.
    fn notices(&self, ui: &mut Ui) {
        if let Some(err) = &self.error {
            ui.label(RichText::new(err).color(BAD));
        } else if let Some(notice) = self.device_notice() {
            ui.label(RichText::new(notice).color(WARN));
        }
        if let Some(news) = self.soundcheck().filter(|n| !n.in_header) {
            for line in news.lines {
                ui.label(RichText::new(t!("soundcheck.line", text = line)).color(news.color));
            }
        }
    }

    /// The test tone is easily forgotten, and the band hears it: said in every view.
    fn test_tone_reminder(&mut self, ui: &mut Ui) {
        let text = RichText::new(t!("test_tone.on"))
            .size(12.0)
            .strong()
            .color(BG);
        let button = egui::Button::new(text)
            .fill(WARN)
            .min_size(vec2(0.0, STATUS_H - 8.0));
        ui.spacing_mut().button_padding = vec2(8.0, 0.0);
        ui.spacing_mut().interact_size.y = STATUS_H - 8.0;
        if ui
            .add(button)
            .on_hover_text(t!("test_tone.on_tip"))
            .clicked()
        {
            self.view = View::Diagnostics;
        }
        ui.add_space(6.0);
    }

    /// Health of the link in one line; a click opens the details.
    fn status_bar(&mut self, ui: &mut Ui) {
        let practice = matches!(self.state, State::Practicing(_));
        let fill = if practice {
            STATUS_BAR.lerp_to_gamma(WARN, 0.12)
        } else {
            STATUS_BAR
        };
        let frame = egui::Frame::new()
            .fill(fill)
            .inner_margin(Margin::symmetric(14, 0));
        let bar = egui::Panel::bottom("status")
            .exact_size(STATUS_H)
            .resizable(false)
            .frame(frame)
            .show(ui, |ui| {
                if practice {
                    ui.horizontal_centered(|ui| self.practice_items(ui));
                    return;
                }
                // The whole bar is one button.
                ui.style_mut().interaction.selectable_labels = false;
                ui.horizontal_centered(|ui| {
                    if self.test_tone {
                        self.test_tone_reminder(ui);
                    }
                    match self.session().map(Session::status) {
                        Some(s) => self.status_items(ui, &s),
                        None => {
                            let text = t!("status.connect_first");
                            ui.label(RichText::new(text).size(12.0).color(DIM));
                        }
                    }
                });
            });
        if practice {
            // It holds a slider.
            return;
        }
        if ui
            .interact(
                bar.response.rect,
                egui::Id::unique("status-bar"),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(t!("status.details"))
            .clicked()
        {
            self.view = View::Diagnostics;
        }
    }

    fn status_items(&self, ui: &mut Ui, s: &SessionStatus) {
        let wide = ui.available_width() >= MIN_STATUS_WIDTH;
        ui.spacing_mut().item_spacing.x = 5.0;
        let item = |ui: &mut Ui, name: &str, short: &str, value: String, color| {
            let name = if wide { name } else { short };
            ui.label(RichText::new(name).size(12.0).color(MUTED));
            ui.label(RichText::new(value).size(12.0).strong().color(color));
            ui.add_space(if wide { 14.0 } else { 6.0 });
        };
        let (rtt, color) = match s.rtt_ms {
            Some(r) => (format!("{r:.1} ms"), quality_color(r, 40.0, 80.0)),
            None => ("-".to_owned(), MUTED),
        };
        item(
            ui,
            t!("stats.round_trip"),
            t!("stats.round_trip_short"),
            rtt,
            color,
        );
        let jitter = format!("{:.1} ms", s.jb_target_ms());
        item(ui, t!("stats.jitter"), t!("stats.jitter_short"), jitter, FG);
        let (_, _, block_ms) = self.device_block();
        let color = quality_color(block_ms, 4.0, 8.0);
        item(
            ui,
            t!("stats.block"),
            t!("stats.block_short"),
            format!("{block_ms:.1} ms"),
            color,
        );
        if link_lost(s) {
            let text = RichText::new(t!("stats.no_audio")).size(12.0);
            ui.label(text.strong().color(BAD));
            return;
        }
        let recent = self.history.recent(WINDOW_S);
        let color = quality_color(recent as f64, 1.0, 20.0);
        item(
            ui,
            t!("stats.dropouts"),
            t!("stats.dropouts_short"),
            recent.to_string(),
            color,
        );
        if wide {
            let [up, down] = self.history.rates_bps();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = t!(
                    "stats.rates",
                    up = format_rate(up),
                    down = format_rate(down)
                );
                ui.label(RichText::new(text).size(12.0).color(MUTED));
            });
        }
    }

    // ---------- Setup ----------

    /// Server and sound card (fixed while connected), connection quality.
    fn setup_view(&mut self, ui: &mut Ui, height: f32) {
        if self.previous_crashed {
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.crash_card(ui);
            });
            ui.add_space(GAP);
        }
        self.cards(ui);
        self.footer(
            ui,
            height,
            if matches!(self.state, State::Idle) {
                t!("setup.tips")
            } else if self.practicing() {
                t!("setup.stop_practice_first")
            } else {
                t!("setup.disconnect_first")
            },
        );
    }

    /// Last line of a view with cards: at the bottom of the `height` of the view, or after the
    /// cards when they take more.
    fn footer(&mut self, ui: &mut Ui, height: f32, text: &str) {
        let line = vec2(ui.available_width(), FOOTER_H);
        let used = ui.cursor().top() - ui.min_rect().top();
        ui.add_space((height - used - line.y).max(0.0));
        ui.allocate_ui_with_layout(line, Layout::right_to_left(Align::Center), |ui| {
            // Its buttons and its menu have the same height.
            ui.spacing_mut().interact_size.y = FOOTER_H;
            ui.spacing_mut().button_padding = vec2(10.0, 2.0);
            self.credits_button(ui);
            if self.view == View::Setup {
                self.language_menu(ui);
            }
            if self.settings.layout != CardLayout::default()
                && ui
                    .button(RichText::new(t!("cards.reset")).size(12.5))
                    .on_hover_text(t!("cards.reset_tip"))
                    .clicked()
            {
                self.settings.layout = CardLayout::default();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let text = RichText::new(text).color(DIM).size(12.0);
                ui.add(egui::Label::new(text).truncate());
            });
        });
    }

    fn session_card(&mut self, ui: &mut Ui) {
        let idle = matches!(self.state, State::Idle);
        let mut submit = false;
        ui.add_enabled_ui(idle, |ui| {
            egui::Grid::new("session")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label(RichText::new(t!("server.address")).color(MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.server)
                            .hint_text(t!("server.address_hint", port = DEFAULT_AUDIO_PORT))
                            .desired_width(f32::INFINITY),
                    );
                    ui.end_row();
                    ui.label(RichText::new(t!("server.user")).color(MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.name)
                            .desired_width(f32::INFINITY),
                    );
                    ui.end_row();
                    ui.label(RichText::new(t!("server.password")).color(MUTED));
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
        });
        if self.invited {
            // A link can come from any web page: the musician checks where they connect.
            ui.label(RichText::new(t!("server.invited")).size(12.0).color(WARN));
        }
        if submit {
            let ctx = ui.ctx().clone();
            self.connect(&ctx);
        }
        if let State::Connected(session) = &self.state {
            let s = session.status();
            ui.add_space(4.0);
            ui.label(
                RichText::new(t!(
                    "server.connected",
                    name = self.settings.name.trim(),
                    number = s.client_id
                ))
                .size(12.0)
                .color(MUTED),
            )
            .on_hover_text(t!("server.connected_tip"));
            let [up, down] = self.history.rates_bps();
            ui.label(
                RichText::new(t!(
                    "server.traffic",
                    sent = format_bytes(s.tx_bytes),
                    up = format_rate(up),
                    received = format_bytes(s.rx_bytes),
                    down = format_rate(down)
                ))
                .size(12.0)
                .color(MUTED),
            )
            .on_hover_text(t!(
                "server.traffic_tip",
                sent = s.tx_packets,
                received = s.rx_packets,
                silent_sent = format_args!("{:.0}", percent(s.tx_silent, s.tx_packets)),
                silent_received = format_args!("{:.0}", percent(s.rx_silent, s.rx_packets))
            ));
        }
    }

    fn audio_card(&mut self, ui: &mut Ui) {
        let idle = matches!(self.state, State::Idle);
        let mut host_changed = false;
        let mut refresh = false;
        // Sizes the input driver accepted when the list was made (ASIO drivers often
        // accept only the one of their control panel).
        let accepted = self.selected_input().and_then(|d| d.buffer_range);
        ui.add_enabled_ui(idle, |ui| {
            egui::Grid::new("devices")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label(RichText::new(t!("audio.driver")).color(MUTED));
                    let auto = t!("audio.driver_auto", name = self.preferred_host);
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
                        .on_hover_text(t!("audio.driver_tip"));
                    ui.end_row();

                    ui.label(RichText::new(t!("audio.input")).color(MUTED));
                    if device_combo(
                        ui,
                        "input",
                        &mut self.settings.input_device,
                        &self.devices.inputs,
                    ) {
                        self.settings.forgotten_input = None;
                    }
                    ui.end_row();

                    ui.label(RichText::new(t!("audio.channels")).color(MUTED));
                    let channels = self.input_channels();
                    self.channel_row(ui, channels);
                    ui.end_row();

                    ui.label(RichText::new(t!("audio.output")).color(MUTED));
                    if audio::is_single_driver_host(&self.effective_host()) {
                        ui.label(RichText::new(t!("audio.same_driver")).color(DIM));
                    } else {
                        device_combo(
                            ui,
                            "output",
                            &mut self.settings.output_device,
                            &self.devices.outputs,
                        );
                    }
                    ui.end_row();

                    ui.label(RichText::new(t!("audio.buffer")).color(MUTED));
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("buffer")
                            .width(190.0)
                            .selected_text(buffer_label(self.settings.buffer))
                            .show_ui(ui, |ui| {
                                for b in BUFFER_CHOICES {
                                    let refused = b != 0
                                        && accepted.is_some_and(|(lo, hi)| !(lo..=hi).contains(&b));
                                    let text = if refused {
                                        t!("audio.buffer_refused", size = buffer_label(b))
                                    } else {
                                        buffer_label(b)
                                    };
                                    ui.selectable_value(&mut self.settings.buffer, b, text);
                                }
                            })
                            .response
                            .on_hover_text(match accepted {
                                Some((lo, hi)) => {
                                    t!("audio.buffer_range_tip", least = lo, most = hi)
                                }
                                None => t!("audio.buffer_tip").into(),
                            });
                        refresh = ui
                            .button(t!("audio.refresh"))
                            .on_hover_text(t!("audio.refresh_tip"))
                            .clicked();
                    });
                    ui.end_row();
                });
        });
        if host_changed || refresh {
            self.error = None;
            self.refresh_devices(ui.ctx(), host_changed);
        }
        if let Some(info) = self.stream_info() {
            ui.add_space(4.0);
            let rates = if info.input_rate == info.output_rate {
                format!("{:.1} kHz", info.input_rate as f64 / 1000.0)
            } else {
                t!(
                    "audio.two_rates",
                    input = format_args!("{:.1}", info.input_rate as f64 / 1000.0),
                    output = format_args!("{:.1}", info.output_rate as f64 / 1000.0)
                )
            };
            let (text, color) = if info.resampling() {
                (
                    t!("audio.resampled", driver = info.host, rate = rates),
                    WARN,
                )
            } else {
                (t!("audio.native", driver = info.host, rate = rates), OK)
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
                    t!("audio.mixer")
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
                        // The mixer keeps the last mode as its "sent as" format.
                        if ui.selectable_label(mixer, t!("audio.mixer")).clicked() {
                            s.mixer = true;
                        }
                    })
                    .response
                    .on_hover_text(t!("audio.mode_tip"));
            }
            if mixer {
                ui.label(RichText::new(t!("audio.sent_as")).color(DIM));
                egui::ComboBox::from_id_salt("mixer-send-as")
                    .width(96.0)
                    .selected_text(input_mode_label(s.input_mode))
                    .show_ui(ui, |ui| {
                        for m in [InputMode::Mono, InputMode::Stereo, InputMode::Split] {
                            ui.selectable_value(&mut s.input_mode, m, input_mode_label(m));
                        }
                    })
                    .response
                    .on_hover_text(t!("audio.sent_as_tip"));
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

    // ---------- Diagnostics ----------

    fn diagnostics_view(&mut self, ui: &mut Ui, height: f32) {
        self.cards(ui);
        self.footer(ui, height, "");
    }

    /// Rate, size (frames) and duration (ms) of the blocks the input driver delivers.
    fn device_block(&self) -> (u32, u32, f64) {
        let [rate, _] = self.device_rates();
        let (block, _) = self.controls.device_blocks();
        (rate, block, block as f64 * 1000.0 / rate as f64)
    }

    fn stat_tiles(&self, ui: &mut Ui, s: &SessionStatus) {
        // 4 tiles per row, or 2 rows of 2 on narrow windows.
        let per_row = if ui.available_width() / 4.0 < MIN_TILE_WIDTH {
            2
        } else {
            4
        };
        let width = (ui.available_width() - GAP * (per_row as f32 - 1.0)) / per_row as f32;
        for first in (0..4).step_by(per_row) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for i in first..first + per_row {
                    ui.allocate_ui_with_layout(
                        vec2(width, TILE_H),
                        Layout::top_down(Align::Min),
                        |ui| {
                            tile_frame().show(ui, |ui| {
                                let inner =
                                    vec2(width, TILE_H) - vec2(2.0, 2.0) * (PAD as f32 + 1.0);
                                ui.set_width(inner.x);
                                ui.set_min_height(inner.y);
                                self.stat_tile(ui, s, i);
                            });
                        },
                    );
                }
            });
        }
    }

    fn stat_tile(&self, ui: &mut Ui, s: &SessionStatus, index: usize) {
        let (rate, block_in, block_ms) = self.device_block();
        let link_lost = link_lost(s);
        let rtt = s.rtt_ms.map_or("-".to_owned(), |r| format!("{r:.1}"));
        let rtt_color = s.rtt_ms.map_or(MUTED, |r| quality_color(r, 40.0, 80.0));
        match index {
            0 => stat(
                ui,
                t!("stats.round_trip"),
                &rtt,
                "ms",
                rtt_color,
                // Plain words: egui's bundled fonts have no arrow glyphs.
                &t!("stats.codecs", up = s.up_codec, down = s.down_codec),
            ),
            1 => stat(
                ui,
                t!("stats.jitter"),
                &format!("{:.1}", s.jb_target_ms()),
                "ms",
                FG,
                &t!(
                    "stats.jitter_detail",
                    depth = s.jb_depth,
                    target = if s.jb_auto {
                        t!("stats.auto", target = s.jb_target)
                    } else {
                        s.jb_target.to_string()
                    },
                    mix = if s.stereo {
                        t!("stats.stereo")
                    } else {
                        t!("stats.mono")
                    },
                    drift = format_args!("{:+.0}", s.drift_ppm)
                ),
            ),
            2 => stat(
                ui,
                t!("stats.block"),
                &format!("{block_ms:.1}"),
                "ms",
                quality_color(block_ms, 4.0, 8.0),
                &t!(
                    "stats.block_detail",
                    samples = block_in,
                    rate = format_args!("{:.1}", rate as f64 / 1000.0)
                ),
            ),
            _ => {
                // A total since the start hides whether a problem is still going on:
                // show the recent window and the per-second curve.
                let recent = self.history.recent(WINDOW_S);
                label(ui, t!("stats.dropouts"));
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
                        RichText::new(t!("stats.recent", seconds = WINDOW_S))
                            .size(13.0)
                            .color(MUTED),
                    );
                });
                sparkline(ui, self.history.per_second());
                let sub = if link_lost {
                    t!("stats.no_audio").to_owned()
                } else {
                    t!("stats.total", total = s.dropouts())
                };
                ui.label(RichText::new(sub).size(12.0).color(MUTED))
                    .on_hover_text(t!(
                        "stats.dropouts_tip",
                        lost = s.jitter.lost,
                        underruns = s.jitter.underruns,
                        late = s.jitter.late,
                        recovered = s.jitter.recovered
                    ));
            }
        }
    }

    /// The previous run ended without its clean-exit mark (crash or forced stop).
    fn crash_card(&mut self, ui: &mut Ui) {
        label(ui, t!("crash.title"));
        ui.label(RichText::new(t!("crash.text")).color(WARN));
        ui.horizontal(|ui| {
            if ui.button(t!("report.create")).clicked() {
                self.start_report(ui.ctx());
                self.previous_crashed = false;
                // Where the report's file is shown.
                self.view = View::Diagnostics;
            }
            if ui.button(t!("crash.dismiss")).clicked() {
                self.previous_crashed = false;
            }
        });
    }

    /// Troubleshooting archive: logs, machine, audio setup and session in one file.
    fn troubleshooting_card(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let writing = matches!(self.report, Some(ReportState::Writing(_)));
            if ui
                .add_enabled(!writing, egui::Button::new(t!("report.create")))
                .on_hover_text(t!("report.create_tip"))
                .clicked()
            {
                self.start_report(ui.ctx());
            }
            let mut reveal = None;
            match &self.report {
                None => {
                    ui.label(
                        RichText::new(t!(
                            "report.logs",
                            folder = crate::support::log_target().dir().display()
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
                        RichText::new(t!("report.saved", file = path.display()))
                            .size(12.0)
                            .color(OK),
                    );
                    if ui.button(t!("report.show")).clicked() {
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
        let auto = if self.settings.host.is_none() {
            " (auto)"
        } else {
            ""
        };
        ui.label(
            RichText::new(format!(
                "v{} · id {} · {}{auto} · {} kHz network",
                crate::build_info::VERSION,
                crate::build_info::fingerprint(),
                self.effective_host(),
                SAMPLE_RATE / 1000
            ))
            .color(DIM)
            .size(12.0)
            .monospace(),
        )
        .on_hover_text(t!(
            "troubleshooting.version_tip",
            version = crate::build_info::summary()
        ));
    }

    fn diagnosis_card(&mut self, ui: &mut Ui) {
        let running = matches!(self.diagnosis, Some(Diagnosis::Running { .. }));
        let ready = self.session().is_some() && !running;
        if ui
            .add_enabled(ready, egui::Button::new(t!("diagnosis.start")))
            .on_hover_text(t!("diagnosis.start_tip"))
            .on_disabled_hover_text(if running {
                t!("diagnosis.measuring")
            } else {
                t!("diagnosis.connect_first")
            })
            .clicked()
        {
            let ctx = ui.ctx().clone();
            self.start_diagnosis(&ctx);
        }
        match &self.diagnosis {
            None => {}
            Some(Diagnosis::Running { started, .. }) => {
                let left = crate::diag::DURATION.saturating_sub(started.elapsed());
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(t!("diagnosis.remaining", seconds = left.as_secs() + 1))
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

impl ClientApp {
    /// Cards of the current view: the two top columns (one under the other on a narrow
    /// window), then the full-width cards.
    fn cards(&mut self, ui: &mut Ui) {
        self.scroll_while_dragging(ui);
        ui.spacing_mut().item_spacing.y = 0.0;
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
                        |ui| self.zone(ui, zone, width, true),
                    );
                }
            });
        } else {
            self.zone(ui, Zone::Left, avail, false);
            self.zone(ui, Zone::Right, avail, false);
        }
        self.zone(ui, Zone::Wide, avail, false);
    }

    /// Content height that lines `card` up with the one beside it in the other column:
    /// the taller of the two, whatever each shows (a second track adds rows to one only).
    /// `None`: nothing beside it, or one of them is folded.
    fn row_height(&self, card: Card) -> Option<f32> {
        let layout = &self.settings.layout;
        let shown = |zone| {
            let mut cards = layout.cards(zone);
            cards.retain(|c| c.view() == self.view);
            cards
        };
        let pair = shown(Zone::Left)
            .into_iter()
            .zip(shown(Zone::Right))
            .find(|&(l, r)| l == card || r == card)?;
        if layout.is_collapsed(pair.0) || layout.is_collapsed(pair.1) {
            return None;
        }
        let height = |c| self.card_heights.get(&c).copied();
        Some(height(pair.0)?.max(height(pair.1)?))
    }

    /// `side_by_side`: the other column is drawn next to this one.
    fn zone(&mut self, ui: &mut Ui, zone: Zone, width: f32, side_by_side: bool) {
        let cards = self.settings.layout.cards(zone);
        for (index, &card) in cards.iter().enumerate() {
            // Another view's card keeps its place in the list.
            if card.view() != self.view {
                continue;
            }
            let rect = card_frame()
                .show(ui, |ui| {
                    ui.set_width(width - 2.0 * PAD as f32 - 2.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    self.card(ui, card);
                    let own = ui.min_rect().height();
                    if self.card_heights.insert(card, own) != Some(own) {
                        // The card beside it follows in the next frame.
                        ui.ctx().request_repaint();
                    }
                    if let Some(height) = self.row_height(card).filter(|_| side_by_side) {
                        let full = egui::Rect::from_min_size(ui.min_rect().min, vec2(0.0, height));
                        ui.expand_to_include_rect(full);
                    }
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
                Zone::Wide => t!("cards.full_width"),
                _ => t!("cards.this_column"),
            };
            p.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                t!("cards.drop", card = dragged.title(), place = text),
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
    fn card(&mut self, ui: &mut Ui, card: Card) {
        let folded = self.settings.layout.is_collapsed(card);
        let (fold, grip) = card_title(ui, card, folded);
        if fold {
            self.settings.layout.set_collapsed(card, !folded);
        }
        if grip.drag_started() {
            self.drag = Some(card);
        }
        if folded {
            return;
        }
        match card {
            Card::Session => self.session_card(ui),
            Card::Audio => self.audio_card(ui),
            Card::Quality => self.quality_card(ui),
            Card::Test => self.test_card(ui),
            Card::Stats => match self.session().map(Session::status) {
                Some(s) => self.stat_tiles(ui, &s),
                None => {
                    ui.label(RichText::new(t!("status.connect_first")).color(DIM));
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
        ui.label(RichText::new(t!("diagnosis.total")).color(MUTED));
    });
    ui.label(
        RichText::new(t!(
            "diagnosis.link",
            up = a.up_codec,
            up_loss = format_args!("{:.1}", a.up_loss_pct),
            down = a.down_codec,
            down_loss = format_args!("{:.1}", a.down_loss_pct)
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
                let arrow = if s.path == Path::Up {
                    t!("diagnosis.up")
                } else {
                    t!("diagnosis.down")
                };
                ui.label(RichText::new(arrow).color(MUTED))
                    .on_hover_text(if s.path == Path::Up {
                        t!("diagnosis.up_tip")
                    } else {
                        t!("diagnosis.down_tip")
                    });
                ui.label(RichText::new(lang::stage(s)).color(color));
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
        ui.label(RichText::new(format!("•  {}", lang::finding(f))).color(MUTED));
    }
}

impl ClientApp {
    /// The whole window. Returns how much the view is taller than its room (it then
    /// scrolls): only in small windows, see `fit_tests`.
    fn page(&mut self, ui: &mut Ui) -> f32 {
        self.status_bar(ui);
        let frame = egui::Frame::new()
            .fill(BG)
            .inner_margin(Margin::symmetric(MARGIN as i8, GAP as i8));
        egui::CentralPanel::default()
            .frame(frame)
            .show(ui, |ui| {
                self.header(ui);
                ui.add_space(GAP - ui.spacing().item_spacing.y);
                let height = ui.available_height();
                let view = egui::ScrollArea::vertical()
                    .id_salt(self.view as u8)
                    .auto_shrink(false)
                    .show(ui, |ui| match self.view {
                        View::Setup => self.setup_view(ui, height),
                        View::Send => self.send_view(ui, height),
                        View::Hear => self.hear_view(ui, height),
                        View::Diagnostics => self.diagnostics_view(ui, height),
                    });
                self.show_sound_dialog(ui.ctx());
                self.show_credits(ui.ctx());
                self.show_download(ui.ctx());
                view.content_size.y - height
            })
            .inner
    }
}

/// A soundcheck, as the header or a notice shows it.
struct SoundcheckNews {
    /// Full text, one line per track.
    lines: Vec<String>,
    text: String,
    color: Color32,
    /// Short enough for the header; advice to read in full goes in a notice.
    in_header: bool,
}

impl SoundcheckNews {
    /// Running: while news keep coming; results: for a minute.
    fn new(info: &SoundcheckInfo, age: Duration) -> Option<Self> {
        let running = info.phase == SOUNDCHECK_RUNNING;
        let shown = if running {
            Duration::from_secs(2)
        } else {
            SOUNDCHECK_SHOWN
        };
        if age >= shown {
            return None;
        }
        let lines = crate::session::soundcheck_text(info);
        let advice = !running && info.warnings != [0; 2];
        Some(Self {
            text: if running {
                t!("soundcheck.play_now", seconds = info.remaining_s)
            } else {
                t!("soundcheck.line", text = lines.join(" · "))
            },
            color: if running || advice { WARN } else { OK },
            in_header: !advice,
            lines,
        })
    }
}

/// True for an installed ASIO driver, whether its device is there or not.
fn is_asio_driver(name: &str) -> bool {
    #[cfg(windows)]
    return crate::asio_drivers::is_installed(name);
    #[cfg(not(windows))]
    {
        let _ = name;
        false
    }
}

/// No mix packet for a while: server gone, kicked, network down.
fn link_lost(s: &SessionStatus) -> bool {
    s.since_last_rx.is_none_or(|d| d > LINK_LOST_AFTER)
}

impl eframe::App for ClientApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if let Some(start) = self.poll_listing() {
            match self.missing_input().map(audio::not_found) {
                Some(why) => self.error = Some(why),
                None => self.start(ui.ctx(), start),
            }
        }
        self.poll_connection();
        self.poll_practice();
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

        self.page(ui);
        self.tuner_window(ui.ctx());
        self.drag_and_drop(ui.ctx());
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

/// Inner tile of a card (stat tiles of the Link & dropouts card).
fn tile_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD_2)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(PAD))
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
        .on_hover_text(if folded {
            t!("cards.show")
        } else {
            t!("cards.fold")
        });
    // Registered after the row: the grip wins the pointer over it.
    let grip = ui
        .interact(
            grip_rect.expand(4.0),
            egui::Id::unique(("card-grip", card.key())),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::Grab)
        .on_hover_text(t!("cards.move"));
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

/// State of the connection or of a soundcheck; a text too long is cut.
fn pill(ui: &mut Ui, text: &str, dot: Color32, color: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(10, 3))
        .show(ui, |ui| {
            // The header lays out from the right: the text, then its dot.
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).truncate());
            let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.0, dot);
        })
        .response
}

/// Width of a [`pill`] that shows `text` in full.
fn pill_width(ui: &Ui, text: &str) -> f32 {
    let font = egui::FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, MUTED);
    // Margins, border, dot and the space before it.
    galley.size().x + 2.0 * 11.0 + 8.0 + 6.0
}

/// EpicJam, and its version in small under it: the one to give when asking for help. Both in
/// the height of the header, which stays the same.
fn logo(ui: &mut Ui) {
    let text = |text: String, size, color| {
        ui.painter()
            .layout_no_wrap(text, egui::FontId::proportional(size), color)
    };
    let epic = text("Epic".into(), 22.0, FG);
    let jam = text("Jam".into(), 22.0, ACCENT);
    let version = text(format!("v{}", nmp_core::VERSION), 9.0, MUTED);
    let split = epic.size().x;
    let width = (split + jam.size().x).max(version.size().x);
    let (rect, response) = ui.allocate_exact_size(vec2(width, HEADER_H), egui::Sense::hover());
    let top = rect.left_top() - vec2(0.0, 4.0);
    let under = rect.left_bottom() + vec2(1.0, 1.0 - version.size().y);
    let p = ui.painter();
    p.galley(top, epic, FG);
    p.galley(top + vec2(split, 0.0), jam, ACCENT);
    p.galley(under, version, MUTED);
    response.on_hover_text(t!("header.version_tip"));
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
        t!("server.hide_password")
    } else {
        t!("server.show_password")
    })
}

/// Returns true when a device was clicked, even the one already selected.
fn device_combo(
    ui: &mut Ui,
    id: &str,
    selected: &mut Option<String>,
    devices: &[DeviceInfo],
) -> bool {
    let mut clicked = false;
    let label = selected
        .as_deref()
        .unwrap_or(t!("audio.system_default"))
        .to_owned();
    egui::ComboBox::from_id_salt(id)
        .width((ui.available_width() - 10.0).clamp(160.0, 340.0))
        .selected_text(label)
        .show_ui(ui, |ui| {
            clicked |= ui
                .selectable_value(selected, None, t!("audio.system_default"))
                .clicked();
            for d in devices {
                let text = t!("audio.device", name = d.name, channels = d.channels);
                clicked |= ui
                    .selectable_value(selected, Some(d.name.clone()), text)
                    .clicked();
            }
        });
    clicked
}

fn input_mode_label(mode: InputMode) -> &'static str {
    match mode {
        InputMode::Mono => t!("audio.mono"),
        InputMode::Stereo => t!("audio.stereo"),
        InputMode::Split => t!("audio.two_tracks"),
    }
}

/// 1-based channel picker with a short prefix ("L", "R", "1", "2" or none).
fn channel_value(ui: &mut Ui, prefix: &str, channel: &mut usize, channels: usize) {
    if !prefix.is_empty() {
        ui.label(RichText::new(prefix).color(DIM));
    }
    let mut shown = *channel + 1;
    ui.add(egui::DragValue::new(&mut shown).range(1..=channels))
        .on_hover_text(t!("audio.channel_tip"));
    *channel = shown - 1;
}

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

fn buffer_label(frames: u32) -> String {
    if frames == 0 {
        t!("audio.driver_default").into()
    } else {
        t!(
            "audio.samples",
            samples = frames,
            ms = format_args!("{:.1}", frames as f64 * 1000.0 / SAMPLE_RATE as f64)
        )
    }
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
    response.on_hover_text(t!(
        "stats.curve_tip",
        minutes = SPAN_S / 60,
        seconds = WINDOW_S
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

    #[test]
    fn settings_saved_before_the_guitar_effects_still_load() {
        let mut storage = Memory::default();
        let text = "(track_reverbs: ((on: true, amount: 0.6), (on: false, amount: 0.25)), \
                    track_effects: ((bypass: false, low_cut: (on: true, hz: 120.0)), ()))";
        eframe::Storage::set_string(&mut storage, eframe::APP_KEY, text.to_owned());
        let old: Settings = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
        assert!(old.track_reverbs[0].on && old.track_effects[0].low_cut.on);
        assert_eq!(old.track_guitar_effects, <[InputEffects; 2]>::default());
    }

    /// Settings file in memory.
    #[derive(Default)]
    struct Memory(std::collections::HashMap<String, String>);

    impl eframe::Storage for Memory {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn settings_with_the_old_folded_mixer_still_load() {
        let mut file = Memory::default();
        let saved = Settings {
            name: "Alice".into(),
            mixer: true,
            ..Settings::default()
        };
        eframe::set_value(&mut file, eframe::APP_KEY, &saved);
        // Up to v0.8 the mixer was a card that could be folded.
        let text = file.0.get_mut(eframe::APP_KEY).unwrap();
        *text = text.replacen("mixer:true", "mixer:true,mixer_collapsed:true", 1);
        assert!(text.contains("mixer_collapsed"), "{text}");
        let loaded: Settings = eframe::get_value(&file, eframe::APP_KEY).expect("settings lost");
        assert_eq!(loaded.name, "Alice");
        assert!(loaded.mixer);
    }

    #[test]
    fn soundcheck_advice_is_shown_in_full_under_the_header() {
        use nmp_core::loudness::{WARN_CLIP, WARN_LOW};
        use nmp_core::protocol::{gain_to_wire, GAIN_UNCHANGED, SOUNDCHECK_DONE};
        let news = |phase, warnings, age_s| {
            let info = SoundcheckInfo {
                phase,
                remaining_s: 5,
                change: [gain_to_wire(-3.0), GAIN_UNCHANGED],
                warnings,
            };
            SoundcheckNews::new(&info, Duration::from_secs(age_s))
        };
        let running = news(SOUNDCHECK_RUNNING, [0, 0], 0).unwrap();
        assert!(running.in_header && running.text.contains("5 s left"));
        assert!(news(SOUNDCHECK_RUNNING, [0, 0], 2).is_none(), "stale");

        let done = news(SOUNDCHECK_DONE, [0, 0], 30).unwrap();
        assert!(done.in_header && done.text.contains("-3.0 dB"));
        assert_eq!(done.color, OK);
        assert!(news(SOUNDCHECK_DONE, [0, 0], 60).is_none(), "a minute");

        let advice = news(SOUNDCHECK_DONE, [WARN_CLIP, WARN_LOW], 30).unwrap();
        assert!(!advice.in_header);
        assert_eq!((advice.lines.len(), advice.color), (2, WARN));
    }
}
