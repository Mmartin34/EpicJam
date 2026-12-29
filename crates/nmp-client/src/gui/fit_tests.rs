//! The views must fit the default window: what is drawn in off-screen frames is checked
//! against the room it has.

use super::layout::{Card, Zone};
use super::widgets::EDGE;
use super::{mixer_strip, ClientApp, Settings, Start, State, View, MARGIN, MIN_WINDOW, WINDOW};
use crate::audio::{DeviceInfo, InputMode, ReverbSend};
use crate::lang;
use crate::practice::Practice;
use eframe::egui::{self, vec2, Rect, Vec2};
use nmp_core::effects::InputEffects;
use std::cell::{Cell, RefCell};

thread_local! {
    /// Contents drawn past the rectangle meant for them.
    static OVERFLOWS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn note_overflow(room: Rect, used: Rect) {
    // Half a point: widgets are rounded to pixels.
    if !room.expand(0.6).contains_rect(used) {
        OVERFLOWS.with_borrow_mut(|o| o.push(format!("{used:?} in {room:?}")));
    }
}

/// What the window shows. "You send" is two pages with the input mixer: its strips, and an
/// input with its effects.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Page {
    Setup,
    Mixer,
    Input,
    Hear,
    Diagnostics,
}

fn app(page: Page, inputs: u16, mode: InputMode, mixer: bool) -> ClientApp {
    let mut settings = Settings {
        input_mode: mode,
        mixer,
        // The longest names, and a fixed jitter buffer (the widest row).
        instruments: ["acoustic-guitar".into(), "electric-guitar".into()],
        auto_jitter: false,
        ..Settings::default()
    };
    for (i, key) in settings.strip_instruments.iter_mut().enumerate() {
        *key = nmp_core::instrument::Instrument::ALL[i + 1]
            .key()
            .to_owned();
    }
    let mut app = ClientApp::with_settings(settings, false);
    app.view = match page {
        Page::Setup => View::Setup,
        Page::Mixer | Page::Input => View::Send,
        Page::Hear => View::Hear,
        Page::Diagnostics => View::Diagnostics,
    };
    app.input_open = page == Page::Input;
    app.devices.inputs = vec![DeviceInfo {
        name: "test".into(),
        channels: inputs,
        buffer_range: None,
        config: String::new(),
    }];
    app
}

/// Draws a few frames in a window of `size`; returns the height the view used
/// beyond what the window offers.
fn excess_height(app: &mut ClientApp, size: Vec2) -> f32 {
    draw_frames(app, size, |app, ui| app.page(ui))
}

fn draw_frames(
    app: &mut ClientApp,
    size: Vec2,
    draw: impl Fn(&mut ClientApp, &mut egui::Ui) -> f32,
) -> f32 {
    let ctx = egui::Context::default();
    super::apply_style(&ctx);
    crate::instrument_pictures::install(&ctx);
    OVERFLOWS.take();
    let mut excess = 0.0;
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| excess = draw(app, ui));
        output.textures_delta.clear();
    }
    excess
}

const MODES: [InputMode; 3] = [InputMode::Mono, InputMode::Stereo, InputMode::Split];

/// In every language: some say the same thing with longer words.
fn assert_fits(app: &mut ClientApp, size: Vec2, case: &str) {
    for language in lang::all() {
        lang::choose(language.code);
        let code = language.code;
        let excess = excess_height(app, size);
        assert!(excess <= 0.5, "{code}, {case}: {excess} points too high");
        let overflows = OVERFLOWS.take();
        assert!(overflows.is_empty(), "{code}, {case}: {overflows:#?}");
    }
    lang::choose("en");
}

#[test]
fn setup_fits_the_default_window_without_scrolling() {
    for size in [WINDOW, vec2(1280.0, 720.0), vec2(2560.0, 1300.0)] {
        for (inputs, mixer) in [(1, false), (2, false), (2, true), (18, true)] {
            for mode in MODES {
                let mut app = app(Page::Setup, inputs, mode, mixer);
                let case = format!("{inputs} inputs, mixer {mixer}, {mode:?}, {size:?}");
                assert_fits(&mut app, size, &case);
            }
        }
    }
}

#[test]
fn the_last_line_of_the_cards_is_at_the_bottom_of_the_window() {
    let bottom = |page, size: Vec2| {
        let mut app = app(page, 2, InputMode::Mono, false);
        let ctx = egui::Context::default();
        super::apply_style(&ctx);
        let mut found = 0.0;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                app.page(ui);
            });
            output.textures_delta.clear();
            for s in &output.shapes {
                if let egui::Shape::Text(t) = &s.shape {
                    if t.galley.text() == "Credits and licences" {
                        found = t.visual_bounding_rect().bottom();
                    }
                }
            }
        }
        size.y - found
    };
    let expected = bottom(Page::Setup, WINDOW);
    // Under it: the margin and the status bar.
    assert!(expected > 0.0 && expected < 60.0, "{expected}");
    for size in [vec2(1280.0, 720.0), vec2(2560.0, 1300.0)] {
        for page in [Page::Setup, Page::Diagnostics] {
            assert!((bottom(page, size) - expected).abs() < 1.0, "{page:?}");
        }
    }
}

#[test]
fn the_mixer_fits_the_window_without_scrolling() {
    // The faders shrink before the view has to scroll.
    let low = vec2(WINDOW.x, 520.0);
    for size in [WINDOW, low, vec2(1280.0, 720.0), vec2(2560.0, 1300.0)] {
        for inputs in [1, 2, 8, 18] {
            for mode in MODES {
                let mut app = app(Page::Mixer, inputs, mode, true);
                assert_fits(
                    &mut app,
                    size,
                    &format!("{inputs} inputs, {mode:?}, {size:?}"),
                );
            }
        }
    }
}

#[test]
fn a_narrow_window_stacks_the_setup_cards() {
    let mut app = app(Page::Setup, 8, InputMode::Split, false);
    let excess = excess_height(&mut app, MIN_WINDOW);
    assert!(excess > 0.0, "the view scrolls");
    let overflows = OVERFLOWS.take();
    assert!(overflows.is_empty(), "{overflows:#?}");
}

/// A band of `musicians`, the first one sending two tracks, the second one muted by an admin.
fn band(musicians: usize) -> crate::net::Band {
    let names = [
        "alice",
        "a musician with a long name",
        "bob",
        "chloé",
        "dan",
    ];
    let members: Vec<_> = (0..musicians)
        .map(|i| (i as u16 + 1, names[i % names.len()], i == 0, i == 1))
        .collect();
    // Every instrument, in the biggest one.
    let all = nmp_core::instrument::Instrument::ALL;
    super::hear_view::tests::band_playing(&members, |id| all[usize::from(id) % all.len()])
}

#[test]
fn the_personal_mix_fits_the_window_without_scrolling() {
    let low = vec2(WINDOW.x, 520.0);
    for size in [WINDOW, low, vec2(1280.0, 720.0), vec2(2560.0, 1300.0)] {
        for stereo in [true, false] {
            // Not connected.
            let mut app = app(Page::Hear, 2, InputMode::Mono, false);
            app.settings.stereo_mix = stereo;
            assert_fits(&mut app, size, &format!("offline, {size:?}"));
            app.state = practicing(&app);
            assert_fits(&mut app, size, &format!("practice, {size:?}"));
            // The strips, in the room the view gives them; and with an older server.
            let bands = [0, 1, 3, 20].map(|n| Some(band(n)));
            let languages = lang::all().iter().map(|l| l.code);
            let cases = languages.flat_map(|l| bands.iter().chain([&None]).map(move |b| (l, b)));
            for (language, band) in cases {
                lang::choose(language);
                let strips = |app: &mut ClientApp, ui: &mut egui::Ui| {
                    let room = vec2(size.x - 24.0, size.y - 170.0);
                    super::widgets::card(ui, room, |ui| {
                        app.mix_strips(ui, band.as_ref(), band.is_none());
                    });
                    0.0
                };
                draw_frames(&mut app, size, strips);
                let overflows = OVERFLOWS.take();
                assert!(overflows.is_empty(), "{language}, {size:?}: {overflows:#?}");
            }
            lang::choose("en");
        }
    }
    // Narrow: the headphones take four rows, and the view may scroll.
    let mut app = app(Page::Hear, 2, InputMode::Mono, false);
    excess_height(&mut app, MIN_WINDOW);
    let overflows = OVERFLOWS.take();
    assert!(overflows.is_empty(), "{overflows:#?}");
}

#[test]
fn ten_strips_of_the_personal_mix_fit_the_default_window() {
    // Five musicians, the four sources and oneself.
    let room = WINDOW.x - 2.0 * (MARGIN + EDGE) - mixer_strip::SCALE_WIDTH;
    let strip = mixer_strip::strip_width(room, 10);
    assert!(10.0 * strip + 9.0 * mixer_strip::GAP <= room + 0.1);
}

#[test]
fn an_input_of_the_mixer_opens_on_its_effects_and_closes() {
    let mut app = app(Page::Mixer, 8, InputMode::Split, true);
    app.open_effects(3);
    assert!(app.input_open && app.view == View::Send);
    assert_eq!(app.effects_input, 3);
    assert_fits(&mut app, WINDOW, "input 4");
    // The musician goes back to all the strips.
    let ctx = egui::Context::default();
    super::apply_style(&ctx);
    crate::instrument_pictures::install(&ctx);
    super::sounds::tests::draw(&mut app, &ctx, Some("All inputs"));
    assert!(!app.input_open);
    assert_fits(&mut app, WINDOW, "all the strips");
}

/// Forgotten, it is sent to the whole band: it is said in every view.
#[test]
fn the_test_tone_is_said_everywhere() {
    for page in [
        Page::Setup,
        Page::Mixer,
        Page::Input,
        Page::Hear,
        Page::Diagnostics,
    ] {
        for practice in [false, true] {
            let mut app = app(page, 8, InputMode::Split, true);
            app.test_tone = true;
            if practice {
                app.state = practicing(&app);
            }
            let ctx = egui::Context::default();
            super::apply_style(&ctx);
            crate::instrument_pictures::install(&ctx);
            super::sounds::tests::draw(&mut app, &ctx, Some("Test tone on"));
            assert_eq!(app.view, View::Diagnostics, "{page:?}");
        }
    }
}

#[test]
fn eight_strips_fit_the_default_window() {
    let room = WINDOW.x - 2.0 * (MARGIN + EDGE) - mixer_strip::SCALE_WIDTH;
    let strip = mixer_strip::strip_width(room, 8);
    assert!(8.0 * strip + 7.0 * mixer_strip::GAP <= room + 0.1);
    assert!(strip > 90.0, "{strip}");
}

#[test]
fn a_card_dragged_by_its_grip_lands_where_it_is_dropped() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    let ctx = egui::Context::default();
    super::apply_style(&ctx);
    crate::instrument_pictures::install(&ctx);
    let frame = |app: &mut ClientApp, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, WINDOW)),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            app.page(ui);
            app.drag_and_drop(ui.ctx());
        });
        output.textures_delta.clear();
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, vec![]);
    frame(&mut app, vec![]);
    let place = |app: &ClientApp, card| {
        let slot = app.drop_slots.iter().find(|s| s.card == Some(card));
        slot.expect("card drawn").rect
    };
    // Cards of Diagnostics are not landing places of Setup.
    assert_eq!(app.drop_slots.len(), 3);
    let grip = place(&app, Card::Audio).min + vec2(EDGE + 5.0, EDGE + 13.0);
    let target = place(&app, Card::Session).center_top() + vec2(0.0, 20.0);
    frame(&mut app, vec![egui::Event::PointerMoved(grip)]);
    frame(&mut app, vec![button(grip, true)]);
    frame(&mut app, vec![egui::Event::PointerMoved(target)]);
    assert_eq!(app.drag, Some(Card::Audio));
    frame(&mut app, vec![egui::Event::PointerMoved(target)]);
    frame(&mut app, vec![button(target, false)]);
    assert_eq!(app.drag, None);
    let left = app.settings.layout.cards(Zone::Left);
    assert_eq!(left, [Card::Audio, Card::Session]);
}

/// Name, switch and words alike: no need to find the right spot. The switch still works.
#[test]
fn the_connection_settings_explain_themselves_under_the_mouse() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    let mut mouse = Mouse::new(0.0);
    mouse.frame(&mut app, 0.0, None);
    mouse.frame(&mut app, 0.1, None);
    let slot = app
        .drop_slots
        .iter()
        .find(|s| s.card == Some(Card::Quality));
    let card = slot.expect("card drawn").rect;
    let column = (card.width() - 2.0 * EDGE) / 3.0;
    let (name, control) = (card.bottom() - EDGE - 39.0, card.bottom() - EDGE - 13.0);
    let mut time = 1.0;
    for (i, tip) in ["ready to be played", "half the download", "round trip"]
        .into_iter()
        .enumerate()
    {
        let left = card.left() + EDGE + i as f32 * column + 12.0;
        for at in [(left, name), (left + 4.0, control), (left + 45.0, control)] {
            mouse.pos = at.into();
            // The tip only comes once the mouse rests.
            for _ in 0..8 {
                time += 0.5;
                mouse.frame(&mut app, time, None);
            }
            assert!(mouse.shown.borrow().contains(tip), "no tip at {at:?}");
        }
    }
    let before = app.settings.self_monitor;
    mouse.pos.x = card.left() + EDGE + 2.0 * column + 20.0;
    mouse.click(&mut app, time + 1.0);
    assert_ne!(app.settings.self_monitor, before);
}

#[test]
fn cards_side_by_side_line_up_in_every_mode() {
    for mixer in [false, true] {
        for mode in MODES {
            let mut app = app(Page::Setup, 8, mode, mixer);
            excess_height(&mut app, WINDOW);
            let place = |card| {
                let slot = app.drop_slots.iter().find(|s| s.card == Some(card));
                slot.expect("card drawn").rect.y_range()
            };
            let (l, r) = (place(Card::Session), place(Card::Audio));
            let off = (l.min - r.min).abs().max((l.max - r.max).abs());
            assert!(off < 0.5, "{mode:?}, mixer {mixer}: {l:?} {r:?}");
        }
    }
}

/// The window with a mouse, at given times.
struct Mouse {
    ctx: egui::Context,
    pos: egui::Pos2,
    /// Where it was: a tip only comes when nothing says that it moves.
    was: Cell<Option<egui::Pos2>>,
    /// Every text of the last frame.
    shown: RefCell<String>,
}

impl Mouse {
    /// `pos` counts from the top right corner.
    fn new(from_right: f32) -> Self {
        let ctx = egui::Context::default();
        super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        let pos = egui::pos2(WINDOW.x - from_right, 26.0);
        let shown = RefCell::default();
        let was = Cell::default();
        Self {
            ctx,
            pos,
            was,
            shown,
        }
    }

    fn frame(&self, app: &mut ClientApp, time: f64, pressed: Option<bool>) {
        let moved = self.was.replace(Some(self.pos)) != Some(self.pos);
        let mut events = Vec::new();
        events.extend(moved.then_some(egui::Event::PointerMoved(self.pos)));
        events.extend(pressed.map(|pressed| egui::Event::PointerButton {
            pos: self.pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }));
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, WINDOW)),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(input, |ui| {
            app.page(ui);
        });
        output.textures_delta.clear();
        let texts = output.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        });
        *self.shown.borrow_mut() = texts.collect::<Vec<_>>().join("\n");
    }

    fn click(&self, app: &mut ClientApp, time: f64) {
        self.frame(app, time, Some(true));
        self.frame(app, time + 0.05, Some(false));
    }
}

/// Where the header's buttons are, from the right of the window.
const CONNECT: f32 = 60.0;
const PRACTICE: f32 = 172.0;

#[test]
fn a_double_click_on_connect_does_not_cancel_the_connection() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    let mouse = Mouse::new(CONNECT);
    mouse.frame(&mut app, 1.0, None);
    // As the first click on Connect leaves it (no network in this test).
    let (_server, answer) = std::sync::mpsc::channel();
    app.state = State::Connecting(answer);
    mouse.frame(&mut app, 1.1, None);
    mouse.click(&mut app, 1.2);
    assert!(matches!(app.state, State::Connecting(_)), "second click");
    mouse.click(&mut app, 2.0);
    assert!(matches!(app.state, State::Idle), "Cancel still works");
}

fn practicing(app: &ClientApp) -> State {
    State::Practicing(Box::new(Practice::for_tests(app.controls.clone())))
}

/// A session and practice cannot share the sound card.
#[test]
fn connect_waits_for_the_end_of_practice() {
    let (connect, practice) = (Mouse::new(CONNECT), Mouse::new(PRACTICE));
    // The driver is looked for: a click is only noted, no sound card is opened here.
    let mut app = app(Page::Input, 2, InputMode::Mono, false);
    let (_devices, rx) = std::sync::mpsc::channel();
    app.await_listing(rx, false);
    for (mouse, asked) in [(&connect, Start::Session), (&practice, Start::Practice)] {
        mouse.frame(&mut app, 1.0, None);
        mouse.click(&mut app, 2.0);
        assert_eq!(app.start_when_listed.take(), Some(asked));
    }

    app.state = practicing(&app);
    connect.frame(&mut app, 3.0, None);
    connect.click(&mut app, 4.0);
    assert!(matches!(app.state, State::Practicing(_)));
    assert_eq!(app.start_when_listed, None, "Connect does nothing");
    practice.click(&mut app, 5.0);
    assert!(matches!(app.state, State::Idle), "Stop practice");

    // While connecting, the button of practice does nothing either.
    let (_server, answer) = std::sync::mpsc::channel();
    app.state = State::Connecting(answer);
    practice.frame(&mut app, 6.0, None);
    practice.click(&mut app, 7.0);
    assert!(matches!(app.state, State::Connecting(_)));
    assert_eq!(app.start_when_listed, None);
}

/// Practice clicked while the devices are looked for, then Enter in the password field: once
/// the devices are there, the session must not end for practice.
#[test]
fn a_click_that_waited_does_not_end_a_session() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    let (_server, answer) = std::sync::mpsc::channel();
    for (state, starts) in [
        (State::Idle, Some(Start::Practice)),
        (State::Connecting(answer), None),
    ] {
        let (devices, rx) = std::sync::mpsc::channel();
        app.await_listing(rx, false);
        app.start_when_listed = Some(Start::Practice);
        app.state = state;
        devices.send(Ok(listing(&["Focusrite"], None))).unwrap();
        assert_eq!(app.poll_listing(), starts);
        assert_eq!(app.start_when_listed, None);
    }
}

/// Practice is heard whatever the local monitor, whose settings come back after it.
#[test]
fn practice_has_its_own_volume() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    app.settings.monitor_gain = 0.0;
    app.settings.monitor_reverb_only = true;
    let heard = |app: &mut ClientApp| {
        app.update_meters();
        (
            app.controls.monitor_gain(),
            app.controls.monitor_reverb_only(),
        )
    };
    assert_eq!(heard(&mut app), (0.0, true));
    app.state = practicing(&app);
    assert_eq!(heard(&mut app), (0.5, false));
    app.settings.practice_volume = 0.8;
    assert_eq!(heard(&mut app), (0.8, false));
    app.state = State::Idle;
    assert_eq!(heard(&mut app), (0.0, true));
}

#[test]
fn a_driver_error_ends_practice() {
    let mut app = app(Page::Input, 2, InputMode::Mono, false);
    app.state = practicing(&app);
    app.poll_practice();
    assert!(app.playing() && app.error.is_none());
    app.controls.fail_for_tests("unplugged");
    app.poll_practice();
    assert!(matches!(app.state, State::Idle));
    assert!(app.error.as_ref().is_some_and(|e| e.contains("unplugged")));

    // The driver does not answer.
    let (driver, rx) = std::sync::mpsc::channel();
    app.state = State::StartingPractice(rx);
    app.poll_practice();
    assert!(app.practicing() && !app.playing());
    driver.send(Err(anyhow::anyhow!("no driver"))).unwrap();
    app.poll_practice();
    assert!(matches!(app.state, State::Idle));
    assert_eq!(app.error.as_deref(), Some("no driver"));
}

#[test]
fn the_views_fit_in_practice() {
    for view in [
        Page::Setup,
        Page::Mixer,
        Page::Input,
        Page::Hear,
        Page::Diagnostics,
    ] {
        for key in ["voice", "electric-guitar", "bass"] {
            let mut app = app(view, 8, InputMode::Split, true);
            app.settings.strip_instruments.fill(key.into());
            app.state = practicing(&app);
            let case = format!("{view:?}, {key}");
            if view == Page::Diagnostics {
                excess_height(&mut app, WINDOW);
            } else {
                assert_fits(&mut app, WINDOW, &case);
            }
            excess_height(&mut app, MIN_WINDOW);
            let overflows = OVERFLOWS.take();
            assert!(overflows.is_empty(), "{case}: {overflows:#?}");
        }
    }
}

#[test]
fn the_reverb_follows_the_instrument() {
    let sends = |app: &ClientApp| app.input_mix().map(|c| [c[2], c[3]]);
    let mut app = app(Page::Setup, 3, InputMode::Split, false);
    app.settings.instruments = ["voice".into(), "bass".into()];
    assert_eq!(sends(&app)[..2], [[0.0; 2]; 2], "off by default");
    app.settings.track_reverbs = [ReverbSend {
        on: true,
        amount: 0.5,
    }; 2];
    assert_eq!(sends(&app)[..2], [[0.5, 0.0], [0.0; 2]]);
    assert!(app.tails_in_use());
    // No voice left: no reverb.
    app.settings.instruments[0] = "piano".into();
    assert_eq!(sends(&app)[..2], [[0.0; 2]; 2]);
    assert!(!app.tails_in_use());
    // A leftover second voice does not count in mono.
    app.settings.instruments[1] = "voice".into();
    assert!(app.tails_in_use());
    app.settings.input_mode = InputMode::Mono;
    assert!(!app.tails_in_use());
    app.settings.input_mode = InputMode::Split;

    // Each strip has its own switch; the one of a bass is ignored.
    app.settings.mixer = true;
    for (key, k) in (app.settings.strip_instruments.iter_mut()).zip(["voice", "bass", "voice"]) {
        *key = k.to_owned();
    }
    assert_eq!(sends(&app)[..3], [[0.0; 2]; 3]);
    app.settings.mixer_strips[1].voice_reverb.on = true;
    assert!(!app.tails_in_use());
    app.settings.mixer_strips[0].voice_reverb.on = true;
    app.settings.mixer_strips[2].voice_reverb = ReverbSend {
        on: true,
        amount: 1.0,
    };
    assert_eq!(sends(&app)[..3], [[0.25, 0.0], [0.0; 2], [1.0, 0.0]]);
    // Muting the voices does not bring the direct sound back into the monitor.
    for strip in &mut app.settings.mixer_strips {
        strip.mute = true;
    }
    assert!(app.tails_in_use());
}

#[test]
fn the_effects_view_follows_the_inputs() {
    // Inputs with and without effects.
    for (inputs, mixer) in [(2, false), (18, true)] {
        let mut app = app(Page::Input, inputs, InputMode::Split, mixer);
        for input in 0..app.effect_inputs() {
            app.effects_input = input;
            assert_fits(&mut app, WINDOW, &format!("input {input}"));
            // Low window: only the amp with its picture makes the view scroll.
            let low = vec2(WINDOW.x, 520.0);
            let excess = excess_height(&mut app, low);
            assert!(excess <= 0.5 || app.has_cabinet(input), "input {input}");
            let overflows = OVERFLOWS.take();
            assert!(overflows.is_empty(), "input {input}: {overflows:#?}");
        }
    }
    // The input shown goes away with the mixer.
    let mut app = app(Page::Input, 8, InputMode::Mono, true);
    app.open_effects(7);
    excess_height(&mut app, WINDOW);
    assert_eq!((app.view, app.effects_input), (View::Send, 7));
    app.settings.mixer = false;
    excess_height(&mut app, WINDOW);
    assert_eq!((app.view, app.effects_input), (View::Send, 0));
}

#[test]
fn only_some_instruments_have_an_effects_button() {
    use nmp_core::instrument::Instrument;
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    for i in Instrument::ALL {
        app.settings.instruments[0] = i.key().to_owned();
        let reverbs = |app: &mut ClientApp, on| {
            app.settings.track_reverbs[0].on = on;
            app.settings.track_guitar_reverbs[0].on = on;
            app.settings.track_bass_reverbs[0].on = on;
            app.settings.track_acoustic_reverbs[0].on = on;
        };
        reverbs(&mut app, false);
        let guitar = matches!(i, Instrument::ElectricGuitar | Instrument::AcousticGuitar);
        let reverb = guitar || i == Instrument::Voice;
        let some = reverb || i == Instrument::Bass;
        assert_eq!(app.effects_on(0), some.then(String::new), "{i:?}");
        reverbs(&mut app, true);
        let on = if reverb { "Reverb" } else { "" };
        assert_eq!(app.effects_on(0), some.then(|| on.to_owned()), "{i:?}");
        assert_eq!(app.reverb_of(0).on, reverb, "a bass has none");
    }
}

#[test]
fn the_effects_of_each_voice_reach_the_audio() {
    let mut app = app(Page::Input, 8, InputMode::Mono, false);
    app.settings.instruments = ["voice".into(), "voice".into()];
    let on = |app: &ClientApp| app.input_effects().map(|e| e.compressor.on);
    app.settings.track_effects[0].compressor.on = true;
    app.settings.track_effects[1].delay.on = true;
    // One source on both channels, then one track each.
    assert_eq!(on(&app)[..3], [true, true, false]);
    assert!(!app.tails_in_use());
    app.settings.input_mode = InputMode::Split;
    assert_eq!(on(&app)[..3], [true, false, false]);
    assert!(app.input_effects()[1].delay.on && app.tails_in_use());
    // The master switch, and an instrument that has no effects.
    app.settings.track_effects[1].bypass = true;
    assert!(!app.input_effects()[1].delay.on && !app.tails_in_use());
    assert_eq!(app.effects_on(1).as_deref(), Some(""));
    app.settings.instruments[0] = "keyboard".into();
    assert_eq!(on(&app), [false; 8]);

    // Each strip of the mixer has its own.
    app.settings.mixer = true;
    app.settings.strip_instruments.fill("voice".into());
    app.settings.mixer_strips[5].voice_effects.compressor.on = true;
    let mut expected = [false; 8];
    expected[5] = true;
    assert_eq!(on(&app), expected);
}

#[test]
fn each_instrument_keeps_its_own_effects() {
    use nmp_core::effects::Source;
    for mixer in [false, true] {
        let mut app = app(Page::Input, 8, InputMode::Mono, mixer);
        let instrument = |app: &mut ClientApp, key: &str| {
            app.settings.instruments[0] = key.to_owned();
            app.settings.strip_instruments[0] = key.to_owned();
        };
        for effects in [
            &mut app.settings.track_guitar_effects[0],
            &mut app.settings.mixer_strips[0].guitar_effects,
        ] {
            effects.drive.on = true;
            effects.cabinet.on = true;
        }
        app.settings.track_acoustic_effects[0].chorus.on = true;
        app.settings.mixer_strips[0].acoustic_effects.chorus.on = true;
        app.settings.track_bass_effects[0].octave.on = true;
        app.settings.mixer_strips[0].bass_effects.octave.on = true;
        app.settings.track_effects[0].low_cut.on = true;
        app.settings.mixer_strips[0].voice_effects.low_cut.on = true;

        instrument(&mut app, "electric-guitar");
        let guitar = app.input_effects()[0];
        assert!(guitar.drive.on && guitar.cabinet.on && !guitar.low_cut.on);
        assert_eq!(guitar.source, Source::Guitar);
        assert_eq!(app.effects_on(0).as_deref(), Some("Amp, Cabinet"));
        instrument(&mut app, "voice");
        let voice = app.input_effects()[0];
        assert!(voice.low_cut.on && !voice.drive.on);
        assert_eq!(voice.source, Source::Voice);
        instrument(&mut app, "bass");
        let bass = app.input_effects()[0];
        assert!(bass.octave.on && !bass.drive.on && !bass.low_cut.on);
        assert_eq!(bass.source, Source::Bass);
        assert_eq!(app.effects_on(0).as_deref(), Some("Octaver"));
        instrument(&mut app, "acoustic-guitar");
        let acoustic = app.input_effects()[0];
        assert!(acoustic.chorus.on && !acoustic.octave.on && !acoustic.drive.on);
        assert_eq!(acoustic.source, Source::Acoustic);
        assert_eq!(app.effects_on(0).as_deref(), Some("Chorus"));
        // Any other instrument: the plain sound.
        for key in ["guitar-voice", "keyboard", "piano"] {
            instrument(&mut app, key);
            assert!(!app.input_effects()[0].drive.on, "{key}");
            assert_eq!(app.effects_on(0), None, "{key}");
        }
    }
}

#[test]
fn a_cabinet_file_that_is_gone_gives_the_built_in_one() {
    let mut app = app(Page::Input, 2, InputMode::Mono, false);
    app.settings.track_cabinets[0] = "no such file.wav".into();
    app.settings.instruments[0] = "voice".into();
    app.send_cabinets();
    assert_eq!(app.sound_problem(0), None, "only for a guitar");
    app.settings.instruments[0] = "electric-guitar".into();
    app.send_cabinets();
    assert!(app.sound_problem(0).unwrap().contains("no such file"));
    // Both sides of the mono source; read once, not at every redraw.
    assert_eq!(
        app.cabinets_sent[..3],
        ["no such file.wav", "no such file.wav", ""].map(|name| Some(name.to_owned()))
    );
    app.cabinet_errors[0] = None;
    app.send_cabinets();
    assert_eq!(app.sound_problem(0), None);
    // Asked for again: it is read again, in case it is back.
    app.reload_cabinet(0);
    app.send_cabinets();
    assert!(app.sound_problem(0).is_some());
    // The message fits, and the choice is kept for when the file is back.
    let long = "Built-in cabinet used instead. A long name.wav: ".repeat(3);
    app.cabinet_errors[0] = Some((app.source(0), long));
    assert_fits(&mut app, WINDOW, "error");
    assert_eq!(app.settings.track_cabinets[0], "no such file.wav");
}

#[test]
fn a_cabinet_error_is_only_shown_for_its_input() {
    let mut app = app(Page::Input, 2, InputMode::Split, false);
    app.settings.instruments = ["electric-guitar".into(), "bass".into()];
    app.settings.track_cabinets[0] = "gone.wav".into();
    app.choose_amp(1, "Gone.nam".into());
    app.send_effects();
    let problem = |app: &ClientApp, input| app.sound_problem(input).unwrap_or_default();
    assert!(problem(&app, 0).contains("gone.wav"));
    assert!(!problem(&app, 1).contains("gone.wav") && problem(&app, 1).contains("Gone.nam"));
    // Both on the same input: one does not hide the other, and it fits.
    app.choose_amp(0, "Gone too.nam".into());
    app.send_effects();
    let both = problem(&app, 0);
    assert!(both.contains("gone.wav") && both.contains("Gone too.nam"));
    app.effects_input = 0;
    assert_fits(&mut app, WINDOW, "both");
    // Another instrument has nothing to do with it.
    app.settings.instruments[0] = "bass".into();
    assert_eq!(app.sound_problem(0), None);
}

/// With direct monitoring on, the plain sound must not come back into the monitor when the
/// effects are switched off to compare, nor when the last reverb is.
#[test]
fn the_monitor_keeps_playing_the_tails_alone() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    app.settings.instruments[0] = "electric-guitar".into();
    app.settings.track_guitar_reverbs[0].on = true;
    app.settings.monitor_reverb_only = true;
    app.settings.monitor_gain = 1.0;
    for bypass in [false, true] {
        app.settings.track_guitar_effects[0].bypass = bypass;
        assert_eq!(app.tails_in_use(), !bypass);
        assert_fits(&mut app, WINDOW, "monitor");
        app.update_meters();
        assert!(app.controls.monitor_reverb_only(), "{bypass}");
    }
}

#[test]
fn the_amps_fit_with_the_offer_of_real_ones() {
    for (key, gallery) in [
        ("electric-guitar", false),
        ("electric-guitar", true),
        ("bass", false),
        ("bass", true),
    ] {
        for size in [WINDOW, vec2(1280.0, 720.0), vec2(2560.0, 1300.0)] {
            let mut app = app(Page::Input, 2, InputMode::Mono, false);
            app.settings.instruments[0] = key.into();
            assert!(app.offers_download());
            if gallery {
                app.open_gallery(0);
            }
            assert_fits(&mut app, size, &format!("{key}, {gallery}, {size:?}"));
            assert_eq!(app.gallery_open(0), gallery);
        }
        // Low or narrow: the view scrolls, but nothing is cut.
        for size in [vec2(WINDOW.x, 520.0), MIN_WINDOW] {
            let mut app = app(Page::Input, 2, InputMode::Mono, false);
            app.settings.instruments[0] = key.into();
            if gallery {
                app.open_gallery(0);
            }
            excess_height(&mut app, size);
            let overflows = OVERFLOWS.take();
            assert!(overflows.is_empty(), "{key}, {gallery}: {overflows:#?}");
        }
    }
}

#[test]
fn the_longest_message_about_an_amp_fits() {
    let mut app = app(Page::Input, 2, InputMode::Mono, false);
    app.settings.instruments[0] = "electric-guitar".into();
    let text = "Built-in amp used instead: this one was captured at 44.1 kHz and EpicJam \
                plays every capture at 48 kHz. Then choose this sound again.";
    app.set_amp_notice(0, text.into());
    assert_fits(&mut app, WINDOW, "amp message");
    let text = "Built-in amp used instead. 3 Crunch - Magnatone Super 59 pushed is not on this \
                computer: click the picture of the amp to download it.";
    app.set_amp_notice(0, text.into());
    assert_fits(&mut app, WINDOW, "download message");
    app.open_gallery(0);
    assert_fits(&mut app, WINDOW, "download message in the gallery");
}

#[test]
fn a_guitar_and_a_bass_have_their_own_cabinet_file() {
    for mixer in [false, true] {
        let mut app = app(Page::Input, 2, InputMode::Mono, mixer);
        for (key, file) in [("electric-guitar", "guitar.wav"), ("bass", "bass.wav")] {
            app.settings.instruments[0] = key.into();
            app.settings.strip_instruments[0] = key.into();
            *app.cabinet_mut(0) = file.into();
            app.send_cabinets();
            assert_eq!(app.cabinets_sent[0].as_deref(), Some(file));
        }
        app.settings.instruments[0] = "electric-guitar".into();
        app.settings.strip_instruments[0] = "electric-guitar".into();
        assert_eq!(app.cabinet_mut(0), "guitar.wav");
    }
}

#[test]
fn showing_the_effects_changes_none_of_them() {
    let mut app = app(Page::Input, 1, InputMode::Mono, false);
    app.settings.instruments[0] = "voice".into();
    let before = app.settings.track_effects[0];
    excess_height(&mut app, WINDOW);
    assert_eq!(
        app.settings.track_effects[0], before,
        "drawing changes nothing"
    );
}

#[test]
fn the_effects_fit_in_every_view() {
    let reverb = ReverbSend {
        on: true,
        amount: 1.0,
    };
    let mut effects = InputEffects::default();
    for on in [
        &mut effects.gate.on,
        &mut effects.low_cut.on,
        &mut effects.octave.on,
        &mut effects.wah.on,
        &mut effects.compressor.on,
        &mut effects.boost.on,
        &mut effects.drive.on,
        &mut effects.cabinet.on,
        &mut effects.eq.on,
        &mut effects.chorus.on,
        &mut effects.delay.on,
    ] {
        *on = true;
    }
    effects.delay.sync = nmp_core::effects::DelaySync::DottedEighth;
    for (view, mixer) in [
        (Page::Setup, false),
        (Page::Setup, true),
        (Page::Mixer, true),
        (Page::Input, false),
        (Page::Input, true),
        (Page::Hear, false),
    ] {
        for (key, mode) in ["voice", "electric-guitar", "bass", "acoustic-guitar"]
            .into_iter()
            .flat_map(|key| MODES.map(|mode| (key, mode)))
        {
            for (width, tails) in [(WINDOW.x, false), (WINDOW.x, true), (MIN_WINDOW.x, true)] {
                let mut app = app(view, 8, mode, mixer);
                // The texts shown with a band.
                app.state = State::Connecting(std::sync::mpsc::channel().1);
                app.settings.monitor_gain = 1.0;
                app.settings.monitor_reverb_only = tails;
                app.settings.instruments = [key.into(), key.into()];
                app.settings.strip_instruments.fill(key.into());
                app.settings.track_reverbs = [reverb; 2];
                app.settings.track_effects = [effects; 2];
                app.settings.track_guitar_reverbs = [reverb; 2];
                app.settings.track_guitar_effects = [effects; 2];
                app.settings.track_bass_reverbs = [reverb; 2];
                app.settings.track_bass_effects = [effects; 2];
                app.settings.track_acoustic_reverbs = [reverb; 2];
                app.settings.track_acoustic_effects = [effects; 2];
                app.settings
                    .track_bass_cabinets
                    .fill("Ampeg 8x10 D112 and SM57 edge of the cone.wav".into());
                let long = "British 4x12 V30 SM57 cap edge 2 inches.wav";
                app.settings.track_cabinets.fill(long.into());
                app.settings.strip_cabinets.fill(long.into());
                let long = "Marshall Super Lead 1968 bright channel cranked.nam";
                app.settings.track_amps.fill(long.into());
                app.settings.strip_amps.fill(long.into());
                app.settings.track_bass_amps.fill(long.into());
                for s in &mut app.settings.mixer_strips {
                    s.voice_reverb = reverb;
                    s.voice_effects = effects;
                    s.guitar_reverb = reverb;
                    s.guitar_effects = effects;
                    s.bass_reverb = reverb;
                    s.bass_effects = effects;
                    s.acoustic_reverb = reverb;
                    s.acoustic_effects = effects;
                }
                let excess = excess_height(&mut app, vec2(width, WINDOW.y));
                let case = format!("{view:?}, mixer {mixer}, {key}, {mode:?}, {width}");
                assert!(width < WINDOW.x || excess <= 0.5, "{case}: {excess}");
                let overflows = OVERFLOWS.take();
                assert!(overflows.is_empty(), "{case}: {overflows:#?}");
            }
        }
    }
}

#[test]
fn the_band_sees_the_instruments_chosen_on_the_strips() {
    use nmp_core::instrument::Instrument;
    let mut app = app(Page::Setup, 3, InputMode::Stereo, true);
    // Strip 4 has no input on this interface: its old choice must not count.
    let keys = ["kick-drum", "snare-drum", "voice", "bass"];
    for (key, k) in app.settings.strip_instruments.iter_mut().zip(keys) {
        *key = k.to_owned();
    }
    assert_eq!(app.sent_instruments()[0], Instrument::Other);
    app.settings.input_mode = InputMode::Split;
    app.settings.mixer_strips[2].track = 1;
    app.settings.mixer_strips[2].mute = true;
    let split = [Instrument::Drums, Instrument::Voice];
    assert_eq!(app.sent_instruments(), split);
    app.settings.mixer = false;
    let chosen = [Instrument::AcousticGuitar, Instrument::ElectricGuitar];
    assert_eq!(app.sent_instruments(), chosen);
}

fn listing(names: &[&str], problem: Option<&str>) -> crate::audio::Listing {
    let device = |name: &&str| DeviceInfo {
        name: (*name).into(),
        channels: 2,
        buffer_range: None,
        config: String::new(),
    };
    crate::audio::Listing {
        preferred: "ASIO".into(),
        devices: crate::audio::DeviceList {
            inputs: names.iter().map(device).collect(),
            outputs: Vec::new(),
            problem: problem.map(str::to_owned),
        },
    }
}

#[test]
fn a_refresh_does_not_undo_a_change_of_host() {
    // The second search succeeds, then fails.
    for fails in [false, true] {
        let mut app = app(Page::Setup, 2, InputMode::Mono, false);
        app.settings.input_device = Some("Interface".into());
        let (_first, rx) = std::sync::mpsc::channel();
        app.await_listing(rx, true);
        let (second, rx) = std::sync::mpsc::channel();
        app.await_listing(rx, false);
        let result = if fails {
            Err(anyhow::anyhow!("no such host"))
        } else {
            Ok(listing(&["Other"], None))
        };
        second.send(result).unwrap();
        assert_eq!(app.poll_listing(), None, "nobody clicked on Connect");
        assert_eq!(app.settings.input_device, None);

        // Later searches keep the choice again.
        let (_third, rx) = std::sync::mpsc::channel();
        app.await_listing(rx, false);
        assert!(!app.listing.as_ref().unwrap().host_changed);
    }
}

#[test]
fn a_switched_off_interface_keeps_its_settings() {
    let mut app = app(Page::Setup, 20, InputMode::Split, false);
    app.settings.input_device = Some("Interface".into());
    app.settings.input_channel = 6;
    app.settings.input_channel_2 = 7;
    app.set_devices(listing(&["Other"], Some("X crashed.")), false, |_| true);
    // Drawn as it is: the channel fields bring their values into the device's range.
    excess_height(&mut app, WINDOW);
    assert_eq!(app.settings.input_device.as_deref(), Some("Interface"));
    let s = &app.settings;
    assert_eq!((s.input_channel, s.input_channel_2), (6, 7));
    assert_eq!(s.input_mode, InputMode::Split);
    let notice = app.device_notice().expect("the musician is told");
    assert!(notice.contains("Interface was not found") && notice.contains("X crashed."));

    // Back on: nothing to say anymore, even with a bad driver besides.
    app.set_devices(listing(&["Interface"], Some("X crashed.")), false, |_| true);
    assert_eq!(app.device_notice(), None);

    // Another host, or a device that is no ASIO driver: forgotten, as before.
    for (host_changed, asio) in [(true, true), (false, false)] {
        app.settings.input_device = Some("Interface".into());
        app.set_devices(listing(&["Other"], None), host_changed, |_| asio);
        assert_eq!(app.settings.input_device, None);
    }
}

#[test]
fn a_forgotten_input_is_told() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    app.settings.input_device = Some("Monitor".into());
    // Looking again changes nothing: the default input is still not the one chosen.
    for _ in 0..2 {
        app.set_devices(listing(&["Other"], None), false, |_| false);
        assert_eq!(app.settings.input_device, None);
        let notice = app.device_notice().expect("the musician is told");
        assert!(notice.contains("Monitor is not offered"));
    }
    assert!(excess_height(&mut app, WINDOW) <= 0.0);

    // A driver left out, so that another host is used, is told as well.
    let mut fallback = listing(&["Other"], Some("X crashed."));
    fallback.preferred = "WASAPI".into();
    app.set_devices(fallback, false, |_| false);
    let notice = app.device_notice().expect("the musician is told");
    assert!(notice.contains("Monitor is not offered") && notice.contains("X crashed."));
    assert!(excess_height(&mut app, WINDOW) <= 0.0);

    // The names of another host mean nothing on the new one.
    app.set_devices(listing(&["Other"], None), true, |_| false);
    assert_eq!(app.settings.forgotten_input, None);
}

/// Looks for the devices, as at launch or with a click on refresh.
fn look_again(app: &mut ClientApp, names: &[&str]) -> Option<Start> {
    let (devices, rx) = std::sync::mpsc::channel();
    app.await_listing(rx, false);
    devices.send(Ok(listing(names, None))).unwrap();
    app.poll_listing()
}

#[test]
fn a_forgotten_input_that_is_back_is_selected_again() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    app.settings.input_device = Some("Interface".into());
    look_again(&mut app, &["Other"]);
    assert_eq!(app.settings.input_device, None);
    assert!(app.device_notice().is_some());

    // The client is closed, then opened with the interface still off, then on.
    let saved = serde_json::to_string(&app.settings).unwrap();
    let mut app = ClientApp::with_settings(serde_json::from_str(&saved).unwrap(), false);
    look_again(&mut app, &["Other"]);
    assert!(app.device_notice().is_some(), "still told after a restart");
    look_again(&mut app, &["Other", "Interface"]);
    assert_eq!(app.settings.input_device.as_deref(), Some("Interface"));
    assert_eq!(app.device_notice(), None);
}

/// Connect clicked while the devices are looked for, and the chosen input is gone.
#[test]
fn nobody_joins_with_another_input_without_being_told() {
    let mut app = app(Page::Setup, 2, InputMode::Mono, false);
    app.settings.input_device = Some("Interface".into());
    for start in [Start::Session, Start::Practice] {
        app.start_when_listed = Some(start);
        assert_eq!(look_again(&mut app, &["Other"]), None);
        assert!(app.device_notice().is_some());
    }
    app.start_when_listed = Some(Start::Session);
    let found = look_again(&mut app, &["Interface"]);
    assert_eq!(found, Some(Start::Session));
}
