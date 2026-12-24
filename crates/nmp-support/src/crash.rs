//! Last words of a dying process, written to the log file so the next start (or a
//! troubleshooting archive) tells how it died:
//!
//! - a Rust panic: message, thread and backtrace (then the default handling);
//! - Unix: a fatal signal (SIGSEGV in a native audio library, SIGABRT...), noted with
//!   async-signal-safe `write(2)` before the default action (core dump) runs;
//! - Windows: an unhandled native exception (e.g. an access violation in an ASIO
//!   driver), noted before Windows Error Reporting takes over.
//!
//! Linux real-time CPU limit: audio threads promoted to real-time get an
//! `RLIMIT_RTTIME` budget (a few ms with rtkit). A thread that runs longer without
//! blocking (a slow callback, or a stream teardown freeing memory on the real-time
//! thread, see RustAudio/cpal#1447) gets SIGXCPU, whose default action kills the
//! whole process. That limit only protects the system from runaway threads, which
//! the hard limit (SIGKILL) still does, so SIGXCPU is counted and logged instead.

use std::fs::File;
use std::sync::atomic::{AtomicU64, Ordering};

/// SIGXCPU received (real-time CPU budget exceeded) since the start.
static RT_OVERRUNS: AtomicU64 = AtomicU64::new(0);

/// Installs the panic hook and the native crash handlers. Call once, early.
pub fn install() {
    install_panic_hook();
    platform::install();
}

/// Starts the line naming the library that crashed (Windows), after the crash note.
pub const MODULE_NOTE: &str = "*** in ";

/// Same as [`install`], for a helper process: its crash note goes to `output` (a pipe to
/// the process that started it) instead of the log file.
pub fn install_with_output(output: File) {
    install();
    set_log_file(&output);
    // The handlers keep its raw handle for the life of the process.
    std::mem::forget(output);
}

/// How many times a real-time thread exceeded its CPU budget (Linux SIGXCPU).
pub fn rt_overruns() -> u64 {
    RT_OVERRUNS.load(Ordering::Relaxed)
}

/// File the native crash handlers write to (see `logs::RotatingFile`).
pub(crate) fn set_log_file(file: &File) {
    platform::set_log_file(file);
}

pub(crate) fn forget_log_file() {
    platform::forget_log_file();
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("panic in thread '{name}': {info}\nbacktrace:\n{backtrace}");
        // The process may abort right after: get the message to the disk first.
        crate::logs::flush();
        previous(info);
    }));
}

#[cfg(unix)]
mod platform {
    use super::RT_OVERRUNS;
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::sync::atomic::{AtomicI32, Ordering};

    static LOG_FD: AtomicI32 = AtomicI32::new(-1);

    pub fn set_log_file(file: &File) {
        LOG_FD.store(file.as_raw_fd(), Ordering::Relaxed);
    }

    pub fn forget_log_file() {
        LOG_FD.store(-1, Ordering::Relaxed);
    }

    /// Async-signal-safe: `write(2)` only.
    fn note(msg: &[u8]) {
        let fd = LOG_FD.load(Ordering::Relaxed);
        // SAFETY: plain writes of a valid buffer; a stale fd only fails.
        unsafe {
            if fd >= 0 {
                libc::write(fd, msg.as_ptr().cast(), msg.len());
            }
            libc::write(2, msg.as_ptr().cast(), msg.len());
        }
    }

    extern "C" fn on_fatal(sig: libc::c_int) {
        let msg: &[u8] = match sig {
            libc::SIGSEGV => b"\n*** fatal signal SIGSEGV (invalid memory access or stack overflow): process terminated\n",
            libc::SIGBUS => b"\n*** fatal signal SIGBUS (bus error): process terminated\n",
            libc::SIGILL => b"\n*** fatal signal SIGILL (illegal instruction): process terminated\n",
            libc::SIGFPE => b"\n*** fatal signal SIGFPE (arithmetic error): process terminated\n",
            libc::SIGABRT => b"\n*** fatal signal SIGABRT (abort, e.g. after a panic in a native callback): process terminated\n",
            _ => b"\n*** fatal signal: process terminated\n",
        };
        note(msg);
        // SA_RESETHAND restored the default action: dying (and the core dump) go on.
        // SAFETY: raising a signal is async-signal-safe.
        unsafe {
            libc::raise(sig);
        }
    }

    extern "C" fn on_xcpu(_: libc::c_int) {
        RT_OVERRUNS.fetch_add(1, Ordering::Relaxed);
        note(b"\n*** SIGXCPU: a real-time audio thread exceeded its CPU budget (RLIMIT_RTTIME); ignored instead of killing the process\n");
    }

    pub fn install() {
        let fatal = on_fatal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        let xcpu = on_xcpu as extern "C" fn(libc::c_int) as libc::sighandler_t;
        for sig in [
            libc::SIGSEGV,
            libc::SIGBUS,
            libc::SIGILL,
            libc::SIGFPE,
            libc::SIGABRT,
        ] {
            set(sig, fatal, libc::SA_RESETHAND | libc::SA_ONSTACK);
        }
        // SA_RESTART: the interrupted thread's system calls resume as if nothing happened.
        set(libc::SIGXCPU, xcpu, libc::SA_RESTART);
    }

    fn set(sig: libc::c_int, handler: libc::sighandler_t, flags: libc::c_int) {
        // SAFETY: a zeroed sigaction is valid; the handlers only use async-signal-safe calls.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handler;
            sa.sa_flags = flags;
            libc::sigemptyset(&mut sa.sa_mask);
            if libc::sigaction(sig, &sa, std::ptr::null_mut()) != 0 {
                tracing::debug!(sig, "cannot install the signal handler");
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;
    use std::sync::atomic::{AtomicIsize, Ordering};

    static LOG_HANDLE: AtomicIsize = AtomicIsize::new(0);

    #[repr(C)]
    struct ExceptionRecord {
        code: u32,
        flags: u32,
        record: *mut ExceptionRecord,
        address: *mut c_void,
    }

    #[repr(C)]
    struct ExceptionPointers {
        record: *const ExceptionRecord,
        context: *mut c_void,
    }

    type Filter = unsafe extern "system" fn(*const ExceptionPointers) -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetUnhandledExceptionFilter(filter: Option<Filter>) -> Option<Filter>;
        fn WriteFile(
            file: isize,
            buffer: *const u8,
            len: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn GetModuleHandleExA(flags: u32, address: *const c_void, module: *mut isize) -> i32;
        fn GetModuleFileNameA(module: isize, name: *mut u8, size: u32) -> u32;
    }

    /// The address is in the module looked for, whose reference count stays as it is.
    const FROM_ADDRESS_UNCHANGED: u32 = 0x4 | 0x2;

    /// Let Windows Error Reporting handle the crash as usual.
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    pub fn set_log_file(file: &File) {
        LOG_HANDLE.store(file.as_raw_handle() as isize, Ordering::Relaxed);
    }

    pub fn forget_log_file() {
        LOG_HANDLE.store(0, Ordering::Relaxed);
    }

    /// Writes `value` as 16 hex digits at the end of `out`.
    fn hex(out: &mut [u8], mut value: u64) {
        for b in out.iter_mut().rev() {
            *b = b"0123456789abcdef"[(value & 0xf) as usize];
            value >>= 4;
        }
    }

    fn write(msg: &[u8]) {
        let handle = LOG_HANDLE.load(Ordering::Relaxed);
        if handle != 0 {
            let mut written = 0u32;
            // SAFETY: valid buffer and handle (or a harmless failure if stale).
            unsafe {
                WriteFile(
                    handle,
                    msg.as_ptr(),
                    msg.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                );
            }
        }
    }

    /// Names the library at `address`: which audio driver crashed.
    fn write_module(address: *const c_void) {
        let mut module = 0isize;
        let mut name = [0u8; 512];
        // SAFETY: valid places for the results; an unknown address only fails.
        let len = unsafe {
            if GetModuleHandleExA(FROM_ADDRESS_UNCHANGED, address, &mut module) == 0 {
                return;
            }
            GetModuleFileNameA(module, name.as_mut_ptr(), name.len() as u32)
        };
        write(super::MODULE_NOTE.as_bytes());
        write(&name[..(len as usize).min(name.len())]);
        write(b"\n");
    }

    /// No allocation: the heap may be what is broken.
    unsafe extern "system" fn on_exception(info: *const ExceptionPointers) -> i32 {
        let mut msg = *b"\n*** fatal native exception 0x00000000 at 0x0000000000000000 (audio driver or system library): process terminated\n";
        // SAFETY: Windows passes valid exception pointers to the filter.
        let record = unsafe { info.as_ref().and_then(|p| p.record.as_ref()) };
        if let Some(r) = record {
            hex(&mut msg[30..38], u64::from(r.code));
            hex(&mut msg[44..60], r.address as u64);
        }
        write(&msg);
        if let Some(r) = record {
            write_module(r.address);
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    pub fn install() {
        // SAFETY: installs a process-wide filter that only writes a fixed buffer.
        unsafe {
            SetUnhandledExceptionFilter(Some(on_exception));
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    pub fn install() {}
    pub fn set_log_file(_: &std::fs::File) {}
    pub fn forget_log_file() {}
}
