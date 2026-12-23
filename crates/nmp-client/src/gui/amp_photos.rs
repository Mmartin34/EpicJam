//! The musician's own pictures of their amps: an image next to a captured amp, under the same
//! name ("My amp.nam", "My amp.jpg"), takes the place of EpicJam's drawing. It never leaves
//! their computer.

use super::amps;
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

/// Both cases: phones and cameras write "JPG", and some systems tell them apart.
const EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"];
/// A picture out of a phone, not more.
const MAX_FILE_BYTES: u64 = 20_000_000;
const MAX_SIDE: u32 = 10_000;
const MAX_MEMORY: u64 = 256 << 20;
/// Kept in pixels: enough for the largest place it is shown at, on a screen at 300 %.
const KEPT: (u32, u32) = (640, 290);

#[derive(Default)]
pub(super) struct Photos {
    /// By name of the amp; `None`: no picture, or one that cannot be read.
    seen: HashMap<String, Option<TextureHandle>>,
    /// When the last one was read.
    read_at: Option<u64>,
    focused: bool,
}

impl Photos {
    /// Once per frame. Pictures are looked for again when the musician comes back to the
    /// window: perhaps from the folder, where they have just put one.
    pub fn follow_focus(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        if focused && !self.focused {
            self.seen.clear();
        }
        self.focused = focused;
    }

    /// The picture of a captured amp, if there is one.
    pub fn get(&mut self, ctx: &egui::Context, folder: &Path, amp: &str) -> Option<TextureHandle> {
        if let Some(seen) = self.seen.get(amp) {
            return seen.clone();
        }
        let file = find(folder, amp);
        if file.is_some() {
            // One per frame: a folder full of them must not freeze the window.
            let now = ctx.cumulative_pass_nr();
            if self.read_at == Some(now) {
                ctx.request_repaint();
                return None;
            }
            self.read_at = Some(now);
        }
        let photo = file.and_then(|file| match read(&file) {
            Ok(image) => Some(ctx.load_texture(amp, image, TextureOptions::LINEAR)),
            Err(e) => {
                tracing::warn!("picture {}: {e}", file.display());
                None
            }
        });
        self.seen.insert(amp.to_owned(), photo.clone());
        photo
    }
}

fn find(folder: &Path, amp: &str) -> Option<PathBuf> {
    // From the settings file: a name, never a path to somewhere else.
    if Path::new(amp).file_name() != Some(amp.as_ref()) {
        return None;
    }
    let name = |extension| folder.join(format!("{}.{extension}", amps::title(amp)));
    EXTENSIONS.into_iter().map(name).find(|path| path.is_file())
}

fn read(file: &Path) -> Result<ColorImage, String> {
    let failed = |e: std::io::Error| e.to_string();
    if std::fs::metadata(file).map_err(failed)?.len() > MAX_FILE_BYTES {
        return Err("too large".to_owned());
    }
    decode(&std::fs::read(file).map_err(failed)?).map_err(|e| e.to_string())
}

fn decode(bytes: &[u8]) -> image::ImageResult<ColorImage> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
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

    #[test]
    fn a_picture_goes_with_the_amp_of_the_same_name() {
        let folder = std::env::temp_dir().join(format!("epicjam-photo-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Mine.png"), png(20, 10)).unwrap();
        std::fs::write(folder.join("Broken.jpg"), b"no").unwrap();
        let ctx = egui::Context::default();
        let mut photos = Photos::default();
        let mut show = |amp: &str| {
            let mut shown = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                shown = photos.get(ui.ctx(), &folder, amp).map(|t| t.resolution());
            });
            output.textures_delta.clear();
            shown
        };
        assert_eq!(show("Mine.nam"), Some([20, 10]));
        for amp in ["Broken.nam", "Other.nam", "", "../Mine.nam"] {
            assert_eq!(show(amp), None, "{amp}");
        }
        // Added while the client runs: found when coming back to its window.
        std::fs::write(folder.join("Other.png"), png(8, 8)).unwrap();
        assert_eq!(show("Other.nam"), None);
        photos.follow_focus(&ctx);
        assert!(photos.seen.is_empty());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
