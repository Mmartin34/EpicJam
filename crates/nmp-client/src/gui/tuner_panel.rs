//! Tuner window: note to reach, needle, and the head of the instrument with its
//! strings. Only shows the pitch published by the tuner's thread (`crate::tuner`).

use super::mixer_strip::{strip_button, STRIP_TRACK};
use super::tuner_head::{Head, HeadKind, HeadState};
use super::*;
use nmp_core::tuner::{note_name, read_pitch, TunerMode};

/// Within this distance (cents) the string is in tune: smaller than what the ear hears.
const IN_TUNE: f32 = 3.0;
/// Needle range (cents) on each side.
const SPAN: f32 = 50.0;
/// Share of the remaining distance the needle travels at each redraw.
const NEEDLE_SPEED: f32 = 0.35;
/// Redraw rate while the tuner is open, for a smooth needle.
const REFRESH: Duration = Duration::from_millis(33);
const WIDTH: f32 = 340.0;
/// Height of the head: smaller in a small application window, where the rest of the
/// tuner needs [`OTHER_HEIGHT`].
const HEAD_HEIGHT: (f32, f32) = (150.0, 300.0);
const OTHER_HEIGHT: f32 = 330.0;

/// The tuner, open on one input.
pub(super) struct OpenTuner {
    /// Mixer strip, or track (0 or 1) without the mixer.
    pub input: usize,
    /// What the musician calls it: "Input 3", "Track 2"...
    name: String,
    instrument: Instrument,
    /// Any note, without the strings (other tunings).
    chromatic: bool,
    /// String chosen by the musician; `None` = the nearest to what is played.
    string: Option<usize>,
    head: Head,
    /// Displayed needle position (cents).
    needle: f32,
    /// A menu was open or a field was being edited at the last frame: Esc closes that,
    /// not the tuner. Egui has already closed it when the tuner sees the key.
    escape_taken: bool,
}

/// Choices saved with the settings.
struct Saved<'a> {
    half_step_down: &'a mut bool,
    five_string_bass: &'a mut bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Tuning {
    Standard,
    HalfStepDown,
    Chromatic,
}

/// Instruments with a Tune button.
pub(super) fn is_tunable(instrument: Instrument) -> bool {
    head_for(instrument, false).is_some()
}

fn head_for(instrument: Instrument, five_string_bass: bool) -> Option<HeadKind> {
    match instrument {
        Instrument::AcousticGuitar | Instrument::GuitarVoice => Some(HeadKind::AcousticGuitar),
        Instrument::ElectricGuitar => Some(HeadKind::ElectricGuitar),
        Instrument::Bass => Some(HeadKind::Bass {
            strings: if five_string_bass { 5 } else { 4 },
        }),
        _ => None,
    }
}

impl OpenTuner {
    /// `None`: not an instrument with a tuner.
    fn new(
        input: usize,
        name: String,
        instrument: Instrument,
        five_string_bass: bool,
    ) -> Option<Self> {
        Some(Self {
            input,
            name,
            instrument,
            chromatic: false,
            string: None,
            head: Head::new(head_for(instrument, five_string_bass)?),
            needle: 0.0,
            escape_taken: false,
        })
    }

    fn mode(&self) -> TunerMode {
        if self.chromatic {
            return TunerMode::Chromatic;
        }
        match self.head.kind {
            HeadKind::AcousticGuitar | HeadKind::ElectricGuitar => TunerMode::Guitar,
            HeadKind::Bass { strings: 5 } => TunerMode::Bass5,
            HeadKind::Bass { .. } => TunerMode::Bass,
        }
    }
}

impl ClientApp {
    /// Tune button of `input`: opens the tuner on it, or closes it if it was there.
    pub(super) fn toggle_tuner(&mut self, input: usize, name: String) {
        let open = self.tuner.as_ref().is_some_and(|t| t.input == input);
        self.tuner = if open {
            None
        } else {
            self.tuner_for(input, name)
        };
        self.apply_tuner();
    }

    fn tuner_for(&self, input: usize, name: String) -> Option<OpenTuner> {
        let five = self.settings.tuner_five_string_bass;
        OpenTuner::new(input, name, self.input_instrument(input), five)
    }

    /// Instrument of a mixer strip, or of a track without the mixer.
    pub(super) fn input_instrument(&self, input: usize) -> Instrument {
        let keys: &[String] = if self.mixer_strip_count() > 0 {
            &self.settings.strip_instruments
        } else {
            &self.settings.instruments
        };
        keys.get(input)
            .and_then(|key| Instrument::from_key(key))
            .unwrap_or_default()
    }

    fn apply_tuner(&self) {
        let (input, mode) = match &self.tuner {
            Some(t) => (Some(t.input), t.mode()),
            None => (None, TunerMode::default()),
        };
        match &self.state {
            State::Connected(session) => session.set_tuner(input, mode),
            State::Practicing(practice) => practice.set_tuner(input, mode),
            _ => {}
        }
    }

    /// Draws the tuner over the page while it is open.
    pub(super) fn tuner_window(&mut self, ctx: &egui::Context) {
        let pitch = match &self.state {
            State::Connected(session) => session.tuner_pitch(),
            State::Practicing(practice) => practice.tuner_pitch(),
            _ => {
                // The session is over: it closed its side of the tuner itself.
                self.tuner = None;
                return;
            }
        };
        let muted = if self.practicing() {
            "Muted: you do not hear this input while you tune."
        } else {
            "Muted: the band does not hear this input while you tune."
        };
        let Some((input, instrument)) = self.tuner.as_ref().map(|t| (t.input, t.instrument)) else {
            return;
        };
        // Another instrument chosen meanwhile: its head, or no tuner.
        if self.input_instrument(input) != instrument {
            let name = self.tuner.take().map(|t| t.name).unwrap_or_default();
            self.tuner = self.tuner_for(input, name);
            self.apply_tuner();
        }
        let Some(tuner) = &mut self.tuner else {
            return;
        };
        let mode = tuner.mode();
        let mut saved = Saved {
            half_step_down: &mut self.settings.tuner_half_step_down,
            five_string_bass: &mut self.settings.tuner_five_string_bass,
        };
        let done = show_window(ctx, tuner, &mut saved, pitch, muted);
        let changed = tuner.mode() != mode;
        if done {
            self.tuner = None;
        }
        if done || changed {
            self.apply_tuner();
        }
        ctx.request_repaint_after(REFRESH);
    }
}

/// Returns true when the musician is done.
fn show_window(
    ctx: &egui::Context,
    tuner: &mut OpenTuner,
    saved: &mut Saved,
    pitch: Option<f32>,
    muted: &str,
) -> bool {
    let mut done = escape_pressed(ctx, &mut tuner.escape_taken);
    let screen = ctx.content_rect();
    let head_height = (screen.height() - OTHER_HEIGHT).clamp(HEAD_HEIGHT.0, HEAD_HEIGHT.1);
    egui::Window::new("Tuner")
        .title_bar(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(screen.center())
        .frame(card_frame().shadow(egui::Shadow {
            offset: [0, 8],
            blur: 32,
            spread: 0,
            color: Color32::from_black_alpha(160),
        }))
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            done |= panel(ui, tuner, saved, pitch, head_height);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(muted).size(12.0).color(WARN));
            });
        });
    done
}

/// Esc, unless it is meant for a menu or a field of the page: closing the tuner by
/// accident would send the instrument to the band. Called once per frame, after the page.
fn escape_pressed(ctx: &egui::Context, taken: &mut bool) -> bool {
    let taken_now = ctx.any_popup_open() || ctx.egui_wants_keyboard_input();
    let taken_before = std::mem::replace(taken, taken_now);
    !taken_before && !taken_now && ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

fn panel(
    ui: &mut Ui,
    tuner: &mut OpenTuner,
    saved: &mut Saved,
    pitch: Option<f32>,
    head_height: f32,
) -> bool {
    let mut done = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("TUNER · {}", tuner.name.to_uppercase()))
                .size(11.0)
                .color(MUTED)
                .extra_letter_spacing(1.2),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            done = ui
                .button("Done")
                .on_hover_text("Close the tuner: this input is heard again (Esc)")
                .clicked();
        });
    });
    tuning_choices(ui, tuner, saved);
    ui.add_space(4.0);

    let mode = tuner.mode();
    let flats = *saved.half_step_down && !tuner.chromatic;
    let names: Vec<&'static str> = mode
        .strings()
        .iter()
        .map(|s| note_name(s - u8::from(flats), flats))
        .collect();
    let reading = pitch.and_then(|hz| read_pitch(hz, mode, flats, tuner.string));
    let chosen = tuner.string.and_then(|s| names.get(s));
    let (title, detail, title_color, detail_color) = match (&reading, chosen) {
        (Some(r), _) => {
            let c = color(r.cents);
            let mut advice = advice(r.cents);
            if r.harmonic {
                advice += " · 12th fret harmonic";
            }
            (note_name(r.note, flats), advice, c, c)
        }
        (None, Some(name)) => (*name, "Play this string".to_owned(), FG, MUTED),
        (None, None) => ("-", "Play one string at a time".to_owned(), DIM, MUTED),
    };
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(title).size(48.0).strong().color(title_color));
        ui.label(RichText::new(detail).size(14.0).color(detail_color));
    });
    let target = reading.map_or(0.0, |r| r.cents.clamp(-SPAN, SPAN));
    tuner.needle += (target - tuner.needle) * NEEDLE_SPEED;
    gauge(ui, reading.map(|_| tuner.needle), title_color);

    if !tuner.chromatic {
        ui.horizontal(|ui| {
            ui.label(RichText::new(tuner.instrument.label()).color(FG));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut auto = tuner.string.is_none();
                if toggle(ui, &mut auto, "Auto")
                    .on_hover_text(
                        "On: finds which string you play. Off, or a click on a note: tunes \
                         that string only, useful when it is far from its note.",
                    )
                    .changed()
                {
                    let played = reading.and_then(|r| r.string).unwrap_or(0);
                    tuner.string = (!auto).then_some(played);
                }
            });
        });
        let state = HeadState {
            notes: &names,
            played: reading.and_then(|r| Some((r.string?, color(r.cents)))),
            chosen: tuner.string,
        };
        if let Some(i) = tuner.head.show(ui, head_height, &state) {
            // A second click goes back to the detection.
            tuner.string = (tuner.string != Some(i)).then_some(i);
        }
    }
    done
}

/// Tuning, and number of strings of a bass.
fn tuning_choices(ui: &mut Ui, tuner: &mut OpenTuner, saved: &mut Saved) {
    let before = match (tuner.chromatic, *saved.half_step_down) {
        (true, _) => Tuning::Chromatic,
        (_, true) => Tuning::HalfStepDown,
        _ => Tuning::Standard,
    };
    let mut tuning = before;
    choices(
        ui,
        &mut tuning,
        &[
            (Tuning::Standard, "Standard"),
            (Tuning::HalfStepDown, "Half step down"),
            (Tuning::Chromatic, "Chromatic"),
        ],
        "Half step down: every string one semitone lower (E flat tuning). Chromatic: any \
         note, for other tunings.",
    );
    if tuning != before {
        tuner.chromatic = tuning == Tuning::Chromatic;
        if tuner.chromatic {
            tuner.string = None;
        } else {
            *saved.half_step_down = tuning == Tuning::HalfStepDown;
        }
    }
    if tuner.instrument == Instrument::Bass && !tuner.chromatic {
        choices(
            ui,
            saved.five_string_bass,
            &[(false, "4 strings"), (true, "5 strings")],
            "5 strings: with a low B.",
        );
        if let Some(kind) = head_for(tuner.instrument, *saved.five_string_bass) {
            if kind != tuner.head.kind {
                tuner.head = Head::new(kind);
                // The strings are numbered differently.
                tuner.string = None;
            }
        }
    }
}

fn in_tune(cents: f32) -> bool {
    cents.abs() <= IN_TUNE
}

fn color(cents: f32) -> Color32 {
    if in_tune(cents) {
        OK
    } else if cents.abs() < 25.0 {
        WARN
    } else {
        BAD
    }
}

/// What to do, with the distance.
fn advice(cents: f32) -> String {
    if in_tune(cents) {
        return "In tune".to_owned();
    }
    let what = if cents < 0.0 {
        "Too low: tighten"
    } else {
        "Too high: loosen"
    };
    format!("{what}  ({cents:+.0} cents)")
}

/// Row of equal buttons, one of them chosen.
fn choices<T: Copy + PartialEq>(ui: &mut Ui, value: &mut T, all: &[(T, &str)], hint: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        // The height of the buttons: a taller row would stagger them.
        ui.spacing_mut().interact_size.y = 22.0;
        let n = all.len() as f32;
        let width = (ui.available_width() - 6.0 * (n - 1.0)) / n;
        for &(v, text) in all {
            if strip_button(ui, width, text, *value == v, ACCENT)
                .on_hover_text(hint)
                .clicked()
            {
                *value = v;
            }
        }
    });
}

/// Scale from -50 to +50 cents, the in-tune zone in the middle, and the needle.
fn gauge(ui: &mut Ui, needle: Option<f32>, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), INSET);
    let travel = rect.shrink2(vec2(16.0, 6.0));
    let x = |cents: f32| travel.center().x + cents / SPAN * travel.width() / 2.0;
    p.rect_filled(
        egui::Rect::from_x_y_ranges(x(-IN_TUNE)..=x(IN_TUNE), travel.y_range()),
        CornerRadius::same(2),
        OK.gamma_multiply(0.25),
    );
    for i in -5..=5 {
        let cents = i as f32 * 10.0;
        let half = if i % 5 == 0 { 9.0 } else { 5.0 };
        let c = travel.center().y;
        p.line_segment(
            [
                egui::pos2(x(cents), c - half),
                egui::pos2(x(cents), c + half),
            ],
            Stroke::new(1.0, if i == 0 { MUTED } else { STRIP_TRACK }),
        );
    }
    if let Some(cents) = needle {
        p.line_segment(
            [
                egui::pos2(x(cents), travel.top()),
                egui::pos2(x(cents), travel.bottom()),
            ],
            Stroke::new(4.0, color),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_guitars_and_basses_have_a_tuner() {
        let open = |i, five| OpenTuner::new(0, "Input 1".into(), i, five);
        let (acoustic, electric) = (HeadKind::AcousticGuitar, HeadKind::ElectricGuitar);
        let bass = |strings| HeadKind::Bass { strings };
        for (instrument, five, mode, head) in [
            (
                Instrument::ElectricGuitar,
                false,
                TunerMode::Guitar,
                electric,
            ),
            (
                Instrument::AcousticGuitar,
                true,
                TunerMode::Guitar,
                acoustic,
            ),
            (Instrument::GuitarVoice, false, TunerMode::Guitar, acoustic),
            (Instrument::Bass, false, TunerMode::Bass, bass(4)),
            (Instrument::Bass, true, TunerMode::Bass5, bass(5)),
        ] {
            let t = open(instrument, five).unwrap();
            assert_eq!((t.mode(), t.head.kind), (mode, head), "{instrument:?}");
            assert!(is_tunable(instrument) && t.string.is_none());
        }
        for i in [Instrument::None, Instrument::Voice, Instrument::Drums] {
            assert!(open(i, false).is_none() && !is_tunable(i), "{i:?}");
        }
    }

    #[test]
    fn escape_closes_a_menu_or_leaves_a_field_before_the_tuner() {
        let key = || egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let field = egui::Id::unique("field");
        let menu = egui::Id::unique("menu");
        // What the page does before the tuner is drawn.
        let ctx = egui::Context::default();
        let mut taken = false;
        let mut text = String::new();
        let mut frame = |escape: bool, open_menu: bool, focus: bool| {
            let input = egui::RawInput {
                events: if escape { vec![key()] } else { vec![] },
                ..Default::default()
            };
            let mut closed = false;
            let mut output = ctx.run_ui(input, |ui| {
                let edit = ui.add(egui::TextEdit::singleline(&mut text).id(field));
                if focus {
                    edit.request_focus();
                }
                if open_menu {
                    egui::Popup::open_id(ui.ctx(), menu);
                }
                egui::Popup::new(menu, ui.ctx().clone(), &edit, ui.layer_id())
                    .open_memory(None)
                    .show(|ui| ui.label("entry"));
                closed = escape_pressed(ui.ctx(), &mut taken);
            });
            output.textures_delta.clear();
            closed
        };
        for (menu, focus) in [(true, false), (false, true)] {
            assert!(!frame(false, menu, focus));
            assert!(!frame(false, false, false));
            assert!(!frame(true, false, false), "menu {menu}, field {focus}");
            assert!(!frame(false, false, false));
            assert!(frame(true, false, false), "second Esc: the tuner");
            assert!(!frame(false, false, false));
        }
    }

    #[test]
    fn advice_says_which_way_to_turn() {
        assert_eq!(advice(-2.0), "In tune");
        assert_eq!(advice(-12.4), "Too low: tighten  (-12 cents)");
        assert_eq!(advice(8.0), "Too high: loosen  (+8 cents)");
        assert_eq!(color(0.0), OK);
        assert_eq!(color(-60.0), BAD);
    }
}
