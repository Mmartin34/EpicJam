//! Icon of a Windows executable: a `.res` file written here (no resource compiler
//! needed) and handed to the MSVC linker, which accepts compiled resources directly.
//! For build scripts only.

use crate::App;
use std::path::PathBuf;

/// Sizes of the icon images (Explorer and the taskbar pick the closest).
const SIZES: [u32; 7] = [16, 20, 24, 32, 48, 64, 256];
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// U.S. English: the neutral choice of resource compilers.
const LANGUAGE: u16 = 0x0409;

/// Gives the binaries of the package being built the icon of `app`, when they are built
/// for Windows with MSVC. To call from `build.rs`.
pub fn embed(app: App) {
    let target = |name: &str| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") != "windows" || target("CARGO_CFG_TARGET_ENV") != "msvc" {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let res = out.join("epicjam-icon.res");
    std::fs::write(&res, resource_file(app)).expect("cannot write the icon resource");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

fn resource_file(app: App) -> Vec<u8> {
    let mut res = Vec::new();
    // A .res file starts with an empty entry.
    entry(&mut res, 0, 0, 0, &[]);
    let mut group = Vec::new();
    put16(&mut group, 0); // reserved
    put16(&mut group, 1); // icon
    put16(&mut group, SIZES.len() as u16);
    for (i, &size) in SIZES.iter().enumerate() {
        let id = i as u16 + 1;
        let image = if size >= 256 {
            png(app, size)
        } else {
            dib(app, size)
        };
        entry(&mut res, RT_ICON, id, 0x1010, &image);
        // 0 stands for 256 in the one-byte width and height.
        group.push(size as u8);
        group.push(size as u8);
        group.extend_from_slice(&[0, 0]); // palette, reserved
        put16(&mut group, 1); // planes
        put16(&mut group, 32); // bits per pixel
        put32(&mut group, image.len() as u32);
        put16(&mut group, id);
    }
    entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    res
}

/// One resource with a numeric type and name.
fn entry(res: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    put32(res, data.len() as u32);
    put32(res, 32); // header size
    for v in [0xffff, kind, 0xffff, name] {
        put16(res, v);
    }
    put32(res, 0); // data version
    put16(res, flags);
    put16(res, if kind == 0 { 0 } else { LANGUAGE });
    put32(res, 0); // version
    put32(res, 0); // characteristics
    res.extend_from_slice(data);
    while !res.len().is_multiple_of(4) {
        res.push(0);
    }
}

/// Icon image as a bottom-up 32-bit BGRA bitmap plus its (empty) 1-bit mask.
fn dib(app: App, size: u32) -> Vec<u8> {
    let rgba = crate::rgba(app, size);
    let mut out = Vec::new();
    put32(&mut out, 40); // BITMAPINFOHEADER
    put32(&mut out, size);
    put32(&mut out, size * 2); // colour + mask
    put16(&mut out, 1);
    put16(&mut out, 32);
    for _ in 0..6 {
        put32(&mut out, 0);
    }
    for row in (0..size as usize).rev() {
        for px in rgba[row * size as usize * 4..][..size as usize * 4].chunks(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    let mask_row = (size as usize).div_ceil(32) * 4;
    out.resize(out.len() + mask_row * size as usize, 0);
    out
}

/// Large images are PNG-compressed inside icons (Windows Vista and later).
fn png(app: App, size: u32) -> Vec<u8> {
    let rgba = crate::rgba(app, size);
    let mut raw = Vec::with_capacity(rgba.len() + size as usize);
    for row in rgba.chunks(size as usize * 4) {
        raw.push(0); // no filter
        raw.extend_from_slice(row);
    }
    let mut ihdr = Vec::new();
    put32be(&mut ihdr, size);
    put32be(&mut ihdr, size);
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(
        &mut out,
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 9),
    );
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    put32be(out, data.len() as u32);
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    put32be(out, crc);
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        c
    })
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put32be(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}
