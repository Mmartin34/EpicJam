//! The views must fit the default window: what is drawn in off-screen frames is checked
//! against the room it has.

use super::layout::{Card, Zone};
use super::widgets::EDGE;
use super::{mixer_strip, ClientApp, Settings, State, View, MARGIN, MIN_WINDOW, WINDOW};
use crate::audio::{DeviceInfo, InputMode};
use eframe::egui::{self, vec2, Rect, Vec2};
use std::cell::RefCell;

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

fn app(view: View, inputs: u16, mode: InputMode, mixer: bool) -> ClientApp {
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
    app.view = view;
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
        let mut output = ctx.run_ui(input, |ui| excess = app.page(ui));
        output.textures_delta.clear();
    }
    excess
}

const MODES: [InputMode; 3] = [InputMode::Mono, InputMode::Stereo, InputMode::Split];

fn assert_fits(app: &mut ClientApp, size: Vec2, case: &str) {
    let excess = excess_height(app, size);
    assert!(excess <= 0.5, "{case}: {excess} points too high");
    let overflows = OVERFLOWS.take();
    assert!(overflows.is_empty(), "{case}: {overflows:#?}");
}

#[test]
fn setup_fits_the_default_window_without_scrolling() {
    for size in [WINDOW, vec2(1280.0, 720.0), vec2(2560.0, 1300.0)] {
        for (inputs, mixer) in [(1, false), (2, false), (2, true), (18, true)] {
            for mode in MODES {
                let mut app = app(View::Setup, inputs, mode, mixer);
                let case = format!("{inputs} inputs, mixer {mixer}, {mode:?}, {size:?}");
                assert_fits(&mut app, size, &case);
            }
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
                let mut app = app(View::Mixer, inputs, mode, true);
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
    let mut app = app(View::Setup, 8, InputMode::Split, false);
    let excess = excess_height(&mut app, MIN_WINDOW);
    assert!(excess > 0.0, "the view scrolls");
    let overflows = OVERFLOWS.take();
    assert!(overflows.is_empty(), "{overflows:#?}");
}

#[test]
fn the_mixer_view_closes_with_the_mixer() {
    let mut app = app(View::Mixer, 8, InputMode::Stereo, true);
    excess_height(&mut app, WINDOW);
    assert_eq!(app.view, View::Mixer);
    app.settings.mixer = false;
    excess_height(&mut app, WINDOW);
    assert_eq!(app.view, View::Setup);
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
    let mut app = app(View::Setup, 2, InputMode::Mono, false);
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
    assert_eq!(app.drop_slots.len(), 4);
    let grip = place(&app, Card::Hear).min + vec2(EDGE + 5.0, EDGE + 13.0);
    let target = place(&app, Card::Session).center_top() + vec2(0.0, 20.0);
    frame(&mut app, vec![egui::Event::PointerMoved(grip)]);
    frame(&mut app, vec![button(grip, true)]);
    frame(&mut app, vec![egui::Event::PointerMoved(target)]);
    assert_eq!(app.drag, Some(Card::Hear));
    frame(&mut app, vec![egui::Event::PointerMoved(target)]);
    frame(&mut app, vec![button(target, false)]);
    assert_eq!(app.drag, None);
    let left = app.settings.layout.cards(Zone::Left);
    assert_eq!(left, [Card::Hear, Card::Session, Card::Audio]);
}

#[test]
fn cards_side_by_side_line_up_in_every_mode() {
    for mixer in [false, true] {
        for mode in MODES {
            let mut app = app(View::Setup, 8, mode, mixer);
            excess_height(&mut app, WINDOW);
            let place = |card| {
                let slot = app.drop_slots.iter().find(|s| s.card == Some(card));
                slot.expect("card drawn").rect.y_range()
            };
            for (left, right) in [(Card::Session, Card::Send), (Card::Audio, Card::Hear)] {
                let (l, r) = (place(left), place(right));
                let off = (l.min - r.min).abs().max((l.max - r.max).abs());
                assert!(off < 0.5, "{mode:?}, mixer {mixer}: {l:?} {r:?}");
            }
        }
    }
}

#[test]
fn a_double_click_on_connect_does_not_cancel_the_connection() {
    let mut app = app(View::Setup, 2, InputMode::Mono, false);
    let ctx = egui::Context::default();
    super::apply_style(&ctx);
    crate::instrument_pictures::install(&ctx);
    let pos = egui::pos2(WINDOW.x - 60.0, 26.0);
    let frame = |app: &mut ClientApp, time: f64, pressed: Option<bool>| {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        events.extend(pressed.map(|pressed| egui::Event::PointerButton {
            pos,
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
        let mut output = ctx.run_ui(input, |ui| {
            app.page(ui);
        });
        output.textures_delta.clear();
    };
    let click = |app: &mut ClientApp, time: f64| {
        frame(app, time, Some(true));
        frame(app, time + 0.05, Some(false));
    };
    frame(&mut app, 1.0, None);
    // As the first click on Connect leaves it (no network in this test).
    let (_server, answer) = std::sync::mpsc::channel();
    app.state = State::Connecting(answer);
    frame(&mut app, 1.1, None);
    click(&mut app, 1.2);
    assert!(matches!(app.state, State::Connecting(_)), "second click");
    click(&mut app, 2.0);
    assert!(matches!(app.state, State::Idle), "Cancel still works");
}

#[test]
fn the_tuner_row_fits_with_the_mixer() {
    // From no guitar at all to one on every strip.
    for guitars in [0, 1, 2, 3, 4, 5, 8] {
        for width in [WINDOW.x, MIN_WINDOW.x] {
            let mut app = app(View::Setup, 8, InputMode::Stereo, true);
            for (i, key) in app.settings.strip_instruments.iter_mut().enumerate() {
                let guitar = i < guitars;
                *key = if guitar { "electric-guitar" } else { "voice" }.to_owned();
            }
            excess_height(&mut app, vec2(width, WINDOW.y));
            let overflows = OVERFLOWS.take();
            assert!(
                overflows.is_empty(),
                "{guitars} guitars, {width}: {overflows:#?}"
            );
        }
    }
}

#[test]
fn the_band_sees_the_instruments_chosen_on_the_strips() {
    use nmp_core::instrument::Instrument;
    let mut app = app(View::Setup, 3, InputMode::Stereo, true);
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
