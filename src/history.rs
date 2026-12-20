//! The download list, kept in `config/history.json` so it survives a restart.
//! Finished jobs come back as they ended; jobs that were queued or running
//! come back queued and start again.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::check::Outcome;
use crate::job::{AudioFormat, Mode};
use crate::library::RebuildItem;

/// Newest entries kept; older ones are dropped when saving.
pub const MAX: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum State {
    Queued,
    Done,
    Failed(String),
    Cancelled,
}

/// A job as saved: what it was asked to do and how it ended.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub url: String,
    pub mode: Mode,
    pub audio_format: AudioFormat,
    pub state: State,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub collection: String,
    /// The first file, for Show in folder.
    #[serde(default)]
    pub file: Option<PathBuf>,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub queued: usize,
    /// A rebuild's files, kept while it can still run (queued, failed, cancelled).
    #[serde(default)]
    pub rebuild: Option<Arc<Vec<RebuildItem>>>,
    #[serde(default)]
    pub refresh: bool,
    #[serde(default)]
    pub refresh_paths: Option<Arc<Vec<PathBuf>>>,
    /// A link pasted in the library check for the refresh's files.
    #[serde(default)]
    pub refresh_link: Option<String>,
    /// How many files of a finished refresh had each outcome.
    #[serde(default)]
    pub refresh_tally: Vec<(Outcome, usize)>,
}

fn path(config: &Path) -> PathBuf {
    config.join("history.json")
}

/// The saved list, newest first; empty when missing or unreadable.
pub fn load(config: &Path) -> Vec<Entry> {
    std::fs::read(path(config)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Saves the newest `MAX` entries through a temp file, so a crash never
/// leaves half a list.
pub fn save(config: &Path, entries: &[Entry]) -> Result<(), String> {
    // A finished job can't run again: its file lists are dead weight.
    let entries: Vec<Entry> = entries
        .iter()
        .take(MAX)
        .cloned()
        .map(|e| if e.state == State::Done { Entry { rebuild: None, refresh_paths: None, refresh_link: None, ..e } } else { e })
        .collect();
    let json = serde_json::to_vec(&entries).map_err(|e| e.to_string())?;
    let file = path(config);
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &file).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Action;

    fn entry(url: &str, state: State) -> Entry {
        Entry {
            url: url.into(),
            mode: Mode::Auto,
            audio_format: AudioFormat::M4a,
            state,
            title: "Title".into(),
            label: String::new(),
            collection: String::new(),
            file: Some("Artist/Album (2020)/01 - Title.m4a".into()),
            count: 1,
            skipped: 0,
            queued: 0,
            rebuild: None,
            refresh: false,
            refresh_paths: None,
            refresh_link: None,
            refresh_tally: Vec::new(),
        }
    }

    fn temp_config(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dropdl-history-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saves_and_loads() {
        let config = temp_config("roundtrip");
        let item = RebuildItem { source: "a.mp3".into(), video_id: "id".into(), album: None, action: Action::Keep };
        let mut rebuild = entry("", State::Failed("1 of 1 files failed".into()));
        rebuild.rebuild = Some(Arc::new(vec![item.clone()]));
        let mut done = entry("", State::Done);
        done.rebuild = Some(Arc::new(vec![item]));
        save(&config, &[entry("https://a", State::Queued), rebuild, done]).unwrap();
        let loaded = load(&config);
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].url, "https://a");
        assert_eq!(loaded[0].state, State::Queued);
        assert_eq!(loaded[1].rebuild.as_ref().unwrap().len(), 1);
        assert!(loaded[2].rebuild.is_none());
        std::fs::remove_dir_all(config).unwrap();
    }

    #[test]
    fn keeps_the_newest() {
        let config = temp_config("max");
        let entries: Vec<_> = (0..MAX + 20).map(|i| entry(&format!("https://{i}"), State::Done)).collect();
        save(&config, &entries).unwrap();
        let loaded = load(&config);
        assert_eq!(loaded.len(), MAX);
        assert_eq!(loaded[0].url, "https://0");
        std::fs::remove_dir_all(config).unwrap();
    }

    #[test]
    fn unreadable_starts_empty() {
        let config = temp_config("broken");
        assert!(load(&config).is_empty());
        std::fs::write(config.join("history.json"), b"{not json").unwrap();
        assert!(load(&config).is_empty());
        std::fs::remove_dir_all(config).unwrap();
    }
}
