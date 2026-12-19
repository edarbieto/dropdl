//! Library check, the first step of Refresh metadata: reads the tags of the
//! library's MP3 and M4A files (no network) and lists what each one lacks,
//! so a refresh can look up only the incomplete songs. Every check starts
//! from scratch, so songs a refresh couldn't complete (MusicBrainz was busy,
//! no lyrics yet) are offered again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::rebuild;
use crate::tags::{self, Field};

/// A file that lacks some tags.
#[derive(Clone, Debug)]
pub struct Song {
    pub path: PathBuf,
    pub missing: Vec<Field>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// MP3 and M4A files in the library.
    pub total: usize,
    /// Files that lack something, in path order.
    pub songs: Vec<Song>,
}

impl Report {
    pub fn incomplete(&self) -> Vec<PathBuf> {
        self.songs.iter().map(|s| s.path.clone()).collect()
    }

    /// "240 songs · 15 incomplete: 12 without genre, 3 without cover"
    pub fn summary(&self) -> String {
        let songs = if self.total == 1 { "1 song".to_string() } else { format!("{} songs", self.total) };
        if self.songs.is_empty() {
            return format!("{songs} · all complete ✔");
        }
        let mut counts: Vec<(usize, Field)> = Field::ALL
            .into_iter()
            .map(|f| (self.songs.iter().filter(|s| s.missing.contains(&f)).count(), f))
            .filter(|(n, _)| *n > 0)
            .collect();
        counts.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let fields: Vec<String> = counts.iter().map(|(n, f)| format!("{n} without {}", f.label())).collect();
        format!("{songs} · {} incomplete: {}", self.songs.len(), fields.join(", "))
    }
}

pub enum Event {
    /// Files read so far, of how many.
    Progress(usize, usize),
    Done(Report),
}

/// Checks the library on a thread.
pub fn spawn(library: PathBuf, cancel: Arc<AtomicBool>, mut on_event: impl FnMut(Event) + Send + 'static) {
    std::thread::spawn(move || {
        let report = scan(&library, &cancel, &mut on_event);
        if !cancel.load(Ordering::Relaxed) {
            on_event(Event::Done(report));
        }
    });
}

fn scan(library: &Path, cancel: &AtomicBool, on_event: &mut impl FnMut(Event)) -> Report {
    let mut paths: Vec<PathBuf> = rebuild::files(library, cancel).into_iter().filter(|p| rebuild::can_keep(p)).collect();
    paths.sort();
    let total = paths.len();
    let mut songs = Vec::new();
    for (i, path) in paths.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if i % 20 == 0 {
            on_event(Event::Progress(i, total));
        }
        let missing = tags::missing(&path);
        if !missing.is_empty() {
            songs.push(Song { path, missing });
        }
    }
    Report { total, songs }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries() {
        assert_eq!(Report { total: 240, songs: vec![] }.summary(), "240 songs · all complete ✔");
        let song = |path: &str, missing: &[Field]| Song { path: path.into(), missing: missing.to_vec() };
        let report = Report {
            total: 240,
            songs: vec![song("a.m4a", &[Field::Genre, Field::Cover]), song("b.m4a", &[Field::Genre]), song("c.m4a", &[Field::Lyrics])],
        };
        assert_eq!(report.summary(), "240 songs · 3 incomplete: 2 without genre, 1 without cover, 1 without lyrics");
        assert_eq!(report.incomplete().len(), 3);
    }

    #[test]
    fn scans_audio_files() {
        let library = std::env::temp_dir().join(format!("dropdl-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&library);
        std::fs::create_dir_all(library.join("Artist/Album (2020)")).unwrap();
        let song = library.join("Artist/Album (2020)/01 - Song.mp3");
        std::fs::copy(format!("{}/tests/fixtures/audio/silence.mp3", env!("CARGO_MANIFEST_DIR")), &song).unwrap();
        std::fs::write(library.join("notes.txt"), "not audio").unwrap();

        let mut events = 0;
        let report = scan(&library, &AtomicBool::new(false), &mut |_| events += 1);
        assert_eq!((report.total, events), (1, 1));
        assert_eq!(report.incomplete(), std::slice::from_ref(&song));
        assert_eq!(report.songs[0].missing, Field::ALL);
        std::fs::remove_dir_all(library).unwrap();
    }
}
