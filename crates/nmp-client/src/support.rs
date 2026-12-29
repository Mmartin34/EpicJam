//! Client side of troubleshooting: where the log files live, and the archive a
//! musician sends when something went wrong (logs, machine, audio setup, session).
//!
//! Log files: `%LOCALAPPDATA%\EpicJam\logs` (Windows), `~/Library/Application
//! Support/EpicJam/logs` (macOS), `$XDG_STATE_HOME/epicjam/logs` or
//! `~/.local/state/epicjam/logs` (Linux). The file gets debug details of the client
//! (driver opening steps...), the console only `info`.

use anyhow::{Context, Result};
use nmp_support::logs::{self, LogTarget, RotatingFile};
use nmp_support::report::{self, Report};
use std::path::{Path, PathBuf};

/// File log level unless `RUST_LOG` says otherwise.
const FILE_FILTER: &str = "info,nmp_client=debug";

/// Per-user folder of the client's own files.
pub fn app_dir() -> PathBuf {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    #[cfg(windows)]
    let dir = env("LOCALAPPDATA").map(|d| d.join("EpicJam"));
    #[cfg(target_os = "macos")]
    let dir = env("HOME").map(|h| h.join("Library/Application Support/EpicJam"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let dir = env("XDG_STATE_HOME")
        .or_else(|| env("HOME").map(|h| h.join(".local/state")))
        .map(|d| d.join("epicjam"));
    dir.unwrap_or_else(|| std::env::temp_dir().join("epicjam"))
}

pub fn log_target() -> LogTarget {
    LogTarget::new(app_dir().join("logs"), "client")
}

/// Crash notes, console + file logging. Returns true when the previous run did not
/// end normally (crash or killed): the GUI then offers a troubleshooting archive.
pub fn init_logging() -> bool {
    nmp_support::crash::install();
    let target = log_target();
    match RotatingFile::open(target.clone()) {
        Ok(file) => {
            let crashed = target.previous_run_crashed();
            logs::init("info", Some((file, FILE_FILTER)));
            tracing::info!(dir = %target.dir().display(), "log files");
            if crashed {
                tracing::warn!("the previous run did not end normally (see client.1.log)");
            }
            crashed
        }
        Err(e) => {
            logs::init("info", None);
            tracing::warn!(dir = %target.dir().display(), "no log file: {e}");
            false
        }
    }
}

/// Where archives are saved by default: the user's Downloads folder if it exists.
pub fn default_report_dir() -> PathBuf {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    home.map(|h| h.join("Downloads"))
        .filter(|d| d.is_dir())
        .unwrap_or_else(|| app_dir().join("reports"))
}

/// Writes a troubleshooting archive: client identity, machine, the given text
/// sections (`name.txt`, content) and the log files. Returns its path.
pub fn write_report(sections: &[(&str, String)], dir: Option<&Path>) -> Result<PathBuf> {
    let mut r = Report::new();
    r.text(
        "client.txt",
        &format!("EpicJam client {}\n", crate::build_info::summary()),
    );
    r.system();
    for (name, text) in sections {
        r.text(name, text);
    }
    r.logs(&log_target());
    let bytes = r.finish()?;
    let dir = dir.map_or_else(default_report_dir, Path::to_path_buf);
    std::fs::create_dir_all(&dir)
        .with_context(|| t!("report.cannot_create", folder = dir.display()))?;
    let path = dir.join(report::file_name("client"));
    std::fs::write(&path, bytes)
        .with_context(|| t!("report.cannot_write", file = path.display()))?;
    tracing::info!(path = %path.display(), "troubleshooting archive written");
    Ok(path)
}

/// Explorer reads its command line in its own way: with spaces in the path, only the path
/// can be quoted. Quoted as a whole, as `Command::arg` does, it opens the Documents folder.
#[cfg(windows)]
fn explorer_select(path: &Path) -> String {
    format!("/select,\"{}\"", path.display())
}

/// Shows `path` in the system's file manager (best effort).
pub fn reveal(path: &Path) {
    #[cfg(windows)]
    let result = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer")
            .raw_arg(explorer_select(path))
            .spawn()
    };
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let result = std::process::Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
    if let Err(e) = result {
        tracing::warn!("cannot open the file manager: {e}");
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn only_the_path_is_quoted_for_explorer() {
        let path = Path::new(r"C:\My files\Put your cabinet files here.txt");
        let expected = r#"/select,"C:\My files\Put your cabinet files here.txt""#;
        assert_eq!(explorer_select(path), expected);
    }
}
