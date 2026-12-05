//! Windows console handling for the release build.
//!
//! Release builds use the Windows GUI subsystem (see `main.rs`), so double-clicking
//! the client opens only its window, without an empty console next to it. The CLI
//! subcommands still need text output: when launched with arguments from a terminal,
//! the process attaches to that terminal's console.
//!
//! Note: shells don't wait for GUI-subsystem programs, so in a terminal the prompt can
//! come back before the output. Debug builds keep a normal console.

/// Attaches to the parent terminal's console, if there is one (no-op elsewhere).
pub fn attach_parent_console() {
    #[cfg(windows)]
    {
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        #[link(name = "kernel32")]
        extern "system" {
            fn AttachConsole(process_id: u32) -> i32;
        }
        // SAFETY: plain Win32 call without pointers; failure (no parent console) is
        // harmless and just leaves output going nowhere.
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Shows a fatal error where the user can see it. Without a console (GUI launch from
/// Explorer), stderr is invisible, so Windows gets a message box.
pub fn report_fatal(message: &str) {
    eprintln!("Error: {message}");
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
        }
        const MB_ICONERROR: u32 = 0x10;
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (text, caption) = (wide(message), wide("EpicJam"));
        // SAFETY: both buffers are NUL-terminated UTF-16 and outlive the call.
        unsafe {
            MessageBoxW(0, text.as_ptr(), caption.as_ptr(), MB_ICONERROR);
        }
    }
}
