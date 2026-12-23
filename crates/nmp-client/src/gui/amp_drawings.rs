//! Pictures of the amps, drawn for EpicJam as small SVG documents: they suggest the look of an
//! amp (covering, grille, panel, knobs) and carry neither its logo nor its name. An amp that
//! EpicJam does not know gets a neutral one. UI only: nothing here is ever on the audio path.

use eframe::egui::{self, load::Bytes};
use nmp_core::effects::AmpChannel;
use std::fmt::Write;
use std::sync::{Arc, OnceLock};

/// Width / height of the drawings.
pub(super) const RATIO: f32 = 2.2;

/// Two colours: top and bottom of a gradient, or cloth and its threads.
type Pair = [&'static str; 2];

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// Panel under the grille, no speaker.
    Head,
    /// Panel above the grille.
    PanelOnTop,
    /// With its speakers behind the grille.
    Combo(u8),
}

#[derive(Clone, Copy, PartialEq)]
enum Grille {
    Cloth,
    Diamonds,
    /// Metal sheet, punched.
    Metal,
}

struct Rig {
    shape: Shape,
    covering: Pair,
    grille: (Grille, Pair),
    /// Line around the grille.
    piping: &'static str,
    panel: Pair,
    knobs: usize,
    /// Knobs and the mark on them.
    knob: Pair,
    corners: Option<&'static str>,
    lamp: &'static str,
    /// Sliders of a graphic equalizer.
    sliders: bool,
}

const BLACK: Pair = ["#2a2c31", "#141518"];
const GOLD: Pair = ["#d9b866", "#a9822f"];
const SILVER: Pair = ["#d5d9de", "#9097a1"];
const DARK: Pair = ["#24262b", "#0e0f12"];
const CREAM: &str = "#e9e4d5";
const METAL: &str = "#c9ced6";
const RED: &str = "#ff4b3e";
const GREEN: &str = "#3ecf8e";

const HEAD: Rig = Rig {
    shape: Shape::Head,
    covering: BLACK,
    grille: (Grille::Cloth, ["#1c1d21", "#33353b"]),
    piping: "#0008",
    panel: GOLD,
    knobs: 9,
    knob: ["#16171a", "#fff"],
    corners: None,
    lamp: RED,
    sliders: false,
};

/// An amp that EpicJam does not know.
const NEUTRAL: Rig = Rig {
    covering: ["#3a3f49", "#20242b"],
    grille: (Grille::Cloth, ["#262a32", "#434955"]),
    panel: ["#5b6270", "#3a404b"],
    knobs: 6,
    ..HEAD
};

/// Those of EpicJam, in its colours.
const fn built_in(panel: Pair, lamp: &'static str) -> Rig {
    Rig {
        covering: ["#2c2940", "#171523"],
        grille: (Grille::Cloth, ["#1b1928", "#3d3862"]),
        piping: "#8b7cff",
        panel,
        knobs: 6,
        knob: ["#14131c", "#b9b0ff"],
        lamp,
        ..HEAD
    }
}

const MAGNATONE: Rig = Rig {
    shape: Shape::PanelOnTop,
    covering: ["#7a5a34", "#4d361c"],
    grille: (Grille::Cloth, ["#c9b78e", "#9d8a62"]),
    piping: "#e5cf96",
    panel: ["#c98f55", "#8a5a2c"],
    knobs: 6,
    knob: ["#efe6d2", "#333"],
    ..HEAD
};

const RIFFSMITH: Rig = Rig {
    covering: ["#30343c", "#191c22"],
    grille: (Grille::Cloth, ["#20242b", "#3c424d"]),
    panel: SILVER,
    knobs: 7,
    corners: Some("#8d949f"),
    lamp: "#3e9fcf",
    ..HEAD
};

enum Look {
    Amp(Rig),
    /// Knobs in two rows and foot switches, on this colour.
    Pedal(Pair),
}

/// What each one looks like: the names are those of the captures without number and extension.
#[rustfmt::skip]
static KNOWN: &[(&[&str], Look)] = &[
    (&["Fender Twin"], Look::Amp(Rig {
        shape: Shape::Combo(2),
        grille: (Grille::Cloth, ["#9fb0b8", "#6d7e88"]),
        panel: DARK, knobs: 8, knob: ["#1b1c20", "#fff"], corners: Some(METAL),
        ..HEAD
    })),
    (&["Magnatone Super 59", "Magnatone Super 59 pushed"], Look::Amp(MAGNATONE)),
    (&["Marshall JCM2000", "Marshall JCM2000 lead"], Look::Amp(Rig { piping: CREAM, ..HEAD })),
    (&["Marshall JCM900"], Look::Amp(Rig {
        grille: (Grille::Cloth, ["#4a4d54", "#2c2e33"]), piping: CREAM, knobs: 8,
        ..HEAD
    })),
    (&["Sovtek MIG50"], Look::Amp(Rig {
        covering: ["#3c4238", "#22261f"],
        grille: (Grille::Cloth, ["#17181a", "#2d3033"]),
        panel: SILVER, knobs: 6,
        ..HEAD
    })),
    (&["Vox AC15 Top Boost"], Look::Amp(Rig {
        shape: Shape::Combo(1),
        grille: (Grille::Diamonds, ["#6b4a33", "#c59a63"]),
        piping: "#d8b468", panel: ["#7c2430", "#4a121b"], knobs: 6, knob: ["#101114", "#fff"],
        ..HEAD
    })),
    (&["Friedman Dirty Shirley"], Look::Amp(Rig {
        grille: (Grille::Cloth, ["#cbbd99", "#a4946d"]),
        piping: "#d8b468", panel: DARK, knobs: 6, knob: ["#e6dcc4", "#333"],
        ..HEAD
    })),
    (&["Jet City"], Look::Amp(Rig {
        grille: (Grille::Cloth, ["#24262b", "#3d4047"]),
        piping: "#ece6d6", panel: ["#ece6d6", "#bdb59f"], knobs: 6,
        ..HEAD
    })),
    (&["Marshall JVM"], Look::Amp(Rig { piping: "#cfa54a", knobs: 12, ..HEAD })),
    (&["Splawn Pro Mod"], Look::Amp(Rig {
        covering: ["#7d2027", "#4b0f15"],
        grille: (Grille::Cloth, ["#1a1b1e", "#34363c"]),
        panel: SILVER, knobs: 8,
        ..HEAD
    })),
    (&["Mesa Mark IV"], Look::Amp(Rig {
        covering: ["#6b4427", "#3f2513"],
        grille: (Grille::Cloth, ["#1b1a18", "#38342e"]),
        panel: DARK, sliders: true, lamp: GREEN,
        ..HEAD
    })),
    (&["Peavey 5150"], Look::Amp(Rig {
        grille: (Grille::Metal, ["#8d939c", "#0b0c0e"]), panel: DARK, corners: Some(METAL),
        ..HEAD
    })),
    (&["RiffSmith clean"], Look::Amp(RIFFSMITH)),
    (&["RiffSmith driven"], Look::Amp(Rig {
        panel: ["#8f3b2e", "#5d2018"], lamp: RED,
        ..RIFFSMITH
    })),
    (&["Tech21 dUg DP3X"], Look::Pedal(["#3a3f49", "#191c22"])),
];

/// Built once; each is turned into pixels the first time it is shown, by egui.
struct Drawings {
    neutral: Drawing,
    built_in: [Drawing; 3],
    known: Vec<Drawing>,
}

pub(super) struct Drawing {
    uri: String,
    svg: Arc<[u8]>,
}

impl Drawing {
    fn new(name: &str, look: &Look) -> Self {
        let svg = match look {
            Look::Amp(rig) => rig.svg(),
            Look::Pedal(colour) => pedal(*colour),
        };
        Self {
            uri: format!("bytes://amp-{name}.svg"),
            svg: svg.into_bytes().into(),
        }
    }

    pub fn image(&'static self) -> egui::Image<'static> {
        egui::Image::from_bytes(self.uri.as_str(), Bytes::Shared(self.svg.clone()))
    }
}

fn drawings() -> &'static Drawings {
    static DRAWINGS: OnceLock<Drawings> = OnceLock::new();
    DRAWINGS.get_or_init(|| {
        let own = |name, panel, lamp| Drawing::new(name, &Look::Amp(built_in(panel, lamp)));
        let known = KNOWN.iter().enumerate();
        Drawings {
            neutral: Drawing::new("neutral", &Look::Amp(NEUTRAL)),
            built_in: [
                own("clean", ["#4a4470", "#2d2a47"], GREEN),
                own("crunch", ["#6a5fc0", "#41397c"], "#f5a623"),
                own("lead", ["#8b7cff", "#5a4dc4"], "#ff5c5c"),
            ],
            known: known
                .map(|(i, (_, look))| Drawing::new(&i.to_string(), look))
                .collect(),
        }
    })
}

/// A channel of the built-in amp.
pub(super) fn of_channel(channel: AmpChannel) -> &'static Drawing {
    &drawings().built_in[match channel {
        AmpChannel::Clean => 0,
        AmpChannel::Crunch => 1,
        AmpChannel::Lead => 2,
    }]
}

/// A capture, by its name without number and extension.
pub(super) fn of_capture(name: &str) -> &'static Drawing {
    let known = KNOWN.iter().position(|(names, _)| names.contains(&name));
    known.map_or(&drawings().neutral, |i| &drawings().known[i])
}

const OPEN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 220 100">"##;

fn gradient(svg: &mut String, id: &str, [top, bottom]: Pair) {
    let _ = write!(
        svg,
        r##"<linearGradient id="{id}" x2="0" y2="1"><stop stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient>"##
    );
}

/// `turn`: where it points, in degrees from the top.
fn knob(svg: &mut String, (x, y): (f32, f32), r: f32, [colour, mark]: Pair, turn: f32) {
    let (shadow, from, to) = (y + 0.8, y - r + 0.6, y - r * 0.25);
    let around = r + 0.6;
    let _ = write!(
        svg,
        r##"<circle cx="{x}" cy="{shadow}" r="{around}" fill="#0007"/><circle cx="{x}" cy="{y}" r="{r}" fill="{colour}" stroke="#0008" stroke-width=".6"/><path d="M{x} {from}V{to}" stroke="{mark}" stroke-width="1.3" transform="rotate({turn} {x} {y})"/>"##
    );
}

impl Rig {
    fn svg(&self) -> String {
        let combo = matches!(self.shape, Shape::Combo(_));
        let head = self.shape == Shape::Head;
        let x = if combo { 26.0 } else { 6.0 };
        let w = 220.0 - 2.0 * x;
        let (inner_x, inner_w, right) = (x + 9.0, w - 18.0, x + w);
        // Panel and grille: top and height.
        let ((panel_y, panel_h), (grille_y, grille_h)) = if head {
            ((52.0, 29.0), (17.0, 31.0))
        } else {
            ((17.0, 19.0), (40.0, 46.0))
        };

        let mut svg = format!("{OPEN}<defs>");
        gradient(&mut svg, "c", self.covering);
        gradient(&mut svg, "p", self.panel);
        svg += r##"<pattern id="n" width="3" height="3" patternUnits="userSpaceOnUse"><circle cx="1" cy="1" r=".5" fill="#fff" opacity=".09"/><circle cx="2.4" cy="2.3" r=".5" fill="#000" opacity=".25"/></pattern>"##;
        let (kind, [cloth, thread]) = self.grille;
        let _ = match kind {
            Grille::Cloth => write!(
                svg,
                r##"<pattern id="g" width="3" height="3" patternUnits="userSpaceOnUse"><rect width="3" height="3" fill="{cloth}"/><path d="M0 .5H3M.5 0V3" stroke="{thread}" stroke-width=".8"/></pattern>"##
            ),
            Grille::Diamonds => write!(
                svg,
                r##"<pattern id="g" width="7" height="7" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect width="7" height="7" fill="{cloth}"/><path d="M0 0H7M0 0V7" stroke="{thread}" stroke-width="1.3"/></pattern>"##
            ),
            Grille::Metal => write!(
                svg,
                r##"<pattern id="g" width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect width="5" height="5" fill="{cloth}"/><rect x="1" y="1" width="3.2" height="3.2" fill="{thread}"/></pattern>"##
            ),
        };
        // Shadow, handle, feet, then the box.
        let _ = write!(
            svg,
            r##"</defs><ellipse cx="110" cy="94" rx="{shadow}" ry="3.5" fill="#0009"/><path d="M86 10V6Q86 3 90 3H130Q134 3 134 6V10" fill="none" stroke="#08090b" stroke-width="4"/><path d="M87 8V6Q87 4 90 4H130Q133 4 133 6V8" fill="none" stroke="#4a4e57" stroke-width="1"/><rect x="{left_foot}" y="88" width="14" height="5" rx="2" fill="#050607"/><rect x="{right_foot}" y="88" width="14" height="5" rx="2" fill="#050607"/><rect x="{x}" y="10" width="{w}" height="80" rx="6" fill="url(#c)"/><rect x="{x}" y="10" width="{w}" height="80" rx="6" fill="url(#n)"/><rect x="{light}" y="10.8" width="{light_w}" height="1" rx=".5" fill="#fff" opacity=".22"/>"##,
            shadow = w / 2.0,
            left_foot = x + 14.0,
            right_foot = right - 28.0,
            light = x + 3.0,
            light_w = w - 6.0,
        );

        let grille =
            format!(r##"x="{inner_x}" y="{grille_y}" width="{inner_w}" height="{grille_h}""##);
        let _ = write!(svg, r##"<rect {grille} rx="2" fill="url(#g)"/>"##);
        if let Shape::Combo(speakers) = self.shape {
            let centres: &[f32] = if speakers == 1 {
                &[110.0]
            } else {
                &[78.0, 142.0]
            };
            let y = grille_y + grille_h / 2.0;
            for cx in centres {
                let _ = write!(
                    svg,
                    r##"<circle cx="{cx}" cy="{y}" r="20" fill="#0003" stroke="#0004"/>"##
                );
            }
        }
        if self.sliders {
            for (i, at) in [10.0, 17.0, 24.0, 17.0, 10.0].into_iter().enumerate() {
                let left = right - 60.0 + i as f32 * 8.0;
                let _ = write!(
                    svg,
                    r##"<rect x="{rail}" y="{top}" width="2" height="24" fill="#000"/><rect x="{left}" y="{y}" width="6" height="4" rx="1" fill="#d8dbe0"/>"##,
                    rail = left + 2.0,
                    top = grille_y + 4.0,
                    y = grille_y + at - 3.0,
                );
            }
        }
        let _ = write!(
            svg,
            r##"<rect {grille} rx="2" fill="none" stroke="{piping}" stroke-width="1.6"/><rect x="{inner_x}" y="{panel_y}" width="{inner_w}" height="{panel_h}" rx="2" fill="url(#p)" stroke="#0007"/>"##,
            piping = self.piping,
        );

        // On the panel: input, knobs, lamp.
        let y = panel_y + panel_h / 2.0;
        let _ = write!(
            svg,
            r##"<circle cx="{}" cy="{y}" r="2.6" fill="#08090b" stroke="#b9bec6"/>"##,
            x + 16.5
        );
        let step = (w - 68.0) / (self.knobs - 1) as f32;
        for i in 0..self.knobs {
            let at = (x + 32.0 + i as f32 * step, y);
            // Each at its own place, as on an amp in use.
            let turn = ((i * 67) % 200) as f32 - 100.0;
            knob(&mut svg, at, if head { 5.8 } else { 4.6 }, self.knob, turn);
        }
        let (lamp, lamp_x) = (self.lamp, right - 17.0);
        let _ = write!(
            svg,
            r##"<circle cx="{lamp_x}" cy="{y}" r="3.2" fill="{lamp}"/><circle cx="{lamp_x}" cy="{y}" r="6" fill="{lamp}" opacity=".25"/>"##
        );
        if let Some(colour) = self.corners {
            for (cx, cy, turn) in [(x, 10, 0), (right, 10, 90), (right, 90, 180), (x, 90, 270)] {
                let _ = write!(
                    svg,
                    r##"<path d="M0 12V5Q0 0 5 0H12Q10 10 0 12Z" transform="translate({cx} {cy}) rotate({turn})" fill="{colour}" stroke="#0006" stroke-width=".5"/>"##
                );
            }
        }
        svg += "</svg>";
        svg
    }
}

fn pedal(colour: Pair) -> String {
    let mut svg = format!("{OPEN}<defs>");
    gradient(&mut svg, "c", colour);
    svg += r##"</defs><ellipse cx="110" cy="92" rx="78" ry="4" fill="#0008"/><rect x="38" y="12" width="144" height="78" rx="6" fill="url(#c)" stroke="#0009"/><rect x="40" y="13.5" width="140" height="1.2" fill="#fff3"/>"##;
    for i in 0..6 {
        let at = (66.0 + (i % 3) as f32 * 44.0, 28.0 + (i / 3) as f32 * 20.0);
        knob(
            &mut svg,
            at,
            6.5,
            ["#e8e4da", "#222"],
            i as f32 * 50.0 - 110.0,
        );
    }
    for (x, light) in [(66, "#4a1c1c"), (110, "#ff5c5c"), (154, "#4a1c1c")] {
        let _ = write!(
            svg,
            r##"<circle cx="{x}" cy="74" r="6.5" fill="#9aa1ab" stroke="#555"/><circle cx="{x}" cy="74" r="3" fill="#d6dade"/><circle cx="{x}" cy="62" r="1.8" fill="{light}"/>"##
        );
    }
    svg += "</svg>";
    svg
}

#[cfg(test)]
mod tests {
    use super::super::{amps, included_amps, online_amps};
    use super::*;

    #[test]
    fn every_known_amp_has_its_drawing() {
        let online = online_amps::ALL.iter().map(|amp| amp.name);
        let names: Vec<_> = online
            .chain(included_amps::ALL.iter().map(|amp| amp.name))
            .map(amps::short_title)
            .collect();
        for name in &names {
            let neutral = std::ptr::eq(of_capture(name), &drawings().neutral);
            assert!(!neutral, "{name}");
        }
        // And none is left over from an amp that went away.
        for name in KNOWN.iter().flat_map(|(names, _)| *names) {
            assert!(names.contains(name), "{name}");
        }
        assert!(std::ptr::eq(of_capture("Plexi"), &drawings().neutral));
    }

    /// As the window does it.
    #[test]
    fn the_drawings_can_be_shown() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let all = drawings();
        let known = all.known.iter().chain(&all.built_in);
        for drawing in known.chain([&all.neutral]) {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let size = drawing
                    .image()
                    .load_for_size(ui.ctx(), egui::vec2(220.0, 100.0));
                let size = size.unwrap_or_else(|e| panic!("{}: {e}", drawing.uri));
                assert_eq!(size.size(), Some(egui::vec2(220.0, 100.0)));
            });
            output.textures_delta.clear();
        }
    }
}
