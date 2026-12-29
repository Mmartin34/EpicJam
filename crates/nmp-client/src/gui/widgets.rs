//! Rows, meters and fixed-size cards shared by the views. Fixed heights
//! and columns: a value that changes never moves the page.

use super::palette::*;
use super::PAD;
use eframe::egui::{self, pos2, vec2, Align, Color32, CornerRadius, Layout, Rect, RichText, Ui};
use eframe::egui::{Stroke, Vec2};
use nmp_core::dsp::to_dbfs;

/// Card border and padding, on each side.
pub(super) const EDGE: f32 = PAD as f32 + 1.0;
/// Height of a fixed card's title, gap under it included.
pub(super) const TITLE_H: f32 = 20.0;
pub(super) const ROW_H: f32 = 26.0;
/// Columns of a row: its name, then its control, whose value ends the row.
const NAME_W: f32 = 90.0;
const VALUE_W: f32 = 68.0;

/// Card of exactly `size`: its content never moves the cards around it.
pub(super) fn card(ui: &mut Ui, size: Vec2, content: impl FnOnce(&mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(14),
        CARD,
        Stroke::new(1.0, LINE),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink(EDGE);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    child.spacing_mut().item_spacing.y = 0.0;
    child.shrink_clip_rect(rect);
    content(&mut child);
    #[cfg(test)]
    super::fit_tests::note_overflow(inner, child.min_rect());
}

pub(super) fn title(ui: &mut Ui, text: &str, detail: &str) {
    title_row(ui, text, |ui| {
        if !detail.is_empty() {
            ui.add(egui::Label::new(RichText::new(detail).size(12.0).color(DIM)).truncate());
        }
    });
}

/// Title of a card, and what goes on its line.
pub(super) fn title_row(ui: &mut Ui, text: &str, add: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), TITLE_H);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Min)),
    );
    ui.label(
        RichText::new(text.to_uppercase())
            .size(11.0)
            .color(MUTED)
            .extra_letter_spacing(1.2),
    );
    add(&mut ui);
}

/// Who is concerned by the settings of a card. The server's panel has the same marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    /// Everyone hears it.
    Band,
    /// This musician only.
    Own,
    /// Nobody, against their will.
    Muted,
    /// Nobody for now.
    Nobody,
}

/// Small coloured mark, on the line of a title.
pub(super) fn scope(ui: &mut Ui, text: &str, scope: Scope) -> egui::Response {
    let (fill, color) = match scope {
        Scope::Band => (
            Color32::from_rgb(0x3d, 0x2c, 0x0d),
            Color32::from_rgb(0xff, 0xd4, 0x85),
        ),
        Scope::Own => (
            Color32::from_rgb(0x2f, 0x28, 0x55),
            Color32::from_rgb(0xcf, 0xc8, 0xff),
        ),
        Scope::Muted => (
            Color32::from_rgb(0x43, 0x19, 0x1d),
            Color32::from_rgb(0xff, 0x9d, 0x9d),
        ),
        Scope::Nobody => (HOVER, MUTED),
    };
    let font = egui::FontId::proportional(11.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = vec2(galley.size().x + 16.0, 17.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    // Lined up with the text of the title, which has no room above.
    let rect = rect.translate(vec2(0.0, -2.0));
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), fill);
    p.galley(rect.center() - galley.size() / 2.0, galley, color);
    response
}

/// One setting or meter: its name, then `add` in the rest of the width.
pub(super) fn row(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), ROW_H);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let columns = Layout::left_to_right(Align::Center);
    let split = rect.left() + NAME_W;
    let left = Rect::from_min_max(rect.min, pos2(split, rect.bottom()));
    let right = Rect::from_min_max(pos2(split, rect.top()), rect.max);
    ui.new_child(egui::UiBuilder::new().max_rect(left).layout(columns))
        .label(RichText::new(name).color(MUTED));
    controls(ui, right, add);
}

/// The controls of a row, on one line in `rect`.
fn controls(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui)) {
    let columns = Layout::left_to_right(Align::Center);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(columns));
    let s = ui.spacing_mut();
    s.item_spacing = vec2(8.0, 0.0);
    s.button_padding = vec2(8.0, 2.0);
    // Value boxes of the sliders: one width, so that the sliders line up.
    s.interact_size = vec2(VALUE_W, ROW_H - 2.0);
    s.slider_width = rect.width() - VALUE_W - 8.0;
    add(&mut ui);
    #[cfg(test)]
    super::fit_tests::note_overflow(rect, ui.min_rect());
}

/// A [`row`] explained by `tip` wherever the mouse is on it. `stacked`: the name above its
/// controls, for settings side by side.
pub(super) fn setting(
    ui: &mut Ui,
    name: &str,
    tip: &str,
    stacked: bool,
    add: impl FnOnce(&mut Ui),
) {
    let width = ui.available_width();
    let top = ui.cursor().min;
    if stacked {
        let line = vec2(width, ROW_H);
        ui.allocate_ui_with_layout(line, Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(line);
            ui.label(RichText::new(name).color(MUTED));
        });
        let (rect, _) = ui.allocate_exact_size(line, egui::Sense::hover());
        controls(ui, rect, add);
    } else {
        row(ui, name, add);
    }
    let all = Rect::from_min_max(top, pos2(top.x + width, ui.min_rect().bottom()));
    // It only looks where the mouse is: the controls still get the clicks.
    ui.interact(all, ui.scope_id().with(name), egui::Sense::hover())
        .on_hover_text(tip);
}

/// Text at the end of a row, cut (full on hover) rather than past the card's edge.
pub(super) fn row_text(ui: &mut Ui, text: impl Into<String>, color: Color32) -> egui::Response {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).truncate())
}

/// Segmented peak meter on a -60..0 dBFS scale (green, amber above -12, red above -3),
/// as wide as the sliders.
pub(super) fn meter(ui: &mut Ui, peak: f32) {
    // Fewer of them in a narrow one: they would run into each other.
    let segments = (ui.spacing().slider_width / 4.0).clamp(8.0, 30.0) as usize;
    let db = to_dbfs(peak);
    let fill = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let size = vec2(ui.spacing().slider_width, 14.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), INSET);
    let seg_w = rect.width() / segments as f32;
    let lit = (fill * segments as f32).round() as usize;
    for i in 0..segments {
        let seg_db = -60.0 + 60.0 * (i as f32 + 1.0) / segments as f32;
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
        let seg = Rect::from_min_max(
            pos2(x0, rect.top() + 2.0),
            pos2(x0 + seg_w - 2.0, rect.bottom() - 2.0),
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

/// The first of `texts` that takes at most two lines of `width`, or the last one.
pub(super) fn short_lines(ui: &Ui, texts: &[String], size: f32, width: f32) -> String {
    let mut shown = String::new();
    for text in texts {
        shown = lines(ui, text, size, width);
        let fits = |line: &str| text_width(ui, line, size) <= width;
        if shown.lines().count() <= 2 && shown.lines().all(fits) {
            break;
        }
    }
    shown
}

/// `text` on lines of at most `width`, cut between two words. In a place as narrow as a
/// strip, egui gives a line of its own to a space that does not fit.
fn lines(ui: &Ui, text: &str, size: f32, width: f32) -> String {
    let mut lines = String::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let longer = format!("{line} {word}");
        if line.is_empty() {
            line = word.to_owned();
        } else if text_width(ui, &longer, size) <= width {
            line = longer;
        } else {
            lines += &line;
            lines.push('\n');
            line = word.to_owned();
        }
    }
    lines + &line
}

/// Width of `text` on one line: what is beside it makes room for it in every language.
pub(super) fn text_width(ui: &Ui, text: &str, size: f32) -> f32 {
    let font = egui::FontId::proportional(size);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, FG);
    galley.size().x
}
