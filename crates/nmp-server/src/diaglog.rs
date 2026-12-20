//! Latency diagnoses kept on the server (`<data>/diagnoses.json`), so that a musician's
//! result stays available after they disconnect, for every musician, until an admin
//! removes it.
//!
//! The engine publishes the last reports it received (numbered, kept a little after
//! their session ends) in its snapshot; a web-side task ([`archive`]) saves each new
//! one here, off the audio thread. Entries keep the analysis computed when they were saved (plain JSON), so a
//! diagnosis saved by an older server stays readable after an update.

use crate::control::ControlHandle;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Diagnoses kept at most: the oldest go first.
pub const MAX_ENTRIES: usize = 500;
/// How often the archiver looks for new reports. The engine keeps its last 16: nothing
/// is missed unless more than that arrive in one second.
const SCAN_INTERVAL: Duration = Duration::from_secs(1);

/// One saved diagnosis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Unique, increasing.
    pub id: u64,
    /// When it reached the server (Unix seconds).
    pub at: u64,
    pub user: String,
    /// Session number shown on the console strip and in the client.
    pub client_id: u16,
    /// Server release that analysed it.
    pub server_version: String,
    /// `nmp_core::diag::Analysis` and `LatencyReport`, as serialized then.
    pub analysis: serde_json::Value,
    pub report: serde_json::Value,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    /// Next id: never reused, also after everything was removed (a page showing an
    /// old list must not remove a newer entry).
    next_id: u64,
    entries: Vec<Entry>,
}

#[derive(Debug)]
pub struct DiagnosisLog {
    path: PathBuf,
    next_id: u64,
    entries: Vec<Entry>,
}

impl DiagnosisLog {
    /// Loads `<dir>/diagnoses.json`; missing or unreadable: starts empty (a log, never a
    /// reason not to start).
    pub fn open(dir: &Path) -> Self {
        let path = dir.join("diagnoses.json");
        let file = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str::<File>(&text).unwrap_or_else(|e| {
                tracing::warn!(file = %path.display(), "ignored unreadable diagnoses: {e}");
                File::default()
            }),
            Err(_) => File::default(),
        };
        let last = file.entries.iter().map(|e| e.id).max().unwrap_or(0);
        Self {
            path,
            next_id: file.next_id.max(last + 1),
            entries: file.entries,
        }
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Entry> {
        self.entries.iter().rev().cloned().collect()
    }

    pub fn add(&mut self, mut entry: Entry) -> Result<()> {
        entry.id = self.next_id;
        self.next_id += 1;
        self.entries.push(entry);
        let excess = self.entries.len().saturating_sub(MAX_ENTRIES);
        self.entries.drain(..excess);
        self.save()
    }

    /// Removes the entries whose id is in `ids` (all when `None`); returns how many.
    pub fn remove(&mut self, ids: Option<&[u64]>) -> Result<usize> {
        let before = self.entries.len();
        match ids {
            Some(ids) => self.entries.retain(|e| !ids.contains(&e.id)),
            None => self.entries.clear(),
        }
        let removed = before - self.entries.len();
        if removed > 0 {
            self.save()?;
        }
        Ok(removed)
    }

    /// Atomic rewrite (temp file + rename), as the users store does.
    fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let text = serde_json::to_string(&File {
            next_id: self.next_id,
            entries: self.entries.clone(),
        })?;
        std::fs::write(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("cannot replace {}", self.path.display()))
    }
}

/// Saves every new report that appears in the engine snapshots. Runs for the life of
/// the web server; the file is written from a blocking task.
pub async fn archive(control: ControlHandle, log: Arc<Mutex<DiagnosisLog>>) {
    // Reports are numbered by the engine from 1: each is saved once.
    let mut saved = 0;
    let mut tick = tokio::time::interval(SCAN_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let mut recent = control.snapshot().recent_diagnoses;
        recent.retain(|d| d.seq > saved);
        recent.sort_by_key(|d| d.seq);
        let mut new = Vec::new();
        for d in &recent {
            saved = d.seq;
            let at = crate::users::unix_now().saturating_sub(d.age_s as u64);
            match (
                serde_json::to_value(d.report.analyze()),
                serde_json::to_value(d.report),
            ) {
                (Ok(analysis), Ok(report)) => new.push(Entry {
                    id: 0,
                    at,
                    user: d.user.clone(),
                    client_id: d.client_id,
                    server_version: nmp_core::VERSION.to_owned(),
                    analysis,
                    report,
                }),
                _ => tracing::warn!(client = d.client_id, "cannot serialize a diagnosis"),
            }
        }
        if new.is_empty() {
            continue;
        }
        let log = log.clone();
        let res = tokio::task::spawn_blocking(move || {
            let mut log = log.lock().unwrap_or_else(|p| p.into_inner());
            new.into_iter().try_for_each(|e| {
                tracing::info!(user = %e.user, client = e.client_id, "latency diagnosis saved");
                log.add(e)
            })
        })
        .await;
        if let Ok(Err(e)) = res {
            tracing::warn!("cannot save a diagnosis: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(user: &str) -> Entry {
        Entry {
            id: 0,
            at: 1,
            user: user.into(),
            client_id: 3,
            server_version: "test".into(),
            analysis: serde_json::json!({ "total_us": 12000 }),
            report: serde_json::json!({}),
        }
    }

    #[test]
    fn saved_diagnoses_survive_a_restart_and_can_be_removed() {
        let dir = std::env::temp_dir().join(format!("epicjam-diag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut log = DiagnosisLog::open(&dir);
        for user in ["ann", "bob", "cid"] {
            log.add(entry(user)).unwrap();
        }
        let mut log = DiagnosisLog::open(&dir);
        let list = log.list();
        assert_eq!(
            list.iter()
                .map(|e| (e.id, e.user.as_str()))
                .collect::<Vec<_>>(),
            [(3, "cid"), (2, "bob"), (1, "ann")],
            "newest first, ids kept"
        );
        assert_eq!(log.remove(Some(&[2, 99])).unwrap(), 1);
        // Ids are never reused after a removal.
        log.add(entry("dan")).unwrap();
        assert_eq!(log.list()[0].id, 4);
        assert_eq!(log.remove(None).unwrap(), 3);
        let mut log = DiagnosisLog::open(&dir);
        assert!(log.list().is_empty());
        log.add(entry("eve")).unwrap();
        assert_eq!(log.list()[0].id, 5, "not reused after removing everything");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_oldest_go_beyond_the_limit() {
        let dir = std::env::temp_dir().join(format!("epicjam-diag-max-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut log = DiagnosisLog::open(&dir);
        for _ in 0..MAX_ENTRIES + 3 {
            log.add(entry("ann")).unwrap();
        }
        let list = log.list();
        assert_eq!(list.len(), MAX_ENTRIES);
        assert_eq!(list.last().unwrap().id, 4);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
