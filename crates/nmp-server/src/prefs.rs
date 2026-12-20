//! Web panel preferences persisted in the data directory, outside the audio engine:
//! each account's control room layout (`<data>/layouts.json`) and the audio port shown
//! to musicians in "Join the jam" (`<data>/join.json`), set by an admin when a NAT box
//! forwards another public port to the server.
//!
//! The layout is opaque to the server (card names belong to the web page): it is only
//! bounded and cleaned, so a browser cannot grow the file without limit.

use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Most entries kept in one layout list (the page has about fifteen panels).
const MAX_ITEMS: usize = 32;
/// Longest panel name.
const MAX_ID_LEN: usize = 32;

/// Arrangement of one user's control room: panel order, folded panels, and which
/// sidebar is on the left (first) and on the right.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub order: Vec<String>,
    pub collapsed: Vec<String>,
    pub sides: Vec<String>,
}

impl Layout {
    /// Keeps only well-formed panel names (`[a-z0-9-]`, 1 to 32 characters), each once,
    /// at most [`MAX_ITEMS`] per list.
    pub fn sanitized(self) -> Self {
        fn clean(list: Vec<String>, max: usize) -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for id in list {
                let valid = !id.is_empty()
                    && id.len() <= MAX_ID_LEN
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if valid && !out.contains(&id) {
                    out.push(id);
                    if out.len() == max {
                        break;
                    }
                }
            }
            out
        }
        Self {
            order: clean(self.order, MAX_ITEMS),
            collapsed: clean(self.collapsed, MAX_ITEMS),
            sides: clean(self.sides, 2),
        }
    }
}

/// Every account's layout, by user name.
#[derive(Debug)]
pub struct LayoutStore {
    path: PathBuf,
    layouts: BTreeMap<String, Layout>,
}

impl LayoutStore {
    /// Loads `<dir>/layouts.json`; a missing or unreadable file starts empty (a layout
    /// is a convenience: never a reason not to start).
    pub fn open(dir: &Path) -> Self {
        let path = dir.join("layouts.json");
        let layouts = load(&path).unwrap_or_default();
        Self { path, layouts }
    }

    pub fn get(&self, user: &str) -> Option<&Layout> {
        self.layouts.get(user)
    }

    pub fn set(&mut self, user: &str, layout: Layout) -> Result<()> {
        self.layouts.insert(user.to_owned(), layout.sanitized());
        save(&self.path, &self.layouts)
    }

    /// Back to the default layout (also when the account is deleted).
    pub fn remove(&mut self, user: &str) -> Result<()> {
        if self.layouts.remove(user).is_some() {
            save(&self.path, &self.layouts)?;
        }
        Ok(())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct JoinFile {
    port: Option<u16>,
}

/// Audio port shown in "Join the jam" instead of the one the engine listens on.
#[derive(Debug)]
pub struct JoinPort {
    path: PathBuf,
    port: Option<u16>,
}

impl JoinPort {
    pub fn open(dir: &Path) -> Self {
        let path = dir.join("join.json");
        let port = load::<JoinFile>(&path)
            .and_then(|f| f.port)
            .filter(|&p| p != 0);
        Self { path, port }
    }

    pub fn get(&self) -> Option<u16> {
        self.port
    }

    /// `None` (or 0) goes back to the automatic port.
    pub fn set(&mut self, port: Option<u16>) -> Result<()> {
        self.port = port.filter(|&p| p != 0);
        save(&self.path, &JoinFile { port: self.port })
    }
}

fn load<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!(file = %path.display(), "ignored unreadable preferences: {e}");
            None
        }
    }
}

/// Rewrites the file atomically (temp file + rename), as the users store does.
fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(value)?)
        .with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn layout_keeps_only_bounded_well_formed_names() {
        let long = "a".repeat(MAX_ID_LEN + 1);
        let many: Vec<String> = (0..100).map(|i| format!("c{i}")).collect();
        let l = Layout {
            order: strings(&["mixer", "Mixer", "", "mixer", "<b>", long.as_str(), "seq-2"]),
            collapsed: many,
            sides: strings(&["chat", "video", "extra"]),
        }
        .sanitized();
        assert_eq!(l.order, strings(&["mixer", "seq-2"]));
        assert_eq!(l.collapsed.len(), MAX_ITEMS);
        assert_eq!(l.sides, strings(&["chat", "video"]));
    }

    #[test]
    fn layouts_and_join_port_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("epicjam-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = LayoutStore::open(&dir);
        let layout = Layout {
            order: strings(&["chat", "mixer"]),
            ..Default::default()
        };
        store.set("ann", layout.clone()).unwrap();
        store.set("bob", Layout::default()).unwrap();
        store.remove("bob").unwrap();
        let store = LayoutStore::open(&dir);
        assert_eq!(store.get("ann"), Some(&layout));
        assert_eq!(store.get("bob"), None);

        let mut port = JoinPort::open(&dir);
        assert_eq!(port.get(), None);
        port.set(Some(17400)).unwrap();
        assert_eq!(JoinPort::open(&dir).get(), Some(17400));
        port.set(Some(0)).unwrap();
        assert_eq!(JoinPort::open(&dir).get(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
