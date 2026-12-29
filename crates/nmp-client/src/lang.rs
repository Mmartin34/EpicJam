//! The languages of the window. One file for each in `crates/nmp-client/lang`, all with the
//! same keys: `build.rs` puts every file it finds there in the executable, so a language is
//! added with its file alone, no code. The code only knows the keys:
//!
//! - `t!("header.connect")` is the text itself;
//! - `t!("error.no_address", server = name)` fills the `{server}` of the text;
//! - [`count`] picks `key.one` or `key.other`, by the numbers that the file itself calls
//!   singular (`language.one`).
//!
//! A text that a language does not have is shown in English. Never used on an audio thread.
//! The command line and the logs stay in English: only the window chooses a language.

use nmp_core::instrument::Instrument;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;

/// `(code, content of the file)` of each language, in the order of the codes.
const FILES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/languages.rs"));
/// The language of the command line, and of the texts missing in another one.
const ENGLISH: &str = "en";

static LANGUAGES: LazyLock<Vec<Language>> = LazyLock::new(|| {
    let read = |&(code, json)| Language {
        code,
        // `build.rs` refuses a file that cannot be read.
        texts: serde_json::from_str(json).unwrap_or_default(),
    };
    FILES.iter().map(read).collect()
});

pub struct Language {
    /// Name of its file: `fr`, `pt-BR`.
    pub code: &'static str,
    texts: HashMap<String, String>,
}

impl Language {
    /// Its name in its own language, for the menu.
    pub fn name(&self) -> &str {
        self.texts.get("language.name").map_or(self.code, |n| n)
    }

    /// `n` things are said in the singular.
    fn singular(&self, n: usize) -> bool {
        let numbers = self.texts.get("language.one").map_or("1", |n| n);
        numbers.split(',').any(|one| one.trim().parse() == Ok(n))
    }
}

/// Shorter to read where it is used: `t!("key")`, or `t!("key", name = value)`.
macro_rules! t {
    ($key:literal) => { $crate::lang::text($key) };
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::lang::fill($key, &[$((stringify!($name), &$value as &dyn std::fmt::Display)),+])
    };
}

mod current {
    use super::{position, ENGLISH, LANGUAGES};

    // Tests run side by side in one process: each thread has its own.
    #[cfg(test)]
    thread_local! {
        static INDEX: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }
    #[cfg(not(test))]
    static INDEX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);

    pub fn get() -> usize {
        #[cfg(test)]
        let index = INDEX.get();
        #[cfg(not(test))]
        let index = Some(INDEX.load(std::sync::atomic::Ordering::Relaxed));
        index
            .filter(|&i| i < LANGUAGES.len())
            .unwrap_or_else(|| position(ENGLISH).unwrap_or(0))
    }

    pub fn set(index: usize) {
        #[cfg(test)]
        INDEX.set(Some(index));
        #[cfg(not(test))]
        INDEX.store(index, std::sync::atomic::Ordering::Relaxed);
    }
}

pub fn all() -> &'static [Language] {
    &LANGUAGES
}

/// The language shown.
pub fn current() -> &'static Language {
    &LANGUAGES[current::get()]
}

/// Shows the window in the language `code`; in that of the computer when it is empty or not
/// there anymore, else in English.
pub fn choose(code: &str) {
    let chosen = position(code)
        .or_else(|| system_languages().iter().find_map(|l| position(l)))
        .or_else(|| position(ENGLISH));
    current::set(chosen.unwrap_or(0));
}

/// The language for `wanted`: `de_AT.UTF-8` is read as `de` when there is no `de-AT`.
fn position(wanted: &str) -> Option<usize> {
    let wanted = wanted
        .split(['.', '@'])
        .next()
        .unwrap_or_default()
        .replace('_', "-")
        .to_lowercase();
    let main = |code: &str| code.split('-').next().unwrap_or_default().to_lowercase();
    let find = |same: &dyn Fn(&str) -> bool| LANGUAGES.iter().position(|l| same(l.code));
    find(&|code| code.eq_ignore_ascii_case(&wanted)).or_else(|| find(&|c| main(c) == main(&wanted)))
}

/// Languages of the computer's own menus, the preferred one first.
#[cfg(windows)]
fn system_languages() -> Vec<String> {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let (mut count, mut length) = (0, 0);
    // SAFETY: without a buffer, the call only gives the length it needs.
    let sized = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            std::ptr::null_mut(),
            &mut length,
        )
    };
    if sized == 0 {
        return Vec::new();
    }
    let mut names = vec![0u16; length as usize];
    // SAFETY: `names` has room for `length` characters.
    let read = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            names.as_mut_ptr(),
            &mut length,
        )
    };
    if read == 0 {
        return Vec::new();
    }
    // Each name ends with a NUL, the list with an empty name.
    names
        .split(|&c| c == 0)
        .filter(|name| !name.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

#[cfg(not(windows))]
fn system_languages() -> Vec<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .filter(|value| !value.is_empty())
        .collect()
}

/// Text of `key`: use `t!`. The key itself when no language has it: seen at once, and a test
/// finds it before.
pub fn text(key: &'static str) -> &'static str {
    find(key).unwrap_or(key)
}

fn find(key: &str) -> Option<&'static str> {
    let english = || LANGUAGES.iter().find(|l| l.code == ENGLISH);
    let own = current().texts.get(key);
    own.or_else(|| english()?.texts.get(key))
        .map(String::as_str)
}

pub fn fill(key: &'static str, values: &[(&str, &dyn Display)]) -> String {
    nmp_core::text::fill(text(key), values)
}

/// Text of `key` for `count` things, with its `{count}` and its other `values`.
pub fn count(key: &str, count: usize, values: &[(&str, &dyn Display)]) -> String {
    let form = if current().singular(count) {
        "one"
    } else {
        "other"
    };
    let template = find(&format!("{key}.{form}")).unwrap_or(form);
    let mut all: Vec<(&str, &dyn Display)> = vec![("count", &count)];
    all.extend_from_slice(values);
    nmp_core::text::fill(template, &all)
}

pub fn instrument(instrument: Instrument) -> &'static str {
    let key = match instrument.key() {
        "" => "none",
        key => key,
    };
    find(&format!("instrument.{key}")).unwrap_or(instrument.label())
}

/// Name of a stage of the latency diagnosis.
pub fn stage(stage: &nmp_core::diag::Stage) -> &'static str {
    find(&format!("stage.{}", stage.key)).unwrap_or(stage.name)
}

/// What the latency diagnosis found.
pub fn finding(finding: &nmp_core::diag::Finding) -> String {
    let Some(template) = find(&format!("finding.{}", finding.key)) else {
        return finding.text.clone();
    };
    let values: Vec<(&str, &dyn Display)> = finding
        .values
        .iter()
        .map(|(name, value)| (*name, value as &dyn Display))
        .collect();
    nmp_core::text::fill(template, &values)
}

/// Why the server ended the session (`Packet::Closed`).
pub fn closed_reason(reason: u8) -> &'static str {
    use nmp_core::protocol::*;
    match reason {
        CLOSED_KICKED => t!("closed.kicked"),
        CLOSED_ACCOUNT => t!("closed.account"),
        CLOSED_REPLACED => t!("closed.replaced"),
        CLOSED_SERVER_STOPPED => t!("closed.server_stopped"),
        CLOSED_TIMEOUT => t!("closed.timeout"),
        _ => t!("closed.other"),
    }
}

pub fn cabinet_error(error: nmp_core::cabinet::CabinetError) -> &'static str {
    use nmp_core::cabinet::CabinetError::*;
    match error {
        NotWav => t!("files.not_wav"),
        Format => t!("files.wav_format"),
        Silent => t!("files.silent"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nmp_core::text::places;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    /// Keys built while running: the start of their names.
    const BUILT: [&str; 4] = ["instrument.", "stage.", "finding.", "language."];

    fn english() -> &'static Language {
        &LANGUAGES[position(ENGLISH).unwrap()]
    }

    fn sources(folder: &Path, all: &mut String) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, all);
            } else if path.file_name().unwrap() != "lang.rs" {
                all.push_str(&std::fs::read_to_string(&path).unwrap());
            }
        }
    }

    /// Key of each text of the window, with the names of the values it is given.
    fn used() -> BTreeMap<String, BTreeSet<String>> {
        let mut all = String::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
        // This file reads its own keys.
        // Git may have written it with Windows line endings.
        let own = include_str!("lang.rs").replace("\r\n", "\n");
        let (code, _tests) = own.split_once("#[cfg(test)]\nmod tests").unwrap();
        all.push_str(code);
        let mut used = BTreeMap::new();
        for (start, call) in all.match_indices("t!(") {
            let Some((key, rest)) = all[start + call.len()..]
                .trim_start()
                .strip_prefix('"')
                .and_then(|c| c.split_once('"'))
            else {
                continue;
            };
            // Another macro whose name ends the same way: `format!`, `concat!`.
            let of_a_key = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
            if !key.contains('.') || !key.chars().all(of_a_key) {
                continue;
            }
            used.insert(key.to_owned(), names(rest));
        }
        for call in all.split("lang::count(").skip(1) {
            let key = call.trim_start().trim_start_matches('"');
            let key = key.split('"').next().unwrap();
            for form in ["one", "other"] {
                used.insert(format!("{key}.{form}"), BTreeSet::new());
            }
        }
        used
    }

    /// Names given at the end of `t!("key"`, up to its closing parenthesis.
    fn names(rest: &str) -> BTreeSet<String> {
        let (mut depth, mut quoted, mut part) = (0, false, String::new());
        let mut parts = Vec::new();
        for c in rest.chars() {
            match c {
                '"' => quoted = !quoted,
                '(' | '[' | '{' if !quoted => depth += 1,
                ')' | ']' | '}' if !quoted && depth == 0 => break,
                ')' | ']' | '}' if !quoted => depth -= 1,
                ',' if !quoted && depth == 0 => {
                    parts.push(std::mem::take(&mut part));
                    continue;
                }
                _ => {}
            }
            part.push(c);
        }
        parts.push(part);
        let name = |p: &String| Some(p.split_once('=')?.0.trim().to_owned());
        parts.iter().filter_map(name).collect()
    }

    #[test]
    fn every_text_of_the_code_is_in_the_files_with_its_values() {
        let texts = &english().texts;
        let used = used();
        assert!(used.len() > 400, "{}", used.len());
        let missing: Vec<_> = used.keys().filter(|k| !texts.contains_key(*k)).collect();
        assert!(missing.is_empty(), "not in en.json: {missing:#?}");
        let forgotten: Vec<_> = texts
            .keys()
            .filter(|k| !used.contains_key(*k) && !BUILT.iter().any(|b| k.starts_with(b)))
            .collect();
        assert!(forgotten.is_empty(), "never shown: {forgotten:#?}");
        for (key, given) in used.iter().filter(|(_, given)| !given.is_empty()) {
            let wanted: BTreeSet<String> =
                places(&texts[key]).into_iter().map(Into::into).collect();
            assert_eq!(&wanted, given, "{key}");
        }
    }

    #[test]
    fn every_language_has_every_text() {
        let texts = &english().texts;
        for language in all() {
            let code = language.code;
            let missing: Vec<_> = texts
                .iter()
                .filter(|(k, _)| !language.texts.contains_key(*k))
                .collect();
            assert!(
                missing.is_empty(),
                "{code}.json, to translate: {missing:#?}"
            );
            for (key, text) in &language.texts {
                let english = texts.get(key);
                let english = english.unwrap_or_else(|| panic!("{code}.json: unknown key {key}"));
                assert_eq!(places(text), places(english), "{code}.json: {key}");
                assert!(!text.is_empty(), "{code}.json: {key}");
            }
        }
    }

    #[test]
    fn the_names_known_by_the_core_are_in_the_files() {
        use nmp_core::diag::{ClientDiag, LatencyReport, ServerDiag, NA};
        choose("en");
        for i in Instrument::ALL {
            assert_eq!(self::instrument(i), i.label());
        }
        // Everything goes wrong, then nothing.
        let bad = |low_latency_host, input_us, slow: u32| LatencyReport {
            client: ClientDiag {
                low_latency_host,
                input_us,
                output_us: 10_000,
                lan_rtt_avg_us: slow,
                lan_rtt_max_us: slow,
                rtt_min_us: 150_000,
                rtt_max_us: 250_000,
                up_queue_avg_us: slow,
                up_queue_max_us: slow,
                down_queue_avg_us: slow,
                down_queue_max_us: slow,
                jb_us: slow,
                received: 100,
                lost: 50,
                drift_ppm: nmp_core::diag::ppm_to_wire(400.0),
                ..ClientDiag::default()
            },
            server: ServerDiag {
                lan_rtt_avg_us: slow,
                lan_rtt_max_us: slow,
                jb_us: slow,
                mix_us: 2_000,
                late_ticks: 3,
                received: 100,
                lost: 50,
                drift_ppm: nmp_core::diag::ppm_to_wire(400.0),
                ..ServerDiag::default()
            },
        };
        let mut found = BTreeSet::new();
        let nothing = LatencyReport {
            client: ClientDiag {
                low_latency_host: 1,
                ..ClientDiag::default()
            },
            server: ServerDiag::default(),
        };
        for report in [bad(0, 10_000, 20_000), bad(1, NA, 20_000), nothing] {
            let analysis = report.analyze();
            for s in &analysis.stages {
                assert_eq!(stage(s), s.name);
                assert!(english().texts.contains_key(&format!("stage.{}", s.key)));
            }
            for f in &analysis.findings {
                assert_eq!(finding(f), f.text);
                found.insert(format!("finding.{}", f.key));
            }
        }
        let known = english().texts.keys();
        let known: BTreeSet<String> = known
            .filter(|k| k.starts_with("finding."))
            .cloned()
            .collect();
        assert_eq!(found, known);
    }

    #[test]
    fn the_computer_language_is_found_whatever_its_country() {
        let code = |wanted| position(wanted).map(|i| LANGUAGES[i].code);
        assert_eq!(code("fr"), Some("fr"));
        assert_eq!(code("fr-CA"), Some("fr"));
        assert_eq!(code("FR_be.UTF-8"), Some("fr"));
        assert_eq!(code("en_US.UTF-8"), Some("en"));
        assert_eq!(code("tlh"), None);
        assert_eq!(code("C.UTF-8"), None);
        assert_eq!(code(""), None);
        #[cfg(windows)]
        {
            let system = system_languages();
            println!("languages of this computer: {system:?}");
            assert!(!system.is_empty());
        }
        choose("fr");
        assert_eq!(
            (current().code, t!("header.connect")),
            ("fr", "Se connecter")
        );
        assert!(count("download.offer", 1, &[]).ends_with("1 vrai ampli"));
        assert!(count("download.offer", 2, &[]).ends_with("2 vrais amplis"));
        choose("en");
        assert_eq!(count("download.offer", 0, &[]), "Download 0 real amps");
        assert_eq!(text("no.such.key"), "no.such.key");
    }
}
