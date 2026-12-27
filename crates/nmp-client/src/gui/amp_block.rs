//! The amp of an electric guitar or bass, at the top of its effects: its picture, its name and
//! its knobs. The picture or the name opens the gallery, where amps are chosen by their
//! pictures; the arrows go from one to the next.

use super::amp_drawings::{self as drawings, Drawing};
use super::amp_photos::Photos;
use super::effects::{decibels, percent, Knob, KnobRow, EQ_RANGE, UNIT};
use super::palette::*;
use super::{amps, included_amps, online_amps, toggle, ClientApp, GAP};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, CornerRadius, FontId, Label, Layout, Rect,
    RichText, Stroke, Ui, Vec2,
};
use nmp_core::effects::{AmpChannel, Drive, Source};
use std::path::Path;

const HEIGHT: f32 = 108.0;
const PICTURE: Vec2 = vec2(212.0, 96.0);
/// Narrower, the knobs go under the rest.
const ONE_ROW_WIDTH: f32 = 540.0;
const KNOB_R: f32 = 21.0;
const KNOB_STEP: f32 = 56.0;

const TILE_MIN_W: f32 = 136.0;
const TILE_H: f32 = 94.0;
/// One size: the drawings are not made again whenever the window changes.
const TILE_PICTURE: Vec2 = vec2(62.0 * drawings::RATIO, 62.0);
const TILE_GAP: f32 = 8.0;

pub(super) fn height(width: f32) -> f32 {
    if width >= ONE_ROW_WIDTH {
        HEIGHT
    } else {
        HEIGHT + KNOB_R * 2.0 + 38.0
    }
}

/// Group of the musician's own files.
const OWN: &str = "Your amps";

#[derive(Debug, Clone, PartialEq)]
enum Amp {
    /// The bass has a single one, whatever the channel.
    BuiltIn(AmpChannel),
    /// Its file name.
    Captured(String),
}

impl Amp {
    fn current(source: Source, channel: AmpChannel, captured: &str) -> Self {
        match (captured, source) {
            ("", Source::Bass) => Self::BuiltIn(AmpChannel::default()),
            ("", _) => Self::BuiltIn(channel),
            (name, _) => Self::Captured(name.to_owned()),
        }
    }

    fn name(&self, source: Source) -> &str {
        match self {
            Self::BuiltIn(_) if source == Source::Bass => "Built-in bass amp",
            Self::BuiltIn(AmpChannel::Clean) => "Clean",
            Self::BuiltIn(AmpChannel::Crunch) => "Crunch",
            Self::BuiltIn(AmpChannel::Lead) => "Lead",
            Self::Captured(file) => amps::short_title(file),
        }
    }

    fn group(&self) -> &'static str {
        match self {
            Self::BuiltIn(_) => "Built-in",
            Self::Captured(file) => amps::style(file).unwrap_or(OWN),
        }
    }

    fn drawing(&self) -> &'static Drawing {
        match self {
            Self::BuiltIn(channel) => drawings::of_channel(*channel),
            Self::Captured(file) => drawings::of_capture(amps::short_title(file)),
        }
    }
}

/// The amps of an instrument in the order they are shown, and whether each is on this computer:
/// the built-in ones, the musician's own, then the others from clean to heavy.
fn choices(folder: &Path, source: Source, current: &str) -> Vec<(Amp, bool)> {
    let channels: &[AmpChannel] = if source == Source::Bass {
        &[AmpChannel::Crunch]
    } else {
        &AmpChannel::ALL
    };
    let mut all: Vec<_> = channels.iter().map(|c| (Amp::BuiltIn(*c), true)).collect();
    let files = amps::list(folder, source, current);
    let (known, own): (Vec<_>, Vec<_>) =
        (files.into_iter()).partition(|f| amps::style(f).is_some());
    all.extend(own.into_iter().map(|f| (Amp::Captured(f), true)));
    let mut known: Vec<_> = known.into_iter().map(|f| (f, true)).collect();
    let missing = online_amps::missing(folder);
    let missing = missing.iter().map(|amp| amp.name);
    let missing = missing.filter(|name| amps::suits(name, source));
    known.extend(missing.map(|name| (name.to_owned(), false)));
    // Their names start with a number.
    known.sort();
    all.extend(
        known
            .into_iter()
            .map(|(f, there)| (Amp::Captured(f), there)),
    );
    all
}

#[derive(Default)]
pub(super) struct Gallery {
    /// Input it was opened for, and the instrument it had: it closes with another one.
    open: Option<(usize, Source)>,
    /// Not drawn yet: it starts at the amp in use.
    opening: bool,
    photos: Photos,
}

/// What was clicked.
enum Action {
    Gallery,
    /// To the previous or next amp.
    Step(isize),
    Download,
}

impl ClientApp {
    /// `rect`: as high as [`height`].
    pub(super) fn amp_block(&mut self, ui: &mut Ui, rect: Rect, input: usize) {
        self.gallery.photos.update(ui.ctx());
        let source = self.source(input);
        let captured = self.amp(input).to_owned();
        let effects = self.effects_mut(input).0;
        let (live, cabinet) = (!effects.bypass, effects.cabinet.on);
        let mut drive = effects.drive;
        let amp = Amp::current(source, drive.channel, &captured);
        let heard = drive.on && live;
        ui.painter().rect(
            rect,
            CornerRadius::same(12),
            CARD_2,
            Stroke::new(1.0, if heard { ACCENT } else { LINE }),
            egui::StrokeKind::Inside,
        );

        let one_row = rect.width() >= ONE_ROW_WIDTH;
        let id = egui::Id::unique(("amp", input));
        let mut action = None;
        let first = rect.with_max_y(rect.top() + HEIGHT);
        let mut picture = PICTURE;
        picture.x = picture.x.min(rect.width() * 0.4);
        let frame = Rect::from_center_size(
            pos2(rect.left() + 7.0 + picture.x / 2.0, first.center().y),
            picture,
        );
        let response = ui.interact(frame, id.with("picture"), egui::Sense::click());
        let name = "Choose an amp";
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let line = if response.hovered() { ACCENT } else { INSET };
        ui.painter().rect(
            frame,
            CornerRadius::same(9),
            INSET,
            Stroke::new(1.0, line),
            egui::StrokeKind::Inside,
        );
        self.paint_amp(ui, frame.shrink(4.0), &amp, heard);
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.on_hover_text(name).clicked() {
            action = Some(Action::Gallery);
        }

        let default = Drive::default();
        let about = match (&amp, source) {
            (Amp::Captured(_), _) => {
                "How hard the amp is played: 50 % as it was captured, less for a cleaner \
                 sound, more for a dirtier one. The loudness stays about the same."
            }
            (_, Source::Bass) => "How much the amp distorts. The lows go around it, clean.",
            _ => {
                "How much the amp distorts. Less than one thinks for power chords: the notes \
                 stay clear."
            }
        };
        let amount = Knob::new("Drive", UNIT, default.amount, percent, about);
        let tone = Knob::new("Tone", UNIT, default.tone, percent, "Dark to bright.");
        // Not "Level": guitarists look for the master volume of the amp.
        let about = "Master volume of the amp: how loud you and the band hear it. It does not \
                     change how much it distorts.";
        let level = Knob::new("Master", EQ_RANGE, default.level_db, decibels, about);
        let knobs_h = KnobRow::height(KNOB_R);
        let knobs = if one_row {
            let left = rect.right() - 14.0 - 3.0 * KNOB_STEP;
            Rect::from_center_size(
                pos2(left + 1.5 * KNOB_STEP, first.center().y),
                vec2(3.0 * KNOB_STEP, knobs_h),
            )
        } else {
            let bottom = rect.shrink2(vec2(10.0, 6.0));
            bottom.with_min_y(bottom.bottom() - knobs_h)
        };

        let right = if one_row {
            knobs.left() - 12.0
        } else {
            rect.right() - 12.0
        };
        let texts = Rect::from_min_max(
            pos2(frame.right() + 14.0, first.top() + 11.0),
            pos2(right, first.bottom() - 11.0),
        );
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(texts));
        ui.spacing_mut().item_spacing = vec2(6.0, 7.0);
        ui.spacing_mut().interact_size.y = 20.0;
        ui.allocate_ui_with_layout(
            vec2(texts.width(), 22.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(RichText::new("Amp").size(14.0).strong().color(FG));
                toggle(ui, &mut drive.on, "");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().button_padding = vec2(6.0, 1.0);
                    for (text, about, step) in [("›", "Next amp", 1), ("‹", "Previous amp", -1)]
                    {
                        let arrow = Button::new(RichText::new(text).size(17.0).color(FG));
                        let arrow = ui.add(arrow.min_size(vec2(26.0, 22.0)));
                        if arrow.on_hover_text(about).clicked() {
                            action = Some(Action::Step(step));
                        }
                    }
                });
            },
        );
        let name = RichText::new(amp.name(source)).size(13.0).color(FG);
        let open = Button::new(name)
            .truncate()
            // Room for the arrow.
            .right_text("   ")
            .corner_radius(8)
            .min_size(vec2(texts.width(), 26.0));
        let load = self.amps.get(&captured).map(|file| file.load);
        let open = ui.add(open);
        // As on the menus.
        let arrow = pos2(open.rect.right() - 17.0, open.rect.center().y);
        let corners = [vec2(-5.0, -3.5), vec2(5.0, -3.5), vec2(0.0, 3.5)];
        let corners = corners.map(|c| arrow + c).to_vec();
        let arrow = egui::Shape::convex_polygon(corners, FG, Stroke::NONE);
        ui.painter().add(arrow);
        if open
            .on_hover_ui(|ui| about_amp(ui, &amp, source, load))
            .clicked()
        {
            action = Some(Action::Gallery);
        }
        // A bass is often played without an amp, through the cabinet: two ready-made sounds are.
        let dull = live && cabinet && !drive.on && source == Source::Guitar;
        self.amp_line(&mut ui, &amp, dull, &mut action);
        #[cfg(test)]
        super::fit_tests::note_overflow(texts, ui.min_rect());

        let row = KnobRow {
            area: knobs,
            on: heard,
            radius: KNOB_R,
        };
        let values = [
            (amount, &mut drive.amount),
            (tone, &mut drive.tone),
            (level, &mut drive.level_db),
        ];
        row.knobs(&mut ui, id, values);

        self.effects_mut(input).0.drive = drive;
        match action {
            Some(Action::Gallery) => {
                self.open_gallery(input);
            }
            Some(Action::Step(step)) => {
                let all = choices(&self.amps.folder(), source, &captured);
                let mut all: Vec<_> = (all.into_iter())
                    .filter_map(|(amp, there)| there.then_some(amp))
                    .collect();
                // A file that went away is in none of them: from the first one then.
                let at = all.iter().position(|a| *a == amp).unwrap_or(0) as isize;
                let to = (at + step).rem_euclid(all.len() as isize) as usize;
                self.pick_amp(input, all.swap_remove(to));
            }
            Some(Action::Download) => self.open_download(),
            None => {}
        }
    }

    /// Under the name: what matters most about this amp. `dull`: it is off, and only the
    /// cabinet is heard.
    fn amp_line(&mut self, ui: &mut Ui, amp: &Amp, dull: bool, action: &mut Option<Action>) {
        // Unless a real amp plays already, or while they come.
        let offered = match amp {
            Amp::BuiltIn(_) => self.offers_download(),
            Amp::Captured(file) => self.downloading() || amps::missing(&self.amps.folder(), file),
        };
        let text = match amp {
            _ if dull => {
                let text = RichText::new("Amp off, cabinet still on")
                    .size(11.5)
                    .color(WARN);
                ui.add(Label::new(text).truncate()).on_hover_text(
                    "Without an amp, the cabinet dulls the sound. Switch it off to hear your \
                     plain instrument; keep it if you play through a preamp or pedals without \
                     a speaker.",
                );
                return;
            }
            // In sight: nobody would look for it in a menu.
            _ if offered => {
                let label = RichText::new(self.download_label()).strong().color(BG);
                let button = Button::new(label).fill(ACCENT).truncate();
                ui.spacing_mut().button_padding = vec2(8.0, 1.0);
                let button = ui.add(button.min_size(vec2(0.0, 22.0)));
                let about = "Play your sounds through real amps, for free.";
                if button.on_hover_text(about).clicked() {
                    *action = Some(Action::Download);
                }
                return;
            }
            Amp::BuiltIn(_) => "Built-in amp of EpicJam".to_owned(),
            Amp::Captured(file) => match author(file) {
                Some(author) => format!("{} · captured by {author}", amp.group()),
                None => "Your own captured amp".to_owned(),
            },
        };
        ui.add(Label::new(RichText::new(text).size(11.5).color(MUTED)).truncate());
    }

    /// The musician's picture if there is one, else the drawing; faded when it is not `lit`.
    fn paint_amp(&mut self, ui: &Ui, rect: Rect, amp: &Amp, lit: bool) {
        let photo = match amp {
            Amp::Captured(file) => {
                let folder = self.amps.folder();
                self.gallery.photos.get(ui.ctx(), &folder, file)
            }
            Amp::BuiltIn(_) => None,
        };
        let (image, ratio) = match &photo {
            Some(photo) => (egui::Image::new(photo), photo.aspect_ratio()),
            None => (amp.drawing().image(), drawings::RATIO),
        };
        let size = vec2(rect.width().min(rect.height() * ratio), 0.0);
        let rect = Rect::from_center_size(rect.center(), vec2(size.x, size.x / ratio));
        let image = image.fit_to_exact_size(rect.size()).corner_radius(4);
        let tint = if lit {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(90)
        };
        image.tint(tint).paint_at(ui, rect);
    }

    /// Whether the gallery takes the place of the effects of an input.
    pub(super) fn gallery_open(&self, input: usize) -> bool {
        self.gallery.open == Some((input, self.source(input)))
    }

    pub(super) fn open_gallery(&mut self, input: usize) {
        self.gallery.open = Some((input, self.source(input)));
        self.gallery.opening = true;
    }

    pub(super) fn close_gallery(&mut self) {
        self.gallery.open = None;
    }

    /// The amps to choose from, in pictures.
    pub(super) fn amp_gallery(&mut self, ui: &mut Ui, input: usize) {
        self.gallery.photos.update(ui.ctx());
        let source = self.source(input);
        let folder = self.amps.folder();
        let channel = self.effects_mut(input).0.drive.channel;
        let current = Amp::current(source, channel, self.amp(input));
        let all = choices(&folder, source, self.amp(input));
        let opening = std::mem::take(&mut self.gallery.opening);
        let area = ui.available_rect_before_wrap();
        // Escape closes what is over the gallery first.
        let covered = self.dialog_open() || ui.ctx().any_popup_open();
        let mut close = !covered && ui.input(|i| i.key_pressed(egui::Key::Escape));

        let head = area.with_max_y(area.top() + 28.0);
        let builder = egui::UiBuilder::new().max_rect(head);
        let layout = Layout::right_to_left(Align::Center);
        ui.new_child(builder.layout(layout)).scope(|ui| {
            close |= ui.button("Close").clicked();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let title = RichText::new("Choose an amp").size(15.0).color(FG);
                ui.add(Label::new(title).truncate());
            });
        });

        let foot = area.with_min_y(area.bottom() - 28.0);
        let builder = egui::UiBuilder::new().max_rect(foot);
        let layout = Layout::left_to_right(Align::Center);
        ui.new_child(builder.layout(layout)).scope(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if self.offers_download() {
                let label = RichText::new(self.download_label()).strong().color(BG);
                if ui.add(Button::new(label).fill(ACCENT)).clicked() {
                    self.open_download();
                }
            }
            if ui.button("Open the folder…").clicked() {
                amps::SHELF.open();
            }
            let text = "Or drop .nam files on this window.";
            let about = "Captured amps (Neural Amp Modeler): many are free, for example on \
                         tone3000.com. To see your own picture of an amp here, put it in the \
                         folder under the same name: My amp.nam, My amp.jpg.";
            let text = RichText::new(text).size(12.0).color(MUTED);
            ui.add(Label::new(text).truncate()).on_hover_text(about);
        });

        // A file dropped here may be refused: said here, not only under the effects.
        let mut bottom = foot.top() - GAP;
        if let Some(problem) = self.sound_problem(input) {
            let font = FontId::proportional(12.0);
            let text = ui.painter().layout(problem, font, WARN, area.width());
            bottom -= text.size().y;
            ui.painter().galley(pos2(area.left(), bottom), text, WARN);
            bottom -= GAP;
        }
        let list = Rect::from_min_max(
            pos2(area.left(), head.bottom() + GAP),
            pos2(area.right(), bottom),
        );
        let mut chosen = None;
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(list));
        egui::ScrollArea::vertical()
            .id_salt(("amps", input))
            .auto_shrink(false)
            .show(&mut ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(TILE_GAP, TILE_GAP);
                // Clear of the scroll bar.
                let width = ui.available_width() - 6.0;
                let columns = (((width + TILE_GAP) / (TILE_MIN_W + TILE_GAP)) as usize).max(1);
                let tile = (width - TILE_GAP * (columns - 1) as f32) / columns as f32;
                for group in all.chunk_by(|(a, _), (b, _)| a.group() == b.group()) {
                    ui.label(RichText::new(group[0].0.group()).size(12.0).color(MUTED));
                    for row in group.chunks(columns) {
                        ui.horizontal(|ui| {
                            for (amp, there) in row {
                                let is_current = *amp == current;
                                let (rect, response) = ui
                                    .allocate_exact_size(vec2(tile, TILE_H), egui::Sense::click());
                                if opening && is_current {
                                    let at_once = egui::style::ScrollAnimation::none();
                                    let middle = Some(Align::Center);
                                    ui.scroll_to_rect_animation(rect, middle, at_once);
                                }
                                if ui.is_rect_visible(rect) {
                                    self.paint_tile(ui, &response, amp, source, *there, is_current);
                                }
                                if response.clicked() {
                                    chosen = Some((amp.clone(), *there));
                                }
                            }
                        });
                    }
                }
            });

        match chosen {
            Some((amp, true)) => {
                self.pick_amp(input, amp);
                close = true;
            }
            Some((_, false)) => self.open_download(),
            None => {}
        }
        if close {
            self.close_gallery();
        }
    }

    fn paint_tile(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        amp: &Amp,
        source: Source,
        there: bool,
        current: bool,
    ) {
        let rect = response.rect;
        let name = amp.name(source);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::RadioButton, true, current, name)
        });
        let fill = if response.hovered() { HOVER } else { CARD_2 };
        let radius = CornerRadius::same(10);
        ui.painter().rect_filled(rect, radius, fill);
        let stroke = Stroke::new(1.0, if current { ACCENT } else { LINE });
        if there {
            let kind = egui::StrokeKind::Inside;
            ui.painter().rect_stroke(rect, radius, stroke, kind);
        } else {
            let edge = rect.shrink(1.0);
            let corners = [
                edge.left_top(),
                edge.right_top(),
                edge.right_bottom(),
                edge.left_bottom(),
                edge.left_top(),
            ];
            let stroke = Stroke::new(1.0, DIM);
            let dashes = egui::Shape::dashed_line(&corners, stroke, 4.0, 4.0);
            ui.painter().extend(dashes);
        }
        let top = pos2(rect.center().x, rect.top() + 6.0 + TILE_PICTURE.y / 2.0);
        let mut picture = Rect::from_center_size(top, TILE_PICTURE);
        picture = picture.intersect(rect.shrink(4.0));
        self.paint_amp(ui, picture, amp, there);

        let mut text = egui::text::LayoutJob::simple_singleline(
            name.to_owned(),
            FontId::proportional(12.0),
            if there { FG } else { MUTED },
        );
        text.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 12.0);
        let text = ui.painter().layout_job(text);
        let at = pos2(rect.center().x, rect.bottom() - 7.0);
        let at = Align2::CENTER_BOTTOM.anchor_size(at, text.size());
        ui.painter().galley(at.min, text, FG);
        let response = response.clone();
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        response.on_hover_ui(|ui| {
            about_amp(ui, amp, source, None);
            if !there {
                ui.label("Not on this computer yet: click to download it.");
            }
        });
    }

    /// The musician chose an amp. It is switched on.
    fn pick_amp(&mut self, input: usize, amp: Amp) {
        let built_in = self.amp(input).is_empty();
        let drive = &mut self.effects_mut(input).0.drive;
        match amp {
            Amp::BuiltIn(channel) => {
                let on = drive.on;
                drive.channel = channel;
                if on && built_in {
                    // Only another channel: the cabinet stays as it is.
                    self.clear_amp_notice(input);
                } else {
                    self.choose_amp(input, String::new());
                }
            }
            Amp::Captured(name) => self.choose_amp(input, name),
        }
    }
}

/// Who captured a known amp.
fn author(file: &str) -> Option<&'static str> {
    let included = included_amps::find(file).map(|amp| amp.author);
    included.or_else(|| online_amps::find(file).map(|amp| amp.author))
}

fn about_amp(ui: &mut Ui, amp: &Amp, source: Source, load: Option<f32>) {
    // The place it is shown in is too narrow for some names.
    ui.strong(amp.name(source));
    ui.label(match amp {
        Amp::BuiltIn(_) if source == Source::Bass => {
            "Built-in. It keeps the lows clean.".to_owned()
        }
        Amp::BuiltIn(AmpChannel::Clean) => "Built-in. Hardly distorts.".to_owned(),
        Amp::BuiltIn(AmpChannel::Crunch) => {
            "Built-in. British rock amp, for power chords.".to_owned()
        }
        Amp::BuiltIn(AmpChannel::Lead) => "Built-in. High gain, for solos.".to_owned(),
        Amp::Captured(file) => {
            if let Some(amp) = included_amps::find(file) {
                format!("Included with EpicJam, captured by {}.", amp.author)
            } else if let Some(amp) = online_amps::find(file) {
                format!("Captured by {}, licence GNU GPL v3.", amp.author)
            } else {
                "Your own captured amp.".to_owned()
            }
        }
    });
    if let Some(load) = load {
        let percent = (load * 100.0).max(1.0);
        ui.label(format!("It takes {percent:.0} % of a processor core."));
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Settings, View};
    use super::*;

    fn app(instrument: &str) -> ClientApp {
        let mut settings = Settings::default();
        settings.instruments[0] = instrument.into();
        let mut app = ClientApp::with_settings(settings, false);
        app.view = View::Effects;
        app
    }

    fn captured(name: &str) -> Amp {
        Amp::Captured(name.into())
    }

    #[test]
    fn the_amps_come_from_clean_to_heavy_after_the_musicians_own() {
        let folder = std::env::temp_dir().join(format!("epicjam-choice-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["Plexi.nam", "5 Metal - Peavey 5150.nam", "0 mine.nam"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let all = choices(&folder, Source::Guitar, "");
        assert_eq!(all.len(), 3 + 2 + 15);
        let mut groups: Vec<_> = all.iter().map(|(amp, _)| amp.group()).collect();
        groups.dedup();
        let styles = ["Clean", "Edge", "Crunch", "Rock", "Metal"];
        assert_eq!(groups[..2], ["Built-in", OWN]);
        assert_eq!(groups[2..], styles);
        let there: Vec<_> = (all.iter()).filter(|(_, there)| *there).skip(3).collect();
        let there: Vec<_> = there
            .iter()
            .map(|(amp, _)| amp.name(Source::Guitar))
            .collect();
        assert_eq!(there, ["0 mine", "Plexi", "Peavey 5150"]);
        // Built-in, two of the musician's own, two included, one to download.
        let bass = choices(&folder, Source::Bass, "");
        assert_eq!(bass.len(), 1 + 2 + 2 + 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_built_in_channel_leaves_the_cabinet_as_it_is() {
        let mut app = app("electric-guitar");
        // Switched on with its speaker, or it would buzz.
        app.pick_amp(0, Amp::BuiltIn(AmpChannel::Lead));
        let effects = *app.effects_mut(0).0;
        assert!(effects.drive.on && effects.cabinet.on);
        assert_eq!(effects.drive.channel, AmpChannel::Lead);
        app.effects_mut(0).0.cabinet.on = false;
        app.effects_mut(0).0.drive.amount = 0.8;
        app.pick_amp(0, Amp::BuiltIn(AmpChannel::Clean));
        let effects = *app.effects_mut(0).0;
        assert!(!effects.cabinet.on, "the musician has their own");
        assert_eq!(effects.drive.amount, 0.8);
    }

    #[test]
    fn a_capture_is_picked_and_left() {
        let mut app = app("bass");
        app.pick_amp(0, captured("6 Bass - RiffSmith driven.nam"));
        assert_eq!(app.amp(0), "6 Bass - RiffSmith driven.nam");
        assert!(app.effects_mut(0).0.drive.on);
        app.pick_amp(0, Amp::BuiltIn(AmpChannel::default()));
        assert_eq!(app.amp(0), "");
        assert!(app.effects_mut(0).0.cabinet.on);
    }

    #[test]
    fn everything_can_be_done_with_the_mouse() {
        use super::super::sounds::tests::draw;
        let mut app = app("electric-guitar");
        let ctx = egui::Context::default();
        super::super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        let before = *app.effects_mut(0).0;
        // Name of the default channel, then the picture of another one.
        draw(&mut app, &ctx, Some("Crunch"));
        assert!(app.gallery_open(0));
        assert_eq!(*app.effects_mut(0).0, before, "looking changes nothing");
        draw(&mut app, &ctx, Some("Lead"));
        assert!(!app.gallery_open(0));
        let drive = app.effects_mut(0).0.drive;
        assert!(drive.on && drive.channel == AmpChannel::Lead);
        // Nothing after it is on this computer: round to the first one, and back.
        draw(&mut app, &ctx, Some("›"));
        assert_eq!(app.effects_mut(0).0.drive.channel, AmpChannel::Clean);
        draw(&mut app, &ctx, Some("‹"));
        assert_eq!(app.effects_mut(0).0.drive.channel, AmpChannel::Lead);

        app.settings.instruments[0] = "bass".into();
        draw(&mut app, &ctx, Some("Built-in bass amp"));
        draw(&mut app, &ctx, Some("RiffSmith driven"));
        assert_eq!(app.amp(0), "6 Bass - RiffSmith driven.nam");
        // One that is not there asks before anything is downloaded.
        draw(&mut app, &ctx, Some("RiffSmith driven"));
        draw(&mut app, &ctx, Some("Tech21 dUg DP3X"));
        assert_eq!(app.amp(0), "6 Bass - RiffSmith driven.nam");
        draw(&mut app, &ctx, Some("Cancel"));
    }

    #[test]
    fn the_gallery_starts_at_the_amp_in_use() {
        use super::super::sounds::tests::draw;
        let mut app = app("electric-guitar");
        let ctx = egui::Context::default();
        super::super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        // At the very end, and one that can be offered: it is not on this computer.
        *app.amp_mut(0) = "5 Metal - Peavey 5150.nam".into();
        app.open_gallery(0);
        draw(&mut app, &ctx, None);
        draw(&mut app, &ctx, Some("Peavey 5150"));
        draw(&mut app, &ctx, Some("Cancel"));
        // Egui's fonts do not have every sign.
        let font = FontId::proportional(17.0);
        assert!(ctx.fonts_mut(|f| "‹›".chars().all(|c| f.has_glyph(&font, c))));
    }

    /// Whether `text` is on the page.
    fn says(app: &mut ClientApp, text: &str) -> bool {
        let ctx = egui::Context::default();
        super::super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        let mut said = false;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, super::super::WINDOW)),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                app.page(ui);
            });
            out.textures_delta.clear();
            said = out.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.text().contains(text),
                _ => false,
            });
        }
        said
    }

    #[test]
    fn a_cabinet_alone_is_only_unusual_for_a_guitar() {
        const HINT: &str = "Amp off, cabinet still on";
        const OFFER: &str = "real amps";
        for (instrument, sound, hint) in [
            ("bass", nmp_core::effects::ReadyMade::BassSixties, false),
            ("bass", nmp_core::effects::ReadyMade::BassFunk, false),
            (
                "electric-guitar",
                nmp_core::effects::ReadyMade::Crunch,
                true,
            ),
        ] {
            let mut app = app(instrument);
            *app.effects_mut(0).0 = sound.settings().0;
            app.effects_mut(0).0.drive.on = false;
            assert_eq!(says(&mut app, HINT), hint, "{sound:?}");
            assert_eq!(says(&mut app, OFFER), !hint, "{sound:?}");
        }
    }

    #[test]
    fn a_refused_file_is_said_in_the_gallery_too() {
        let mut app = app("electric-guitar");
        app.open_gallery(0);
        assert!(!says(&mut app, "Mine.nam"));
        app.set_amp_notice(0, "Mine.nam: not a captured amp".into());
        assert!(app.gallery_open(0) && says(&mut app, "Mine.nam"));
    }

    #[test]
    fn escape_closes_a_dialog_before_the_gallery() {
        let ctx = egui::Context::default();
        super::super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        let mut app = app("electric-guitar");
        app.open_gallery(0);
        app.open_download();
        let frame = |app: &mut ClientApp, escape: bool| {
            let key = egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, super::super::WINDOW)),
                events: if escape { vec![key] } else { vec![] },
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                app.page(ui);
            });
            out.textures_delta.clear();
        };
        frame(&mut app, false);
        frame(&mut app, true);
        assert!(!app.dialog_open() && app.gallery_open(0));
        frame(&mut app, false);
        frame(&mut app, true);
        assert!(!app.gallery_open(0));
    }

    #[test]
    fn the_gallery_closes_with_its_instrument() {
        let mut app = app("electric-guitar");
        app.open_gallery(0);
        assert!(app.gallery_open(0) && !app.gallery_open(1));
        app.settings.instruments[0] = "bass".into();
        assert!(!app.gallery_open(0));
    }
}
