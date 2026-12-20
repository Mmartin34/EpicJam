//! EpicJam icons: the server favicon's design (three console faders on a dark
//! rounded square, `crates/nmp-server/web/favicon.svg`), drawn in code so neither an
//! image file nor a decoder is needed. Used for the client's window icon at run time
//! and, by the build scripts, for the icons of the Windows executables ([`windows`]).

pub mod windows;

/// Which program the icon stands for: same design, another background, so that the two
/// are told apart in a folder or in the taskbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum App {
    /// Violet, as the favicon.
    Client,
    /// Green.
    Server,
}

/// Rounded rectangle in the favicon's 32x32 space:
/// (x, y, width, height, corner radius, colour).
type Shape = (f32, f32, f32, f32, f32, u32);

/// Shapes of an icon, painted in order.
fn shapes(app: App) -> [Shape; 8] {
    // Border, background, fader tracks, then the caps from left to right.
    let (border, background, track, caps) = match app {
        App::Client => (0x3a2f55, 0x1f1a45, 0x4a5160, [0xe8eaed, 0x8b7cff, 0x3ecf8e]),
        App::Server => (0x2fa873, 0x17845a, 0x0c4a32, [0xe8eaed, 0x1f1a45, 0xf5a623]),
    };
    [
        (0.5, 0.5, 31.0, 31.0, 7.5, border),
        (1.5, 1.5, 29.0, 29.0, 6.5, background),
        (8.0, 5.0, 2.0, 22.0, 1.0, track),
        (15.0, 5.0, 2.0, 22.0, 1.0, track),
        (22.0, 5.0, 2.0, 22.0, 1.0, track),
        (4.5, 17.0, 9.0, 5.5, 1.5, caps[0]),
        (11.5, 8.0, 9.0, 5.5, 1.5, caps[1]),
        (18.5, 13.0, 9.0, 5.5, 1.5, caps[2]),
    ]
}

/// Samples per pixel side (anti-aliasing).
const SUPERSAMPLE: u32 = 4;

fn inside(px: f32, py: f32, (x, y, w, h, r, _): Shape) -> bool {
    if px < x || py < y || px > x + w || py > y + h {
        return false;
    }
    let dx = (x + r - px).max(px - (x + w - r)).max(0.0);
    let dy = (y + r - py).max(py - (y + h - r)).max(0.0);
    dx * dx + dy * dy <= r * r
}

/// Straight (not premultiplied) RGBA pixels of a `size` x `size` icon, top row first.
pub fn rgba(app: App, size: u32) -> Vec<u8> {
    let shapes = shapes(app);
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let scale = 32.0 / size as f32;
    let samples = SUPERSAMPLE * SUPERSAMPLE;
    for row in 0..size {
        for col in 0..size {
            let (mut rgb, mut covered) = ([0u32; 3], 0u32);
            for s in 0..samples {
                let px =
                    (col as f32 + ((s % SUPERSAMPLE) as f32 + 0.5) / SUPERSAMPLE as f32) * scale;
                let py =
                    (row as f32 + ((s / SUPERSAMPLE) as f32 + 0.5) / SUPERSAMPLE as f32) * scale;
                if let Some(shape) = shapes.iter().rev().find(|&&sh| inside(px, py, sh)) {
                    let c = shape.5;
                    rgb[0] += c >> 16 & 0xff;
                    rgb[1] += c >> 8 & 0xff;
                    rgb[2] += c & 0xff;
                    covered += 1;
                }
            }
            if covered == 0 {
                out.extend_from_slice(&[0; 4]);
            } else {
                out.extend(rgb.map(|v| (v / covered) as u8));
                out.push((covered * 255 / samples) as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_and_server_icons_have_the_same_shape_in_other_colours() {
        for size in [16, 64] {
            let [client, server] = [App::Client, App::Server].map(|a| rgba(a, size));
            assert_eq!(client.len(), (size * size * 4) as usize);
            let alpha = |i: &[u8]| i.chunks(4).map(|p| p[3]).collect::<Vec<_>>();
            assert_eq!(alpha(&client), alpha(&server));
            let differ = client
                .chunks(4)
                .zip(server.chunks(4))
                .filter(|(c, s)| c != s)
                .count();
            assert!(differ > (size * size / 2) as usize, "{differ} pixels");
        }
    }
}
