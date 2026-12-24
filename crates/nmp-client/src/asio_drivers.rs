//! Looks for the ASIO drivers in another process.
//!
//! Listing ASIO devices means loading every installed driver, one after the other: code
//! of the sound card makers, running inside our process. One that crashes (seen: Realtek
//! ASIO dividing by zero while the audio interface was switched off) took the client down
//! at each start, before its window could even offer another device. So a second copy of
//! this executable makes the walk and prints what it finds: only that copy dies.
//!
//! Nothing here runs while playing: devices are listed when the window opens or on
//! request, and the chosen driver is tried once before each connection
//! (`audio::check_driver`). The client then walks the list to that driver and no further:
//! exactly what the copy just survived.

use crate::audio::{DeviceInfo, DeviceList};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Mutex;
use std::time::Duration;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Diagnostics::Debug::{
    SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    RRF_RT_REG_SZ,
};

/// First argument of the copy (internal: not a subcommand), then the driver to stop at.
pub const CHILD_ARG: &str = "--list-asio-drivers";
/// Drivers may print too: only our lines start with this.
const PREFIX: &str = "epicjam-asio:";
const END: &str = "end";
/// A driver that says nothing for this long is given up (some open a dialog box).
const SILENCE: Duration = Duration::from_secs(10);
/// The copy never outlives this, even if the client that waits for it is closed.
const CHILD_LIFE: Duration = Duration::from_secs(60);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// One driver, as printed by the copy.
#[derive(Debug, Serialize, Deserialize)]
struct Found {
    input: Option<DeviceInfo>,
    output: Option<DeviceInfo>,
}

/// An installed driver, whether its device is there or not.
#[derive(Debug, Clone, PartialEq)]
struct Installed {
    /// As cpal gives it (`sdk_name`).
    name: String,
    /// File name of its library, in lower case.
    dll: String,
}

/// Devices of the ASIO drivers that answer, up to the driver named `until` (all if
/// `None`). A driver that crashes or hangs ends the list: `DeviceList::problem` says so.
pub fn list(until: Option<&str>) -> Result<DeviceList> {
    // One copy at a time: many drivers cannot be opened twice.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(CHILD_ARG).args(until);
    let list = run(command, SILENCE, &installed())?;
    if let Some(problem) = &list.problem {
        tracing::warn!("{problem}");
    }
    Ok(list)
}

/// True if `name` is an installed ASIO driver, even with its device switched off.
pub fn is_installed(name: &str) -> bool {
    installed().iter().any(|d| d.name == name)
}

/// Kills the copy if we stop listening to it.
struct Reaper(Child);

impl Drop for Reaper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(mut command: Command, silence: Duration, installed: &[Installed]) -> Result<DeviceList> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("cannot look for the ASIO drivers")?;
    let mut child = Reaper(child);
    let out = child.0.stdout.take().context("no output to read")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // Bytes, not `lines()`: what a driver prints may not be UTF-8.
        for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
            if tx
                .send(String::from_utf8_lossy(&line).into_owned())
                .is_err()
            {
                return;
            }
        }
    });
    let mut list = DeviceList::default();
    let mut culprit = None;
    loop {
        match rx.recv_timeout(silence) {
            Ok(line) => {
                let line = line.trim();
                if let Some(path) = line.strip_prefix(nmp_support::crash::MODULE_NOTE) {
                    culprit = Some(path.to_owned());
                } else if let Some(text) = line.strip_prefix(PREFIX) {
                    if text == END {
                        return Ok(list);
                    }
                    let found: Found = serde_json::from_str(text)?;
                    list.inputs.extend(found.input);
                    list.outputs.extend(found.output);
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                list.problem = Some(
                    "An ASIO driver does not answer: it was left out, with those after it.".into(),
                );
                return Ok(list);
            }
            Err(RecvTimeoutError::Disconnected) => {
                let status = child.0.wait()?;
                tracing::debug!(%status, ?culprit, "the search for ASIO drivers ended early");
                list.problem = Some(crash_message(culprit.as_deref(), installed));
                return Ok(list);
            }
        }
    }
}

/// Names the driver whose library crashed, and those that could not be looked at.
fn crash_message(library: Option<&str>, installed: &[Installed]) -> String {
    let Some(library) = library.map(file_name) else {
        return "An ASIO driver crashed: it was left out, with those after it.".into();
    };
    // The crash may be in a system library called by the driver.
    let Some(i) = installed.iter().position(|d| d.dll == library) else {
        return format!(
            "An ASIO driver crashed (in {library}): it was left out, with those after it."
        );
    };
    let mut text = format!(
        "The ASIO driver \"{}\" crashed: it was left out.",
        installed[i].name
    );
    let after: Vec<&str> = installed[i + 1..].iter().map(|d| d.name.as_str()).collect();
    if !after.is_empty() {
        // cpal walks the drivers in order: those can only be reached through it.
        text += &format!(
            " Not reachable because of it: {}. Uninstalling it helps.",
            after.join(", ")
        );
    }
    text
}

fn file_name(path: &str) -> String {
    let name = path.trim_matches('"').rsplit(['\\', '/']).next();
    name.unwrap_or_default().to_lowercase()
}

/// The copy's whole life: prints each driver as soon as it answered.
pub fn child(until: Option<&str>) -> Result<()> {
    // Its crash is expected: no Windows error report nor dialog box.
    // SAFETY: plain Win32 call without pointers.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }
    // The crash note goes to the client that reads us, not to the log file.
    let out = std::io::stdout().as_handle().try_clone_to_owned()?;
    nmp_support::crash::install_with_output(out.into());
    std::thread::spawn(|| {
        std::thread::sleep(CHILD_LIFE);
        std::process::exit(1);
    });
    crate::audio::walk_asio(until, |input, output| {
        say(&serde_json::to_string(&Found { input, output })?)
    })?;
    // Only now: the last driver was unloaded too.
    say(END)
}

fn say(text: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{PREFIX}{text}")?;
    out.flush()?;
    Ok(())
}

/// Installed ASIO drivers in the order they are walked (the registry's, as in the
/// Steinberg SDK). Loads none of them.
fn installed() -> Vec<Installed> {
    let read = || -> Result<Vec<Installed>> {
        let key = Key::open("SOFTWARE\\ASIO")?;
        let drivers = (0..).map_while(|i| key.child(i)).map(|child| {
            let path = format!("SOFTWARE\\ASIO\\{child}");
            // Shown name, as in the SDK: the description if there is one.
            let name = sdk_name(&text_value(&path, "Description").unwrap_or(child));
            let dll = text_value(&path, "CLSID")
                .and_then(|id| {
                    text_value(
                        &format!("SOFTWARE\\Classes\\CLSID\\{id}\\InprocServer32"),
                        "",
                    )
                })
                .map(|p| file_name(&p))
                .unwrap_or_default();
            Installed { name, dll }
        });
        Ok(drivers.collect())
    };
    // No such key: no driver installed.
    read().unwrap_or_default()
}

/// The name as cpal gives it, to compare with the devices: the Steinberg SDK cuts it to
/// fit 32 bytes with the final zero, and its other than ASCII characters (one byte each
/// in the Western code pages) are not valid UTF-8.
fn sdk_name(full: &str) -> String {
    const MAX: usize = 31;
    const DOTS: &str = "...";
    let mut name: Vec<char> = full
        .chars()
        .map(|c| {
            if c.is_ascii() {
                c
            } else {
                char::REPLACEMENT_CHARACTER
            }
        })
        .collect();
    if name.len() > MAX {
        name.truncate(MAX - DOTS.len());
        name.extend(DOTS.chars());
    }
    name.into_iter().collect()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// A key of HKEY_LOCAL_MACHINE, open for reading.
struct Key(HKEY);

impl Key {
    fn open(path: &str) -> Result<Self> {
        let mut key: HKEY = std::ptr::null_mut();
        let path = wide(path);
        // SAFETY: NUL-terminated path and a valid place for the handle.
        let status =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) };
        if status != ERROR_SUCCESS {
            bail!("registry error {status}");
        }
        Ok(Self(key))
    }

    /// Name of the sub-key number `index`.
    fn child(&self, index: u32) -> Option<String> {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        // SAFETY: open key, buffer of the given length; the unused outputs may be null.
        let status = unsafe {
            RegEnumKeyExW(
                self.0,
                index,
                name.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (status == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&name[..len as usize]))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by `open`, closed once.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

/// Text value of a key of HKEY_LOCAL_MACHINE; `None` if missing or empty.
fn text_value(path: &str, value: &str) -> Option<String> {
    let (path, value) = (wide(path), wide(value));
    let mut text = [0u16; 512];
    let mut bytes = std::mem::size_of_val(&text) as u32;
    // SAFETY: NUL-terminated names, and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            text.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = text.iter().position(|&c| c == 0)?;
    Some(String::from_utf16_lossy(&text[..len])).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const ROLE: &str = "EPICJAM_TEST_DRIVER_ROLE";

    fn installed_test() -> Vec<Installed> {
        ["Good", "Bad", "Last"]
            .map(|name| Installed {
                name: name.into(),
                dll: format!("{}.dll", name.to_lowercase()),
            })
            .to_vec()
    }

    fn device(name: &str) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            channels: 2,
            buffer_range: Some((64, 512)),
            config: "test".into(),
        }
    }

    /// Not a test by itself: this test program, started again in the role of the copy.
    #[test]
    fn copy() {
        let Ok(role) = std::env::var(ROLE) else {
            return;
        };
        // SAFETY: as in `child`.
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        }
        let out = std::io::stdout().as_handle().try_clone_to_owned().unwrap();
        nmp_support::crash::install_with_output(out.into());
        println!("\na driver that talks");
        let found = Found {
            input: Some(device("Good")),
            output: None,
        };
        say(&serde_json::to_string(&found).unwrap()).unwrap();
        match role.as_str() {
            "crash" => {
                extern "system" {
                    fn RaiseException(code: u32, flags: u32, count: u32, args: *const usize);
                }
                // The very exception of the Realtek driver: integer division by zero.
                // SAFETY: ends this process, as intended.
                unsafe { RaiseException(0xc000_0094, 0, 0, std::ptr::null()) }
            }
            "hang" => std::thread::sleep(CHILD_LIFE),
            _ => say(END).unwrap(),
        }
    }

    fn play(role: &str, silence: Duration) -> DeviceList {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "asio_drivers::tests::copy", "--nocapture"])
            .env(ROLE, role);
        run(command, silence, &installed_test()).unwrap()
    }

    #[test]
    fn a_crashing_driver_leaves_the_others_and_this_process_alive() {
        let list = play("crash", SILENCE);
        assert_eq!(list.inputs, [device("Good")]);
        let problem = list.problem.expect("the crash is reported");
        assert!(problem.contains("crashed (in "), "{problem}");
    }

    #[test]
    fn a_silent_driver_is_given_up() {
        let start = Instant::now();
        let list = play("hang", Duration::from_secs(2));
        assert_eq!(list.inputs, [device("Good")]);
        assert!(list.problem.unwrap().contains("does not answer"));
        assert!(start.elapsed() < CHILD_LIFE / 2);
    }

    #[test]
    fn healthy_drivers_are_listed_without_a_problem() {
        let list = play("fine", SILENCE);
        assert_eq!(list.inputs, [device("Good")]);
        assert_eq!(list.problem, None);
    }

    #[test]
    fn long_driver_names_are_cut_as_in_the_sdk() {
        assert_eq!(sdk_name("Focusrite USB ASIO"), "Focusrite USB ASIO");
        let longest = "A".repeat(31);
        assert_eq!(sdk_name(&longest), longest);
        assert_eq!(
            sdk_name("Some Very Long Interface Name ASIO"),
            "Some Very Long Interface Nam..."
        );
        assert_eq!(sdk_name("Audio® ASIO"), "Audio\u{fffd} ASIO");
    }

    #[test]
    fn the_crashed_driver_is_named_with_those_it_hides() {
        let drivers = installed_test();
        let text = crash_message(Some(r"c:\windows\system32\BAD.dll"), &drivers);
        assert!(
            text.contains("\"Bad\"") && text.contains("it: Last"),
            "{text}"
        );
        let text = crash_message(Some(r"c:\x\last.dll"), &drivers);
        assert!(
            text.contains("\"Last\"") && !text.contains("reachable"),
            "{text}"
        );
        assert!(crash_message(None, &drivers).starts_with("An ASIO driver crashed"));
    }
}
