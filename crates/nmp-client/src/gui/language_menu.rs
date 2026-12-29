//! Menu of the window's language: every file of `crates/nmp-client/lang` is in it.

use super::palette::*;
use super::ClientApp;
use crate::lang;
use eframe::egui::{self, RichText, Ui};

impl ClientApp {
    /// Each language under its own name, which is read by whoever looks for it.
    pub(super) fn language_menu(&mut self, ui: &mut Ui) {
        let mut chosen = lang::current().code;
        let menu = egui::ComboBox::from_id_salt("language")
            .width(96.0)
            .selected_text(RichText::new(lang::current().name()).size(12.5))
            .show_ui(ui, |ui| {
                for language in lang::all() {
                    ui.selectable_value(&mut chosen, language.code, language.name());
                }
            });
        menu.response.on_hover_text(t!("language.menu_tip"));
        ui.label(RichText::new(t!("language.menu")).size(12.0).color(MUTED));
        if chosen != lang::current().code {
            self.settings.language = chosen.to_owned();
            lang::choose(chosen);
        }
    }
}
