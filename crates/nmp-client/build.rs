//! Records the build time (UTC) so the client can show which build it is, gives the Windows
//! executable its icon (`nmp-icon`), and lists the languages of the window (`src/lang.rs`).

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    languages();
    nmp_icon::windows::embed(nmp_icon::App::Client);
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil-from-days (Howard Hinnant), avoids a date dependency.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    println!(
        "cargo:rustc-env=NMP_BUILD_TIME={year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rem / 3600,
        rem / 60 % 60
    );
    // No rerun-if-changed: Cargo then reruns this script whenever a file of the
    // package changes, so the time follows every rebuild of the client.
}

/// Every file of `lang` goes in the executable: a new language is a new file. One that cannot
/// be read stops the build and says where, not the client of the musicians.
fn languages() {
    let folder = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("lang");
    let mut files: Vec<_> = std::fs::read_dir(&folder)
        .expect("the folder of the languages")
        .map(|entry| entry.expect("a language file").path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    let mut table = String::from("&[\n");
    for path in files {
        let text = std::fs::read_to_string(&path).expect("a language file");
        if let Err(e) = serde_json::from_str::<std::collections::BTreeMap<String, String>>(&text) {
            panic!("{}: {e}", path.display());
        }
        let code = path.file_stem().unwrap().to_string_lossy();
        table += &format!(
            "({code:?}, include_str!({:?})),\n",
            path.display().to_string()
        );
    }
    table += "]\n";
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("languages.rs");
    std::fs::write(out, table).expect("the list of the languages");
}
