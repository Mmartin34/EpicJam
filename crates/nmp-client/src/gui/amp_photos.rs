//! The musician's own pictures of their amps: an image next to a captured amp, under the same
//! name ("My amp.nam", "My amp.jpg"), takes the place of EpicJam's drawing. It never leaves
//! their computer.

use super::amps;
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::SystemTime;

/// Both cases: phones and cameras write "JPG", and some systems tell them apart.
const EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"];
/// A picture out of a phone, not more.
const MAX_FILE_BYTES: u64 = 20_000_000;
const MAX_SIDE: u32 = 10_000;
/// Once decoded, whatever the size of the file: 50 million pixels, the most of a phone. Turning
/// a picture upright takes as much again for a moment.
const MAX_PIXEL_BYTES: u64 = 160 << 20;
/// Kept in pixels: enough for the largest place it is shown at, on a screen at 300 %.
const KEPT: (u32, u32) = (640, 290);

/// A file as it was when it was read: read again only if it changes.
#[derive(Clone, PartialEq)]
struct Version {
    path: PathBuf,
    modified: Option<SystemTime>,
    bytes: u64,
}

struct Photo {
    /// `None`: there is no picture.
    version: Option<Version>,
    /// `None` too when it cannot be read.
    texture: Option<TextureHandle>,
    /// Since the musician came back to the window.
    checked: bool,
}

/// A picture being read on a helper thread: a large one takes a while.
struct Reading {
    amp: String,
    version: Version,
    result: Receiver<Result<ColorImage, String>>,
}

#[derive(Default)]
pub(super) struct Photos {
    /// By name of the amp.
    seen: HashMap<String, Photo>,
    /// One at a time: they take memory.
    reading: Option<Reading>,
    focused: bool,
}

impl Photos {
    /// Once per frame. Pictures are looked for again when the musician comes back to the
    /// window: perhaps from the folder, where they have just put one.
    pub fn update(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        if focused && !self.focused {
            self.seen.values_mut().for_each(|p| p.checked = false);
        }
        self.focused = focused;

        let Some(reading) = &self.reading else {
            return;
        };
        let result = match reading.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(t!("files.unreadable").to_owned()),
        };
        let Some(Reading { amp, version, .. }) = self.reading.take() else {
            return;
        };
        let texture = match result {
            Ok(image) => Some(ctx.load_texture(&amp, image, TextureOptions::LINEAR)),
            Err(e) => {
                tracing::warn!("picture {}: {e}", version.path.display());
                None
            }
        };
        let photo = Photo {
            version: Some(version),
            texture,
            checked: true,
        };
        self.seen.insert(amp, photo);
        // Another one may be waiting.
        ctx.request_repaint();
    }

    /// The picture of a captured amp, if there is one and it has been read.
    pub fn get(&mut self, ctx: &egui::Context, folder: &Path, amp: &str) -> Option<TextureHandle> {
        if let Some(photo) = self.seen.get(amp).filter(|p| p.checked) {
            return photo.texture.clone();
        }
        let version = find(folder, amp);
        if let Some(photo) = self.seen.get_mut(amp).filter(|p| p.version == version) {
            photo.checked = true;
            return photo.texture.clone();
        }
        let Some(version) = version else {
            let photo = Photo {
                version: None,
                texture: None,
                checked: true,
            };
            self.seen.insert(amp.to_owned(), photo);
            return None;
        };
        if self.reading.is_none() {
            let (done, result) = mpsc::channel();
            let (ctx, path) = (ctx.clone(), version.path.clone());
            std::thread::spawn(move || {
                // The window may be closed: nobody listens any more.
                let _ = done.send(read(&path));
                ctx.request_repaint();
            });
            self.reading = Some(Reading {
                amp: amp.to_owned(),
                version,
                result,
            });
        }
        // Meanwhile, the one it had, or the drawing.
        self.seen.get(amp).and_then(|p| p.texture.clone())
    }
}

fn find(folder: &Path, amp: &str) -> Option<Version> {
    // From the settings file: a name, never a path to somewhere else.
    if Path::new(amp).file_name() != Some(amp.as_ref()) {
        return None;
    }
    let name = |extension| folder.join(format!("{}.{extension}", amps::title(amp)));
    EXTENSIONS.into_iter().map(name).find_map(|path| {
        let about = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
        Some(Version {
            path,
            modified: about.modified().ok(),
            bytes: about.len(),
        })
    })
}

fn read(file: &Path) -> Result<ColorImage, String> {
    let failed = |e: std::io::Error| e.to_string();
    if std::fs::metadata(file).map_err(failed)?.len() > MAX_FILE_BYTES {
        return Err(t!("files.too_large_picture").to_owned());
    }
    decode(&std::fs::read(file).map_err(failed)?).map_err(|e| e.to_string())
}

fn decode(bytes: &[u8]) -> image::ImageResult<ColorImage> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_PIXEL_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    // The limits above are for what the decoder itself needs, not for the picture it gives.
    let mut left = image::Limits::no_limits();
    left.max_alloc = Some(MAX_PIXEL_BYTES);
    left.reserve(decoder.total_bytes())?;
    // Phones hold most pictures on their side, and say so.
    let orientation = decoder.orientation()?;
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    if picture.width() > KEPT.0 || picture.height() > KEPT.1 {
        picture = picture.thumbnail(KEPT.0, KEPT.1);
    }
    let picture = picture.into_rgba8();
    let size = [picture.width() as usize, picture.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, &picture))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        let picture = image::DynamicImage::new_rgb8(width, height);
        picture
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn pictures_are_kept_small_and_in_proportion() {
        assert_eq!(decode(&png(20, 10)).unwrap().resolution(), [20, 10]);
        assert_eq!(decode(&png(2000, 1000)).unwrap().resolution(), [580, 290]);
        let mut jpeg = Cursor::new(Vec::new());
        let picture = image::DynamicImage::new_rgb8(30, 40);
        picture
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        assert_eq!(decode(jpeg.get_ref()).unwrap().resolution(), [30, 40]);
    }

    #[test]
    fn what_is_not_a_reasonable_picture_is_refused() {
        assert!(decode(b"not a picture").is_err());
        assert!(decode(&png(20, 10)[..40]).is_err());
        assert!(decode(&png(MAX_SIDE + 1, 1)).is_err());
    }

    /// A picture that is small as a file and huge once decoded.
    #[test]
    fn a_picture_that_would_fill_the_memory_is_refused() {
        let refused = |width, height| {
            let err = decode(&png(width, height)).unwrap_err();
            matches!(err, image::ImageError::Limits(_))
        };
        assert!(refused(9_000, 9_000));
        assert!(decode(&png(4_000, 3_000)).is_ok());
    }

    #[test]
    fn a_picture_goes_with_the_amp_of_the_same_name() {
        let folder = std::env::temp_dir().join(format!("epicjam-photo-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Mine.png"), png(20, 10)).unwrap();
        std::fs::write(folder.join("Broken.jpg"), b"no").unwrap();
        let ctx = egui::Context::default();
        let mut photos = Photos::default();
        // Draws until nothing is being read any more; how many files were.
        let show = |photos: &mut Photos, amp: &str, focused: bool| {
            let (mut shown, mut files) = (None, 0);
            for _ in 0..2_000 {
                let input = egui::RawInput {
                    focused,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    photos.update(ui.ctx());
                    let idle = photos.reading.is_none();
                    let texture = photos.get(ui.ctx(), &folder, amp);
                    shown = texture.map(|t| t.resolution());
                    files += usize::from(idle && photos.reading.is_some());
                });
                output.textures_delta.clear();
                if photos.reading.is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(photos.reading.is_none(), "{amp}: never read");
            (shown, files)
        };
        let small = Some([20, 10]);
        assert_eq!(show(&mut photos, "Mine.nam", true), (small, 1));
        assert_eq!(show(&mut photos, "Broken.nam", true), (None, 1));
        for amp in ["Other.nam", "", "../Mine.nam"] {
            assert_eq!(show(&mut photos, amp, true), (None, 0), "{amp}");
        }

        // Back to the window: only what is new or changed is read.
        std::fs::write(folder.join("Other.png"), png(8, 8)).unwrap();
        assert_eq!(show(&mut photos, "Other.nam", true), (None, 0));
        show(&mut photos, "Mine.nam", false);
        assert_eq!(show(&mut photos, "Mine.nam", true), (small, 0));
        assert_eq!(show(&mut photos, "Broken.nam", true), (None, 0));
        assert_eq!(show(&mut photos, "Other.nam", true), (Some([8, 8]), 1));
        std::fs::write(folder.join("Mine.png"), png(300, 100)).unwrap();
        show(&mut photos, "Mine.nam", false);
        let changed = Some([300, 100]);
        assert_eq!(show(&mut photos, "Mine.nam", true), (changed, 1));
        std::fs::remove_file(folder.join("Mine.png")).unwrap();
        show(&mut photos, "Mine.nam", false);
        assert_eq!(show(&mut photos, "Mine.nam", true), (None, 0));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
