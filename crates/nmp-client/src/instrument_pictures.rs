//! Instrument pictures of the GUI, the same as the server console's (`web/index.js`,
//! `INSTRUMENTS`): an emoji when Unicode has one, else a small SVG (acoustic guitar,
//! bass, drum kit pieces). Keep both lists in sync.
//!
//! Emoji are drawn with the system's color emoji font when there is one (loaded once at
//! startup into its own font family, so no other text changes), else with egui's bundled
//! monochrome emoji. UI only: nothing here is ever on the audio path.

use eframe::egui::{self, Atom, AtomExt, FontFamily, RichText};
use nmp_core::instrument::Instrument;

/// Font family of the pictures: the system color emoji font, then egui's monochrome one.
const EMOJI_FAMILY: &str = "emoji";

/// System color emoji fonts, first found wins: (path, face index in a collection).
const EMOJI_FONTS: &[(&str, u32)] = &[
    ("C:\\Windows\\Fonts\\seguiemj.ttf", 0),
    ("/System/Library/Fonts/Apple Color Emoji.ttc", 0),
    ("/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf", 0),
    ("/usr/share/fonts/noto/NotoColorEmoji.ttf", 0),
    ("/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf", 0),
    ("/usr/share/fonts/noto-emoji/NotoColorEmoji.ttf", 0),
];

/// Copied from `web/index.js` (`ICON_ACOUSTIC_GUITAR`): drawn upright, tilted like 🎸.
/// Only the `viewBox` differs: [`WIDTH`] times as wide as high, the drawing in its middle.
const ACOUSTIC_GUITAR_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.2 3 36.4 26">
  <g transform="rotate(45 16 16)">
    <rect x="14.2" y="-2" width="3.6" height="4" rx=".8" fill="#5a3415"/>
    <rect x="15" y="1" width="2" height="14" fill="#7a4a1f"/>
    <circle cx="16" cy="15.5" r="5.2" fill="#e0a45e" stroke="#7a4a1f"/>
    <circle cx="16" cy="23" r="7" fill="#e0a45e" stroke="#7a4a1f"/>
    <circle cx="16" cy="15.5" r="4.7" fill="#e0a45e"/>
    <circle cx="16" cy="17.6" r="2.1" fill="#3a2410"/>
    <rect x="13.5" y="23.6" width="5" height="1.5" rx=".4" fill="#5a3415"/>
    <path d="M15.4 0v24.3M16.6 0v24.3" stroke="#f3e6c8" stroke-width=".3"/>
  </g>
</svg>"##;

/// Copied from `web/index.js` (`ICON_BASS`), with the same wider `viewBox`.
const BASS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.2 3 36.4 26">
  <g transform="rotate(45 16 16)">
    <rect x="14.6" y="-3.2" width="2.8" height="5" rx=".8" fill="#3b2a1a"/>
    <circle cx="13.6" cy="-2" r=".75" fill="#c9ced6"/>
    <circle cx="13.6" cy=".4" r=".75" fill="#c9ced6"/>
    <circle cx="18.4" cy="-2" r=".75" fill="#c9ced6"/>
    <circle cx="18.4" cy=".4" r=".75" fill="#c9ced6"/>
    <rect x="15.1" y="1" width="1.8" height="15" fill="#8a5a2b"/>
    <path d="M10 22C10 18 12 17 13 15C13.5 13.5 12.5 12 13.5 11.5C14.5 11 15 13 15 14.5L17 14.5C17 12.5 18 10.5 19.3 11.2C20.5 12 19 14 19.5 16C20.3 18 22 19 22 23C22 28 18.5 30 16 30C13.5 30 10 28 10 22Z" fill="#2f6fd6" stroke="#173a75"/>
    <rect x="13" y="19.6" width="6" height="1.7" rx=".4" fill="#1a1a1a"/>
    <rect x="13.5" y="25.8" width="5" height="1.4" rx=".4" fill="#c9ced6"/>
    <path d="M15.5 -1v27M16.5 -1v27" stroke="#e8e8e8" stroke-width=".3"/>
  </g>
</svg>"##;

/// Drum kit pieces, copied from `web/index.js` with the same wider `viewBox`.
const KICK_DRUM_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.2 3 36.4 26" fill="none">
  <path d="M8 24l-3 4M24 24l3 4" stroke="#8b93a1" stroke-width="1.8"/>
  <circle cx="16" cy="16" r="11.5" fill="#c43c3c" stroke="#7c1f1f"/>
  <circle cx="16" cy="16" r="9" fill="#f1ece0" stroke="#c9ced6" stroke-width="1.2"/>
  <circle cx="19.5" cy="19.5" r="2.7" fill="#22262e"/>
</svg>"##;
const SNARE_DRUM_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.2 3 36.4 26" fill="none">
  <path d="M4 14v8c0 2.6 5.4 4.7 12 4.7S28 24.6 28 22v-8z" fill="#c43c3c" stroke="#7c1f1f"/>
  <path d="M8 17.5v7M16 19v7.5M24 17.5v7" stroke="#c9ced6" stroke-width="1.6"/>
  <ellipse cx="16" cy="14" rx="12" ry="4.7" fill="#f1ece0" stroke="#c9ced6" stroke-width="1.4"/>
  <path d="M5 4.5l13 9.3M27 4.5l-13 9.3" stroke="#e0a45e" stroke-width="1.9" stroke-linecap="round"/>
</svg>"##;
const TOMS_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.2 3 36.4 26" fill="none">
  <path d="M3.5 10v10c0 1.9 2.7 3.4 6 3.4s6-1.5 6-3.4V10z" fill="#c43c3c" stroke="#7c1f1f"/>
  <path d="M16.5 12v11c0 1.9 2.7 3.4 6 3.4s6-1.5 6-3.4V12z" fill="#c43c3c" stroke="#7c1f1f"/>
  <ellipse cx="9.5" cy="10" rx="6" ry="2.9" fill="#f1ece0" stroke="#c9ced6" stroke-width="1.2"/>
  <ellipse cx="22.5" cy="12" rx="6" ry="2.9" fill="#f1ece0" stroke="#c9ced6" stroke-width="1.2"/>
</svg>"##;
const OVERHEADS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.2 3 36.4 26" fill="none">
  <path d="M16 17v11M16 24l-5 4M16 24l5 4" stroke="#8b93a1" stroke-width="1.6" stroke-linecap="round"/>
  <g transform="rotate(-10 16 17)">
    <ellipse cx="16" cy="17" rx="12.5" ry="3.2" fill="#f2c14e" stroke="#a87a1c"/>
    <ellipse cx="16" cy="15.6" rx="3.6" ry="1.9" fill="#f8dc8c" stroke="#a87a1c" stroke-width=".7"/>
  </g>
  <rect x="13.7" y="3.5" width="4.6" height="7.5" rx="2.3" fill="#c9ced6" stroke="#5b6270"/>
  <path d="M14 7h4" stroke="#5b6270"/>
</svg>"##;

/// What stands for an instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    Emoji(&'static str),
    /// (uri, SVG document): the uri keys egui's texture cache and must end in `.svg`.
    Svg(&'static str, &'static [u8]),
}

/// The picture of an instrument, as in the server console (`👤` = not set).
/// No variation selector (U+FE0F, e.g. in 🎛️): egui would draw it as a missing glyph.
pub fn picture(instrument: Instrument) -> Picture {
    use Picture::*;
    match instrument {
        Instrument::None => Emoji("👤"),
        Instrument::Voice => Emoji("🎤"),
        Instrument::ElectricGuitar => Emoji("🎸"),
        Instrument::AcousticGuitar => Svg("bytes://acoustic-guitar.svg", ACOUSTIC_GUITAR_SVG),
        Instrument::Bass => Svg("bytes://bass.svg", BASS_SVG),
        Instrument::GuitarVoice => Emoji("🎸🎤"),
        Instrument::Drums | Instrument::Percussion => Emoji("🥁"),
        Instrument::KickDrum => Svg("bytes://kick-drum.svg", KICK_DRUM_SVG),
        Instrument::SnareDrum => Svg("bytes://snare-drum.svg", SNARE_DRUM_SVG),
        Instrument::Toms => Svg("bytes://toms.svg", TOMS_SVG),
        Instrument::Overheads => Svg("bytes://overheads.svg", OVERHEADS_SVG),
        Instrument::Piano => Emoji("🎹"),
        Instrument::Keyboard => Emoji("🎛"),
        Instrument::Saxophone => Emoji("🎷"),
        Instrument::Brass => Emoji("🎺"),
        Instrument::Strings => Emoji("🎻"),
        Instrument::Winds => Emoji("🎶"),
        Instrument::Electronics => Emoji("🎧"),
        Instrument::Other => Emoji("🎵"),
    }
}

/// Once at startup: the SVG loader and the emoji font family.
pub fn install(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
    let mut fonts = egui::FontDefinitions::default();
    // The bundled fonts, monochrome emoji included: the fallback without a system font.
    let mut family = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    // Read once on the UI thread before the first frame (13 MB for Segoe UI Emoji).
    if let Some((bytes, index)) = EMOJI_FONTS
        .iter()
        .find_map(|&(path, index)| std::fs::read(path).ok().map(|b| (b, index)))
    {
        let mut data = egui::FontData::from_owned(bytes);
        data.index = index;
        fonts
            .font_data
            .insert("system-emoji".to_owned(), std::sync::Arc::new(data));
        family.insert(0, "system-emoji".to_owned());
    }
    fonts
        .families
        .insert(FontFamily::Name(EMOJI_FAMILY.into()), family);
    ctx.set_fonts(fonts);
}

/// Width of a picture and height of a pair's pictures, for a size of 1. A colour emoji is
/// about 1.3 times as wide as its size, and two emoji share the width of one.
const WIDTH: f32 = 1.4;
const PAIR: f32 = 0.55;

/// The picture of `instrument`, `size` points high, for a label, button or menu entry.
/// Every picture takes the same width, so the names after them line up.
pub fn atom(instrument: Instrument, size: f32) -> Atom<'static> {
    match picture(instrument) {
        Picture::Emoji(e) => emoji(e, size),
        Picture::Svg(uri, bytes) => {
            let slot = egui::vec2(size * WIDTH, size);
            egui::Image::from_bytes(uri, bytes)
                .fit_to_exact_size(slot)
                .atom_size(slot)
        }
    }
}

/// One emoji (or two, side by side) as [`atom`] draws the instruments: for what the server
/// plays, with the pictures of its console.
pub fn emoji(e: &'static str, size: f32) -> Atom<'static> {
    let pair = e.chars().count() > 1;
    RichText::new(e)
        .family(FontFamily::Name(EMOJI_FAMILY.into()))
        .size(if pair { size * PAIR } else { size })
        .atom_size(egui::vec2(size * WIDTH, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_instrument_has_a_picture_like_the_web_console() {
        for i in Instrument::ALL {
            match picture(i) {
                Picture::Emoji(e) => {
                    assert!(!e.is_empty() && !e.contains('\u{fe0f}'), "{i:?}")
                }
                Picture::Svg(uri, bytes) => {
                    assert!(uri.ends_with(".svg"));
                    assert!(std::str::from_utf8(bytes).unwrap().starts_with("<svg"));
                }
            }
        }
        assert_eq!(
            picture(Instrument::Bass),
            Picture::Svg("bytes://bass.svg", BASS_SVG)
        );
        assert_eq!(picture(Instrument::Voice), Picture::Emoji("🎤"));
    }
}
