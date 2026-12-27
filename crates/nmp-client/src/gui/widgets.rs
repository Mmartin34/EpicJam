//! Rows, meters and fixed-size cards shared by the Setup and Mixer views. Fixed heights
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
    if !detail.is_empty() {
        ui.add(egui::Label::new(RichText::new(detail).size(12.0).color(DIM)).truncate());
    }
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
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(right).layout(columns));
    let s = ui.spacing_mut();
    s.item_spacing = vec2(8.0, 0.0);
    s.button_padding = vec2(8.0, 2.0);
    // Value boxes of the sliders: one width, so that the sliders line up.
    s.interact_size = vec2(VALUE_W, ROW_H - 2.0);
    s.slider_width = size.x - NAME_W - VALUE_W - 8.0;
    add(&mut ui);
    #[cfg(test)]
    super::fit_tests::note_overflow(right, ui.min_rect());
}

/// Makes the next slider of a row end where the others do, after a switch.
pub(super) fn fit_slider(ui: &mut Ui) {
    let value = ui.spacing().interact_size.x + ui.spacing().item_spacing.x;
    ui.spacing_mut().slider_width = (ui.available_width() - value).max(40.0);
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
