//! Captured amps that EpicJam does not include, because of their licence (GNU GPL v3), and
//! downloads for the musicians who ask for them: straight from where they were published to
//! their own folder. EpicJam never hands them out itself.
//!
//! The files are fetched on a helper thread, one after the other; each must be exactly the
//! one that the ready-made sounds were set with, or it is not kept.

use super::amps::SHELF;
use super::palette::*;
use super::{card_frame, ClientApp};
use crate::captured_amp::MAX_FILE_BYTES;
use eframe::egui::{self, Align, Layout, RichText, Ui};
use nmp_core::audio::SAMPLE_RATE;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

const SOURCE: &str = "https://github.com/pelennor2170/NAM_models";
/// One version of it: what is downloaded cannot change.
const FILES: &str = "https://raw.githubusercontent.com/pelennor2170/NAM_models/\
                     944ca6718581c60cc5365586d2f378d740e181f3/";
const LICENCE: &str = "https://www.gnu.org/licenses/gpl-3.0.html";
/// For one file of 400 kB.
const TIMEOUT: Duration = Duration::from_secs(60);

pub(super) struct OnlineAmp {
    /// As it is saved and shown.
    pub name: &'static str,
    pub author: &'static str,
    /// Its name where it is published.
    original: &'static str,
    sha256: &'static str,
}

macro_rules! amps {
    ($($name:literal by $author:literal, was $original:literal, $sha256:literal;)*) => {
        &[$(OnlineAmp {
            name: $name,
            author: $author,
            original: $original,
            sha256: $sha256,
        }),*]
    };
}

#[rustfmt::skip]
pub(super) static ALL: &[OnlineAmp] = amps![
    "1 Clean - Fender Twin.nam" by "Tim R", was "Tim R Fender TwinVerb Norm Bright.nam",
        "6146d1758ddab94c529dba77f1feda8b804051f0e19117086a58db6b73b2e46b";
    "1 Clean - Magnatone Super 59.nam" by "Tim R", was "Tim R Magnatone Super 59 Mkii Ch1 Norm.nam",
        "b2e96a8e94305ebfa7030b6e48497831e22941ce6365b0eb854d2af03d4104f2";
    "1 Clean - Marshall JCM2000.nam" by "Tim R", was "Tim R JCM2000 Clean.nam",
        "2da65a5507a4ae10b4153fbef01486e2e581820a22ce52bae3b08785d52427a0";
    "2 Edge - Marshall JCM900.nam" by "Tim R", was "Tim R JCM90050WDualVerbChAG8.nam",
        "e2281b8bd7403946b58612581b6d782588c88999c36a6d5193b95da2aa9115c7";
    "2 Edge - Sovtek MIG50.nam" by "Mikhail K", was "Mikhail K Sovtek MIG50.nam",
        "1c2800336a25e31c5a88930e0f093968123f24cae1c54241b4b0b920a6d1574c";
    "2 Edge - Vox AC15 Top Boost.nam" by "Phillipe P", was "Phillipe P VOXAC15-TopBoost.nam",
        "382d0bb88d1b6ee59aa9413ec5a419df857abe8c3b9f7d269221463d9daa6e14";
    "3 Crunch - Friedman Dirty Shirley.nam" by "Sascha S", was "Sascha S DirtyShirleyMini_crunch_G6.nam",
        "57272783023a4a1394ebae25737a6bae12f34db1b4566f4979e276516f722f52";
    "3 Crunch - Magnatone Super 59 pushed.nam" by "Tim R", was "Tim R Magnatone Super 59 Mkii Pushed.nam",
        "a61afae0958384118f2ee53b2337a394d82f001bd7618d3ba09a53c810e70767";
    "3 Crunch - Marshall JCM2000.nam" by "Tim R", was "Tim R JCM2000 Crunch.nam",
        "d687c5829ae246a36d573d705bd296e8c26be48385f2948edf2db67f2ba67e87";
    "4 Rock - Jet City.nam" by "Tim R", was "Tim R Jet City G5.nam",
        "3763bc3dcf7fcd3af55da94cf7c6abbc17ed1b2d3cbb9975e3372b9916b64414";
    "4 Rock - Marshall JCM2000 lead.nam" by "Tim R", was "Tim R JCM2000 L2 G6.nam",
        "335c276ea2c0a0abe217ab6c6a875815ac9b2420b2540862305a3f2af2b31a13";
    "4 Rock - Marshall JVM.nam" by "Phillipe P", was "Phillipe P JVM-OD1-GR-NoDrive-ESR0,015.nam",
        "5ab96bf78fdd0edceef4502b9bfce34220c0f859c6e996793da9887a398189e6";
    "4 Rock - Splawn Pro Mod.nam" by "Tim R", was "Tim R Splawn Pro Mod G10 Gear 2.nam",
        "f4f30624781cda40e329f08432ed082c75964f8712ce3cbc9ff971a68eb23cd2";
    "5 Metal - Mesa Mark IV.nam" by "Roman A", was "Roman A LT_MESA_MARKIV_1.nam",
        "f4c06c5f01f1af7a6243c4fc2a1480bbed9036295735b99e9d20842b7dd23431";
    "5 Metal - Peavey 5150.nam" by "Helga B", was "Helga B 5150 BlockLetter - NoBoost.nam",
        "eb5074a3288d214bc446d526c1e636271aec587b0c64009538be037b62e7ab9e";
    "6 Bass - Tech21 dUg DP3X.nam" by "Jason Z", was "Jason Z Tech21 dUg DP3X bass preamp pedal all dimed no shift.nam",
        "de1ce3a001e198f7dc3260439a386d63a4acf8d33a0f008ba61453b88f629d0d";
];

pub(super) fn find(name: &str) -> Option<&'static OnlineAmp> {
    ALL.iter().find(|amp| amp.name == name)
}

/// Those that are not in `folder`.
pub(super) fn missing(folder: &Path) -> Vec<&'static OnlineAmp> {
    let there = |amp: &&OnlineAmp| !folder.join(amp.name).exists();
    ALL.iter().filter(there).collect()
}

impl OnlineAmp {
    fn url(&self) -> String {
        let mut url = FILES.to_owned();
        for byte in self.original.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.".contains(&byte) {
                url.push(byte as char);
            } else {
                url += &format!("%{byte:02X}");
            }
        }
        url
    }

    fn fetch(&self, agent: &ureq::Agent) -> Result<Vec<u8>, String> {
        let failed = |e: ureq::Error| format!("cannot download it ({e})");
        let mut answer = agent.get(self.url()).call().map_err(failed)?;
        let body = answer.body_mut().with_config().limit(MAX_FILE_BYTES);
        body.read_to_vec().map_err(failed)
    }

    /// Puts the file in `folder`, whole or not at all, never over one already there.
    fn save(&self, folder: &Path, bytes: &[u8]) -> Result<(), String> {
        let sha256 = nmp_core::fingerprint::sha256(bytes);
        let sha256: String = sha256.iter().map(|b| format!("{b:02x}")).collect();
        if sha256 != self.sha256 {
            return Err("not the expected file".to_owned());
        }
        let target = folder.join(self.name);
        if target.exists() {
            return Ok(());
        }
        // Not listed under this name.
        let part = folder.join(format!("{}.part", self.name));
        let done = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &target));
        done.map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("cannot save it ({e})")
        })
    }
}

fn agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig};
    // Deprecated for not being ready for quantum computers: public files need no secrecy, and
    // the other provider needs a C toolchain.
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(crypto))
        // Like a browser: many antivirus programs sign the traffic they inspect themselves.
        .root_certs(RootCerts::PlatformVerifier);
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(TIMEOUT))
        .tls_config(tls.build());
    config.build().into()
}

/// Fetches `amps` into `folder`, saying each time how many are there. Stops at the first
/// problem: the next try only asks for the others.
fn download(
    folder: &Path,
    amps: &[&OnlineAmp],
    fetch: impl Fn(&OnlineAmp) -> Result<Vec<u8>, String>,
    progress: impl Fn(usize),
) -> Result<(), String> {
    // With who made them and their licence.
    (SHELF.prepare(folder)).map_err(|e| format!("{}: {e}", folder.display()))?;
    for (i, amp) in amps.iter().enumerate() {
        let saved = fetch(amp).and_then(|bytes| amp.save(folder, &bytes));
        saved.map_err(|e| format!("{}: {e}", amp.name))?;
        progress(i + 1);
    }
    Ok(())
}

enum News {
    Saved(usize),
    Ended(Result<(), String>),
}

#[derive(Default)]
enum State {
    #[default]
    Asking,
    Running {
        saved: usize,
        total: usize,
        news: Receiver<News>,
    },
    Ended(Result<(), String>),
}

/// The download, and its dialog.
#[derive(Default)]
pub(super) struct Download {
    open: bool,
    state: State,
}

impl ClientApp {
    pub(super) fn open_download(&mut self) {
        self.download.open = true;
        if !matches!(self.download.state, State::Running { .. }) {
            self.download.state = State::Asking;
        }
    }

    /// Whether there is something to download, or it is on its way.
    pub(super) fn offers_download(&self) -> bool {
        matches!(self.download.state, State::Running { .. })
            || !missing(&self.amps.folder()).is_empty()
    }

    /// The offer, in sight under the effects: nobody would look for it in a menu.
    pub(super) fn download_offer(&mut self, ui: &mut Ui, rect: egui::Rect) {
        ui.painter().rect(
            rect,
            egui::CornerRadius::same(10),
            CARD_2,
            egui::Stroke::new(1.0, ACCENT),
            egui::StrokeKind::Inside,
        );
        let inner = rect.shrink2(egui::vec2(12.0, 4.0));
        let builder = egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::right_to_left(Align::Center));
        let mut line = ui.new_child(builder);
        let button = match &self.download.state {
            State::Running { saved, total, .. } => format!("Downloading: {saved} of {total}"),
            _ => format!("Download {} real amps", missing(&self.amps.folder()).len()),
        };
        let button = egui::Button::new(RichText::new(button).strong().color(BG)).fill(ACCENT);
        if line.add(button).clicked() {
            self.open_download();
        }
        line.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let text = RichText::new("Play your sounds through real amps, for free.");
            ui.add(egui::Label::new(text.size(13.0).color(FG)).truncate());
        });
        #[cfg(test)]
        super::fit_tests::note_overflow(inner, line.min_rect());
    }

    fn start_download(&mut self, ctx: &egui::Context) {
        let folder = self.amps.folder();
        let amps = missing(&folder);
        let (tx, news) = mpsc::channel();
        self.download.state = State::Running {
            saved: 0,
            total: amps.len(),
            news,
        };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let agent = agent();
            // The window may be closed: nobody listens any more.
            let say = |news| {
                let _ = tx.send(news);
                ctx.request_repaint();
            };
            let fetch = |amp: &OnlineAmp| amp.fetch(&agent);
            let result = download(&folder, &amps, fetch, |n| say(News::Saved(n)));
            if let Err(e) = &result {
                tracing::warn!("download of captured amps: {e}");
            }
            say(News::Ended(result));
        });
    }

    /// `true` when it has just ended.
    fn poll_download(&mut self) -> bool {
        let State::Running { saved, news, .. } = &mut self.download.state else {
            return false;
        };
        let result = loop {
            match news.try_recv() {
                Ok(News::Saved(n)) => *saved = n,
                Ok(News::Ended(result)) => break result,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => break Err("interrupted".to_owned()),
            }
        };
        self.download.state = State::Ended(result);
        // Even if some are missing: those that came are used.
        self.retry_amps();
        self.upgrade_ready_made();
        true
    }

    /// Follows the download, and shows its dialog over the page if it is open.
    pub(super) fn show_download(&mut self, ctx: &egui::Context) {
        if self.poll_download() {
            // The amps that came are sent to the audio callback at the next redraw.
            ctx.request_repaint();
        }
        if !self.download.open {
            return;
        }
        let mut start = false;
        let modal = egui::Modal::new(egui::Id::unique("download-amps"))
            .frame(card_frame())
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(RichText::new("Download captured amps").size(15.0).color(FG));
                ui.add_space(4.0);
                let count = missing(&self.amps.folder()).len();
                about(ui, count);
                ui.add_space(8.0);
                let (action, close) = match &self.download.state {
                    State::Asking => (Some("Download"), "Cancel"),
                    State::Running { saved, total, .. } => {
                        let part = *saved as f32 / (*total).max(1) as f32;
                        let text = format!("{saved} of {total}");
                        ui.add(egui::ProgressBar::new(part).text(text));
                        (None, "Hide")
                    }
                    State::Ended(Ok(())) => {
                        let rate = self.controls.input_rate();
                        let text = if rate.is_none_or(|r| r == SAMPLE_RATE) {
                            "Done. Your ready-made sounds now play their real amps."
                        } else {
                            "Done. To hear them, set your interface to 48 kHz, then choose your \
                             ready-made sound again."
                        };
                        ui.label(RichText::new(text).color(OK));
                        (None, "Close")
                    }
                    State::Ended(Err(e)) => {
                        ui.label(RichText::new(e).color(WARN));
                        (Some("Try again"), "Close")
                    }
                };
                ui.add_space(6.0);
                let right = Layout::right_to_left(Align::Min);
                ui.with_layout(right, |ui| {
                    if let Some(action) = action {
                        let text = RichText::new(action).color(BG);
                        start = ui.add(egui::Button::new(text).fill(ACCENT)).clicked();
                    }
                    ui.button(close).clicked()
                })
                .inner
            });
        self.download.open = !modal.inner && !modal.should_close();
        if start {
            self.start_download(ctx);
        }
    }
}

/// What they are, whose they are, and where they come from.
fn about(ui: &mut Ui, count: usize) {
    let muted = |text: String| RichText::new(text).size(12.5).color(MUTED);
    if count > 0 {
        let megabytes = (count as f32 * 0.42).max(1.0);
        ui.label(muted(format!(
            "{count} real amps for guitar and bass, about {megabytes:.0} MB. The ready-made sounds \
             were set for some of them, and use the built-in amp without them."
        )));
    }
    ui.add_space(4.0);
    let mut authors: Vec<&str> = ALL.iter().map(|amp| amp.author).collect();
    authors.sort_unstable();
    authors.dedup();
    ui.label(muted(format!(
        "They are not part of EpicJam. They were made by {}, and are published under the GNU \
         General Public License, version 3. They go straight from the site below to your \
         computer.",
        authors.join(", ")
    )));
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.hyperlink_to(RichText::new("Where they come from").size(12.5), SOURCE);
        ui.hyperlink_to(RichText::new("Their licence").size(12.5), LICENCE);
    });
}

#[cfg(test)]
mod tests {
    use super::super::sounds::tests::draw;
    use super::super::{included_amps, Settings, View};
    use super::*;
    use crate::captured_amp::AmpFile;

    fn folder(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("epicjam-{name}-{}", std::process::id()))
    }

    #[test]
    fn they_are_credited_and_have_their_address() {
        let credits = included_amps::CREDITS.replace("\r\n", "\n");
        for amp in ALL {
            let line = format!("{}\n    is \"{}\"", amp.name, amp.original);
            assert!(credits.contains(&line), "{}", amp.name);
            assert!(amp.original.starts_with(amp.author) && amp.sha256.len() == 64);
            assert!(SHELF.takes(Path::new(amp.name)));
            assert!(included_amps::find(amp.name).is_none());
        }
        assert!(credits.contains(SOURCE) && credits.contains(LICENCE));
        let jvm = find("4 Rock - Marshall JVM.nam").unwrap().url();
        assert!(jvm.starts_with("https://") && !jvm.contains(' '));
        assert!(jvm.ends_with("/Phillipe%20P%20JVM-OD1-GR-NoDrive-ESR0%2C015.nam"));
    }

    #[test]
    fn only_the_expected_files_are_kept_and_the_next_try_goes_on() {
        // SHA-256 of "abc".
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let amp = |name| OnlineAmp {
            name,
            author: "",
            original: name,
            sha256: ABC,
        };
        let (a, b, c) = (amp("a.nam"), amp("b.nam"), amp("c.nam"));
        let folder = folder("download");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.nam"), "the musician's own").unwrap();
        let fetch = |amp: &OnlineAmp| match amp.name {
            "c.nam" => Ok(b"something else".to_vec()),
            _ => Ok(b"abc".to_vec()),
        };
        let saved = std::cell::Cell::new(0);
        let e = download(&folder, &[&a, &b, &c], fetch, |n| saved.set(n)).unwrap_err();
        assert!(e.contains("c.nam") && saved.get() == 2, "{e}");
        assert_eq!(SHELF.list(&folder), ["a.nam", "b.nam"]);
        assert_eq!(SHELF.read(&folder, "a.nam").unwrap(), b"the musician's own");
        assert!(folder.join("Credits of the captured amps.txt").exists());
        let offline = |_: &OnlineAmp| Err("offline".to_owned());
        assert!(download(&folder, &[&c], offline, |_| ()).is_err());
        assert_eq!(
            std::fs::read_dir(&folder).unwrap().count(),
            4,
            "no leftovers"
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn it_is_asked_for_from_the_menu_until_they_are_all_there() {
        let folder = folder("offer");
        std::fs::create_dir_all(&folder).unwrap();
        let mut settings = Settings::default();
        settings.instruments[0] = "electric-guitar".into();
        let mut app = ClientApp::with_settings(settings, false);
        app.amps.folder = Some(folder.clone());
        app.view = View::Effects;
        app.effects_mut(0).0.drive.channel = nmp_core::effects::AmpChannel::Crunch;
        let ctx = egui::Context::default();
        super::super::apply_style(&ctx);
        crate::instrument_pictures::install(&ctx);
        draw(&mut app, &ctx, Some("Crunch"));
        let offer = format!("Download {} more amps…", ALL.len());
        draw(&mut app, &ctx, Some(&offer));
        assert!(app.download.open && matches!(app.download.state, State::Asking));
        // Nothing starts before the musician says so.
        draw(&mut app, &ctx, Some("Cancel"));
        assert!(!app.download.open && missing(&folder).len() == ALL.len());
        // The same, in sight under the effects of a guitar or bass.
        let in_sight = format!("Download {} real amps", ALL.len());
        draw(&mut app, &ctx, Some(&in_sight));
        assert!(app.download.open);
        draw(&mut app, &ctx, Some("Cancel"));

        // As if it had run meanwhile.
        app.set_amp(0, ALL[0].name.into());
        app.send_effects();
        assert!(app.amp_warning(0).unwrap().contains("Amp card"));
        let (tx, news) = mpsc::channel();
        app.download.state = State::Running {
            saved: 0,
            total: ALL.len(),
            news,
        };
        app.open_download();
        draw(&mut app, &ctx, Some("Hide"));
        // It can be found again.
        let running = format!("Downloading: 0 of {}", ALL.len());
        draw(&mut app, &ctx, Some(&running));
        draw(&mut app, &ctx, Some("Hide"));
        for amp in ALL {
            let file = crate::captured_amp::tests::standard_file();
            std::fs::write(folder.join(amp.name), file).unwrap();
        }
        tx.send(News::Saved(ALL.len())).unwrap();
        tx.send(News::Ended(Ok(()))).unwrap();
        draw(&mut app, &ctx, None);
        assert!(matches!(app.download.state, State::Ended(Ok(()))));
        // The amp that was waiting for its file is played.
        app.send_effects();
        assert_eq!(app.amp_warning(0), None);
        assert!(missing(&folder).is_empty() && !app.offers_download());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// The real thing: `cargo test -p nmp-client -- --ignored real_download`.
    #[test]
    #[ignore = "needs the Internet"]
    fn real_download() {
        let folder = folder("real-download");
        let mut app = ClientApp::with_settings(Settings::default(), false);
        app.amps.folder = Some(folder.clone());
        let ctx = egui::Context::default();
        app.start_download(&ctx);
        let start = std::time::Instant::now();
        while matches!(app.download.state, State::Running { .. }) {
            assert!(start.elapsed() < 2 * TIMEOUT);
            std::thread::sleep(Duration::from_millis(20));
            app.poll_download();
        }
        println!("{:?}", start.elapsed());
        if let State::Ended(result) = &app.download.state {
            assert_eq!(*result, Ok(()));
        }
        for amp in ALL {
            let bytes = SHELF.read(&folder, amp.name).unwrap();
            let file = AmpFile::from_bytes(&bytes).unwrap_or_else(|e| panic!("{}: {e}", amp.name));
            assert_eq!(file.rate, nmp_core::audio::SAMPLE_RATE, "{}", amp.name);
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
