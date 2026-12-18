//! Log files, so that a crash or a transient glitch can be investigated afterwards.
//!
//! `<prefix>.log` is the current run. At each start, and when it exceeds
//! [`MAX_FILE_BYTES`], files shift to `<prefix>.1.log` ... `<prefix>.<KEEP>.log` and
//! the oldest is deleted: disk use stays bounded, and after a crash the previous
//! run's log is `<prefix>.1.log`. A run that ends normally writes [`mark_clean_exit`]'s
//! marker last, which tells the next start whether the previous one crashed.
//!
//! Writing never blocks the thread that logs: the real-time audio engine logs a few
//! events (a musician joins or leaves), and a file write can take milliseconds
//! (antivirus scan, disk cache flush), enough to miss its tick. Each line goes
//! through a bounded queue to a writer thread (console and file each have one); a
//! full queue drops the line and counts it. [`flush`] waits for the queue to drain:
//! the panic hook and [`mark_clean_exit`] call it, so the last lines before a crash
//! or an exit reach the disk.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::prelude::*;
use tracing_subscriber::{fmt, EnvFilter};

/// Lines waiting for a writer thread before new ones are dropped.
const QUEUE_LINES: usize = 4096;
/// Longest wait of [`flush`].
const FLUSH_TIMEOUT: Duration = Duration::from_millis(500);

/// Previous files kept besides the current one.
pub const KEEP: usize = 5;
/// Size at which the current file is rotated.
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const CLEAN_EXIT: &str = "--- clean exit ---";
/// Target of the marker: always in the file whatever `RUST_LOG` says, never on the
/// console (it means nothing to a user).
const EXIT_TARGET: &str = "nmp_support::exit";
/// End of the previous log searched for the clean-exit marker.
const MARKER_TAIL: u64 = 16 * 1024;

/// Where the log files of one program live: `<dir>/<prefix>[.<n>].log`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogTarget {
    dir: PathBuf,
    prefix: String,
}

impl LogTarget {
    pub fn new(dir: impl Into<PathBuf>, prefix: &str) -> Self {
        Self {
            dir: dir.into(),
            prefix: prefix.to_owned(),
        }
    }

    /// From the path of the current file, e.g. `data/logs/server.log`.
    pub fn from_path(path: &Path) -> Self {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let prefix = path.file_stem().and_then(|s| s.to_str()).unwrap_or("log");
        Self::new(dir, prefix)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// File `index`: 0 is the current one.
    pub fn path(&self, index: usize) -> PathBuf {
        match index {
            0 => self.dir.join(format!("{}.log", self.prefix)),
            n => self.dir.join(format!("{}.{n}.log", self.prefix)),
        }
    }

    /// Existing log files, current first.
    pub fn files(&self) -> Vec<PathBuf> {
        (0..=KEEP)
            .map(|i| self.path(i))
            .filter(|p| p.is_file())
            .collect()
    }

    /// The previous run's log exists and does not end with the clean-exit marker
    /// (crash, or process killed). Meaningful right after [`RotatingFile::open`].
    pub fn previous_run_crashed(&self) -> bool {
        let Ok(mut f) = File::open(self.path(1)) else {
            return false;
        };
        let len = f.metadata().map_or(0, |m| m.len());
        let mut tail = Vec::new();
        if f.seek(SeekFrom::Start(len.saturating_sub(MARKER_TAIL)))
            .and_then(|_| f.read_to_end(&mut tail))
            .is_err()
        {
            return false;
        }
        !String::from_utf8_lossy(&tail).contains(CLEAN_EXIT)
    }

    /// Shifts `<n>` to `<n+1>` (the oldest is deleted). Best effort: a file still
    /// open by another instance simply stays.
    fn shift(&self) {
        let _ = std::fs::remove_file(self.path(KEEP));
        for i in (0..KEEP).rev() {
            let from = self.path(i);
            if from.exists() {
                let _ = std::fs::rename(&from, self.path(i + 1));
            }
        }
    }
}

/// The current log file, rotated when it grows past [`MAX_FILE_BYTES`].
pub struct RotatingFile {
    target: LogTarget,
    file: Option<File>,
    written: u64,
}

impl RotatingFile {
    /// Creates the folder, rotates the previous files and starts a new one.
    pub fn open(target: LogTarget) -> io::Result<Self> {
        std::fs::create_dir_all(target.dir())?;
        target.shift();
        let file = File::create(target.path(0))?;
        crate::crash::set_log_file(&file);
        Ok(Self {
            target,
            file: Some(file),
            written: 0,
        })
    }

    pub fn target(&self) -> &LogTarget {
        &self.target
    }

    fn rotate(&mut self) {
        crate::crash::forget_log_file();
        self.file = None;
        self.target.shift();
        self.file = File::create(self.target.path(0)).ok();
        if let Some(f) = &self.file {
            crate::crash::set_log_file(f);
        }
        self.written = 0;
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written > 0 && self.written + buf.len() as u64 > MAX_FILE_BYTES {
            self.rotate();
        }
        match &mut self.file {
            Some(f) => {
                let n = f.write(buf)?;
                self.written += n as u64;
                Ok(n)
            }
            // Could not reopen after a rotation: drop the line rather than fail the caller.
            None => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}

enum Msg {
    Line(Vec<u8>),
    Flush(SyncSender<()>),
}

/// Senders of the writer threads, for [`flush`].
static PIPES: Mutex<Vec<SyncSender<Msg>>> = Mutex::new(Vec::new());

/// `MakeWriter` of a writer thread: each log event is formatted into its own buffer,
/// queued when the event is complete.
#[derive(Clone)]
struct NonBlocking {
    tx: SyncSender<Msg>,
    dropped: Arc<AtomicU64>,
}

impl NonBlocking {
    /// Starts the thread writing to `out`.
    fn spawn(name: &str, mut out: impl Write + Send + 'static) -> Self {
        let (tx, rx): (SyncSender<Msg>, Receiver<Msg>) = mpsc::sync_channel(QUEUE_LINES);
        let dropped = Arc::new(AtomicU64::new(0));
        let lost = dropped.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("log-{name}"))
            .spawn(move || {
                let mut reported = 0;
                for msg in rx {
                    match msg {
                        Msg::Line(line) => {
                            let n = lost.load(Ordering::Relaxed);
                            if n != reported {
                                let _ = writeln!(
                                    out,
                                    "[{} log lines dropped: queue full]",
                                    n - reported
                                );
                                reported = n;
                            }
                            let _ = out.write_all(&line);
                        }
                        Msg::Flush(done) => {
                            let _ = out.flush();
                            let _ = done.send(());
                        }
                    }
                }
            });
        if spawned.is_ok() {
            PIPES
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(tx.clone());
        }
        Self { tx, dropped }
    }
}

impl<'a> MakeWriter<'a> for NonBlocking {
    type Writer = QueuedLine;

    fn make_writer(&'a self) -> QueuedLine {
        QueuedLine {
            line: Vec::new(),
            pipe: self.clone(),
        }
    }
}

/// One log event; queued (never written) when dropped.
struct QueuedLine {
    line: Vec<u8>,
    pipe: NonBlocking,
}

impl Write for QueuedLine {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.line.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for QueuedLine {
    fn drop(&mut self) {
        if self.line.is_empty() {
            return;
        }
        let line = std::mem::take(&mut self.line);
        if self.pipe.tx.try_send(Msg::Line(line)).is_err() {
            self.pipe.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Waits (up to half a second) until every line logged so far is written.
pub fn flush() {
    let pipes = PIPES.lock().map(|p| p.clone()).unwrap_or_default();
    for tx in pipes {
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if tx.send(Msg::Flush(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(FLUSH_TIMEOUT);
        }
    }
}

/// Installs the global `tracing` subscriber: the console with `RUST_LOG` (else
/// `console_default`), and the log file, if any, with `RUST_LOG` (else its own,
/// usually more detailed, default). Both are written by their own thread.
pub fn init(console_default: &str, file: Option<(RotatingFile, &str)>) {
    crate::system::mark_start();
    let filter = |default: &str, exit: &str| {
        EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new(default))
            .add_directive(
                format!("{EXIT_TARGET}={exit}")
                    .parse()
                    .expect("valid directive"),
            )
    };
    let console = fmt::layer()
        .with_writer(NonBlocking::spawn("console", io::stdout()))
        .with_filter(filter(console_default, "off"));
    let file = file.map(|(f, default)| {
        fmt::layer()
            .with_ansi(false)
            .with_writer(NonBlocking::spawn("file", f))
            .with_filter(filter(default, "info"))
    });
    tracing_subscriber::registry()
        .with(console)
        .with(file)
        .init();
}

/// Last line of a run that ends normally (see [`LogTarget::previous_run_crashed`]).
pub fn mark_clean_exit() {
    tracing::info!(target: EXIT_TARGET, "{CLEAN_EXIT}");
    flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nmp-support-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn each_start_rotates_and_keeps_a_bounded_history() {
        let dir = temp_dir("rotate");
        let target = LogTarget::new(&dir, "client");
        for run in 0..KEEP + 3 {
            let mut f = RotatingFile::open(target.clone()).unwrap();
            writeln!(f, "run {run}").unwrap();
        }
        assert_eq!(target.files().len(), KEEP + 1);
        let current = std::fs::read_to_string(target.path(0)).unwrap();
        let previous = std::fs::read_to_string(target.path(1)).unwrap();
        assert_eq!((current.trim(), previous.trim()), ("run 7", "run 6"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_previous_run_without_the_marker_crashed() {
        let dir = temp_dir("crash");
        let target = LogTarget::new(&dir, "client");
        let mut f = RotatingFile::open(target.clone()).unwrap();
        writeln!(f, "started").unwrap();
        drop(f);
        drop(RotatingFile::open(target.clone()).unwrap());
        assert!(target.previous_run_crashed());

        let mut f = RotatingFile::open(target.clone()).unwrap();
        writeln!(f, "started\n{CLEAN_EXIT}").unwrap();
        drop(f);
        drop(RotatingFile::open(target.clone()).unwrap());
        assert!(!target.previous_run_crashed());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn queued_lines_are_written_in_order_by_the_flush() {
        let out = Shared::default();
        let pipe = NonBlocking::spawn("test", out.clone());
        for i in 0..100 {
            writeln!(pipe.make_writer(), "line {i}").unwrap();
        }
        flush();
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            (lines.len(), lines[0], lines[99]),
            (100, "line 0", "line 99")
        );
    }

    #[test]
    fn target_from_a_file_path() {
        let t = LogTarget::from_path(Path::new("data/logs/server.log"));
        assert_eq!(t.path(2), Path::new("data/logs").join("server.2.log"));
        assert_eq!(
            LogTarget::from_path(Path::new("x.log")).dir(),
            Path::new(".")
        );
    }
}
