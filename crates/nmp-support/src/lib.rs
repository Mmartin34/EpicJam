//! # nmp-support
//!
//! Troubleshooting support shared by the client and the server. Nothing here runs on
//! the audio path: logging is never called from audio callbacks or the engine tick.
//!
//! - [`logs`]: log files next to the application's data, rotated at each start and
//!   when they grow, plus the global `tracing` setup (console + file).
//! - [`crash`]: last words of a dying process in the log file (panic with backtrace,
//!   fatal signal / native exception), and the Linux real-time CPU limit guard.
//! - [`system`]: plain-text description of the machine for a report.
//! - [`report`]: troubleshooting archive (ZIP) assembly.

pub mod crash;
pub mod logs;
pub mod report;
pub mod system;
