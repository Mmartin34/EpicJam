//! The client's icon: the server favicon's design (three console faders on a dark
//! rounded square, `crates/nmp-server/web/favicon.svg`), drawn in code so neither an
//! image file nor a decoder is needed. Used for the window icon at run time and, by
//! `build.rs`, for the Windows executable's icon.

/// Rounded rectangles in the favicon's 32x32 space, painted in order:
/// (x, y, width, height, corner radius, colour).
const SHAPES: [(f32, f32, f32, f32, f32, u32); 8] = [
    (0.5, 0.5, 31.0, 31.0, 7.5, 0x3a2f55),
    (1.5, 1.5, 29.0, 29.0, 6.5, 0x1f1a45),
    (8.0, 5.0, 2.0, 22.0, 1.0, 0x4a5160),
    (15.0, 5.0, 2.0, 22.0, 1.0, 0x4a5160),
    (22.0, 5.0, 2.0, 22.0, 1.0, 0x4a5160),
    (4.5, 17.0, 9.0, 5.5, 1.5, 0xe8eaed),
    (11.5, 8.0, 9.0, 5.5, 1.5, 0x8b7cff),
    (18.5, 13.0, 9.0, 5.5, 1.5, 0x3ecf8e),
];

/// Samples per pixel side (anti-aliasing).
const SUPERSAMPLE: u32 = 4;

fn inside(px: f32, py: f32, (x, y, w, h, r, _): (f32, f32, f32, f32, f32, u32)) -> bool {
    if px < x || py < y || px > x + w || py > y + h {
        return false;
    }
    let dx = (x + r - px).max(px - (x + w - r)).max(0.0);
    let dy = (y + r - py).max(py - (y + h - r)).max(0.0);
    dx * dx + dy * dy <= r * r
}

/// Straight (not premultiplied) RGBA pixels of a `size` x `size` icon, top row first.
pub fn rgba(size: u32) -> Vec<u8> {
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
                if let Some(shape) = SHAPES.iter().rev().find(|&&sh| inside(px, py, sh)) {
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
