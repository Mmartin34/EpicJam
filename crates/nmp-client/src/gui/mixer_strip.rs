//! The vertical strips (same look as the server's web console): of the input mixer
//! ([`mixer_strip`]: instrument, mute, effects and tuner, pan or track, gain, fader with its
//! meter, readout, name), and of the personal mix ([`heard_strip`]).
//!
//! The strip is laid out in fixed rectangles ([`Parts`]): whatever a strip shows, its
//! fader lines up with the others, so one dB scale serves them all. The fader takes the
//! height that is left: the page then needs no vertical scrolling.

use super::effects::knob_dial;
use super::palette::*;
use super::tuner_panel;
use super::widgets::{short_lines, text_width};
use crate::audio::{InputMode, MixerStrip, MIXER_MAX_GAIN};
use crate::hear::Volume;
use crate::instrument_pictures as pictures;
use crate::lang;
use eframe::egui::{
    self, pos2, vec2, Align, AtomExt, Color32, CornerRadius, Layout, Rangef, Rect, RichText,
    Stroke, Ui,
};
use nmp_core::dsp::to_dbfs;
use nmp_core::instrument::Instrument;
use nmp_core::loudness::{MAX_GAIN_DB, MIN_GAIN_DB};

/// Strip width range: strips share the card's width, and scroll below the minimum.
/// 8 of them fit in a window well under the default width. Room for three buttons.
pub(super) const MIN_WIDTH: f32 = 70.0;
pub(super) const MAX_WIDTH: f32 = 108.0;
pub(super) const GAP: f32 = 5.0;
/// Column of the dB scale, left of the first strip.
pub(super) const SCALE_WIDTH: f32 = 20.0;

/// Border included.
const MARGIN: f32 = 5.0;
const SPACING: f32 = 5.0;
const INSTRUMENT_H: f32 = 28.0;
const BUTTON_H: f32 = 22.0;
const READOUT_H: f32 = 20.0;
const NAME_H: f32 = 22.0;
const KNOB_H: f32 = 26.0;
/// Shortest usable fader.
const FADER_MIN_H: f32 = 80.0;
const METER_W: f32 = 10.0;
/// Narrower than this, a strip has no room for "Tune" next to the mute button (a tuning
/// fork is drawn instead), nor for the pan's value (the readout shows it while dragging).
const ROOMY: f32 = 70.0;

/// Fader cap: as wide as on the web console (26 x 34 px), a little lower.
const CAP: egui::Vec2 = vec2(26.0, 30.0);
/// Meter floor (dBFS), as on the web console.
const METER_FLOOR_DB: f32 = -60.0;
/// Web console colour that the client palette does not have.
pub(super) const STRIP_TRACK: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x38);

/// Where each part of a strip goes.
struct Parts {
    instrument: Rect,
    buttons: Rect,
    /// Pan (stereo) or track (2 tracks); nothing to place in mono.
    placement: Option<Rect>,
    /// Gain knob of an input.
    gain: Option<Rect>,
    fader: Rect,
    readout: Rect,
    name: Rect,
}

impl Parts {
    fn of(strip: Rect, placement: bool, gain: bool) -> Self {
        let inner = strip.shrink(MARGIN);
        let mut top = inner.top();
        let mut down = |height: f32| {
            let part = Rect::from_min_size(pos2(inner.left(), top), vec2(inner.width(), height));
            top += height + SPACING;
            part
        };
        let instrument = down(INSTRUMENT_H);
        let buttons = down(BUTTON_H);
        let placement = placement.then(|| down(BUTTON_H));
        let gain = gain.then(|| down(KNOB_H));
        let mut bottom = inner.bottom();
        let mut up = |height: f32| {
            let part = Rect::from_min_size(
                pos2(inner.left(), bottom - height),
                vec2(inner.width(), height),
            );
            bottom -= height + SPACING;
            part
        };
        let name = up(NAME_H);
        let readout = up(READOUT_H);
        Self {
            instrument,
            buttons,
            placement,
            gain,
            fader: Rect::from_min_max(pos2(inner.left(), top), pos2(inner.right(), bottom)),
            readout,
            name,
        }
    }
}

/// Height under which a strip's fader would be too short to use.
fn min_height_with(placement: bool, gain: bool) -> f32 {
    let row = |there: bool, height: f32| if there { height + SPACING } else { 0.0 };
    let rows = row(placement, BUTTON_H) + row(gain, KNOB_H);
    let fixed = INSTRUMENT_H + BUTTON_H + rows + READOUT_H + NAME_H + 4.0 * SPACING;
    2.0 * MARGIN + fixed + FADER_MIN_H
}

/// Of a strip of the input mixer.
pub(super) fn min_height(mode: InputMode) -> f32 {
    min_height_with(mode != InputMode::Mono, true)
}

/// Of a strip of the personal mix.
pub(super) fn heard_min_height(pan: bool) -> f32 {
    min_height_with(pan, false)
}

/// Width of each of `count` strips in `avail` points.
pub(super) fn strip_width(avail: f32, count: usize) -> f32 {
    let n = count.max(1) as f32;
    ((avail - GAP * (n - 1.0)) / n).clamp(MIN_WIDTH, MAX_WIDTH)
}

/// Runs `add` in `rect`, without moving the parent's cursor.
fn at<R>(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    let builder = egui::UiBuilder::new()
        .max_rect(rect)
        .layout(Layout::left_to_right(Align::Center));
    let mut child = ui.new_child(builder);
    child.spacing_mut().item_spacing = vec2(4.0, 0.0);
    child.spacing_mut().button_padding = vec2(2.0, 1.0);
    child.spacing_mut().interact_size.y = rect.height();
    add(&mut child)
}

/// What a strip shows besides its own settings.
pub(super) struct StripView {
    /// Input of the interface, from 0.
    pub index: usize,
    /// Level and its peak hold, after the effects and before the fader.
    pub level: (f32, f32),
    /// The input clipped lately: shown whatever the fader, which cannot repair it.
    pub clip: bool,
    pub mode: InputMode,
    pub size: egui::Vec2,
    /// The tuner is open on this input; `None`: not connected.
    pub tuning: Option<bool>,
    /// Names of the effects that are on; `None`: the instrument has no effects.
    pub effects: Option<String>,
    /// Next to the effects of its input: nothing to open, and they have the tuner.
    pub alone: bool,
}

/// What a click on a strip asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StripAction {
    /// Guitars and basses only.
    Tune,
    /// The page of the input: its effects.
    Open,
}

/// Draws the strip. Returns what was clicked, and the fader's vertical range for
/// [`fader_scale`].
pub(super) fn mixer_strip(
    ui: &mut Ui,
    view: &StripView,
    s: &mut MixerStrip,
    instrument: &mut String,
) -> (Option<StripAction>, Rangef) {
    let index = view.index;
    let rect = strip_frame(ui, view.size, if view.alone { ACCENT } else { LINE });
    let parts = Parts::of(rect, view.mode != InputMode::Mono, true);
    let inner = parts.name.width();
    let roomy = inner >= ROOMY;

    // What this input is, with its picture.
    at(ui, parts.instrument, |ui| {
        instrument_menu(
            ui,
            ("mixer-instrument", index),
            instrument,
            inner,
            true,
            t!("strip.instrument_tip"),
        )
    });
    let current = Instrument::from_key(instrument).unwrap_or_default();

    let half = (inner - 4.0) / 2.0;
    let mut action = at(ui, parts.buttons, |ui| {
        let tunable = !view.alone && tuner_panel::is_tunable(current);
        let effects = view.effects.as_ref().filter(|_| !view.alone);
        let count = 1 + usize::from(tunable) + usize::from(effects.is_some());
        let width = match count {
            1 => inner.min(46.0),
            2 => half,
            // An electric guitar has them all: closer to each other.
            _ => {
                ui.spacing_mut().item_spacing.x = 2.0;
                (inner - 4.0) / 3.0
            }
        };
        if count == 1 {
            // Centred: the only button of the strip.
            ui.add_space((inner - width) / 2.0);
        }
        if strip_button(ui, width, "M", s.mute, BAD)
            .on_hover_text(t!("strip.mute"))
            .clicked()
        {
            s.mute = !s.mute;
        }
        let mut action = None;
        if let Some(on) = effects {
            let hint = if on.is_empty() {
                t!("strip.effects_none").to_owned()
            } else {
                t!("strip.effects_on", effects = on)
            };
            if strip_button(ui, width, t!("strip.fx"), !on.is_empty(), ACCENT)
                .on_hover_text(hint)
                .clicked()
            {
                action = Some(StripAction::Open);
            }
        }
        let on = view.tuning == Some(true);
        let text = if roomy && count == 2 {
            t!("strip.tune")
        } else {
            ""
        };
        if tunable && tune_button(ui, width, text, on, view.tuning.is_some()).clicked() {
            action = Some(StripAction::Tune);
        }
        action
    });

    let mut panning = false;
    if let Some(rect) = parts.placement {
        at(ui, rect, |ui| {
            if view.mode == InputMode::Split {
                for t in 0..2 {
                    if strip_button(
                        ui,
                        half,
                        &t!("strip.track", number = t + 1),
                        s.track == t,
                        ACCENT,
                    )
                    .on_hover_text(t!("strip.track_tip", number = t + 1))
                    .clicked()
                    {
                        s.track = t;
                    }
                }
                return;
            }
            let id = egui::Id::unique(("mixer-pan", index));
            let width = if roomy { inner - 30.0 } else { inner };
            panning = pan_control(ui, id, &mut s.pan, width)
                .on_hover_text(t!("strip.pan_tip", pan = pan_label(s.pan)))
                .dragged();
            if roomy {
                ui.label(
                    RichText::new(pan_label(s.pan))
                        .size(10.0)
                        .strong()
                        .color(FG),
                );
            }
        });
    }

    if let Some(rect) = parts.gain {
        gain_knob(
            ui,
            rect,
            egui::Id::unique(("mixer-gain", index)),
            &mut s.gain_db,
        );
    }

    at(ui, parts.fader, |ui| {
        let sent = sent_level(s, view.tuning);
        let id = egui::Id::unique(("mixer-fader", index));
        let level = (view.level.0 * sent, view.level.1 * sent);
        let (fader, meter) = fader_and_meter(ui, id, &mut s.gain, level);
        fader.on_hover_text(t!("strip.fader_tip"));
        if view.clip {
            clip_light(ui.painter(), meter.rect);
        }
        meter.on_hover_text(t!("strip.meter_tip"));
    });

    let shown = if panning {
        pan_label(s.pan)
    } else {
        gain_readout(s.gain)
    };
    readout(ui, parts.readout, &shown, false);
    let id = egui::Id::unique(("mixer-name", index));
    let mut names = strip_names(index, current);
    names.push((index + 1).to_string());
    let name = name_plate(ui, parts.name, id, &names, strip_color(index + 1));
    let about = match current {
        Instrument::None => t!("input.number", number = index + 1),
        i => t!(
            "strip.input_instrument",
            number = index + 1,
            instrument = lang::instrument(i)
        ),
    };
    if view.alone {
        name.on_hover_text(about);
    } else if name
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(t!("strip.name_tip", strip = about))
        .clicked()
    {
        action = Some(StripAction::Open);
    }
    (action, parts.fader.y_range())
}

/// Someone or something heard, at a volume that only this musician hears.
pub(super) struct HeardStrip {
    pub id: egui::Id,
    pub size: egui::Vec2,
    pub picture: egui::Atom<'static>,
    /// Instrument, or what the source is doing.
    /// From the most to the least complete, like `names`.
    pub about: Vec<String>,
    pub about_color: Color32,
    /// From the longest to the shortest: the first one that fits is shown.
    pub names: Vec<String>,
    pub color: Color32,
    /// Level and its peak hold, before the volume.
    pub level: (f32, f32),
    pub hint: String,
    /// The musician themself.
    pub own: bool,
    /// Room for the pan is kept on every strip when some have one.
    pub pan: bool,
}

/// Draws a strip of the personal mix; `placed`: this one has a pan. Returns whether the
/// volume changed, and the fader's vertical range for [`fader_scale`].
pub(super) fn heard_strip(
    ui: &mut Ui,
    view: HeardStrip,
    volume: &mut Volume,
    placed: bool,
) -> (bool, Rangef) {
    let before = *volume;
    let rect = strip_frame(ui, view.size, if view.own { ACCENT } else { LINE });
    let parts = Parts::of(rect, view.pan, false);
    let inner = parts.name.width();
    at(ui, parts.instrument, |ui| {
        ui.add(egui::WidgetAtom::new(view.picture));
        let room = ui.available_width();
        let about = short_lines(ui, &view.about, 11.0, room);
        let about = RichText::new(about).size(11.0).color(view.about_color);
        ui.add(egui::Label::new(about).selectable(false).extend());
        #[cfg(test)]
        super::fit_tests::note_overflow(parts.instrument.expand(4.0), ui.min_rect());
    });
    at(ui, parts.buttons, |ui| {
        let width = inner.min(46.0);
        ui.add_space((inner - width) / 2.0);
        if strip_button(ui, width, "M", volume.mute, BAD)
            .on_hover_text(t!("strip.heard_mute_tip"))
            .clicked()
        {
            volume.mute = !volume.mute;
        }
    });
    let mut panning = false;
    if let Some(rect) = parts.placement.filter(|_| placed) {
        panning = at(ui, rect, |ui| {
            pan_control(ui, view.id.with("pan"), &mut volume.pan, inner)
                .on_hover_text(t!("strip.heard_pan_tip", pan = pan_label(volume.pan)))
                .dragged()
        });
    }
    at(ui, parts.fader, |ui| {
        let gain = if volume.mute { 0.0 } else { volume.gain };
        let level = (view.level.0 * gain, view.level.1 * gain);
        let id = view.id.with("fader");
        let (fader, meter) = fader_and_meter(ui, id, &mut volume.gain, level);
        fader.on_hover_text(t!("strip.heard_fader_tip", hint = view.hint));
        meter.on_hover_text(t!("strip.heard_meter_tip"));
    });
    let shown = if panning {
        pan_label(volume.pan)
    } else {
        gain_readout(volume.gain)
    };
    let changed = !view.own && volume.gain != 1.0;
    readout(ui, parts.readout, &shown, changed);
    let name = view.names.first().cloned().unwrap_or_default();
    name_plate(
        ui,
        parts.name,
        view.id.with("name"),
        &view.names,
        view.color,
    )
    .on_hover_text(name);
    (*volume != before, parts.fader.y_range())
}

/// Background of a strip.
fn strip_frame(ui: &mut Ui, size: egui::Vec2, line: Color32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(11),
        CARD_2,
        Stroke::new(1.0, line),
        egui::StrokeKind::Inside,
    );
    rect
}

/// Fader and its meter, centred, as high as the room there is.
fn fader_and_meter(
    ui: &mut Ui,
    id: egui::Id,
    gain: &mut f32,
    (level, hold): (f32, f32),
) -> (egui::Response, egui::Response) {
    let room = ui.max_rect();
    ui.add_space((room.width() - CAP.x - 5.0 - METER_W) / 2.0);
    ui.spacing_mut().item_spacing.x = 5.0;
    let fader = fader(ui, id, gain, room.height());
    (fader, strip_meter(ui, level, hold, room.height()))
}

/// Value of the fader. `marked`: it is not at its usual place.
fn readout(ui: &Ui, rect: Rect, text: &str, marked: bool) {
    let p = ui.painter();
    p.rect(
        rect,
        CornerRadius::same(6),
        INSET,
        Stroke::new(1.0, if marked { ACCENT } else { LINE }),
        egui::StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(12.0),
        FG,
    );
}

/// Name of a strip, on its colour: the first of `names` that fits, else the last one, cut.
fn name_plate(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    names: &[String],
    color: Color32,
) -> egui::Response {
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), color);
    let font = egui::FontId::proportional(11.0);
    let galley = names
        .iter()
        .map(|n| p.layout_no_wrap(n.clone(), font.clone(), BG))
        .find(|g| g.size().x <= rect.width() - 2.0)
        .unwrap_or_else(|| {
            let name = names.last().cloned().unwrap_or_default();
            let mut job = egui::text::LayoutJob::simple_singleline(name, font, BG);
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 6.0);
            p.layout_job(job)
        });
    // The colour is not used: the galley has its own.
    p.galley(rect.center() - galley.size() / 2.0, galley, BG);
    ui.interact(rect, id, egui::Sense::click())
}

/// Gain knob of an input (dB), with its value beside it. Dragging up or down turns it from
/// where it is; double-click: 0 dB.
fn gain_knob(ui: &mut Ui, rect: Rect, id: egui::Id, db: &mut f32) {
    /// Points of drag for the whole range.
    const TRAVEL: f32 = 200.0;
    let response = ui
        .interact(rect, id, egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(t!("strip.gain_tip"));
    let range = (MIN_GAIN_DB, MAX_GAIN_DB);
    if response.double_clicked() {
        *db = 0.0;
    } else if response.dragged() {
        let by = -response.drag_delta().y / TRAVEL * (range.1 - range.0);
        *db = (*db + by).clamp(range.0, range.1);
    }
    let radius = rect.height() / 2.0;
    let roomy = rect.width() >= ROOMY;
    let text_w = if roomy { 44.0 } else { 30.0 };
    let left = rect.center().x - (2.0 * radius + 5.0 + text_w) / 2.0;
    let center = pos2(left + radius, rect.center().y);
    let p = ui.painter();
    knob_dial(p, (center, radius), range, *db, true);
    let text = pos2(center.x + radius + 5.0, rect.center().y);
    let font = egui::FontId::proportional;
    // No "-0.0".
    let value = (*db * 10.0).round() / 10.0 + 0.0;
    if roomy {
        let above = text - vec2(0.0, 6.5);
        p.text(
            above,
            egui::Align2::LEFT_CENTER,
            t!("strip.gain"),
            font(10.0),
            MUTED,
        );
        let value = format!("{value:+.1} dB");
        let below = text + vec2(0.0, 6.5);
        p.text(below, egui::Align2::LEFT_CENTER, value, font(11.0), FG);
    } else {
        let value = format!("{value:+.1}");
        p.text(text, egui::Align2::LEFT_CENTER, value, font(11.0), FG);
    }
}

/// Gain from the effects of an input to the mix: none while its tuner is open, which
/// silences it for the band.
pub(super) fn sent_level(s: &MixerStrip, tuning: Option<bool>) -> f32 {
    if tuning == Some(true) {
        0.0
    } else {
        s.level()
    }
}

/// Names of a strip, from the most to the least complete.
fn strip_names(index: usize, instrument: Instrument) -> Vec<String> {
    let n = index + 1;
    match instrument {
        Instrument::None => vec![t!("input.number", number = n)],
        i => vec![
            format!("{n} {}", lang::instrument(i)),
            format!("{n} {}", short_label(i)),
        ],
    }
}

/// Instrument name for a narrow strip.
pub(super) fn short_label(instrument: Instrument) -> &'static str {
    match instrument {
        Instrument::None => "",
        Instrument::Voice => t!("instrument_short.voice"),
        Instrument::ElectricGuitar => t!("instrument_short.electric-guitar"),
        Instrument::AcousticGuitar => t!("instrument_short.acoustic-guitar"),
        Instrument::Bass => t!("instrument_short.bass"),
        Instrument::GuitarVoice => t!("instrument_short.guitar-voice"),
        Instrument::Drums => t!("instrument_short.drums"),
        Instrument::KickDrum => t!("instrument_short.kick-drum"),
        Instrument::SnareDrum => t!("instrument_short.snare-drum"),
        Instrument::Toms => t!("instrument_short.toms"),
        Instrument::Overheads => t!("instrument_short.overheads"),
        Instrument::Percussion => t!("instrument_short.percussion"),
        Instrument::Piano => t!("instrument_short.piano"),
        Instrument::Keyboard => t!("instrument_short.keyboard"),
        Instrument::Saxophone => t!("instrument_short.saxophone"),
        Instrument::Brass => t!("instrument_short.brass"),
        Instrument::Strings => t!("instrument_short.strings"),
        Instrument::Winds => t!("instrument_short.winds"),
        Instrument::Electronics => t!("instrument_short.electronics"),
        Instrument::Other => t!("instrument_short.other"),
    }
}

/// Fader taper of the web console: cubic, fine resolution around 0 dB.
pub(super) fn fader_pos(gain: f32) -> f32 {
    (gain.max(0.0) / MIXER_MAX_GAIN).cbrt().min(1.0)
}

pub(super) fn fader_gain(pos: f32) -> f32 {
    MIXER_MAX_GAIN * pos.clamp(0.0, 1.0).powi(3)
}

/// "+1.5", "0.0", "-12.0", "-inf" (the web console's readout).
pub(super) fn gain_readout(gain: f32) -> String {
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

/// "C", "L40", "R100": pan position in percent, as on the web console.
fn pan_label(pan: f32) -> String {
    let p = (pan.clamp(-1.0, 1.0) * 100.0).round() as i32;
    match p {
        0 => t!("strip.centre").into(),
        p if p < 0 => t!("strip.pan_left", percent = -p),
        p => t!("strip.pan_right", percent = p),
    }
}

/// Strip name colour: `hsl((id * 67) % 360, 70%, 62%)`, like the web console's musicians.
pub(super) fn strip_color(id: usize) -> Color32 {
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
fn vertical_gradient(p: &egui::Painter, rect: Rect, stops: &[(f32, Color32)], level: f32) {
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
        mesh.colored_vertex(pos2(rect.left(), y(f0)), c0);
        mesh.colored_vertex(pos2(rect.right(), y(f0)), c0);
        mesh.colored_vertex(pos2(rect.right(), y(top)), ct);
        mesh.colored_vertex(pos2(rect.left(), y(top)), ct);
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i, i + 2, i + 3);
    }
    p.add(egui::Shape::mesh(mesh));
}

/// Small strip button (M, T1...): `on` fills it with `on_fill`.
pub(super) fn strip_button(
    ui: &mut Ui,
    width: f32,
    text: &str,
    on: bool,
    on_fill: Color32,
) -> egui::Response {
    let (fill, color) = if on {
        (on_fill, if on_fill == BAD { Color32::WHITE } else { BG })
    } else {
        (CARD_2, FG)
    };
    ui.add_sized(
        [width, BUTTON_H],
        egui::Button::new(RichText::new(text).size(11.0).strong().color(color))
            .fill(fill)
            .stroke(Stroke::new(1.0, if on { on_fill } else { LINE }))
            .corner_radius(CornerRadius::same(6)),
    )
}

/// Opens or closes the tuner on an input. Without `text`, a tuning fork.
pub(super) fn tune_button(
    ui: &mut Ui,
    width: f32,
    text: &str,
    on: bool,
    playing: bool,
) -> egui::Response {
    // A word that is too long in this language gives way to the tuning fork too.
    let text = if text_width(ui, text, 11.0) > width - 6.0 {
        ""
    } else {
        text
    };
    ui.add_enabled_ui(playing, |ui| {
        let response = strip_button(ui, width, text, on, ACCENT);
        if text.is_empty() {
            let c = response.rect.center();
            let stroke = Stroke::new(1.5, if on { BG } else { FG });
            let prongs = [
                (-3.0, -6.0),
                (-3.0, -1.5),
                (-2.0, 0.6),
                (0.0, 1.5),
                (2.0, 0.6),
                (3.0, -1.5),
                (3.0, -6.0),
            ];
            let prongs = prongs.map(|(x, y)| c + vec2(x, y)).to_vec();
            ui.painter().add(egui::Shape::line(prongs, stroke));
            ui.painter()
                .line_segment([c + vec2(0.0, 1.5), c + vec2(0.0, 6.5)], stroke);
        }
        response
    })
    .inner
    .on_hover_text(t!("strip.tune_tip"))
    .on_disabled_hover_text(t!("strip.tune_offline"))
}

/// Where the cap's centre travels, so that the cap never leaves the fader zone.
fn travel(zone: Rangef) -> Rangef {
    Rangef::new(zone.min + CAP.y / 2.0, zone.max - CAP.y / 2.0)
}

/// Vertical fader (web console look). Dragging moves it from where it is (a click
/// never makes it jump); double-click: 0 dB.
fn fader(ui: &mut Ui, id: egui::Id, gain: &mut f32, height: f32) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(CAP.x, height), egui::Sense::hover());
    let response = ui
        .interact(rect, id, egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical);
    let travel = travel(rect.y_range());
    if response.double_clicked() {
        *gain = 1.0;
    } else if response.dragged() {
        let pos = fader_pos(*gain) - response.drag_delta().y / travel.span().max(1.0);
        *gain = fader_gain(pos);
    }
    let p = ui.painter();
    let track = Rect::from_center_size(rect.center(), vec2(4.0, rect.height()));
    p.rect(
        track,
        CornerRadius::same(2),
        INSET,
        Stroke::new(1.0, STRIP_TRACK),
        egui::StrokeKind::Inside,
    );
    // 0 dB mark: the scale is far from the last strips.
    let zero = travel.max - fader_pos(1.0) * travel.span();
    p.hline(rect.x_range().shrink(3.0), zero, Stroke::new(1.0, DIM));
    let y = travel.max - fader_pos(*gain) * travel.span();
    let cap = Rect::from_center_size(pos2(rect.center().x, y), CAP);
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
    p.hline(
        cap.x_range().shrink(3.0),
        cap.center().y,
        Stroke::new(2.0, FG),
    );
    response
}

/// dB marks of the faders (+6 ... -48), aligned with their taper and ending at `right`.
/// Marks too close to the previous one are left out (short faders).
pub(super) fn fader_scale(p: &egui::Painter, right: f32, fader: Rangef) {
    let travel = travel(fader);
    let mut last = f32::NEG_INFINITY;
    for db in [6, 0, -6, -12, -24, -48] {
        let g = 10f32.powf(db as f32 / 20.0);
        let y = travel.max - fader_pos(g) * travel.span();
        if y - last < 11.0 {
            continue;
        }
        last = y;
        let text = if db > 0 {
            format!("+{db}")
        } else {
            db.to_string()
        };
        p.text(
            pos2(right, y),
            egui::Align2::RIGHT_CENTER,
            text,
            egui::FontId::proportional(9.0),
            DIM,
        );
    }
}

/// Vertical meter of the web console: gradient level and a peak-hold line.
fn strip_meter(ui: &mut Ui, peak: f32, hold: f32, height: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(METER_W, height), egui::Sense::hover());
    let frac = |v: f32| ((to_dbfs(v) - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), INSET);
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
        p.hline(
            rect.x_range(),
            y + 1.0,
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

/// CLIP light at the top of a strip's meter.
fn clip_light(p: &egui::Painter, meter: Rect) {
    let light = Rect::from_center_size(pos2(meter.center().x, meter.top() + 6.0), vec2(25.0, 12.0));
    p.rect_filled(light, CornerRadius::same(3), BAD);
    p.text(
        light.center(),
        egui::Align2::CENTER_CENTER,
        t!("strip.clip"),
        egui::FontId::proportional(9.0),
        BG,
    );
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
    let line = Rect::from_center_size(rect.center(), vec2(travel.width(), 4.0));
    p.rect_filled(line, CornerRadius::same(2), INSET);
    let x = travel.left() + (*pan + 1.0) / 2.0 * travel.width();
    let filled = Rect::from_x_y_ranges(
        x.min(rect.center().x)..=x.max(rect.center().x),
        line.y_range(),
    );
    p.rect_filled(filled, CornerRadius::same(2), ACCENT);
    p.circle_filled(pos2(x, rect.center().y), 7.0, ACCENT);
    response
}

/// Instrument menu with pictures, as on the server console: `key` is an
/// `Instrument::key`. On a strip the button shows the picture alone (the name is at the
/// bottom of the strip). Returns true when the musician picked another instrument.
pub(super) fn instrument_menu(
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
        // The button is compact; the menu keeps the usual spacing.
        let menu_spacing = ui.ctx().global_style().spacing.clone();
        let picture = if strip { 18.0 } else { 16.0 };
        if strip {
            let s = ui.spacing_mut();
            s.icon_width = 7.0;
            s.button_padding.x = 4.0;
            s.item_spacing.x = 2.0;
        }
        let name = if strip { "" } else { lang::instrument(current) };
        egui::ComboBox::from_id_salt(id_salt)
            .width(width)
            .wrap_mode(egui::TextWrapMode::Truncate)
            .selected_text((
                pictures::atom(current, picture),
                RichText::new(name)
                    .size(12.5)
                    .color(color)
                    .atom_shrink(true),
            ))
            // Every instrument without scrolling.
            .height(640.0)
            .show_ui(ui, |ui| {
                *ui.spacing_mut() = menu_spacing;
                // Close rows: the whole list fits under a strip of the default window.
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.spacing_mut().button_padding.y = 2.0;
                ui.spacing_mut().interact_size.y = 23.0;
                // A strip's menu is wider than its button.
                ui.set_min_width(170.0);
                for i in Instrument::ALL {
                    let entry = (pictures::atom(i, 16.0), lang::instrument(i));
                    picked |= ui.selectable_value(&mut current, i, entry).changed();
                }
            })
            .response
            .on_hover_text(format!("{}\n{hint}", lang::instrument(current)));
    });
    if picked {
        *key = current.key().to_owned();
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_meter_follows_fader_mute_and_tuner() {
        let mut s = MixerStrip {
            gain: 0.5,
            ..MixerStrip::default()
        };
        assert_eq!(sent_level(&s, None), 0.5);
        assert_eq!(sent_level(&s, Some(false)), 0.5);
        assert_eq!(sent_level(&s, Some(true)), 0.0);
        s.gain_db = 20.0;
        assert!((sent_level(&s, None) - 5.0).abs() < 1e-4);
        s.mute = true;
        assert_eq!(sent_level(&s, None), 0.0);
    }

    #[test]
    fn strips_share_the_width_within_limits() {
        assert_eq!(strip_width(2000.0, 3), MAX_WIDTH);
        assert_eq!(strip_width(300.0, 8), MIN_WIDTH);
        let w = strip_width(600.0, 8);
        assert!((8.0 * w + 7.0 * GAP - 600.0).abs() < 0.1);
        // Same colours as the web console's hsl((id * 67) % 360, 70%, 62%).
        assert_eq!(strip_color(1), Color32::from_rgb(0xd2, 0xe2, 0x5a));
    }

    #[test]
    fn the_fader_takes_the_height_left_by_the_other_parts() {
        for mode in [InputMode::Mono, InputMode::Stereo, InputMode::Split] {
            for extra in [0.0, 200.0] {
                let size = vec2(MIN_WIDTH, min_height(mode) + extra);
                let placed = mode != InputMode::Mono;
                let parts = Parts::of(Rect::from_min_size(pos2(7.0, 9.0), size), placed, true);
                assert!((parts.fader.height() - FADER_MIN_H - extra).abs() < 0.01);
                let above = parts.gain.unwrap();
                assert_eq!(parts.fader.top(), above.bottom() + SPACING);
                assert_eq!(parts.readout.top(), parts.fader.bottom() + SPACING);
                assert_eq!(parts.name.bottom(), 9.0 + size.y - MARGIN);
            }
        }
    }

    #[test]
    fn every_instrument_has_a_name_for_a_narrow_strip() {
        for i in Instrument::ALL {
            let short = short_label(i);
            assert!(short.len() <= 6, "{short}");
            assert_eq!(short.is_empty(), i == Instrument::None);
        }
    }
}
