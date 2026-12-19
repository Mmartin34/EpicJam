//! Plain-text description of the machine and the process, for troubleshooting
//! archives. Best effort: whatever cannot be read is left out.

use nmp_core::archive::DateTime;
use std::fmt::Write as _;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static STARTED: OnceLock<Instant> = OnceLock::new();

/// Records the process start (called by `logs::init`).
pub fn mark_start() {
    STARTED.get_or_init(Instant::now);
}

/// Time since [`mark_start`].
pub fn uptime() -> Duration {
    STARTED.get().map_or(Duration::ZERO, Instant::elapsed)
}

/// Seconds since the Unix epoch.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `key: value` lines: time, OS, CPU, memory, real-time limits.
pub fn describe() -> String {
    let mut s = String::new();
    let _ = writeln!(s, "time: {}", DateTime::from_unix(now_unix()));
    let _ = writeln!(s, "uptime: {} s", uptime().as_secs());
    let _ = writeln!(
        s,
        "os: {} {} ({})",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::consts::FAMILY
    );
    if let Some(v) = os_version() {
        let _ = writeln!(s, "os version: {v}");
    }
    if let Ok(n) = std::thread::available_parallelism() {
        let _ = writeln!(s, "cpus: {n}");
    }
    #[cfg(unix)]
    {
        let _ = writeln!(
            s,
            "real-time CPU budget overruns (SIGXCPU): {}",
            crate::crash::rt_overruns()
        );
    }
    #[cfg(target_os = "linux")]
    linux_details(&mut s);
    s
}

fn os_version() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let pretty = std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                    .map(|v| v.trim_matches('"').to_owned())
            })
            .unwrap_or_default();
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        Some(format!("{pretty}, kernel {}", kernel.trim()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing from the GUI.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("cmd")
            .args(["/C", "ver"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()?;
        Some(format!(
            "macOS {}",
            String::from_utf8_lossy(&out.stdout).trim()
        ))
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    None
}

#[cfg(target_os = "linux")]
fn linux_details(s: &mut String) {
    if let Ok(mem) = std::fs::read_to_string("/proc/meminfo") {
        for l in mem
            .lines()
            .filter(|l| l.starts_with("MemTotal") || l.starts_with("MemAvailable"))
        {
            let _ = writeln!(s, "{}", collapse(l));
        }
    }
    if let Ok(load) = std::fs::read_to_string("/proc/loadavg") {
        let _ = writeln!(s, "load average: {}", load.trim());
    }
    for var in ["XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP"] {
        if let Ok(v) = std::env::var(var) {
            let _ = writeln!(s, "{var}: {v}");
        }
    }
    // Real-time scheduling allowed to this process (rtprio, RLIMIT_RTTIME budget).
    if let Ok(limits) = std::fs::read_to_string("/proc/self/limits") {
        for l in limits
            .lines()
            .filter(|l| l.starts_with("Max realtime") || l.starts_with("Max nice"))
        {
            let _ = writeln!(s, "limit: {}", collapse(l));
        }
    }
}

#[cfg(target_os = "linux")]
fn collapse(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}
