//! Library check, the first step of Refresh metadata: reads the tags of the
//! library's MP3 and M4A files (no network) and lists what each one lacks,
//! so a refresh can look up only the incomplete songs. Every check starts
//! from scratch, so songs a refresh couldn't complete (MusicBrainz was busy,
//! no lyrics yet) are offered again.

use std::collections::HashMap;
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
    /// What the last refresh did with it, when one ran before this check.
    pub outcome: Option<Outcome>,
}

impl Song {
    /// "no lyrics"
    pub fn lacks(&self) -> String {
        let fields: Vec<&str> = self.missing.iter().map(|f| f.label()).collect();
        format!("no {}", fields.join(", "))
    }

    /// Why the last refresh left it incomplete.
    pub fn why(&self) -> Option<&'static str> {
        self.outcome.map(|o| o.why(&self.missing))
    }
}

/// What a refresh did with a song, kept in memory until the next check
/// says why the song is still incomplete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Outcome {
    NotOnYouTubeMusic,
    /// MusicBrainz didn't answer; the song was kept as it was.
    Busy,
    NoMatch,
    Failed,
    Refreshed,
}

impl Outcome {
    /// The order of a refresh's summary.
    pub const ALL: [Outcome; 5] = [Outcome::Refreshed, Outcome::NoMatch, Outcome::Busy, Outcome::NotOnYouTubeMusic, Outcome::Failed];

    /// What the refresh did, after a count: "8 kept: MusicBrainz was busy".
    pub fn done(self) -> &'static str {
        match self {
            Outcome::Refreshed => "refreshed",
            Outcome::NoMatch => "without a MusicBrainz match",
            Outcome::Busy => "kept: MusicBrainz was busy",
            Outcome::NotOnYouTubeMusic => "kept: not found on YouTube Music",
            Outcome::Failed => "failed",
        }
    }

    pub fn why(self, missing: &[Field]) -> &'static str {
        match self {
            Outcome::NotOnYouTubeMusic => "not found on YouTube Music",
            Outcome::Busy => "MusicBrainz was busy, try again",
            Outcome::NoMatch => "no MusicBrainz match",
            Outcome::Failed => "the refresh failed, see Log",
            Outcome::Refreshed => match missing {
                [Field::Lyrics] => "no lyrics found",
                [Field::Genre] => "MusicBrainz has no genre",
                [Field::ReplayGain] => "loudness not measured, see Log",
                _ => "the sources don't have it",
            },
        }
    }
}

/// How many files had each outcome, in `Outcome::ALL` order, without zeros.
pub fn tally<'a>(outcomes: impl IntoIterator<Item = &'a Outcome>) -> Vec<(Outcome, usize)> {
    let all: Vec<Outcome> = outcomes.into_iter().copied().collect();
    Outcome::ALL.into_iter().map(|o| (o, all.iter().filter(|&&a| a == o).count())).filter(|(_, n)| *n > 0).collect()
}

/// "228 refreshed, 8 kept: MusicBrainz was busy"
pub fn tally_line(tally: &[(Outcome, usize)]) -> String {
    tally.iter().map(|(o, n)| format!("{n} {}", o.done())).collect::<Vec<_>>().join(", ")
}

/// The incomplete songs of one folder, usually an album.
pub struct Group<'a> {
    pub dir: &'a Path,
    pub songs: Vec<&'a Song>,
}

impl Group<'_> {
    /// "no genre, lyrics (2)": a count when only some of the songs lack it.
    pub fn lacks(&self) -> String {
        let fields: Vec<String> = Field::ALL
            .into_iter()
            .filter_map(|f| match self.songs.iter().filter(|s| s.missing.contains(&f)).count() {
                0 => None,
                n if n == self.songs.len() => Some(f.label().to_string()),
                n => Some(format!("{} ({n})", f.label())),
            })
            .collect();
        format!("no {}", fields.join(", "))
    }

    /// The reason every song shares, shown once for the whole folder.
    pub fn why(&self) -> Option<&'static str> {
        let first = self.songs.first()?.why()?;
        self.songs.iter().all(|s| s.why() == Some(first)).then_some(first)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// MP3 and M4A files in the library.
    pub total: usize,
    /// Files that lack something, in path order.
    pub songs: Vec<Song>,
}

impl Report {
    /// The incomplete files, or only those that lack `filter`.
    pub fn incomplete(&self, filter: Option<Field>) -> Vec<PathBuf> {
        self.filtered(filter).map(|s| s.path.clone()).collect()
    }

    fn filtered(&self, filter: Option<Field>) -> impl Iterator<Item = &Song> {
        self.songs.iter().filter(move |s| filter.is_none_or(|f| s.missing.contains(&f)))
    }

    /// How many songs lack each field, most first.
    pub fn counts(&self) -> Vec<(usize, Field)> {
        let mut counts: Vec<(usize, Field)> = Field::ALL
            .into_iter()
            .map(|f| (self.songs.iter().filter(|s| s.missing.contains(&f)).count(), f))
            .filter(|(n, _)| *n > 0)
            .collect();
        counts.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        counts
    }

    /// The songs by folder, in path order.
    pub fn groups(&self, filter: Option<Field>) -> Vec<Group<'_>> {
        let mut groups: Vec<Group> = Vec::new();
        for song in self.filtered(filter) {
            let dir = song.path.parent().unwrap_or(Path::new(""));
            match groups.last_mut() {
                Some(g) if g.dir == dir => g.songs.push(song),
                _ => groups.push(Group { dir, songs: vec![song] }),
            }
        }
        groups
    }

    /// Adds what the last refresh did with each song.
    pub fn explain(&mut self, outcomes: &HashMap<PathBuf, Outcome>) {
        for song in &mut self.songs {
            song.outcome = outcomes.get(&song.path).copied();
        }
    }

    /// "240 songs · 15 incomplete:", followed by the counts in the panel.
    pub fn heading(&self) -> String {
        let songs = if self.total == 1 { "1 song".to_string() } else { format!("{} songs", self.total) };
        match self.songs.len() {
            0 => format!("{songs} · all complete ✔"),
            n => format!("{songs} · {n} incomplete:"),
        }
    }

    /// "240 songs · 15 incomplete: 12 without genre, 3 without cover"
    pub fn summary(&self) -> String {
        let fields: Vec<String> = self.counts().iter().map(|(n, f)| without(*n, *f)).collect();
        match fields.is_empty() {
            true => self.heading(),
            false => format!("{} {}", self.heading(), fields.join(", ")),
        }
    }
}

/// "12 without genre"
pub fn without(n: usize, field: Field) -> String {
    format!("{n} without {}", field.label())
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
            songs.push(Song { path, missing, outcome: None });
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
        let report = Report {
            total: 240,
            songs: vec![song("a.m4a", &[Field::Genre, Field::Cover]), song("b.m4a", &[Field::Genre]), song("c.m4a", &[Field::Lyrics])],
        };
        assert_eq!(report.summary(), "240 songs · 3 incomplete: 2 without genre, 1 without cover, 1 without lyrics");
        assert_eq!(report.incomplete(None).len(), 3);
        assert_eq!(report.incomplete(Some(Field::Genre)), [PathBuf::from("a.m4a"), "b.m4a".into()]);
        assert!(report.incomplete(Some(Field::Year)).is_empty());
    }

    fn song(path: &str, missing: &[Field]) -> Song {
        Song { path: path.into(), missing: missing.to_vec(), outcome: None }
    }

    #[test]
    fn groups_by_folder() {
        let mut report = Report {
            total: 10,
            songs: vec![
                song("A/X (2001)/01 - a.m4a", &[Field::Genre]),
                song("A/X (2001)/02 - b.m4a", &[Field::Genre, Field::Lyrics]),
                song("A/X (2001)/03 - c.m4a", &[Field::Genre, Field::Lyrics]),
                song("B/Y (1999)/01 - d.mp3", &[Field::Cover]),
            ],
        };
        let groups = report.groups(None);
        assert_eq!(groups.len(), 2);
        assert_eq!((groups[0].dir, groups[0].songs.len()), (Path::new("A/X (2001)"), 3));
        assert_eq!(groups[0].lacks(), "no genre, lyrics (2)");
        assert_eq!(groups[1].lacks(), "no cover");
        assert_eq!(report.groups(Some(Field::Lyrics))[0].lacks(), "no genre, lyrics");
        assert!(groups[0].why().is_none());

        // The refresh's outcomes say why.
        let outcomes = HashMap::from([
            (PathBuf::from("A/X (2001)/01 - a.m4a"), Outcome::NoMatch),
            (PathBuf::from("A/X (2001)/02 - b.m4a"), Outcome::NoMatch),
            (PathBuf::from("A/X (2001)/03 - c.m4a"), Outcome::NoMatch),
            (PathBuf::from("B/Y (1999)/01 - d.mp3"), Outcome::Refreshed),
        ]);
        report.explain(&outcomes);
        let groups = report.groups(None);
        assert_eq!(groups[0].why(), Some("no MusicBrainz match"));
        assert_eq!(groups[1].why(), Some("the sources don't have it"));
        assert_eq!(report.songs[1].lacks(), "no genre, lyrics");
    }

    #[test]
    fn tallies() {
        let outcomes = [Outcome::Busy, Outcome::Refreshed, Outcome::Refreshed, Outcome::NotOnYouTubeMusic, Outcome::Busy];
        let tally = tally(&outcomes);
        assert_eq!(tally, [(Outcome::Refreshed, 2), (Outcome::Busy, 2), (Outcome::NotOnYouTubeMusic, 1)]);
        assert_eq!(tally_line(&tally), "2 refreshed, 2 kept: MusicBrainz was busy, 1 kept: not found on YouTube Music");
        assert!(super::tally(&[]).is_empty());
    }

    #[test]
    fn reasons() {
        assert_eq!(Outcome::Refreshed.why(&[Field::Lyrics]), "no lyrics found");
        assert_eq!(Outcome::Refreshed.why(&[Field::Genre]), "MusicBrainz has no genre");
        assert_eq!(Outcome::Busy.why(&[Field::Genre]), "MusicBrainz was busy, try again");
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
        assert_eq!(report.incomplete(None), std::slice::from_ref(&song));
        assert_eq!(report.songs[0].missing, Field::ALL);
        std::fs::remove_dir_all(library).unwrap();
    }
}
