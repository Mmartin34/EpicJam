//! Headstock of the tuner window: the instrument's head, its strings, and one clickable
//! note per string.
//!
//! The wood and the metal are an SVG built from the same geometry as the strings and
//! the notes, which are painted over it. Original drawings: no maker's shape or logo.

use super::*;
use std::fmt::Write;

/// Size of the drawing (its own units, points at full size).
const SIZE: egui::Vec2 = vec2(340.0, 300.0);
/// Where the strings cross the nut.
const NUT_Y: f32 = 258.0;
const NOTE_RADIUS: f32 = 16.0;
const STRING: Color32 = Color32::from_rgb(0xd3, 0xd7, 0xde);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeadKind {
    /// 3 tuners on each side.
    AcousticGuitar,
    /// 6 tuners in line.
    ElectricGuitar,
    /// 4 or 5 tuners in line.
    Bass { strings: usize },
}

/// One string. All positions in the drawing's units.
#[derive(Debug, Clone, Copy)]
struct StringPath {
    nut_x: f32,
    /// Tuning post.
    post: egui::Pos2,
    /// Centre of the tuner's button, and of the note next to it.
    peg: egui::Pos2,
    note: egui::Pos2,
    width: f32,
}

/// What to show on the strings.
pub(super) struct HeadState<'a> {
    /// Note of each string, low to high.
    pub notes: &'a [&'static str],
    /// String being played, with the colour of its reading.
    pub played: Option<(usize, Color32)>,
    /// String chosen by the musician.
    pub chosen: Option<usize>,
}

pub(super) struct Head {
    pub kind: HeadKind,
    /// Low to high.
    strings: Vec<StringPath>,
    svg: Arc<[u8]>,
}

impl Head {
    pub fn new(kind: HeadKind) -> Self {
        let strings = match kind {
            HeadKind::AcousticGuitar => acoustic_strings(),
            HeadKind::ElectricGuitar => inline_strings(6, (2.6, 1.1)),
            HeadKind::Bass { strings } => inline_strings(strings, (3.8, 2.2)),
        };
        let svg = svg(kind, &strings).into_bytes().into();
        Self { kind, strings, svg }
    }

    /// Draws the head, `height` points high at most. Returns the string clicked.
    pub fn show(&self, ui: &mut Ui, height: f32, state: &HeadState) -> Option<usize> {
        let scale = (ui.available_width() / SIZE.x)
            .min(height / SIZE.y)
            .min(1.0);
        let (row, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), SIZE.y * scale),
            egui::Sense::hover(),
        );
        let rect = egui::Rect::from_center_size(row.center(), SIZE * scale);
        let at = |p: egui::Pos2| rect.min + p.to_vec2() * scale;
        egui::Image::from_bytes(self.uri(), self.svg.clone()).paint_at(ui, rect);

        let mut clicked = None;
        for (i, s) in self.strings.iter().enumerate() {
            let played = state.played.filter(|(p, _)| *p == i).map(|(_, c)| c);
            let (color, width) = match played {
                Some(c) => (c, s.width + 1.5),
                None => (STRING, s.width),
            };
            let (post, nut) = (at(s.post), at(egui::pos2(s.nut_x, NUT_Y)));
            let end = at(egui::pos2(s.nut_x, SIZE.y));
            let p = ui.painter();
            p.line(vec![post, nut, end], Stroke::new(width * scale, color));
            p.circle_filled(post, 2.5 * scale, color);

            let center = at(s.note);
            let side = |size: f32| egui::Vec2::splat(size * scale);
            // The tuner's button next to the note answers too.
            let area = egui::Rect::from_center_size(center, side(2.0 * NOTE_RADIUS))
                .union(egui::Rect::from_center_size(at(s.peg), side(24.0)));
            let chosen = state.chosen == Some(i);
            let response = ui
                .interact(
                    area,
                    egui::Id::unique(("tuner-string", i)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if chosen {
                    "Click again to detect the string you play"
                } else {
                    "Click to tune this string only"
                });
            if response.clicked() {
                clicked = Some(i);
            }
            let fill = match played {
                Some(c) => c,
                None if response.hovered() => HOVER,
                None => CARD_2,
            };
            let ring = if chosen {
                Stroke::new(2.5, ACCENT)
            } else {
                Stroke::new(1.0, LINE)
            };
            let p = ui.painter();
            p.circle(center, NOTE_RADIUS * scale, fill, ring);
            p.text(
                center,
                egui::Align2::CENTER_CENTER,
                state.notes.get(i).copied().unwrap_or_default(),
                egui::FontId::proportional((14.0 * scale).max(11.0)),
                if played.is_some() { BG } else { FG },
            );
        }
        clicked
    }

    /// Key of the picture in egui's texture cache; must end in `.svg`.
    fn uri(&self) -> String {
        let name = match self.kind {
            HeadKind::AcousticGuitar => "acoustic".to_owned(),
            HeadKind::ElectricGuitar => "electric".to_owned(),
            HeadKind::Bass { strings } => format!("bass-{strings}"),
        };
        format!("bytes://tuner-head-{name}.svg")
    }
}

/// Value for string `i` of `n`, evenly spread from the lowest to the highest one.
fn spread(i: usize, n: usize, (low, high): (f32, f32)) -> f32 {
    low + (high - low) * i as f32 / (n.max(2) - 1) as f32
}

/// The 3 low strings on the left, the lowest nearest to the nut; the 3 high ones mirror
/// them on the right.
fn acoustic_strings() -> Vec<StringPath> {
    (0..6)
        .map(|i| {
            let left = i < 3;
            // 0 = nearest to the nut.
            let row = if left { i } else { 5 - i } as f32;
            let y = 202.0 - 62.0 * row;
            let side = |x: f32| if left { 170.0 - x } else { 170.0 + x };
            StringPath {
                nut_x: spread(i, 6, (146.0, 194.0)),
                post: egui::pos2(side(34.0), y),
                peg: egui::pos2(side(84.0), y),
                note: egui::pos2(side(124.0), y),
                width: spread(i, 6, (2.6, 1.1)),
            }
        })
        .collect()
}

/// All tuners on the low strings' side, the lowest nearest to the nut: each string runs
/// straight to its post, so the posts climb towards the high strings. `widths`: of the
/// lowest and the highest string.
fn inline_strings(n: usize, widths: (f32, f32)) -> Vec<StringPath> {
    (0..n)
        .map(|i| {
            let nut_x = spread(i, n, (174.0, 222.0));
            let y = spread(i, n, (218.0, 46.0));
            let edge = inline_edge(y);
            StringPath {
                nut_x,
                post: egui::pos2(nut_x - 2.0, y),
                peg: egui::pos2(edge - 24.0, y),
                note: egui::pos2(edge - 62.0, y),
                width: spread(i, n, widths),
            }
        })
        .collect()
}

/// Left edge of the in-line head at height `y`: the straight side of its outline.
fn inline_edge(y: f32) -> f32 {
    196.0 - (y - 40.0) * 44.0 / 186.0
}

/// Outlines, from the left of the nut and clockwise.
const ACOUSTIC_OUTLINE: &str = "M140 258C140 240 120 236 117 216C113 170 108 120 106 70\
    C105 50 118 46 130 40C142 34 150 20 170 20C190 20 198 34 210 40\
    C222 46 235 50 234 70C232 120 227 170 223 216C220 236 200 240 200 258Z";
const INLINE_OUTLINE: &str = "M168 258C168 246 149 244 152 226L196 40C200 24 214 12 232 13\
    C256 14 273 31 269 53C266 69 251 71 245 80C239 89 243 99 246 109C252 130 254 152 250 182\
    C248 212 228 226 228 258Z";

/// The head without its strings and notes.
fn svg(kind: HeadKind, strings: &[StringPath]) -> String {
    let acoustic = kind == HeadKind::AcousticGuitar;
    let bass = matches!(kind, HeadKind::Bass { .. });
    let (outline, light, dark, edge, neck_x) = if acoustic {
        (ACOUSTIC_OUTLINE, "#8f4a2c", "#4d2314", "#ecdcbc", 140)
    } else {
        (INLINE_OUTLINE, "#efcf98", "#c48a4a", "#8a5a2b", 168)
    };
    // Maple neck on the electric guitar, dark fretboard on the others.
    let board = if acoustic || bass {
        "#3a241a"
    } else {
        "#d9a763"
    };
    let mut s = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}">
<defs>
<linearGradient id="wood" x1="0" y1="0" x2="1" y2="1">
<stop offset="0" stop-color="{light}"/><stop offset="1" stop-color="{dark}"/>
</linearGradient>
<linearGradient id="metal" x1="0" y1="0" x2="0" y2="1">
<stop offset="0" stop-color="#f4f6f9"/><stop offset=".45" stop-color="#aab1bc"/>
<stop offset=".55" stop-color="#7d8592"/><stop offset="1" stop-color="#cdd2da"/>
</linearGradient>
<clipPath id="head"><path d="{outline}"/></clipPath>
</defs>
"##,
        SIZE.x, SIZE.y,
    );
    // Writing to a String cannot fail: the results are ignored. Tuners first, as the
    // head covers the end of their shafts.
    for p in strings {
        let (x, y) = (p.peg.x, p.peg.y);
        let shaft = if x < p.post.x { x } else { x - 30.0 };
        let _ = writeln!(
            s,
            r##"<rect x="{shaft}" y="{}" width="30" height="6" fill="url(#metal)"/>"##,
            y - 3.0
        );
        // A bass has bigger buttons.
        let (rx, ry) = match kind {
            HeadKind::AcousticGuitar => (11, 17),
            HeadKind::ElectricGuitar => (11, 13),
            HeadKind::Bass { .. } => (13, 17),
        };
        let _ = writeln!(
            s,
            r##"<ellipse cx="{x}" cy="{y}" rx="{rx}" ry="{ry}" fill="url(#metal)" stroke="#59606c"/>"##
        );
    }
    let border = if acoustic { 3 } else { 2 };
    let _ = writeln!(
        s,
        r##"<path d="{outline}" fill="url(#wood)" stroke="{edge}" stroke-width="{border}"/>
<g clip-path="url(#head)" fill="none" stroke="{dark}" stroke-width="1.2" opacity=".35">
<path d="M128 0C122 90 138 170 130 300M152 0C146 100 160 180 152 300"/>
<path d="M184 0C190 90 176 190 186 300M208 0C216 100 200 180 210 300"/>
<path d="M236 0C228 90 240 190 232 300M254 0C248 90 258 190 250 300"/>
</g>"##
    );
    if acoustic {
        // Inlay in the application's accent colour.
        s += "<path d=\"M170 34L178 48L170 62L162 48Z\" fill=\"#8b7cff\"/>\n";
    }
    let _ = writeln!(
        s,
        r##"<rect x="{neck_x}" y="261" width="60" height="39" fill="{board}"/>
<rect x="{neck_x}" y="255" width="60" height="6" rx="1" fill="#f4ecd8"/>
<rect x="{neck_x}" y="289" width="60" height="2.5" fill="url(#metal)"/>"##
    );
    let r = if bass { 10 } else { 8 };
    for p in strings {
        let (x, y) = (p.post.x, p.post.y);
        let _ = writeln!(
            s,
            r##"<circle cx="{x}" cy="{y}" r="{r}" fill="url(#metal)" stroke="#59606c"/>
<circle cx="{x}" cy="{y}" r="4.5" fill="#8a92a0"/>"##
        );
    }
    s + "</svg>"
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [(HeadKind, usize); 4] = [
        (HeadKind::AcousticGuitar, 6),
        (HeadKind::ElectricGuitar, 6),
        (HeadKind::Bass { strings: 4 }, 4),
        (HeadKind::Bass { strings: 5 }, 5),
    ];

    #[test]
    fn one_separate_note_per_string_inside_the_drawing() {
        let inside = egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE).shrink(NOTE_RADIUS);
        for (kind, n) in KINDS {
            let head = Head::new(kind);
            assert_eq!(head.strings.len(), n, "{kind:?}");
            for (i, a) in head.strings.iter().enumerate() {
                assert!(inside.contains(a.note), "{kind:?} {i}");
                for b in &head.strings[i + 1..] {
                    let apart = a.note.distance(b.note);
                    assert!(apart > 2.0 * NOTE_RADIUS, "{kind:?} {i}");
                    assert!(a.nut_x < b.nut_x, "low strings on the left");
                }
            }
        }
    }

    /// Draws one frame of `head` in a window of its size; returns the string clicked.
    fn frame(ctx: &egui::Context, head: &Head, events: Vec<egui::Event>) -> Option<usize> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            events,
            ..Default::default()
        };
        let state = HeadState {
            notes: &[],
            played: None,
            chosen: None,
        };
        let mut clicked = None;
        let mut output = ctx.run_ui(input, |ui| clicked = head.show(ui, SIZE.y, &state));
        // Nothing paints them here, and egui checks that they are not forgotten.
        output.textures_delta.clear();
        clicked
    }

    #[test]
    fn a_click_on_a_note_or_its_tuner_chooses_the_string() {
        for (kind, _) in KINDS {
            let head = Head::new(kind);
            for (i, s) in head.strings.iter().enumerate() {
                for pos in [s.note, s.peg] {
                    let ctx = egui::Context::default();
                    let button = |pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    };
                    let moved = egui::Event::PointerMoved(pos);
                    assert_eq!(frame(&ctx, &head, vec![moved]), None);
                    assert_eq!(frame(&ctx, &head, vec![button(true)]), None);
                    let clicked = frame(&ctx, &head, vec![button(false)]);
                    assert_eq!(clicked, Some(i), "{kind:?} {pos:?}");
                }
            }
        }
    }

    #[test]
    fn each_head_is_its_own_svg_picture() {
        let heads = KINDS.map(|(k, _)| Head::new(k));
        for (i, h) in heads.iter().enumerate() {
            assert!(h.uri().ends_with(".svg"));
            let text = std::str::from_utf8(&h.svg).unwrap();
            assert!(text.starts_with("<svg") && text.ends_with("</svg>"));
            assert!(heads[i + 1..].iter().all(|o| o.uri() != h.uri()));
        }
    }
}
