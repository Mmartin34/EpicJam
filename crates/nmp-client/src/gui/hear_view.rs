//! "You hear": the personal mix. One strip per musician (two for one who sends two tracks) and
//! per source the server plays, at a volume that only this musician hears and that is kept for
//! the next time (`crate::hear`); then their own sound, straight from the computer. Under
//! them, the headphones.

use super::levels::gain_slider;
use super::mixer_strip::{self, fader_scale, heard_strip, short_label, strip_color, HeardStrip};
use super::mixer_view::TWO_COLUMNS_WIDTH;
use super::palette::*;
use super::widgets::{card, meter, row, row_text, scope, title_row, Scope, EDGE, ROW_H, TITLE_H};
use super::{ClientApp, State, GAP, METER_DECAY, PEAK_HOLD};
use crate::hear::Volume;
use crate::instrument_pictures as pictures;
use crate::lang;
use crate::net::Band;
use eframe::egui::{self, vec2, Align, Align2, Color32, FontId, Layout, RichText, Ui};
use nmp_core::hear::{
    level_from_wire, BandMember, Source, BAND_DRUMS_PLAYING, BAND_METRONOME_ON,
    BAND_SEQUENCE_LOADED,
};
use nmp_core::instrument::Instrument;
use std::time::Instant;

/// Whose volume a strip sets.
#[derive(Debug, Clone, PartialEq)]
enum Heard {
    /// (name, track)
    Musician(String, usize),
    Source(Source),
    /// The musician, from their own computer.
    Myself,
}

/// Meter of a strip: level, peak hold, and when it was reached. Keyed by [`track_key`] or
/// [`source_key`].
pub(super) type BandMeter = (f32, f32, Instant);

fn track_key(id: u16, track: usize) -> u32 {
    2 * id as u32 + track as u32
}

fn source_key(source: Source) -> u32 {
    (1 << 20) + source as u32
}

/// A strip, and whose volume it sets. `placed`: it has a pan.
struct Strip {
    heard: Heard,
    placed: bool,
    view: HeardStrip,
}

impl ClientApp {
    /// `height`: what the window offers. The strips take what the headphones leave.
    pub(super) fn hear_view(&mut self, ui: &mut Ui, height: f32) {
        let width = ui.available_width();
        let side_by_side = width >= TWO_COLUMNS_WIDTH;
        let rows = if side_by_side { 2.0 } else { 4.0 };
        let phones = 2.0 * EDGE + rows * ROW_H;
        let pan = self.settings.stereo_mix;
        let mix = 2.0 * EDGE + TITLE_H + mixer_strip::heard_min_height(pan);
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        let size = vec2(width, (height - GAP - phones).max(mix));
        card(ui, size, |ui| {
            if matches!(self.state, State::Connected(_)) {
                self.heard_strips(ui);
            } else {
                self.nobody_heard(ui);
            }
        });
        card(ui, vec2(width, phones), |ui| {
            if side_by_side {
                ui.spacing_mut().item_spacing.x = 2.0 * GAP;
                ui.columns(2, |columns| {
                    self.headphones_rows(&mut columns[0]);
                    self.own_sound_rows(&mut columns[1]);
                });
            } else {
                self.headphones_rows(ui);
                self.own_sound_rows(ui);
            }
        });
    }

    /// Without a session, there is no band to mix.
    fn nobody_heard(&self, ui: &mut Ui) {
        title_row(ui, t!("hear.title"), |ui| {
            scope(ui, t!("hear.scope"), Scope::Own);
        });
        let (what, how) = if self.practicing() {
            (t!("hear.practice"), t!("hear.practice_how"))
        } else {
            (t!("hear.offline"), t!("hear.offline_how"))
        };
        let center = ui.available_rect_before_wrap().center();
        let p = ui.painter();
        let above = center - vec2(0.0, 8.0);
        let font = FontId::proportional;
        p.text(above, Align2::CENTER_BOTTOM, what, font(16.0), FG);
        p.text(center, Align2::CENTER_TOP, how, font(13.0), MUTED);
    }

    fn heard_strips(&mut self, ui: &mut Ui) {
        let band = self.session().and_then(|s| s.band());
        let old_server = self.session().is_some_and(|s| s.no_personal_mix());
        self.mix_strips(ui, band.as_ref(), old_server);
    }

    /// `band`: as last told by the server. `old_server`: it never will.
    pub(super) fn mix_strips(&mut self, ui: &mut Ui, band: Option<&Band>, old_server: bool) {
        let members: Vec<_> = band
            .map(|b| BandMember::decode_all(&b.members).collect())
            .unwrap_or_default();
        let names = || members.iter().map(|m| m.name);
        let mut reset = false;
        title_row(ui, t!("hear.title"), |ui| {
            scope(ui, t!("hear.scope"), Scope::Own);
            let used = &self.settings.hear;
            let changed = names().any(|n| used.musician(n) != [Volume::default(); 2])
                || Source::ALL
                    .iter()
                    .any(|&s| used.source(s) != Volume::default());
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.spacing_mut().button_padding = vec2(8.0, 0.0);
                ui.spacing_mut().interact_size.y = 17.0;
                reset = ui
                    .add_enabled(
                        changed,
                        egui::Button::new(RichText::new(t!("hear.reset")).size(12.0)),
                    )
                    .on_hover_text(t!("hear.reset_tip"))
                    .clicked();
                let (text, color) = match band {
                    None if old_server => (t!("hear.old_server"), WARN),
                    None => (t!("hear.waiting"), DIM),
                    Some(_) if members.is_empty() => (t!("hear.nobody"), DIM),
                    Some(_) => (t!("hear.kept"), DIM),
                };
                ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).truncate())
                });
            });
        });
        if reset {
            self.settings.hear.reset(names());
            self.tell_hear();
        }

        let area = ui.available_rect_before_wrap();
        let room = area.with_min_x(area.left() + mixer_strip::SCALE_WIDTH);
        let tracks: usize = members.iter().map(|m| 1 + usize::from(m.split)).sum();
        let sources = if band.is_some() { Source::COUNT } else { 0 };
        let width = mixer_strip::strip_width(room.width(), tracks + sources + 1);
        let size = vec2(width, area.height());
        let mut strips: Vec<Strip> = Vec::new();
        for m in &members {
            for track in 0..1 + usize::from(m.split) {
                strips.push(self.musician_strip(m, track, size));
            }
        }
        if let Some(band) = band {
            strips.extend(Source::ALL.map(|s| self.source_strip(s, band.flags, size)));
        }
        strips.push(self.own_strip(size));

        let mut fader = area.y_range();
        let mut strips_ui = ui.new_child(egui::UiBuilder::new().max_rect(room));
        egui::ScrollArea::horizontal()
            .id_salt("heard-strips")
            .show(&mut strips_ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = mixer_strip::GAP;
                    for s in strips {
                        let mut volume = self.volume(&s.heard);
                        let (changed, range) = heard_strip(ui, s.view, &mut volume, s.placed);
                        fader = range;
                        if changed {
                            self.set_volume(&s.heard, volume);
                        }
                    }
                });
            });
        fader_scale(ui.painter(), room.left() - 4.0, fader);
    }

    fn volume(&self, heard: &Heard) -> Volume {
        let s = &self.settings;
        match heard {
            Heard::Musician(name, track) => s.hear.musician(name)[*track],
            Heard::Source(source) => s.hear.source(*source),
            Heard::Myself => Volume {
                gain: s.monitor_gain,
                mute: s.monitor_mute,
                pan: 0.0,
            },
        }
    }

    fn set_volume(&mut self, heard: &Heard, volume: Volume) {
        let s = &mut self.settings;
        match heard {
            Heard::Musician(name, track) => {
                let mut volumes = s.hear.musician(name);
                volumes[*track] = volume;
                s.hear.set_musician(name, volumes);
            }
            Heard::Source(source) => *s.hear.source_mut(*source) = volume,
            Heard::Myself => {
                (s.monitor_gain, s.monitor_mute) = (volume.gain, volume.mute);
                self.apply_monitor();
                return;
            }
        }
        self.tell_hear();
    }

    /// Tells the server the personal mix, at once.
    pub(super) fn tell_hear(&self) {
        if let Some(session) = self.session() {
            session.set_hear(&self.settings.hear, self.settings.self_monitor);
        }
    }

    fn meter_of(&self, key: u32) -> (f32, f32) {
        let meter = self.band_meters.get(&key);
        meter.map_or((0.0, 0.0), |&(level, hold, _)| (level, hold))
    }

    fn musician_strip(&self, m: &BandMember, track: usize, size: egui::Vec2) -> Strip {
        let instrument = Instrument::from_wire(m.instruments[track]);
        let names = if m.split {
            vec![
                format!("{} · {}", m.name, lang::instrument(instrument)),
                format!("{} · {}", m.name, short_label(instrument)),
                format!("{} · {}", m.name, track + 1),
                format!("{} {}", track + 1, m.name),
            ]
        } else {
            vec![m.name.to_owned()]
        };
        // An instrument that is not set has no name to show.
        let names = if instrument == Instrument::None && m.split {
            names[2..].to_vec()
        } else {
            names
        };
        let (about, about_color) = match (m.muted, instrument) {
            // Short: the strip is narrow. The hint says by whom.
            (true, _) => (vec![t!("hear.muted").to_owned()], WARN),
            (_, Instrument::None) => (Vec::new(), DIM),
            (_, i) => (
                [lang::instrument(i), short_label(i)]
                    .map(String::from)
                    .to_vec(),
                FG,
            ),
        };
        let heard = Heard::Musician(m.name.to_owned(), track);
        Strip {
            placed: true,
            view: HeardStrip {
                id: egui::Id::unique(("heard", m.name, track)),
                size,
                picture: pictures::atom(instrument, 18.0),
                about,
                about_color,
                names,
                color: strip_color(m.id as usize),
                level: if m.muted {
                    (0.0, 0.0)
                } else {
                    self.meter_of(track_key(m.id, track))
                },
                hint: if m.muted {
                    t!("hear.muted_tip", name = m.name)
                } else {
                    t!("hear.musician_tip", name = m.name)
                },
                own: false,
                pan: self.settings.stereo_mix,
            },
            heard,
        }
    }

    fn source_strip(&self, source: Source, flags: u8, size: egui::Vec2) -> Strip {
        let on = |flag, yes, no| {
            if flags & flag != 0 {
                (yes, FG)
            } else {
                (no, DIM)
            }
        };
        // Pictures and colours of the server's console.
        let (picture, name, color, (about, about_color)) = match source {
            Source::Drums => (
                "🥁",
                t!("hear.drums"),
                OK,
                on(BAND_DRUMS_PLAYING, t!("hear.playing"), t!("hear.stopped")),
            ),
            Source::Sequence => (
                "💿",
                t!("hear.sequence"),
                Color32::from_rgb(0x56, 0xc2, 0xff),
                on(
                    BAND_SEQUENCE_LOADED,
                    t!("hear.backing_track"),
                    t!("hear.none_loaded"),
                ),
            ),
            Source::SequenceClick => (
                "🎧",
                t!("hear.sequence_click"),
                WARN,
                on(
                    BAND_SEQUENCE_LOADED,
                    t!("hear.click_track"),
                    t!("hear.none_loaded"),
                ),
            ),
            Source::Metronome => (
                "⏱",
                t!("hear.metronome"),
                ACCENT,
                on(BAND_METRONOME_ON, t!("hear.click_on"), t!("hear.click_off")),
            ),
        };
        Strip {
            heard: Heard::Source(source),
            placed: false,
            view: HeardStrip {
                id: egui::Id::unique(("heard-source", source as u8)),
                size,
                picture: pictures::emoji(picture, 18.0),
                about: vec![about.to_owned()],
                about_color,
                names: vec![name.to_owned()],
                color,
                level: self.meter_of(source_key(source)),
                hint: t!("hear.source_tip", name = name),
                own: false,
                pan: self.settings.stereo_mix,
            },
        }
    }

    /// The local monitor.
    fn own_strip(&self, size: egui::Vec2) -> Strip {
        let s = &self.settings;
        let off = s.monitor_gain <= 0.0;
        // With the tails alone, their level is not known here.
        let level = if s.monitor_reverb_only {
            0.0
        } else {
            self.input_meter.max(self.input_meter_2)
        };
        Strip {
            heard: Heard::Myself,
            placed: false,
            view: HeardStrip {
                id: egui::Id::unique("heard-myself"),
                size,
                picture: pictures::atom(self.sent_instruments()[0], 18.0),
                about: vec![if off {
                    t!("hear.off")
                } else {
                    t!("hear.local_monitor")
                }
                .to_owned()],
                about_color: if off { DIM } else { FG },
                names: vec![t!("hear.you").to_owned()],
                color: Color32::from_rgb(0xb3, 0xa8, 0xff),
                level: (level, level),
                hint: t!("hear.you_tip").to_owned(),
                own: true,
                pan: s.stereo_mix,
            },
        }
    }

    fn headphones_rows(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        row(ui, t!("hear.headphones"), |ui| {
            let hint = t!("hear.headphones_tip");
            if gain_slider(ui, &mut self.settings.output_gain, hint) {
                self.controls.set_output_gain(self.settings.output_gain);
            }
        });
        row(ui, t!("hear.level"), |ui| meter(ui, self.output_meter));
    }

    fn own_sound_rows(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        row(ui, t!("hear.local_click"), |ui| {
            self.local_click_controls(ui)
        });
        row(ui, t!("hear.your_monitor"), |ui| {
            // Chosen, it must stay in sight: the monitor may have nothing to play.
            if self.tails_in_use() || self.settings.monitor_reverb_only {
                super::levels::monitor_menu(ui, &mut self.settings.monitor_reverb_only);
            } else {
                row_text(ui, t!("hear.monitor_all"), DIM).on_hover_text(t!("hear.monitor_tip"));
            }
        });
    }

    /// Meters of the strips, from what the server says of the band (called every redraw).
    pub(super) fn update_band_meters(&mut self, band: Option<&Band>, now: Instant) {
        let Some(band) = band else {
            self.band_meters.clear();
            return;
        };
        let linear = |dbfs: f32| 10f32.powf(dbfs / 20.0);
        let members = BandMember::decode_all(&band.members)
            .flat_map(|m| [0, 1].map(|track| (track_key(m.id, track), linear(m.levels[track]))));
        let sources = Source::ALL.map(|s| {
            (
                source_key(s),
                linear(level_from_wire(band.sources[s as usize])),
            )
        });
        let old = std::mem::take(&mut self.band_meters);
        for (key, peak) in members.chain(sources) {
            let (level, hold, at) = old.get(&key).copied().unwrap_or((0.0, 0.0, now));
            let level = (level * METER_DECAY).max(peak);
            let (hold, at) = if peak >= hold || now.duration_since(at) > PEAK_HOLD {
                (peak, now)
            } else {
                (hold, at)
            };
            self.band_meters.insert(key, (level, hold, at));
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::gui::Settings;

    pub(in super::super) fn band(members: &[(u16, &str, bool, bool)]) -> Band {
        band_playing(members, |_| Instrument::Voice)
    }

    /// The same, with the instrument of each one.
    pub(in super::super) fn band_playing(
        members: &[(u16, &str, bool, bool)],
        instrument: impl Fn(u16) -> Instrument,
    ) -> Band {
        let mut band = Band {
            flags: BAND_DRUMS_PLAYING,
            sources: [40, 255, 255, 20],
            members: Vec::new(),
        };
        for &(id, name, split, muted) in members {
            BandMember {
                id,
                split,
                muted,
                levels: [-20.0, -6.0],
                instruments: [
                    instrument(id).to_wire(),
                    Instrument::ElectricGuitar.to_wire(),
                ],
                name,
            }
            .encode(&mut band.members);
        }
        band
    }

    #[test]
    fn each_strip_sets_the_volume_of_its_own() {
        let mut app = ClientApp::with_settings(Settings::default(), false);
        let guitar = Heard::Musician("ann".into(), 1);
        let quiet = Volume {
            gain: 0.5,
            pan: -0.5,
            mute: false,
        };
        app.set_volume(&guitar, quiet);
        assert_eq!(app.volume(&guitar), quiet);
        assert_eq!(
            app.volume(&Heard::Musician("ann".into(), 0)),
            Volume::default()
        );
        app.set_volume(&Heard::Source(Source::Drums), quiet);
        assert_eq!(app.settings.hear.source_gains(), [0.5, 1.0, 1.0, 1.0]);
        // Oneself: the local monitor, not something the server is told.
        let before = app.settings.hear.clone();
        assert_eq!(app.volume(&Heard::Myself).gain, 0.0, "off at first");
        app.set_volume(&Heard::Myself, quiet);
        assert_eq!(app.settings.hear, before);
        assert_eq!(app.controls.monitor_gain(), 0.5);
        app.set_volume(
            &Heard::Myself,
            Volume {
                mute: true,
                ..quiet
            },
        );
        assert_eq!(app.controls.monitor_gain(), 0.0);
        assert_eq!(app.settings.monitor_gain, 0.5, "back as it was afterwards");
    }

    #[test]
    fn the_meters_follow_the_band() {
        let mut app = ClientApp::with_settings(Settings::default(), false);
        let now = Instant::now();
        let two = band(&[(3, "ann", true, false), (4, "bob", false, false)]);
        app.update_band_meters(Some(&two), now);
        assert!((app.meter_of(track_key(3, 0)).0 - 0.1).abs() < 1e-3);
        assert!((app.meter_of(track_key(3, 1)).0 - 0.501).abs() < 1e-3);
        assert!((app.meter_of(source_key(Source::Drums)).0 - 0.1).abs() < 1e-3);
        assert_eq!(app.meter_of(source_key(Source::Sequence)), (0.0, 0.0));
        // Bob left.
        let one = band(&[(3, "ann", true, false)]);
        app.update_band_meters(Some(&one), now);
        assert_eq!(app.meter_of(track_key(4, 0)), (0.0, 0.0));
        app.update_band_meters(None, now);
        assert!(app.band_meters.is_empty());
    }
}
