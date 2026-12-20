//! `epicjam://` links: the control room's "Open EpicJam" button (Join the jam) opens
//! this client with the server address and the user name filled in. The password is
//! never part of a link: the musician types it and clicks Connect, so a link from
//! anywhere can at most fill in two fields they see.
//!
//! The client registers itself as the handler of the scheme each time its window
//! opens (per user, no administrator rights), on a helper thread: Windows through the
//! registry (`HKCU\Software\Classes\epicjam`), Linux through a hidden `.desktop` file
//! and `xdg-mime`. Moving the executable is picked up at its next start. macOS needs an
//! application bundle to declare a scheme: not supported there.

/// Scheme of the links, as built by `web/index.js` (`clientUrl`).
pub const SCHEME: &str = "epicjam";
/// Longest server address and user name taken from a link.
const MAX_SERVER_LEN: usize = 255;
const MAX_USER_LEN: usize = 64;

/// What a link fills in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub server: String,
    pub user: Option<String>,
}

/// True when the command-line argument is a link (the system passes it alone).
pub fn is_link(arg: &str) -> bool {
    arg.get(..SCHEME.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(SCHEME))
        && arg[SCHEME.len()..].starts_with(':')
}

/// Reads `epicjam://connect?server=<host[:port]>&user=<name>`. `None` when it has no
/// valid server address: the window then opens as usual.
pub fn parse(link: &str) -> Option<Invite> {
    if !is_link(link) {
        return None;
    }
    let rest = &link[SCHEME.len() + 1..];
    let rest = rest.trim_start_matches('/');
    let (action, query) = rest.split_once('?').unwrap_or((rest, ""));
    if !action.trim_end_matches('/').eq_ignore_ascii_case("connect") {
        return None;
    }
    let mut server = None;
    let mut user = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(value)?;
        match key {
            "server" => server = Some(value.trim().to_owned()),
            "user" => user = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    // Host names, IPv4, [IPv6] and a port: nothing else to show in the Server field.
    let server = server.filter(|s| {
        !s.is_empty()
            && s.len() <= MAX_SERVER_LEN
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_:[]".contains(c))
    })?;
    let user = user.filter(|u| {
        !u.is_empty() && u.chars().count() <= MAX_USER_LEN && !u.chars().any(char::is_control)
    });
    Some(Invite { server, user })
}

/// `%XX` escapes (and `+` for a space) of a query value; `None` if malformed.
fn percent_decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'%' => {
                let hex = [bytes.next()?, bytes.next()?];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            }
            b'+' => out.push(b' '),
            _ => out.push(b),
        }
    }
    String::from_utf8(out).ok()
}

/// Registers this executable as the handler of `epicjam://` links, off the UI thread.
/// Failures are only logged: the button then does nothing, the client works as before.
pub fn register_in_background() {
    let spawned = std::thread::Builder::new()
        .name("url-handler".into())
        .spawn(|| match std::env::current_exe() {
            Ok(exe) => {
                if let Err(e) = register(&exe) {
                    tracing::info!("epicjam:// links not registered: {e:#}");
                }
            }
            Err(e) => tracing::info!("epicjam:// links not registered: {e}"),
        });
    if let Err(e) = spawned {
        tracing::info!("epicjam:// links not registered: {e}");
    }
}

#[cfg(windows)]
fn register(exe: &std::path::Path) -> anyhow::Result<()> {
    use anyhow::bail;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    // reg.exe is a console program: no window may flash when the client starts.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let key = format!(r"HKCU\Software\Classes\{SCHEME}");
    let command = format!("\"{}\" \"%1\"", exe.display());
    let reg = |args: &[&str]| {
        Command::new("reg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    };
    let current = reg(&["query", &format!(r"{key}\shell\open\command"), "/ve"])?;
    if current.status.success() && String::from_utf8_lossy(&current.stdout).contains(&command) {
        return Ok(());
    }
    let icon = format!("\"{}\",0", exe.display());
    let open = format!(r"{key}\shell\open\command");
    let icon_key = format!(r"{key}\DefaultIcon");
    for args in [
        vec!["add", key.as_str(), "/ve", "/d", "URL:EpicJam", "/f"],
        vec!["add", key.as_str(), "/v", "URL Protocol", "/d", "", "/f"],
        vec!["add", icon_key.as_str(), "/ve", "/d", icon.as_str(), "/f"],
        vec!["add", open.as_str(), "/ve", "/d", command.as_str(), "/f"],
    ] {
        let out = reg(&args)?;
        if !out.status.success() {
            bail!(
                "reg {}: {}",
                args[1],
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }
    tracing::info!(exe = %exe.display(), "registered as the handler of epicjam:// links");
    Ok(())
}

#[cfg(target_os = "linux")]
fn register(exe: &std::path::Path) -> anyhow::Result<()> {
    use anyhow::Context;
    use std::process::Command;
    let apps = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
        })
        .context("no home folder")?
        .join("applications");
    let file = apps.join("epicjam.desktop");
    let entry = desktop_entry(exe);
    if std::fs::read_to_string(&file).is_ok_and(|current| current == entry) {
        return Ok(());
    }
    std::fs::create_dir_all(&apps).with_context(|| format!("cannot create {}", apps.display()))?;
    std::fs::write(&file, entry).with_context(|| format!("cannot write {}", file.display()))?;
    let mime = format!("x-scheme-handler/{SCHEME}");
    let status = Command::new("xdg-mime")
        .args(["default", "epicjam.desktop", &mime])
        .status()
        .context("xdg-mime not available")?;
    anyhow::ensure!(status.success(), "xdg-mime failed ({status})");
    // Refreshes the desktop's cache where the tool exists; harmless otherwise.
    let _ = Command::new("update-desktop-database").arg(&apps).status();
    tracing::info!(exe = %exe.display(), "registered as the handler of epicjam:// links");
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn register(_exe: &std::path::Path) -> anyhow::Result<()> {
    anyhow::bail!("not supported on this system")
}

/// Hidden desktop entry (no menu item) handling the scheme. `Exec` quoting follows the
/// Desktop Entry specification: quoted path, `"` `` ` `` `$` `\` escaped, `%` doubled.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn desktop_entry(exe: &std::path::Path) -> String {
    let mut path = String::new();
    for c in exe.display().to_string().chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                path.push('\\');
                path.push(c);
            }
            '%' => path.push_str("%%"),
            _ => path.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=EpicJam\nComment=EpicJam musician client\n\
         Exec=\"{path}\" %u\nTerminal=false\nNoDisplay=true\n\
         MimeType=x-scheme-handler/{SCHEME};\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_fill_in_server_and_user_only() {
        let i = parse("epicjam://connect?server=jam.example.com%3A17400&user=Ann%20Lee").unwrap();
        assert_eq!(i.server, "jam.example.com:17400");
        assert_eq!(i.user.as_deref(), Some("Ann Lee"));
        // Browsers may add a slash, change the case, or pass IPv6 brackets as is.
        let i = parse("EpicJam://connect/?server=[::1]:7400").unwrap();
        assert_eq!((i.server.as_str(), i.user), ("[::1]:7400", None));
        assert!(
            is_link("epicjam:x")
                && !is_link("epicjam")
                && !is_link("--help")
                && !is_link("épicjam:")
        );
    }

    #[test]
    fn bad_links_are_refused() {
        for link in [
            "epicjam://connect",
            "epicjam://connect?server=",
            "epicjam://connect?server=a%2",
            "epicjam://connect?server=evil.com/path",
            "epicjam://connect?server=a%20b",
            "epicjam://delete?server=jam",
            "https://connect?server=jam",
        ] {
            assert_eq!(parse(link), None, "{link}");
        }
        let i = parse("epicjam://connect?server=jam&user=a%0Ab&password=x").unwrap();
        assert_eq!(i.user, None, "control characters refused");
    }

    #[test]
    fn desktop_entry_quotes_the_path() {
        let e = desktop_entry(std::path::Path::new("/home/a b/100% $x/nmp-client"));
        assert!(
            e.contains("Exec=\"/home/a b/100%% \\$x/nmp-client\" %u\n"),
            "{e}"
        );
    }
}
