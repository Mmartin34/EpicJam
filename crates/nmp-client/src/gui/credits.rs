//! "Credits and licences": who made the captured amps inside the client, and the licences
//! that must come with them, to read without looking for a file.

use super::palette::*;
use super::{card_frame, included_amps, ClientApp};
use eframe::egui::{self, vec2, Align, Layout, RichText, Ui};

pub(super) const TITLE: &str = "Credits and licences";
const INTRO: &str = "EpicJam is free software, under the MIT licence. The captured amps it \
                     includes were made by the people below, and keep their own licence.";

impl ClientApp {
    pub(super) fn credits_button(&mut self, ui: &mut Ui) {
        let button = ui.small_button(TITLE);
        if button
            .on_hover_text("Who made the captured amps included with EpicJam.")
            .clicked()
        {
            self.credits_open = true;
        }
    }

    /// The credits, if they are open, over the page.
    pub(super) fn show_credits(&mut self, ctx: &egui::Context) {
        if !self.credits_open {
            return;
        }
        let window = ctx.content_rect().size();
        let size = (window - vec2(80.0, 200.0)).min(vec2(680.0, 420.0));
        let modal = egui::Modal::new(egui::Id::unique("credits"))
            .frame(card_frame())
            .show(ctx, |ui| {
                ui.set_width(size.x);
                ui.label(RichText::new(TITLE).size(15.0).color(FG));
                ui.label(RichText::new(INTRO).size(12.0).color(MUTED));
                ui.add_space(6.0);
                let lines: Vec<&str> = included_amps::CREDITS.lines().collect();
                let font = egui::FontId::monospace(11.0);
                let height = ui.fonts_mut(|f| f.row_height(&font));
                // Only the lines in sight are laid out: there are hundreds of them.
                egui::ScrollArea::both()
                    .max_height(size.y)
                    .auto_shrink(false)
                    .show_rows(ui, height, lines.len(), |ui, shown| {
                        for line in &lines[shown] {
                            let text = RichText::new(*line).font(font.clone()).color(FG);
                            ui.add(egui::Label::new(text).extend());
                        }
                    });
                ui.add_space(6.0);
                let right = Layout::right_to_left(Align::Min);
                ui.with_layout(right, |ui| ui.button("Close").clicked())
                    .inner
            });
        self.credits_open = !modal.inner && !modal.should_close();
    }
}

#[cfg(test)]
mod tests {
    use super::super::sounds::tests::draw;
    use super::super::{Settings, View};
    use super::*;

    #[test]
    fn the_credits_open_and_close() {
        let mut app = ClientApp::with_settings(Settings::default(), false);
        let ctx = egui::Context::default();
        super::super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        for view in [View::Setup, View::Diagnostics] {
            app.view = view;
            draw(&mut app, &ctx, Some(TITLE));
            assert!(app.credits_open);
            // The text is there, and its button is on the page.
            draw(&mut app, &ctx, Some("Captured amps included with EpicJam"));
            draw(&mut app, &ctx, Some("Close"));
            assert!(!app.credits_open);
        }
    }
}
