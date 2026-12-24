//! Library rebuild: matches audio files from any folder to YouTube Music
//! songs, so they can join the library with dropdl's tags (keeping their
//! audio) or be downloaded again. Rules in docs/music-library.md (Rebuild).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use std::collections::HashMap;

use lofty::prelude::*;
use serde::{Deserialize, Serialize};

use crate::library::{Action, RebuildItem};
use crate::music::{self, Link};
use crate::tags;
use crate::ytm::{self, Hit};

/// File types the scan reads. Only MP3 and M4A can keep their audio
/// (`tags.rs` writes those); the rest can only be downloaded again.
pub const EXTENSIONS: [&str; 7] = ["mp3", "m4a", "m4p", "flac", "ogg", "opus", "wma"];
/// Search results considered for a match.
const MAX_HITS: usize = 10;
/// Search results kept per file, to pick by hand in the review.
const MAX_CANDIDATES: usize = 5;
/// Search results considered for a match by artist and length alone.
const MAX_PROBABLE_HITS: usize = 3;
/// Allowed length difference for a match, in seconds.
const MAX_LENGTH_DIFF: u32 = 3;
/// Allowed length difference for a match without a matching title.
const MAX_PROBABLE_LENGTH_DIFF: u32 = 1;
/// Below this bitrate an M4A in the library is an older dropdl download in
/// format 140 (128 kbps AAC); 141 is 256 kbps.
pub const LOW_KBPS: u32 = 160;
/// Source bitrates from which the review warns that downloads may be worse.
const HIGH_KBPS: u32 = 192;
/// Channel names used as artists: "NirvanaVEVO", "Nirvana - Topic".
const CHANNEL_SUFFIXES: [&str; 3] = [" - Topic", "VEVO", " Official"];
/// Words that mark a "(…)" or "[…]" note as video noise, not part of the title.
const NOISE_WORDS: [&str; 9] = ["official", "video", "audio", "lyric", "visualizer", "visualiser", "videoclip", "hd", "4k"];

/// What a file says about itself.
#[derive(Debug, Default, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    /// Artists from the tags (split at `/`, `,`, `;`), else from the path.
    pub artists: Vec<String>,
    pub title: String,
    pub seconds: Option<u32>,
    pub kbps: Option<u32>,
    /// `DROPDL_ID` and `DROPDL_FORMAT`: a file dropdl wrote.
    pub own_id: Option<String>,
    pub own_format: Option<String>,
}

/// How a file relates to YouTube Music.
#[derive(Debug, PartialEq)]
pub enum Match {
    /// Title, artist and length agree.
    Found(Hit),
    /// Artist and length agree but not the title (another language or
    /// spelling), or title and artist agree and the file has no length.
    Probable(Hit),
    /// Title and artist agree, the length doesn't: another recording or edit.
    OtherVersion(Hit),
    NotFound,
}

/// The review's groups, in the order shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Group {
    Found,
    Probable,
    OtherVersion,
    NotFound,
    /// Files with dropdl's own tags.
    FromDropdl,
}

pub const GROUPS: [(Group, &str); 5] = [
    (Group::Found, "Found"),
    (Group::Probable, "Probable"),
    (Group::OtherVersion, "Other version"),
    (Group::NotFound, "Not found"),
    (Group::FromDropdl, "From dropdl"),
];

/// A file in the review.
#[derive(Debug)]
pub struct Entry {
    pub source: Source,
    pub group: Group,
    pub hit: Option<Hit>,
    /// Whether it gets added; only found files start checked.
    pub checked: bool,
    /// A dropdl download in format 140 (or older, without its own tags) that
    /// YouTube Premium's 141 could replace.
    pub upgradable: bool,
    /// Why the search failed.
    pub error: Option<String>,
    /// The first songs of the searches, to pick by hand.
    pub candidates: Vec<Hit>,
    /// The song the search matched; `hit` differs when one was picked by hand.
    pub found: Option<Hit>,
    /// The song was picked by hand, from a pasted link when `link` is set.
    pub chosen: bool,
    pub link: Option<String>,
    /// The file's size and modification time (seconds), to reuse a saved
    /// review while the file is unchanged.
    pub stamp: (u64, u64),
}

/// A review kept in dropdl's config folder, one per scanned folder, so
/// scanning again reuses its matches and the user's choices.
#[derive(Serialize, Deserialize)]
pub struct Saved {
    dir: PathBuf,
    pub keep_audio: bool,
    pub replace: bool,
    files: Vec<SavedFile>,
}

#[derive(Serialize, Deserialize)]
pub struct SavedFile {
    /// Relative to the scanned folder.
    path: PathBuf,
    size: u64,
    modified: u64,
    group: Group,
    found: Option<Hit>,
    candidates: Vec<Hit>,
    checked: bool,
    picked: Option<Hit>,
    link: Option<String>,
}

/// What the background scan reports.
pub enum Event {
    /// How many audio files the folder has.
    Files(usize),
    Entry(Box<Entry>),
    Done,
}

/// An open review: it replaces the queue until closed.
pub struct Review {
    pub id: u64,
    pub dir: PathBuf,
    pub files: Option<usize>,
    pub entries: Vec<Entry>,
    pub done: bool,
    /// The entry whose candidates are shown, and the link typed for it.
    pub open: Option<usize>,
    pub link: String,
    /// Copy MP3 and M4A files with dropdl's tags instead of downloading them.
    pub keep_audio: bool,
    /// Replace upgradable files with better downloads.
    pub replace: bool,
    /// Changed since it was last saved.
    pub dirty: bool,
    pub cancel: Arc<AtomicBool>,
}

impl Review {
    pub fn new(id: u64, dir: PathBuf) -> Self {
        Self {
            id,
            dir,
            files: None,
            entries: Vec::new(),
            done: false,
            open: None,
            link: String::new(),
            keep_audio: true,
            replace: false,
            dirty: false,
            cancel: Arc::default(),
        }
    }

    /// Writes the review to `config`. Only a finished scan is saved, so an
    /// interrupted one never drops what an earlier one found.
    pub fn save(&self, config: &Path) -> Result<(), String> {
        if !self.done {
            return Ok(());
        }
        let files = self
            .entries
            .iter()
            .filter(|e| e.error.is_none())
            .filter_map(|e| {
                Some(SavedFile {
                    path: e.source.path.strip_prefix(&self.dir).ok()?.to_path_buf(),
                    size: e.stamp.0,
                    modified: e.stamp.1,
                    group: e.group,
                    found: e.found.clone(),
                    candidates: e.candidates.clone(),
                    checked: e.checked,
                    picked: e.hit.clone().filter(|_| e.chosen),
                    link: e.link.clone(),
                })
            })
            .collect();
        let saved = Saved { dir: self.dir.clone(), keep_audio: self.keep_audio, replace: self.replace, files };
        let json = serde_json::to_vec(&saved).map_err(|e| e.to_string())?;
        let path = saved_path(config, &self.dir);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn count(&self, group: Group) -> usize {
        self.entries.iter().filter(|e| e.group == group).count()
    }

    /// What adding the review to the queue does with each file.
    pub fn items(&self) -> Vec<RebuildItem> {
        self.entries.iter().filter_map(|e| item(e, self.keep_audio, self.replace)).collect()
    }

    /// The add button's text: how many files are added, and how.
    pub fn add_label(&self) -> String {
        let items = self.items();
        let count = |action| items.iter().filter(|i| i.action == action).count();
        let parts: Vec<String> = [(Action::Keep, "copied"), (Action::Download, "downloaded"), (Action::Replace, "replaced if better")]
            .into_iter()
            .map(|(action, what)| (count(action), what))
            .filter(|&(n, _)| n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect();
        match parts.len() {
            0 => "Add to queue".into(),
            1 => format!("Add {} to queue ({})", items.len(), parts[0].split_once(' ').map_or("", |p| p.1)),
            _ => format!("Add {} to queue ({})", items.len(), parts.join(", ")),
        }
    }

    /// A warning when downloads would have less quality than most of the
    /// checked files (the median bitrate).
    pub fn quality_note(&self) -> Option<String> {
        if self.keep_audio {
            return None;
        }
        let mut kbps: Vec<u32> =
            self.entries.iter().filter(|e| e.checked && e.group != Group::FromDropdl).filter_map(|e| e.source.kbps).collect();
        kbps.sort_unstable();
        let median = *kbps.get(kbps.len() / 2)?;
        (median >= HIGH_KBPS).then(|| {
            format!("Most of these files are {median} kbps. Downloads are AAC at 128 kbps, or 256 kbps with YouTube Premium.")
        })
    }
}

impl Entry {
    /// The YouTube Music song: the match, or a dropdl file's own id.
    pub fn video_id(&self) -> Option<String> {
        self.source.own_id.clone().or_else(|| self.hit.as_ref().and_then(video_id))
    }

    /// "5:27 → 5:21" when both lengths are known: why a file isn't found.
    pub fn lengths(&self) -> Option<String> {
        let hit = self.hit.as_ref()?;
        Some(format!("{} → {}", ytm::clock(self.source.seconds?), ytm::clock(hit.seconds?)))
    }

    /// Uses a song picked by hand, or from a pasted link, and checks the file.
    pub fn choose(&mut self, hit: Hit, link: Option<String>) {
        self.hit = Some(hit);
        self.chosen = true;
        self.checked = true;
        self.link = link;
    }

    /// Takes the user's choices from a saved review.
    fn restore_choices(&mut self, saved: &SavedFile) {
        match &saved.picked {
            Some(hit) => self.choose(hit.clone(), saved.link.clone()),
            None => self.checked = saved.checked,
        }
    }
}

/// Where a folder's review is saved: named by a hash of its path (FNV-1a,
/// stable across Rust versions, unlike `DefaultHasher`).
fn saved_path(config: &Path, dir: &Path) -> PathBuf {
    let hash = dir.to_string_lossy().bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    config.join(format!("rebuild-{hash:016x}.json"))
}

/// The saved review of `dir`, if there is one.
pub fn load(config: &Path, dir: &Path) -> Option<Saved> {
    let saved: Saved = serde_json::from_slice(&std::fs::read(saved_path(config, dir)).ok()?).ok()?;
    (saved.dir == dir).then_some(saved)
}

impl Saved {
    /// The saved files by path relative to the folder.
    pub fn files(self) -> HashMap<PathBuf, SavedFile> {
        self.files.into_iter().map(|f| (f.path.clone(), f)).collect()
    }
}

fn stamp(path: &Path) -> (u64, u64) {
    let Ok(meta) = std::fs::metadata(path) else { return (0, 0) };
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    (meta.len(), modified)
}

/// A review entry from a saved one, without searching.
fn restored(source: Source, saved: &SavedFile, library: &Path) -> Entry {
    let result = match (saved.group, saved.found.clone()) {
        (Group::Found, Some(h)) => Match::Found(h),
        (Group::Probable, Some(h)) => Match::Probable(h),
        (Group::OtherVersion, Some(h)) => Match::OtherVersion(h),
        _ => Match::NotFound,
    };
    let mut entry = entry(source, Ok(result), saved.candidates.clone(), library);
    entry.restore_choices(saved);
    entry
}

/// A song from a pasted YouTube or YouTube Music link, as a result
/// without title or length.
pub fn pasted_song(text: &str) -> Option<Hit> {
    let text = text.trim();
    let rest = text.split("://").nth(1).unwrap_or(text);
    let (host, path) = rest.split_once('/')?;
    let host = host.strip_prefix("www.").or_else(|| host.strip_prefix("m.")).unwrap_or(host);
    let id = match host {
        "youtu.be" => path.split(['?', '#']).next()?,
        "youtube.com" | "music.youtube.com" => {
            let query = path.strip_prefix("watch?")?;
            query.split('&').find_map(|p| p.strip_prefix("v="))?.split('#').next()?
        }
        _ => return None,
    };
    let valid = id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then(|| Hit {
        kind: ytm::Kind::Song,
        title: String::new(),
        subtitle: "pasted link".into(),
        artist: String::new(),
        seconds: None,
        album: None,
        explicit: false,
        thumb: None,
        url: format!("https://music.youtube.com/watch?v={id}"),
    })
}

/// Whether a file can keep its audio: `tags.rs` writes MP3 and M4A.
pub fn can_keep(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    matches!(ext.as_deref(), Some("mp3" | "m4a"))
}

pub fn video_id(hit: &Hit) -> Option<String> {
    match music::classify(&hit.url)? {
        Link::Song(id) => Some(id),
        _ => None,
    }
}

/// The rebuild item for a review entry, if it's added.
fn item(entry: &Entry, keep_audio: bool, replace: bool) -> Option<RebuildItem> {
    let source = entry.source.path.clone();
    let album = entry.hit.as_ref().and_then(|h| h.album.clone());
    if replace && entry.upgradable {
        let video_id = entry.video_id()?;
        return Some(RebuildItem { source, video_id, album, action: Action::Replace });
    }
    if !entry.checked || entry.group == Group::FromDropdl {
        return None;
    }
    let hit = entry.hit.as_ref()?;
    let video_id = video_id(hit)?;
    // Another version's tags (and synced lyrics) would describe other audio:
    // only a song of the same length, or of unknown length, keeps the file.
    let same_length = length_diff(&entry.source, hit).is_none_or(|d| d <= MAX_LENGTH_DIFF);
    let keep = keep_audio && same_length && can_keep(&source);
    Some(RebuildItem { source, video_id, album, action: if keep { Action::Keep } else { Action::Download } })
}

/// A review entry from a file and its search result. `library` is the
/// library root: an M4A there below `LOW_KBPS` is an older dropdl download.
pub fn entry(source: Source, result: Result<Match, String>, candidates: Vec<Hit>, library: &Path) -> Entry {
    let (group, hit, error) = match result {
        _ if source.own_id.is_some() => (Group::FromDropdl, None, None),
        Ok(Match::Found(h)) => (Group::Found, Some(h), None),
        Ok(Match::Probable(h)) => (Group::Probable, Some(h), None),
        Ok(Match::OtherVersion(h)) => (Group::OtherVersion, Some(h), None),
        Ok(Match::NotFound) => (Group::NotFound, None, None),
        Err(e) => (Group::NotFound, None, Some(e)),
    };
    let upgradable = match group {
        Group::FromDropdl => !matches!(source.own_format.as_deref(), Some("141" | tags::FROM_FILE)),
        Group::Found => {
            let m4a = source.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("m4a"));
            m4a && source.path.starts_with(library) && source.kbps.is_some_and(|k| k < LOW_KBPS)
        }
        _ => false,
    };
    let found = hit.clone();
    let checked = group == Group::Found;
    Entry { checked, source, group, hit, upgradable, error, candidates, found, chosen: false, link: None, stamp: (0, 0) }
}

/// Scans `dir` and matches each file in a background thread. Files dropdl
/// tagged aren't searched, and neither are unchanged files of a saved review
/// unless `again` is set; choices made by hand are kept either way.
pub fn spawn(
    dir: PathBuf,
    library: PathBuf,
    saved: HashMap<PathBuf, SavedFile>,
    again: bool,
    cancel: Arc<AtomicBool>,
    send: impl Fn(Event) + Send + 'static,
) {
    std::thread::spawn(move || {
        let paths = files(&dir, &cancel);
        send(Event::Files(paths.len()));
        let mut yt = ytm::Client::new();
        for path in paths {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let source = read(&path);
            let stamp = stamp(&path);
            let saved = path.strip_prefix(&dir).ok().and_then(|p| saved.get(p)).filter(|s| (s.size, s.modified) == stamp);
            let mut entry = match saved {
                Some(saved) if !again => restored(source, saved, &library),
                _ => {
                    let (result, candidates) = match source.own_id {
                        Some(_) => (Ok(Match::NotFound), Vec::new()),
                        None => match find(&mut yt, &source) {
                            Ok((m, candidates)) => (Ok(m), candidates),
                            Err(e) => (Err(e), Vec::new()),
                        },
                    };
                    let mut entry = entry(source, result, candidates, &library);
                    if let Some(saved) = saved.filter(|s| s.picked.is_some()) {
                        entry.restore_choices(saved);
                    }
                    entry
                }
            };
            entry.stamp = stamp;
            send(Event::Entry(Box::new(entry)));
        }
        send(Event::Done);
    });
}

/// Audio files under `dir`, sorted, without following links. Stops early,
/// with what it found, when `cancel` is set.
pub fn files(dir: &Path, cancel: &AtomicBool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() && is_audio(&path) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn is_audio(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    ext.is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
}

/// Reads a file's tags and properties; without tags, the artist and title
/// come from its name ("Artist - Title", "NN Title") and folders
/// (`Artist/Album/…`).
pub fn read(path: &Path) -> Source {
    let mut source = Source { path: path.to_path_buf(), ..Source::default() };
    let (mut artist, mut title) = (None, None);
    if let Ok(file) = lofty::read_from_path(path) {
        let props = file.properties();
        source.seconds = Some(props.duration().as_secs_f64().round() as u32).filter(|&s| s > 0);
        source.kbps = props.audio_bitrate().or(props.overall_bitrate());
        if let Some(tag) = file.primary_tag().or(file.first_tag()) {
            artist = tag.artist().map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
            title = tag.title().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        }
    }
    (source.own_id, source.own_format) = tags::read_own(path);
    if title.is_none() {
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let name = stem.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches([' ', '-', '.', '_']).trim();
        match name.split_once(" - ") {
            Some((a, t)) if artist.is_none() => (artist, title) = (Some(a.trim().into()), Some(t.trim().into())),
            _ => title = Some(name.to_string()),
        }
    }
    let artist = artist.or_else(|| {
        let folder = path.parent()?.parent()?.file_name()?;
        Some(folder.to_string_lossy().to_string())
    });
    source.artists = artist.as_deref().map(split_artists).unwrap_or_default();
    source.title = clean_title(source.artists.first().map_or("", String::as_str), &title.unwrap_or_default());
    source
}

/// "Post Malone/Swae Lee" and "A, B; C" as separate names, without channel
/// suffixes. "AC/DC" becomes "AC" and "DC": matching accepts any one of them.
fn split_artists(s: &str) -> Vec<String> {
    s.split(['/', ',', ';']).map(clean_artist).filter(|a| !a.is_empty()).collect()
}

fn clean_artist(s: &str) -> String {
    let mut s = s.trim();
    for suffix in CHANNEL_SUFFIXES {
        s = s.strip_suffix(suffix).unwrap_or(s).trim();
    }
    s.to_string()
}

/// A title without the artist it repeats ("Nirvana - Lithium",
/// "YOASOBI「アイドル」") and without video notes ("(Official Video)").
fn clean_title(artist: &str, title: &str) -> String {
    let mut t = title.trim().to_string();
    if let (Some(a), Some(b)) = (t.find('「'), t.find('」'))
        && a < b
    {
        t = t[a + '「'.len_utf8()..b].to_string();
    } else if let Some((left, right)) = t.split_once(" - ") {
        let (l, a) = (music::simplify(left), music::simplify(artist));
        if !l.is_empty() && !a.is_empty() && (a.contains(&l) || l.contains(&a)) {
            t = right.to_string();
        }
    }
    for (open, close) in [('(', ')'), ('[', ']')] {
        let mut from = 0;
        while let Some(a) = t[from..].find(open).map(|i| from + i) {
            let Some(b) = t[a..].find(close).map(|i| a + i) else { break };
            let inner = t[a + 1..b].to_lowercase();
            if NOISE_WORDS.iter().any(|w| inner.split(|c: char| !c.is_alphanumeric()).any(|word| word == *w)) {
                t.replace_range(a..=b, "");
            } else {
                from = b + 1;
            }
        }
    }
    let lower = t.to_lowercase();
    for tail in [" official music video", " official video", " official audio"] {
        if lower.ends_with(tail) {
            t.truncate(t.len() - tail.len());
            break;
        }
    }
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The search text for a file: its artists and title.
pub fn query(source: &Source) -> String {
    let mut words = source.artists.clone();
    words.push(source.title.clone());
    words.join(" ")
}

/// Whether a song result names one of the file's artists. A result's
/// subtitle starts with all its artists ("Daft Punk & Julian Casablancas · …").
fn same_artist(source: &Source, hit: &Hit) -> bool {
    let credited = music::simplify(hit.subtitle.split(" · ").next().unwrap_or_default());
    let main = music::simplify(&hit.artist);
    source.artists.iter().map(|a| music::simplify(a)).any(|a| {
        !a.is_empty() && (credited.contains(&a) || (!main.is_empty() && a.contains(&main)))
    })
}

fn length_diff(source: &Source, hit: &Hit) -> Option<u32> {
    Some(source.seconds?.abs_diff(hit.seconds?))
}

/// Picks the result for a file from a song search, safest first. Results
/// without a link (unavailable songs) never match.
pub fn judge(source: &Source, hits: &[Hit]) -> Match {
    let hits: Vec<&Hit> = hits.iter().filter(|h| !h.url.is_empty()).collect();
    let named = |h: &&&Hit| music::same_title(&source.title, &h.title) && same_artist(source, h);
    let candidates: Vec<&Hit> = hits.iter().take(MAX_HITS).filter(named).copied().collect();
    if let Some(hit) = candidates.iter().find(|h| length_diff(source, h).is_some_and(|d| d <= MAX_LENGTH_DIFF)) {
        return Match::Found((*hit).clone());
    }
    if let Some(hit) = candidates.first() {
        return match length_diff(source, hit) {
            Some(_) => Match::OtherVersion((*hit).clone()),
            None => Match::Probable((*hit).clone()),
        };
    }
    let by_length = hits.iter().take(MAX_PROBABLE_HITS).find(|h| {
        same_artist(source, h) && length_diff(source, h).is_some_and(|d| d <= MAX_PROBABLE_LENGTH_DIFF)
    });
    by_length.map_or(Match::NotFound, |h| Match::Probable((*h).clone()))
}

/// A second search text, for files the first one didn't find: fewer
/// artists change which songs come first.
fn fallback_query(source: &Source) -> String {
    match source.artists.as_slice() {
        [first, _, ..] => format!("{first} {}", source.title),
        _ => source.title.clone(),
    }
}

/// Searches YouTube Music for a file and judges the results; a file not
/// found is searched again with `fallback_query`. Also returns the first
/// songs, to pick by hand. A failed search is tried once more.
pub fn find(yt: &mut ytm::Client, source: &Source) -> Result<(Match, Vec<Hit>), String> {
    if source.title.is_empty() {
        return Ok((Match::NotFound, Vec::new()));
    }
    let mut search = |query: &str| {
        yt.search(query, ytm::Kind::Song).or_else(|_| {
            std::thread::sleep(std::time::Duration::from_secs(2));
            yt.search(query, ytm::Kind::Song)
        })
    };
    let first = search(&query(source))?.hits;
    let mut found = judge(source, &first);
    let mut candidates = Vec::new();
    add_candidates(&mut candidates, &first);
    let fallback = fallback_query(source);
    if found == Match::NotFound && fallback != query(source) {
        let second = search(&fallback)?.hits;
        found = judge(source, &second);
        add_candidates(&mut candidates, &second);
    }
    Ok((found, candidates))
}

/// Adds the first songs of a search that have a link and aren't there yet.
fn add_candidates(list: &mut Vec<Hit>, hits: &[Hit]) {
    let new: Vec<Hit> = hits.iter().filter(|h| !h.url.is_empty() && !list.iter().any(|c| c.url == h.url)).take(MAX_CANDIDATES).cloned().collect();
    list.extend(new);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::Lyrics;

    fn hit(title: &str, artists: &str, seconds: u32) -> Hit {
        Hit {
            kind: ytm::Kind::Song,
            title: title.into(),
            subtitle: format!("{artists} · Album · 0:00"),
            artist: artists.split(" & ").next().unwrap().split(", ").next().unwrap().into(),
            seconds: Some(seconds),
            album: Some("MPREb_x".into()),
            explicit: false,
            thumb: None,
            url: format!("https://music.youtube.com/watch?v={}", music::simplify(title)),
        }
    }

    fn source(artist: &str, title: &str, seconds: Option<u32>) -> Source {
        let artists = split_artists(artist);
        let title = clean_title(artists.first().map_or("", String::as_str), title);
        Source { artists, title, seconds, ..Source::default() }
    }

    #[test]
    fn artists() {
        assert_eq!(split_artists("Post Malone/Swae Lee"), ["Post Malone", "Swae Lee"]);
        assert_eq!(split_artists("A, B; C"), ["A", "B", "C"]);
        assert_eq!(split_artists("NirvanaVEVO"), ["Nirvana"]);
        assert_eq!(split_artists("Daft Punk - Topic"), ["Daft Punk"]);
    }

    #[test]
    fn titles() {
        assert_eq!(clean_title("Nirvana", "Nirvana - Lithium (Official Music Video)"), "Lithium");
        assert_eq!(clean_title("YOASOBI", "YOASOBI「アイドル」 Official Music Video"), "アイドル");
        assert_eq!(clean_title("Bad Bunny", "Bad Bunny - Tití Me Preguntó (Video Oficial)"), "Tití Me Preguntó");
        assert_eq!(clean_title("Radiohead", "Karma Police [Official Audio] (HD)"), "Karma Police");
        // Notes that are part of the title stay; so does a dash that isn't the artist.
        assert_eq!(clean_title("Ice Cube", "Check Yo Self (Remix)"), "Check Yo Self (Remix)");
        assert_eq!(clean_title("Nujabes", "Luv (sic) pt4"), "Luv (sic) pt4");
        assert_eq!(clean_title("Someone", "Song - Remastered 2009"), "Song - Remastered 2009");
        // "audio" only as a whole word.
        assert_eq!(clean_title("X", "Audiotape (Audiophile Mix)"), "Audiotape (Audiophile Mix)");
    }

    #[test]
    fn found() {
        let hits = [hit("Lithium (Live)", "Nirvana", 300), hit("Lithium", "Nirvana", 258)];
        let m = judge(&source("Nirvana", "Lithium", Some(257)), &hits);
        assert!(matches!(m, Match::Found(h) if h.title == "Lithium"));
        // Several artists: any one of them, in either direction.
        let hits = [hit("Sunflower", "Post Malone & Swae Lee", 158)];
        assert!(matches!(judge(&source("Swae Lee/Post Malone", "Sunflower", Some(158)), &hits), Match::Found(_)));
        // A title that only starts alike, with the same length.
        let hits = [hit("BUTAKA (REMIX) (feat. Neo Pistea)", "Bhavi, Akapellah & Aleman", 256)];
        assert!(matches!(judge(&source("Bhavi/Akapellah", "BUTAKA REMIX (feat. Neo Pistea)", Some(256)), &hits), Match::Found(_)));
    }

    #[test]
    fn other_version_and_probable() {
        // Same title and artist, 149 s apart: a live version against the studio one.
        let hits = [hit("Un Día Sin Sexo", "Mar de Copas", 249)];
        assert!(matches!(judge(&source("Mar de Copas", "Un Día Sin Sexo", Some(398)), &hits), Match::OtherVersion(_)));
        // No length to compare.
        assert!(matches!(judge(&source("Mar de Copas", "Un Día Sin Sexo", None), &hits), Match::Probable(_)));
        // Another language: artist and length within 1 s, in the first results.
        let hits = [hit("アイドル", "YOASOBI", 214)];
        assert!(matches!(judge(&source("YOASOBI", "Idol", Some(213)), &hits), Match::Probable(_)));
        assert_eq!(judge(&source("YOASOBI", "Idol", Some(211)), &hits), Match::NotFound);
    }

    #[test]
    fn not_found() {
        // Another artist with the same title (a member's solo song).
        let hits = [hit("EXTASIS", "MILLONARIO", 290)];
        assert_eq!(judge(&source("Cartel De Santa", "Extasis", Some(290)), &hits), Match::NotFound);
        // A fan's upload: the uploader isn't the artist.
        let hits = [hit("Karma Police", "Radiohead", 265)];
        assert_eq!(judge(&source("Rob Omodo", "Radiohead - Karma Police LIVE", Some(345)), &hits), Match::NotFound);
        // Unavailable songs have no link.
        let mut gone = hit("Lithium", "Nirvana", 258);
        gone.url.clear();
        assert_eq!(judge(&source("Nirvana", "Lithium", Some(258)), &[gone]), Match::NotFound);
        // Only the first results count.
        let mut hits: Vec<Hit> = (0..MAX_HITS).map(|i| hit(&format!("Other {i}"), "Nirvana", 100)).collect();
        hits.push(hit("Lithium", "Nirvana", 258));
        assert_eq!(judge(&source("Nirvana", "Lithium", Some(258)), &hits), Match::NotFound);
    }

    fn entry_for(path: &str, own: Option<(&str, &str)>, kbps: u32, result: Result<Match, String>) -> Entry {
        let source = Source {
            path: path.into(),
            artists: vec!["Nirvana".into()],
            title: "Lithium".into(),
            seconds: Some(258),
            kbps: Some(kbps),
            own_id: own.map(|o| o.0.into()),
            own_format: own.map(|o| o.1.into()),
        };
        entry(source, result, Vec::new(), Path::new("/lib"))
    }

    #[test]
    fn groups_and_actions() {
        let found = || Ok(Match::Found(hit("Lithium", "Nirvana", 258)));
        let e = entry_for("/rip/a.mp3", None, 320, found());
        assert_eq!((e.group, e.checked, e.upgradable), (Group::Found, true, false));
        let i = item(&e, true, false).unwrap();
        assert_eq!((i.action, i.video_id.as_str(), i.album.as_deref()), (Action::Keep, "lithium", Some("MPREb_x")));
        assert_eq!(item(&e, false, false).unwrap().action, Action::Download);
        // Only MP3 and M4A keep their audio.
        assert_eq!(item(&entry_for("/rip/a.flac", None, 900, found()), true, false).unwrap().action, Action::Download);
        // Other versions are downloaded, never tagged as the found song; probable ones start unchecked.
        let other = entry_for("/rip/a.mp3", None, 320, Ok(Match::OtherVersion(hit("Lithium", "Nirvana", 300))));
        assert!(!other.checked && item(&other, true, false).is_none());
        let mut other = other;
        other.checked = true;
        assert_eq!(item(&other, true, false).unwrap().action, Action::Download);
        let probable = entry_for("/rip/a.mp3", None, 320, Ok(Match::Probable(hit("Lithium", "Nirvana", 258))));
        assert_eq!((probable.group, probable.checked), (Group::Probable, false));
        let failed = entry_for("/rip/a.mp3", None, 320, Err("offline".into()));
        assert_eq!((failed.group, failed.error.as_deref()), (Group::NotFound, Some("offline")));
        assert!(item(&failed, true, true).is_none());
    }

    #[test]
    fn chosen_by_hand() {
        let mut e = entry_for("/rip/a.mp3", None, 320, Ok(Match::NotFound));
        assert!(item(&e, true, false).is_none());
        // Same length: keeps the audio. Another length, or a pasted link of unknown length.
        e.choose(hit("Lithium", "Nirvana", 259), None);
        assert_eq!(item(&e, true, false).unwrap().action, Action::Keep);
        e.choose(hit("Lithium", "Nirvana", 300), None);
        assert_eq!(item(&e, true, false).unwrap().action, Action::Download);
        e.choose(pasted_song("https://youtu.be/zKSsP2084nU?si=x").unwrap(), Some("https://youtu.be/zKSsP2084nU?si=x".into()));
        let i = item(&e, true, false).unwrap();
        assert_eq!((i.action, i.video_id.as_str(), i.album), (Action::Keep, "zKSsP2084nU", None));
    }

    #[test]
    fn saved_review() {
        let (dir, file) = fixture_copy("saved-review", "Nirvana/Nevermind/05 Lithium.mp3", "mp3");
        let config = dir.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let found = hit("Lithium", "Nirvana", 258);
        let scan = |saved, again| {
            let (tx, rx) = std::sync::mpsc::channel();
            spawn(dir.clone(), "/lib".into(), saved, again, Arc::default(), move |e| {
                if let Event::Entry(e) = e {
                    tx.send(*e).unwrap();
                }
            });
            rx.iter().collect::<Vec<Entry>>()
        };
        let mut review = Review::new(1, dir.clone());
        let mut e = entry(read(&file), Ok(Match::Probable(found.clone())), vec![found.clone()], Path::new("/lib"));
        e.stamp = stamp(&file);
        e.choose(pasted_song("youtu.be/zKSsP2084nU").unwrap(), Some("youtu.be/zKSsP2084nU".into()));
        review.entries.push(e);
        review.keep_audio = false;
        // Nothing is saved before the scan ends.
        review.save(&config).unwrap();
        assert!(load(&config, &dir).is_none());
        review.done = true;
        review.save(&config).unwrap();
        let saved = load(&config, &dir).unwrap();
        assert!(!saved.keep_audio);
        assert!(load(&config, &config).is_none(), "another folder");

        // Unchanged: restored without searching (a search would fail offline or differ).
        let entries = scan(saved.files(), false);
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!((e.group, e.chosen, e.checked), (Group::Probable, true, true));
        assert_eq!((e.found.as_ref(), e.candidates.len()), (Some(&found), 1));
        assert_eq!(e.video_id().as_deref(), Some("zKSsP2084nU"));
        assert_eq!(e.link.as_deref(), Some("youtu.be/zKSsP2084nU"));

        // A changed file has another stamp, so it is searched again (not here: tests stay offline).
        let files = load(&config, &dir).unwrap().files();
        let saved = &files[Path::new("Nirvana/Nevermind/05 Lithium.mp3")];
        assert_eq!((saved.size, saved.modified), stamp(&file));
        std::fs::write(&file, b"changed").unwrap();
        assert_ne!((saved.size, saved.modified), stamp(&file));
    }

    #[test]
    fn pasted_links() {
        let id = |text: &str| pasted_song(text).and_then(|h| video_id(&h));
        for text in [
            "https://music.youtube.com/watch?v=zKSsP2084nU&list=OLAK5uy_x",
            "https://www.youtube.com/watch?feature=share&v=zKSsP2084nU",
            "youtu.be/zKSsP2084nU",
            " https://m.youtube.com/watch?v=zKSsP2084nU#t=3 ",
        ] {
            assert_eq!(id(text).as_deref(), Some("zKSsP2084nU"), "{text}");
        }
        for text in ["https://music.youtube.com/browse/MPREb_x", "https://youtu.be/short", "https://example.com/watch?v=zKSsP2084nU", "Lithium"] {
            assert_eq!(id(text), None, "{text}");
        }
    }

    #[test]
    fn candidates_and_fallback() {
        let mut list = Vec::new();
        let mut unavailable = hit("Gone", "Nirvana", 1);
        unavailable.url.clear();
        let hits: Vec<Hit> = (0..8).map(|i| hit(&format!("Song {i}"), "Nirvana", 200)).collect();
        add_candidates(&mut list, &[vec![unavailable], hits.clone()].concat());
        assert_eq!(list, hits[..MAX_CANDIDATES]);
        add_candidates(&mut list, &[hits[0].clone(), hit("Other", "Nirvana", 1)]);
        assert_eq!(list.len(), MAX_CANDIDATES + 1);

        let mut source = Source { artists: vec!["Daft Punk".into(), "Pharrell Williams".into()], title: "Get Lucky".into(), ..Default::default() };
        assert_eq!(fallback_query(&source), "Daft Punk Get Lucky");
        source.artists.truncate(1);
        assert_eq!(fallback_query(&source), "Get Lucky");
    }

    #[test]
    fn upgrades() {
        // A dropdl file in 140: replaced only when asked.
        let e = entry_for("/lib/a.m4a", Some(("abc", "140")), 130, Ok(Match::NotFound));
        assert_eq!((e.group, e.upgradable), (Group::FromDropdl, true));
        assert!(item(&e, true, false).is_none());
        let i = item(&e, true, true).unwrap();
        assert_eq!((i.action, i.video_id.as_str(), i.album), (Action::Replace, "abc", None));
        // Already 141, or audio kept from a file: nothing to gain.
        assert!(!entry_for("/lib/a.m4a", Some(("abc", "141")), 260, Ok(Match::NotFound)).upgradable);
        assert!(!entry_for("/lib/a.mp3", Some(("abc", "file")), 320, Ok(Match::NotFound)).upgradable);
        // An older dropdl download (no own tags) in the library, at 128 kbps.
        let found = || Ok(Match::Found(hit("Lithium", "Nirvana", 258)));
        let old = entry_for("/lib/Nirvana/Nevermind (1991)/05 - Lithium.m4a", None, 130, found());
        assert!(old.upgradable);
        assert_eq!(item(&old, true, true).unwrap().action, Action::Replace);
        assert_eq!(item(&old, true, false).unwrap().action, Action::Keep);
        // Outside the library, or at a higher bitrate: not a dropdl download.
        assert!(!entry_for("/rip/a.m4a", None, 130, found()).upgradable);
        assert!(!entry_for("/lib/a.m4a", None, 256, found()).upgradable);
    }

    #[test]
    fn add_label() {
        let mut review = Review::new(1, "/rip".into());
        assert_eq!(review.add_label(), "Add to queue");
        let found = || Ok(Match::Found(hit("Lithium", "Nirvana", 258)));
        review.entries = vec![entry_for("/rip/a.mp3", None, 320, found()), entry_for("/rip/b.mp3", None, 320, found())];
        assert_eq!(review.add_label(), "Add 2 to queue (copied)");
        review.entries.push(entry_for("/rip/c.flac", None, 900, found()));
        review.entries.push(entry_for("/lib/d.m4a", Some(("abc", "140")), 130, Ok(Match::NotFound)));
        review.replace = true;
        assert_eq!(review.add_label(), "Add 4 to queue (2 copied, 1 downloaded, 1 replaced if better)");
        assert_eq!(review.entries[0].lengths().as_deref(), Some("4:18 → 4:18"));
        assert_eq!(review.entries[3].lengths(), None);
    }

    #[test]
    fn quality_note() {
        let mut review = Review::new(1, "/rip".into());
        let found = || Ok(Match::Found(hit("Lithium", "Nirvana", 258)));
        review.entries = vec![entry_for("/rip/a.mp3", None, 320, found()), entry_for("/rip/b.mp3", None, 320, found())];
        assert_eq!(review.quality_note(), None, "files keep their audio");
        review.keep_audio = false;
        assert!(review.quality_note().is_some_and(|n| n.starts_with("Most of these files are 320 kbps")));
        review.entries = vec![entry_for("/rip/a.m4a", None, 130, found())];
        assert_eq!(review.quality_note(), None);
    }

    /// Matches every file of a folder against the live service, read-only, and
    /// prints what it found. Needs network. Run with:
    /// `DROPDL_REBUILD_DIR=<folder> cargo test rebuild::tests::live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live() {
        let Ok(dir) = std::env::var("DROPDL_REBUILD_DIR") else {
            println!("DROPDL_REBUILD_DIR not set");
            return;
        };
        let mut yt = ytm::Client::new();
        let mut counts = std::collections::BTreeMap::new();
        for path in files(Path::new(&dir), &AtomicBool::new(false)) {
            let source = read(&path);
            let (kind, hit) = match find(&mut yt, &source).map(|f| f.0) {
                _ if source.own_id.is_some() => ("from dropdl", None),
                Ok(Match::Found(h)) => ("found", Some(h)),
                Ok(Match::Probable(h)) => ("probable", Some(h)),
                Ok(Match::OtherVersion(h)) => ("other version", Some(h)),
                Ok(Match::NotFound) => ("not found", None),
                Err(e) => {
                    println!("error: {e}");
                    ("error", None)
                }
            };
            *counts.entry(kind).or_insert(0) += 1;
            if kind != "found" {
                let got = hit.map(|h| format!("{} | {}", h.title, h.subtitle)).unwrap_or_default();
                println!("{kind}: {} – {} ({:?} s) -> {got}", source.artists.join("/"), source.title, source.seconds);
            }
        }
        println!("{counts:?}");
    }

    /// A copy of a silent fixture under a temporary folder, at `rel`.
    fn fixture_copy(test: &str, rel: &str, ext: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("dropdl-rebuild-{test}"));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(format!("{}/tests/fixtures/audio/silence.{ext}", env!("CARGO_MANIFEST_DIR")), &path).unwrap();
        (dir, path)
    }

    #[test]
    fn scan_and_read() {
        let (dir, untagged) = fixture_copy("scan", "Nirvana/Nevermind/05 Lithium.mp3", "mp3");
        let named = dir.join("loose/Radiohead - Karma Police.m4a");
        std::fs::create_dir_all(named.parent().unwrap()).unwrap();
        std::fs::copy(format!("{}/tests/fixtures/audio/silence.m4a", env!("CARGO_MANIFEST_DIR")), &named).unwrap();
        std::fs::write(dir.join("loose/cover.jpg"), b"x").unwrap();
        std::fs::write(dir.join("loose/notes.txt"), b"x").unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(files(&dir, &cancel), [untagged.clone(), named.clone()]);

        // The silent fixtures carry no artist or title: names and folders are used.
        let s = read(&untagged);
        assert_eq!((s.artists.as_slice(), s.title.as_str()), (&["Nirvana".to_string()][..], "Lithium"));
        assert_eq!(s.seconds, Some(1));
        assert!(s.kbps.is_some());
        assert_eq!(s.own_id, None);
        let s = read(&named);
        assert_eq!((s.artists.as_slice(), s.title.as_str()), (&["Radiohead".to_string()][..], "Karma Police"));

        // A file dropdl tagged is known by its own tags.
        let album = crate::ytm::fixture_album("ram");
        tags::write(&named, &album, &album.tracks[0], None, &Lyrics::NotFound, Some("140")).unwrap();
        let s = read(&named);
        assert_eq!((s.own_id, s.own_format.as_deref()), (album.tracks[0].video_id.clone(), Some("140")));
        assert_eq!(s.title, "Give Life Back to Music");

        cancel.store(true, Ordering::Relaxed);
        assert!(files(&dir, &cancel).is_empty());
    }
}
