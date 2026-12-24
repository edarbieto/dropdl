//! Music library mode: YouTube Music songs and albums become
//! `Album Artist/Album (Year)/01 - Title.ext`, tagged by dropdl. Existing
//! tracks are skipped before downloading. Rules in docs/music-library.md.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::check::Outcome;
use crate::job::{self, AudioFormat, Event, Mode, Request, Tools};
use crate::music::{self, Album, Link, Track};
use crate::lyrics::Lyrics;
use crate::{lyrics, musicbrainz, rebuild, replaygain, tags, ytm};

/// Longest file or folder name in bytes, to stay within Windows path limits.
const MAX_NAME: usize = 120;
/// Names Windows reserves for devices, also with an extension ("CON.txt").
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Library root: `dropdl` in the user's Music folder, or `fallback` (the
/// output folder) where the system has none.
pub fn root(fallback: &Path) -> PathBuf {
    dirs::audio_dir().map(|d| d.join("dropdl")).unwrap_or_else(|| fallback.to_path_buf())
}

/// Whether a request goes through library mode: audio from any YouTube
/// Music link it understands (song, album, album playlist, artist, playlist).
pub fn handles(url: &str, mode: Mode) -> bool {
    job::wants_audio(url, mode) && music::classify(url).is_some()
}

/// Album links of an artist's releases, newest first as on the artist page.
fn release_links(artist: &ytm::Artist) -> Result<Vec<String>, String> {
    if artist.releases.is_empty() {
        return Err("No albums or singles found for this artist".into());
    }
    Ok(artist.releases.iter().map(|id| format!("https://music.youtube.com/browse/{id}")).collect())
}

/// Queues every album, single and EP of an artist as its own album job.
fn queue_artist(channel: &str, on_event: &mut impl FnMut(Event)) -> Result<(), String> {
    on_event(Event::Processing("Looking up releases".into()));
    let artist = ytm::Client::new().artist(channel)?;
    on_event(Event::Progress { frac: None, item: None, title: artist.name.clone() });
    let links = release_links(&artist)?;
    on_event(Event::Log(format!("{}: queued {} releases", artist.name, links.len())));
    on_event(Event::Enqueue(links));
    Ok(())
}

/// A file or folder name that every platform accepts: characters Windows
/// forbids become `_`, trailing dots and spaces are removed, Windows device
/// names get a `_`, and long names are shortened. Tags keep the original text.
pub fn sanitize(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    if s.len() > MAX_NAME {
        let end = (0..=MAX_NAME).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0);
        s.truncate(end);
    }
    let mut s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        s.push('_');
    }
    let stem = s.split('.').next().unwrap_or("").trim_end();
    if RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r)) {
        s.push('_');
    }
    s
}

/// `Album Artist/Album (Year)`, relative to the output folder.
pub fn album_dir(album: &Album) -> PathBuf {
    let artist = if album.artists.is_empty() { "Unknown Artist".to_string() } else { album.artists.join(", ") };
    let year = album.date.as_deref().and_then(|d| d.get(..4)).filter(|y| y.bytes().all(|b| b.is_ascii_digit()));
    let name = match year {
        Some(year) => format!("{} ({year})", album.title),
        None => album.title.clone(),
    };
    PathBuf::from(sanitize(&artist)).join(sanitize(&name))
}

/// "Album Artist – Album", the name of an album job.
fn album_label(album: &Album) -> String {
    format!("{} – {}", album.artists.join(", "), album.title)
}

/// `01 - Title.ext`, or `1-01 - Title.ext` on a multi-disc album.
pub fn file_name(album: &Album, track: &Track, ext: &str) -> String {
    let number = if album.discs > 1 {
        format!("{}-{:02}", track.disc, track.number)
    } else {
        format!("{:02}", track.number)
    };
    format!("{}.{ext}", sanitize(&format!("{number} - {}", track.title)))
}

/// The tracks a link asks for: the song itself, or the whole album.
pub fn select(album: &Album, link: &Link) -> Option<Vec<usize>> {
    match link {
        Link::Song(id) => album.tracks.iter().position(|t| t.video_id.as_deref() == Some(id)).map(|i| vec![i]),
        _ => Some((0..album.tracks.len()).collect()),
    }
}

/// The file of a track in either format: one library, one copy per song.
fn existing(dir: &Path, album: &Album, track: &Track) -> Option<PathBuf> {
    ["m4a", "mp3"].into_iter().map(|ext| dir.join(file_name(album, track, ext))).find(|p| p.exists())
}

fn extension(format: AudioFormat) -> &'static str {
    match format {
        AudioFormat::M4a => "m4a",
        AudioFormat::Mp3 => "mp3",
    }
}

/// Looks up the album of a link and the tracks to download.
fn lookup(link: &Link, cancel: &AtomicBool, log: &impl Fn(String)) -> Result<(Album, Vec<usize>), String> {
    let mut yt = ytm::Client::new();
    let ids = music::album_ids(&mut yt, link)?;
    let id = ids.first().ok_or("YouTube Music: no album found")?;
    let album = music::album(&mut yt, id, cancel, log)?;
    let selected = select(&album, link).ok_or("YouTube Music: the song is not in its album's track list")?;
    Ok((album, selected))
}

/// Downloads a song or an album into the library layout. Falls back to a
/// plain yt-dlp download when the album lookup fails.
pub fn run(
    req: &Request,
    tools: &Tools,
    pid: &Arc<Mutex<Option<u32>>>,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(Event),
) -> Result<(), String> {
    let link = music::classify(&req.url).ok_or("not a YouTube Music link")?;
    match &link {
        Link::Artist(channel) => return queue_artist(channel, &mut on_event),
        Link::Playlist(list) => return run_playlist(req, tools, pid, cancel, list, &mut on_event),
        _ => {}
    }
    on_event(Event::Processing("Looking up album".into()));
    let lines = RefCell::new(Vec::new());
    let found = lookup(&link, cancel, &|line| lines.borrow_mut().push(line));
    for line in lines.take() {
        on_event(Event::Log(line));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let (album, selected) = match found {
        Ok(found) => found,
        Err(e) => {
            on_event(Event::Log(format!("{e}; downloading without the library layout")));
            return job::run(req, tools, pid, on_event);
        }
    };

    if !matches!(link, Link::Song(_)) {
        on_event(Event::Collection(album_label(&album)));
    }
    let total = selected.len() as u32;
    let tracks: Vec<_> = selected.iter().enumerate().map(|(i, &t)| (t, (i as u32 + 1, total))).collect();
    download_tracks(req, tools, pid, cancel, &album, &tracks, &mut on_event)?.result(total, "tracks")
}

/// Failed tracks or files of a job, and the last download error, which tells
/// the user why (rate limit, login).
#[derive(Default)]
struct Failures {
    count: u32,
    reason: Option<String>,
}

impl Failures {
    fn add(&mut self, n: u32) {
        self.count += n;
    }

    fn add_error(&mut self, e: String) {
        self.count += 1;
        self.reason = Some(e);
    }

    fn merge(&mut self, other: Failures) {
        self.count += other.count;
        if other.reason.is_some() {
            self.reason = other.reason;
        }
    }

    fn result(self, total: u32, what: &str) -> Result<(), String> {
        match (self.count, self.reason) {
            (0, _) => Ok(()),
            (n, Some(e)) => Err(format!("{n} of {total} {what} failed: {e}")),
            (n, None) => Err(format!("{n} of {total} {what} failed (see Log)")),
        }
    }
}

/// Downloads tracks of an album into its library folder, skipping existing
/// files. Each entry is a track index and the `(i, n)` shown as progress.
/// Returns the failed tracks; `Err` only when cancelled.
fn download_tracks(
    req: &Request,
    tools: &Tools,
    pid: &Arc<Mutex<Option<u32>>>,
    cancel: &AtomicBool,
    album: &Album,
    tracks: &[(usize, (u32, u32))],
    on_event: &mut impl FnMut(Event),
) -> Result<Failures, String> {
    let dir = req.out_dir.join(album_dir(album));
    let ext = extension(req.audio_format);
    let mut cover = None;
    let mut failed = Failures::default();
    for &(t, item) in tracks {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let track = &album.tracks[t];
        let path = dir.join(file_name(album, track, ext));
        let item = Some(item);
        on_event(Event::Progress { frac: None, item, title: track.title.clone() });
        if let Some(found) = existing(&dir, album, track) {
            on_event(Event::Log(format!("exists, skipped: {}", found.display())));
            on_event(Event::Skipped(found));
            continue;
        }
        let Some(id) = &track.video_id else {
            on_event(Event::Log(format!("not available on YouTube Music: {}", track.title)));
            failed.add(1);
            continue;
        };
        let mut forward = |event| match event {
            Event::Progress { frac, .. } => on_event(Event::Progress { frac, item, title: track.title.clone() }),
            other => on_event(other),
        };
        let track_req = Request {
            url: format!("https://music.youtube.com/watch?v={id}"),
            mode: Mode::Audio,
            audio_format: req.audio_format,
            out_dir: dir.clone(),
            browser: req.browser.clone(),
            template: Some(format!(".dropdl-{id}.%(ext)s")),
            synced_lyrics: req.synced_lyrics,
        };
        match download(&track_req, tools, pid, album, track, &path, &mut cover, &mut forward) {
            Ok(()) => on_event(Event::Done(path)),
            Err(_) if cancel.load(Ordering::Relaxed) => return Err("cancelled".into()),
            Err(e) => {
                on_event(Event::Log(format!("{}: {e}", track.title)));
                failed.add_error(e);
            }
        }
    }
    if dir.is_dir() {
        replay_gain(&tools.ffmpeg, std::slice::from_ref(&dir), cancel, on_event)?;
    }
    // Folders of an album that got no file at all.
    let _ = std::fs::remove_dir(&dir);
    let _ = dir.parent().map(std::fs::remove_dir);
    Ok(failed)
}

/// What a rebuild does with a file.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    /// Copies the file into the library with dropdl's tags (MP3 and M4A).
    Keep,
    /// Downloads the song into the library.
    Download,
    /// Downloads a dropdl file's song again and replaces the file only with
    /// better audio.
    Replace,
}

/// A file of a rebuild and the song it matched.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RebuildItem {
    pub source: PathBuf,
    pub video_id: String,
    /// The song's album, when the search result linked it.
    pub album: Option<String>,
    pub action: Action,
}

/// Adds the files of a rebuild to the library, album by album, so each
/// album is looked up once (YouTube Music and MusicBrainz).
pub fn run_rebuild(
    req: &Request,
    tools: &Tools,
    pid: &Arc<Mutex<Option<u32>>>,
    cancel: &AtomicBool,
    items: &[RebuildItem],
    mut on_event: impl FnMut(Event),
) -> Result<(), String> {
    let total = items.len() as u32;
    let mut yt = ytm::Client::new();
    let songs: Vec<Song> = items.iter().map(|i| Song { path: &i.source, video_id: &i.video_id, album: i.album.as_deref() }).collect();
    let (albums, no_album) = by_album(&mut yt, &songs, cancel, &mut on_event)?;
    let mut failed = Failures::default();
    failed.add(no_album);

    for (n, (id, indexes)) in albums.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        on_event(Event::Processing(format!("Looking up album {} of {}", n + 1, albums.len())));
        let lines = RefCell::new(Vec::new());
        let album = music::album(&mut yt, id, cancel, &|line| lines.borrow_mut().push(line));
        for line in lines.take() {
            on_event(Event::Log(line));
        }
        let album = match album {
            Ok(album) => album,
            Err(e) => {
                on_event(Event::Log(e));
                failed.add(indexes.len() as u32);
                continue;
            }
        };
        let dir = req.out_dir.join(album_dir(&album));
        let mut cover = None;
        let mut downloads = Vec::new();
        for &i in indexes {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            let item = &items[i];
            let progress = (i as u32 + 1, total);
            let Some(t) = album.tracks.iter().position(|t| t.video_id.as_deref() == Some(item.video_id.as_str())) else {
                on_event(Event::Log(format!("not in its album's track list: {}", item.source.display())));
                failed.add(1);
                continue;
            };
            let track = &album.tracks[t];
            on_event(Event::Progress { frac: None, item: Some(progress), title: track.title.clone() });
            let result = match item.action {
                Action::Download => {
                    downloads.push((t, progress));
                    continue;
                }
                Action::Keep => match existing(&dir, &album, track) {
                    Some(found) => {
                        on_event(Event::Log(format!("exists, skipped: {}", found.display())));
                        on_event(Event::Skipped(found));
                        continue;
                    }
                    None => keep(&item.source, &dir, &album, track, req.synced_lyrics, &mut cover, &mut on_event),
                },
                Action::Replace => match replace(req, tools, pid, item, &album, track, &mut cover, &mut on_event) {
                    Ok(false) => {
                        on_event(Event::Skipped(item.source.clone()));
                        continue;
                    }
                    other => other.map(|_| item.source.clone()),
                },
            };
            match result {
                Ok(path) => on_event(Event::Done(path)),
                Err(_) if cancel.load(Ordering::Relaxed) => return Err("cancelled".into()),
                Err(e) => {
                    on_event(Event::Log(format!("{}: {e}", item.source.display())));
                    failed.add_error(e);
                }
            }
        }
        cover_file(&dir, &cover, &mut on_event);
        failed.merge(download_tracks(req, tools, pid, cancel, &album, &downloads, &mut on_event)?);
    }
    failed.result(total, "files")
}

/// A file and its YouTube Music song, for `by_album`.
struct Song<'a> {
    path: &'a Path,
    video_id: &'a str,
    /// The song's album browse id, when known.
    album: Option<&'a str>,
}

/// Album browse ids and the indexes of their songs.
type AlbumGroups = Vec<(String, Vec<usize>)>;

/// Groups songs (indexes into `songs`) by album, in order of first
/// appearance, looking up the album of songs without one. Songs without an
/// album are logged and counted as failed.
fn by_album(
    yt: &mut ytm::Client,
    songs: &[Song],
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(Event),
) -> Result<(AlbumGroups, u32), String> {
    let mut albums: AlbumGroups = Vec::new();
    let mut failed = 0;
    for (i, song) in songs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let id = match song.album {
            Some(id) => Some(id.to_string()),
            None => {
                on_event(Event::Processing(format!("Looking up albums [{}/{}]", i + 1, songs.len())));
                yt.song_album(song.video_id).unwrap_or_else(|e| {
                    on_event(Event::Log(e));
                    None
                })
            }
        };
        let Some(id) = id else {
            on_event(Event::Log(format!("no album found: {}", song.path.display())));
            on_event(Event::Outcome(song.path.to_path_buf(), Outcome::Failed));
            failed += 1;
            continue;
        };
        match albums.iter_mut().find(|(a, _)| *a == id) {
            Some((_, list)) => list.push(i),
            None => albums.push((id, vec![i])),
        }
    }
    Ok((albums, failed))
}

/// A link pasted in the library check for some files.
#[derive(Debug, PartialEq)]
pub enum Pasted {
    /// A YouTube Music song or album, used instead of searching for the files.
    YouTube(Link),
    /// A MusicBrainz release or release group, used instead of searching MusicBrainz.
    MusicBrainz(musicbrainz::Pasted),
}

pub fn pasted(text: &str) -> Option<Pasted> {
    if let Some(mb) = musicbrainz::pasted(text) {
        return Some(Pasted::MusicBrainz(mb));
    }
    if let Some(id) = rebuild::pasted_song(text).as_ref().and_then(rebuild::video_id) {
        return Some(Pasted::YouTube(Link::Song(id)));
    }
    match music::classify(text.trim())? {
        link @ (Link::Album(_) | Link::AlbumPlaylist(_)) => Some(Pasted::YouTube(link)),
        _ => None,
    }
}

/// A file to refresh: its song, the song's album when known, and its `DROPDL_FORMAT`.
type Found<'a> = (&'a PathBuf, String, Option<String>, Option<String>);

/// The files matched to a pasted song or album instead of searching: a
/// song link for one file is that song; otherwise each file takes the
/// album's track with its song id or the same title, whatever the length.
fn pinned<'a>(
    yt: &mut ytm::Client,
    paths: &[&'a PathBuf],
    link: &Link,
    failed: &mut u32,
    on_event: &mut impl FnMut(Event),
) -> Result<Vec<Found<'a>>, String> {
    let format = |source: &rebuild::Source| match source.own_id {
        Some(_) => source.own_format.clone(),
        None => inferred_format(source),
    };
    if let (Link::Song(id), &[path]) = (link, paths) {
        return Ok(vec![(path, id.clone(), None, format(&rebuild::read(path)))]);
    }
    on_event(Event::Processing("Reading the pasted album".into()));
    let album_id = music::album_ids(yt, link)?.into_iter().next().ok_or("YouTube Music: no album for the pasted link")?;
    let album = yt.album(&album_id)?;
    let mut used = vec![false; album.tracks.len()];
    let mut found = Vec::new();
    for &path in paths {
        let source = rebuild::read(path);
        let track = album.tracks.iter().enumerate().position(|(i, t)| {
            !used[i] && t.video_id.is_some() && (t.video_id == source.own_id || music::same_title(&t.title, &source.title))
        });
        match track {
            Some(i) => {
                used[i] = true;
                let id = album.tracks[i].video_id.clone().unwrap_or_default();
                found.push((path, id, Some(album_id.clone()), format(&source)));
            }
            None => {
                on_event(Event::Log(format!("not on the pasted album \"{}\": {}", album.title, path.display())));
                on_event(Event::Outcome(path.clone(), Outcome::Failed));
                *failed += 1;
            }
        }
    }
    Ok(found)
}

/// The YouTube Music album of a pasted MusicBrainz release, found by its
/// title and artist.
fn youtube_album(yt: &mut ytm::Client, release: &musicbrainz::Pasted, cancel: &AtomicBool) -> Result<Link, String> {
    let (title, artists) = musicbrainz::named(release, cancel)?;
    let query = format!("{} {title}", artists.first().map_or("", String::as_str));
    let page = yt.search(&query, ytm::Kind::Album)?;
    let hit = pick_album(&page.hits, &title, &artists).ok_or_else(|| format!("YouTube Music: no album \"{title}\" found"))?;
    music::classify(&hit.url).ok_or_else(|| format!("YouTube Music: unexpected album link {}", hit.url))
}

/// The album result with the release's title, else its base title (no
/// "(Deluxe Edition)"), by one of its artists.
fn pick_album<'a>(hits: &'a [ytm::Hit], title: &str, artists: &[String]) -> Option<&'a ytm::Hit> {
    let albums: Vec<&ytm::Hit> = hits
        .iter()
        .filter(|h| h.kind == ytm::Kind::Album)
        .filter(|h| artists.iter().any(|a| music::simplify(&h.subtitle).contains(&music::simplify(a))))
        .collect();
    let exact = albums.iter().find(|h| music::simplify(&h.title) == music::simplify(title));
    exact.or_else(|| albums.iter().find(|h| music::normalize(&h.title) == music::normalize(title))).copied()
}

/// Looks up the tags, cover and lyrics of the library's MP3 and M4A files
/// again and rewrites them, without touching the audio. Files with
/// `DROPDL_ID` use their song; older dropdl files are matched by their tags
/// (found ones only). Albums whose MusicBrainz lookup fails are left as they
/// are, and values the new lookup lacks are kept (`keep_old`). A file whose
/// path changes with the new tags is moved when the new path is free.
/// `only` limits it to some files (the library check's incomplete ones), and
/// `link` is one pasted for them (`pasted`).
pub fn run_refresh(
    req: &Request,
    tools: &Tools,
    only: Option<&[PathBuf]>,
    link: Option<&str>,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(Event),
) -> Result<(), String> {
    let root = &req.out_dir;
    let link = match link {
        Some(text) => Some(pasted(text).ok_or_else(|| format!("not a YouTube Music or MusicBrainz link: {text}"))?),
        None => None,
    };
    on_event(Event::Processing("Reading the library".into()));
    let only: Option<std::collections::HashSet<&PathBuf>> = only.map(|o| o.iter().collect());
    let paths: Vec<PathBuf> = rebuild::files(root, cancel)
        .into_iter()
        .filter(|p| rebuild::can_keep(p) && only.as_ref().is_none_or(|o| o.contains(p)))
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let total = paths.len() as u32;
    // A refresh of the check's songs doesn't look up those that lack only
    // what is measured here (ReplayGain): MusicBrainz has nothing new for them.
    let (local, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| only.is_some() && link.is_none() && tags::missing(p).iter().all(|f| f.local()));
    for path in &local {
        on_event(Event::Log(format!("lacks only ReplayGain, not looked up: {}", path.display())));
        on_event(Event::Outcome(path.clone(), Outcome::Refreshed));
    }
    let mut yt = ytm::Client::new();
    let mut failed = 0;
    let mut found: Vec<Found> = Vec::new();
    let all: Vec<&PathBuf> = paths.iter().collect();
    match &link {
        Some(Pasted::YouTube(link)) => found = pinned(&mut yt, &all, link, &mut failed, &mut on_event)?,
        // Older files take the release's album on YouTube Music, whatever their length.
        Some(Pasted::MusicBrainz(release)) => {
            let older: Vec<&PathBuf> = all.iter().copied().filter(|p| tags::read_own(p).0.is_none()).collect();
            if !older.is_empty() {
                on_event(Event::Processing("Finding the pasted release on YouTube Music".into()));
                match youtube_album(&mut yt, release, cancel) {
                    Ok(album) => found = pinned(&mut yt, &older, &album, &mut failed, &mut on_event)?,
                    Err(e) => {
                        on_event(Event::Log(e));
                        for &path in &older {
                            on_event(Event::Outcome(path.clone(), Outcome::NotOnYouTubeMusic));
                            failed += 1;
                        }
                    }
                }
            }
        }
        None => {}
    }
    let search = !matches!(link, Some(Pasted::YouTube(_)));
    for (i, path) in paths.iter().enumerate().filter(|_| search) {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let source = rebuild::read(path);
        if let Some(id) = source.own_id.clone() {
            found.push((path, id, None, source.own_format));
            continue;
        }
        if link.is_some() {
            continue;
        }
        on_event(Event::Processing(format!("Matching older files [{}/{total}]", i + 1)));
        match rebuild::find(&mut yt, &source) {
            Ok((rebuild::Match::Found(hit), _)) => match rebuild::video_id(&hit) {
                Some(id) => found.push((path, id, hit.album.clone(), inferred_format(&source))),
                None => {
                    on_event(Event::Outcome(path.clone(), Outcome::Failed));
                    failed += 1;
                }
            },
            Ok(_) => {
                on_event(Event::Log(format!("not found on YouTube Music, kept as it is: {}", path.display())));
                on_event(Event::Outcome(path.clone(), Outcome::NotOnYouTubeMusic));
                on_event(Event::Skipped(path.clone()));
            }
            Err(e) => {
                on_event(Event::Log(format!("{}: {e}", path.display())));
                on_event(Event::Outcome(path.clone(), Outcome::Failed));
                failed += 1;
            }
        }
    }
    let songs: Vec<Song> = found.iter().map(|(path, id, album, _)| Song { path, video_id: id, album: album.as_deref() }).collect();
    let (albums, no_album) = by_album(&mut yt, &songs, cancel, &mut on_event)?;
    failed += no_album;

    // Every folder the refresh read or wrote, for ReplayGain at the end.
    let mut dirs: BTreeSet<PathBuf> = paths.iter().chain(&local).filter_map(|p| p.parent()).map(Path::to_path_buf).collect();
    let mut done = 0;
    for (n, (id, indexes)) in albums.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        on_event(Event::Processing(format!("Looking up album {} of {}", n + 1, albums.len())));
        let lines = RefCell::new(Vec::new());
        let log = |line| lines.borrow_mut().push(line);
        let olds: Vec<tags::Old> = indexes.iter().map(|&i| tags::read_old(found[i].0)).collect();
        let album = match &link {
            Some(Pasted::MusicBrainz(release)) => music::album_with(&mut yt, id, release, cancel, &log),
            _ => music::album_checked(&mut yt, id, stored_release(&olds), cancel, &log),
        };
        for line in lines.take() {
            on_event(Event::Log(line));
        }
        let album = match album {
            Ok((album, false)) => album,
            Ok((album, true)) => {
                on_event(Event::Log(format!("MusicBrainz failed, kept as they are for now: {}", album.title)));
                for &i in indexes {
                    on_event(Event::Outcome(found[i].0.clone(), Outcome::Busy));
                    on_event(Event::Skipped(found[i].0.clone()));
                }
                done += indexes.len();
                continue;
            }
            Err(e) => {
                let dir = found[indexes[0]].0.parent().unwrap_or(Path::new(""));
                on_event(Event::Log(format!("{e}: {}", dir.display())));
                indexes.iter().for_each(|&i| on_event(Event::Outcome(found[i].0.clone(), Outcome::Failed)));
                failed += indexes.len() as u32;
                continue;
            }
        };
        let dir = root.join(album_dir(&album));
        let (mut cover, mut in_dir) = (None, false);
        for (&i, old) in indexes.iter().zip(&olds) {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            done += 1;
            let (path, video_id, _, format) = &found[i];
            let Some(track) = album.tracks.iter().find(|t| t.video_id.as_deref() == Some(video_id.as_str())) else {
                on_event(Event::Log(format!("not in its album's track list: {}", path.display())));
                on_event(Event::Outcome((*path).clone(), Outcome::Failed));
                failed += 1;
                continue;
            };
            on_event(Event::Progress { frac: None, item: Some((done as u32, found.len() as u32)), title: track.title.clone() });
            if album.mb.is_none() && old.musicbrainz.is_some() {
                on_event(Event::Log(format!("no MusicBrainz match now, kept as it is: {}", path.display())));
                on_event(Event::Outcome((*path).clone(), Outcome::NoMatch));
                on_event(Event::Skipped((*path).clone()));
                continue;
            }
            let result = tag(path, &album, track, format.as_deref(), req.synced_lyrics, &mut cover, Some(old), &mut on_event)
                .and_then(|()| move_to_layout(root, path, &dir, &album, track, &mut on_event));
            match result {
                Ok(now) => {
                    in_dir |= now.starts_with(&dir);
                    dirs.extend(now.parent().map(Path::to_path_buf));
                    let outcome = if album.mb.is_some() { Outcome::Refreshed } else { Outcome::NoMatch };
                    on_event(Event::Outcome(now.clone(), outcome));
                    on_event(Event::Done(now));
                }
                Err(e) => {
                    on_event(Event::Log(e));
                    on_event(Event::Outcome((*path).clone(), Outcome::Failed));
                    failed += 1;
                }
            }
        }
        if in_dir {
            cover_file(&dir, &cover, &mut on_event);
        }
    }
    // Needs no lookup, so songs MusicBrainz or YouTube Music skipped get it too.
    let dirs: Vec<PathBuf> = dirs.into_iter().filter(|d| d.is_dir()).collect();
    replay_gain(&tools.ffmpeg, &dirs, cancel, &mut on_event)?;
    match failed {
        0 => Ok(()),
        n => Err(format!("{n} of {total} files failed (see Log)")),
    }
}

/// The MusicBrainz release an album's files were tagged from, when those
/// that have one agree on it.
fn stored_release(olds: &[tags::Old]) -> Option<&str> {
    let mut ids = olds.iter().filter_map(|o| o.musicbrainz.as_deref());
    let first = ids.next()?;
    ids.all(|id| id == first).then_some(first)
}

fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default()
}

/// `DROPDL_FORMAT` for a dropdl file from before the tag: M4As copy
/// YouTube's AAC, so their bitrate tells 140 from 141; MP3s were re-encoded.
fn inferred_format(source: &rebuild::Source) -> Option<String> {
    let m4a = ext_of(&source.path) == "m4a";
    let kbps = source.kbps.filter(|_| m4a)?;
    Some(if kbps < rebuild::LOW_KBPS { "140" } else { "141" }.into())
}

/// Moves a file to its path in the library layout when its tags changed it,
/// and removes the folders that leaves empty. A path taken by another file
/// keeps the file where it is. Returns where the file is.
fn move_to_layout(
    root: &Path,
    path: &Path,
    dir: &Path,
    album: &Album,
    track: &Track,
    on_event: &mut impl FnMut(Event),
) -> Result<PathBuf, String> {
    let target = dir.join(file_name(album, track, &ext_of(path)));
    if target == path {
        return Ok(target);
    }
    // Only the case changed: the same file on Windows and macOS.
    let same = target.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
    if !same && let Some(other) = existing(dir, album, track) {
        on_event(Event::Log(format!("{} is taken, kept where it is: {}", other.display(), path.display())));
        return Ok(path.to_path_buf());
    }
    std::fs::create_dir_all(dir).and_then(|()| std::fs::rename(path, &target)).map_err(|e| format!("{}: {e}", target.display()))?;
    on_event(Event::Log(format!("moved: {} → {}", path.display(), target.display())));
    remove_empty_dirs(root, path.parent().unwrap_or(root));
    Ok(target)
}

/// Removes `dir` and its parents up to `root` while they hold nothing but a
/// `cover.jpg`.
fn remove_empty_dirs(root: &Path, dir: &Path) {
    let mut dir = dir.to_path_buf();
    while dir != root && dir.starts_with(root) {
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        let names: Vec<_> = entries.flatten().map(|e| e.file_name()).collect();
        if names.iter().any(|n| n != "cover.jpg") {
            return;
        }
        if !names.is_empty() && std::fs::remove_file(dir.join("cover.jpg")).is_err() {
            return;
        }
        if std::fs::remove_dir(&dir).is_err() {
            return;
        }
        dir.pop();
    }
}

/// Copies a file into the album folder under a temporary name, tags it and
/// renames it. The original is never changed.
fn keep(
    source: &Path,
    dir: &Path,
    album: &Album,
    track: &Track,
    synced_lyrics: bool,
    cover: &mut Option<Option<Vec<u8>>>,
    on_event: &mut impl FnMut(Event),
) -> Result<PathBuf, String> {
    let ext = source.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    if !["m4a", "mp3"].contains(&ext.as_str()) {
        return Err(format!("{ext} files can't keep their audio"));
    }
    let path = dir.join(file_name(album, track, &ext));
    let tmp = dir.join(format!(".dropdl-{}.{ext}", track.video_id.as_deref().unwrap_or("file")));
    let result = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::copy(source, &tmp))
        .map_err(|e| format!("{}: {e}", tmp.display()))
        .and_then(|_| tag(&tmp, album, track, Some(tags::FROM_FILE), synced_lyrics, cover, None, on_event))
        .and_then(|()| std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display())));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map(|()| path)
}

/// Whether a download's format beats a file's: only YouTube Premium's 256 kbps AAC (141) does.
fn better(old: Option<&str>, new: Option<&str>) -> bool {
    new == Some("141") && old != Some("141")
}

/// Downloads a dropdl file's song next to it, in its format, and replaces
/// the file only when the new audio is better; otherwise keeps it. Returns
/// whether it was replaced.
#[allow(clippy::too_many_arguments)]
fn replace(
    req: &Request,
    tools: &Tools,
    pid: &Arc<Mutex<Option<u32>>>,
    item: &RebuildItem,
    album: &Album,
    track: &Track,
    cover: &mut Option<Option<Vec<u8>>>,
    on_event: &mut impl FnMut(Event),
) -> Result<bool, String> {
    let dir = item.source.parent().ok_or("no folder")?;
    let mp3 = item.source.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3"));
    let (format, ext) = if mp3 { (AudioFormat::Mp3, "mp3") } else { (AudioFormat::M4a, "m4a") };
    let id = &item.video_id;
    let new = dir.join(format!(".dropdl-replace-{id}.{ext}"));
    let track_req = Request {
        url: format!("https://music.youtube.com/watch?v={id}"),
        mode: Mode::Audio,
        audio_format: format,
        out_dir: dir.to_path_buf(),
        browser: req.browser.clone(),
        template: Some(format!(".dropdl-{id}.%(ext)s")),
        synced_lyrics: req.synced_lyrics,
    };
    download(&track_req, tools, pid, album, track, &new, cover, on_event)?;
    let (old_format, new_format) = (tags::read_own(&item.source).1, tags::read_own(&new).1);
    if !better(old_format.as_deref(), new_format.as_deref()) {
        let _ = std::fs::remove_file(&new);
        let got = new_format.as_deref().unwrap_or("unknown");
        on_event(Event::Log(format!("no better audio (format {got}), kept: {}", item.source.display())));
        return Ok(false);
    }
    std::fs::rename(&new, &item.source).map_err(|e| {
        let _ = std::fs::remove_file(&new);
        format!("{}: {e}", item.source.display())
    })?;
    Ok(true)
}

/// Playlist items grouped by album in order of first appearance, plus the
/// items without an album (music videos, uploads), as item indexes.
fn group_by_album(items: &[ytm::PlaylistItem]) -> (Vec<(String, Vec<usize>)>, Vec<usize>) {
    let mut albums: Vec<(String, Vec<usize>)> = Vec::new();
    let mut loose = Vec::new();
    for (i, item) in items.iter().enumerate() {
        match &item.album {
            Some(id) => match albums.iter_mut().find(|(a, _)| a == id) {
                Some((_, list)) => list.push(i),
                None => albums.push((id.clone(), vec![i])),
            },
            None => loose.push(i),
        }
    }
    (albums, loose)
}

/// Album tracks for playlist items, by video id; items not found in the
/// album are returned as unmatched.
fn match_tracks(album: &Album, items: &[ytm::PlaylistItem], indexes: &[usize]) -> (Vec<(usize, usize)>, Vec<usize>) {
    let mut found = Vec::new();
    let mut unmatched = Vec::new();
    for &i in indexes {
        let id = items[i].video_id.as_deref();
        match album.tracks.iter().position(|t| id.is_some() && t.video_id.as_deref() == id) {
            Some(t) => found.push((i, t)),
            None => unmatched.push(i),
        }
    }
    (found, unmatched)
}

/// Downloads a playlist: songs go to their album folders in the library
/// layout, everything without an album to a `<Playlist>` folder with
/// yt-dlp's metadata. Falls back to a plain download when the playlist
/// can't be read.
fn run_playlist(
    req: &Request,
    tools: &Tools,
    pid: &Arc<Mutex<Option<u32>>>,
    cancel: &AtomicBool,
    list: &str,
    on_event: &mut impl FnMut(Event),
) -> Result<(), String> {
    on_event(Event::Processing("Looking up playlist".into()));
    let mut yt = ytm::Client::new();
    let playlist = match yt.playlist(list) {
        Ok(p) => p,
        Err(e) => {
            on_event(Event::Log(format!("{e}; downloading without the library layout")));
            return job::run(req, tools, pid, on_event);
        }
    };
    let items = &playlist.items;
    let total = items.len() as u32;
    let item = |i: usize| (i as u32 + 1, total);
    on_event(Event::Collection(playlist.title.clone()));
    let (albums, mut loose) = group_by_album(items);
    on_event(Event::Log(format!(
        "{}: {total} items, {} songs from {} albums, {} without an album",
        playlist.title,
        items.len() - loose.len(),
        albums.len(),
        loose.len()
    )));

    let mut failed = Failures::default();
    for (n, (id, indexes)) in albums.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        on_event(Event::Processing(format!("Looking up album {} of {}", n + 1, albums.len())));
        let lines = RefCell::new(Vec::new());
        let album = music::album(&mut yt, id, cancel, &|line| lines.borrow_mut().push(line));
        for line in lines.take() {
            on_event(Event::Log(line));
        }
        let album = match album {
            Ok(album) => album,
            Err(e) => {
                on_event(Event::Log(format!("{e}; saving its tracks in the playlist folder")));
                loose.extend(indexes);
                continue;
            }
        };
        let (found, unmatched) = match_tracks(&album, items, indexes);
        loose.extend(unmatched);
        let tracks: Vec<_> = found.iter().map(|&(i, t)| (t, item(i))).collect();
        failed.merge(download_tracks(req, tools, pid, cancel, &album, &tracks, on_event)?);
    }

    loose.sort_unstable();
    let dir = req.out_dir.join(sanitize(if playlist.title.is_empty() { "Playlist" } else { &playlist.title }));
    for i in loose {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let Some(id) = &items[i].video_id else {
            on_event(Event::Log(format!("not available on YouTube Music: {}", items[i].title)));
            failed.add(1);
            continue;
        };
        let title = items[i].title.clone();
        on_event(Event::Progress { frac: None, item: Some(item(i)), title: title.clone() });
        let video_req = Request {
            url: format!("https://music.youtube.com/watch?v={id}"),
            mode: Mode::Audio,
            audio_format: req.audio_format,
            out_dir: dir.clone(),
            browser: req.browser.clone(),
            template: None,
            synced_lyrics: req.synced_lyrics,
        };
        // yt-dlp skips files it already has and still reports them (quietly,
        // because of `--print`). With `--no-mtime` a file older than this
        // run already existed.
        let started = std::time::SystemTime::now();
        let existed = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|t| t < started);
        let result = job::run(&video_req, tools, pid, |event| match event {
            Event::Progress { frac, .. } => on_event(Event::Progress { frac, item: Some(item(i)), title: title.clone() }),
            Event::Done(path) if existed(&path) => on_event(Event::Skipped(path)),
            other => on_event(other),
        });
        match result {
            Ok(()) => {}
            Err(_) if cancel.load(Ordering::Relaxed) => return Err("cancelled".into()),
            Err(e) => {
                on_event(Event::Log(format!("{title}: {e}")));
                failed.add_error(e);
            }
        }
    }
    failed.result(total, "tracks")
}

/// Downloads one track to a temporary name in the album folder, tags it and
/// renames it, so a partial or untagged file never takes the final name.
/// `cover` is fetched on first use and kept for the album's other tracks.
#[allow(clippy::too_many_arguments)]
fn download(
    req: &Request,
    tools: &Tools,
    pid: &Arc<Mutex<Option<u32>>>,
    album: &Album,
    track: &Track,
    path: &Path,
    cover: &mut Option<Option<Vec<u8>>>,
    on_event: &mut impl FnMut(Event),
) -> Result<(), String> {
    let dir = &req.out_dir;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let prefix = req.template.as_deref().and_then(|t| t.strip_suffix("%(ext)s")).unwrap_or_default();
    let (mut file, mut format) = (None, None);
    let result = job::run(req, tools, pid, |event| match event {
        Event::Done(p) => file = Some(p),
        Event::Format(f) => format = Some(f),
        other => on_event(other),
    });
    let file = match (result, file) {
        (Ok(()), Some(file)) => file,
        (result, _) => {
            remove_temp(dir, prefix);
            return Err(result.err().unwrap_or_else(|| "yt-dlp reported no file".into()));
        }
    };

    if let Err(e) = tag(&file, album, track, format.as_deref(), req.synced_lyrics, cover, None, on_event) {
        on_event(Event::Log(format!("tags not written: {e}")));
    }
    if let Err(e) = std::fs::rename(&file, path) {
        remove_temp(dir, prefix);
        return Err(format!("{}: {e}", path.display()));
    }
    cover_file(dir, cover, on_event);
    Ok(())
}

/// Finds the lyrics, fetches the cover once per album and writes the tags.
/// Looks up lyrics and the cover (fetched once per album, in `cover`) and
/// writes every tag. `old` holds a file's earlier values, kept when the new
/// lookup lacks them (a metadata refresh).
#[allow(clippy::too_many_arguments)]
fn tag(
    file: &Path,
    album: &Album,
    track: &Track,
    format: Option<&str>,
    synced_lyrics: bool,
    cover: &mut Option<Option<Vec<u8>>>,
    old: Option<&tags::Old>,
    on_event: &mut impl FnMut(Event),
) -> Result<(), String> {
    on_event(Event::Processing("Lyrics".into()));
    let lyrics = lyrics::find(album, track, synced_lyrics, &mut |line| on_event(Event::Log(line)));
    on_event(Event::Processing("Tagging".into()));
    let cover = cover.get_or_insert_with(|| {
        let url = album.cover_url.as_deref()?;
        tags::fetch_cover(url).map_err(|e| on_event(Event::Log(e))).ok()
    });
    let Some(old) = old else {
        return tags::write(file, album, track, cover.as_deref(), &lyrics, format);
    };
    let (album, lyrics, cover) = keep_old(album, lyrics, cover.as_deref(), old, synced_lyrics);
    tags::write(file, &album, track, cover, &lyrics, format)
}

/// New values win; a genre, lyrics or cover the new lookup lacks is kept from
/// the file, and so is its instrumental mark. Kept synced lyrics lose their
/// timestamps when synced lyrics are off.
fn keep_old<'a>(
    album: &Album,
    lyrics: Lyrics,
    cover: Option<&'a [u8]>,
    old: &'a tags::Old,
    synced_lyrics: bool,
) -> (Album, Lyrics, Option<&'a [u8]>) {
    let mut album = album.clone();
    if album.genre.is_none() {
        album.genre = old.genres.first().cloned();
        album.more_genres = old.genres.iter().skip(1).cloned().collect();
    }
    let old_lyrics = || {
        let text = old.lyrics.clone()?;
        Some(if synced_lyrics { text } else { lyrics::strip_timestamps(&text) }).filter(|t| !t.trim().is_empty())
    };
    let lyrics = match lyrics {
        Lyrics::Text(text) => Lyrics::Text(text),
        lacking => match old_lyrics() {
            Some(text) => Lyrics::Text(text),
            None if old.instrumental => Lyrics::Instrumental,
            None => lacking,
        },
    };
    (album, lyrics, cover.or(old.cover.as_deref()))
}

/// Measures the loudness of the songs in these folders that lack it, and
/// writes their track and album ReplayGain; an album is the songs of a
/// folder with the same album tag. Measured songs aren't measured again (the
/// audio never changes), and files are written only when a value changes.
/// Errors are logged; `Err` only when cancelled.
fn replay_gain(ffmpeg: &Path, dirs: &[PathBuf], cancel: &AtomicBool, on_event: &mut impl FnMut(Event)) -> Result<(), String> {
    for (n, dir) in dirs.iter().enumerate() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        let mut files: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.is_file() && rebuild::can_keep(p)).collect();
        files.sort();
        // Album title and its songs.
        type Songs = Vec<(PathBuf, tags::GainTags)>;
        let mut albums: Vec<(Option<String>, Songs)> = Vec::new();
        for path in files {
            let Some(gain) = tags::read_gain(&path) else { continue };
            match albums.iter_mut().find(|(title, _)| *title == gain.album_title) {
                Some((_, songs)) => songs.push((path, gain)),
                None => albums.push((gain.album_title.clone(), vec![(path, gain)])),
            }
        }
        for (_, songs) in albums {
            let mut measured = Vec::new();
            for (path, gain) in songs {
                if cancel.load(Ordering::Relaxed) {
                    return Err("cancelled".into());
                }
                let track = match gain.track {
                    Some(track) => track,
                    None => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        on_event(Event::Processing(format!("Measuring loudness [{}/{}] {name}", n + 1, dirs.len())));
                        match replaygain::measure(ffmpeg, &path) {
                            Ok(track) => track,
                            Err(e) => {
                                on_event(Event::Log(format!("ReplayGain: {}: {e}", path.display())));
                                continue;
                            }
                        }
                    }
                };
                measured.push((path, gain, track));
            }
            let lengths: Vec<_> = measured.iter().map(|(_, gain, track)| (*track, gain.seconds)).collect();
            let Some(album) = replaygain::album(&lengths) else { continue };
            let mut written = 0;
            for (path, gain, track) in &measured {
                if gain.track.map(replaygain::Loudness::tags) == Some(track.tags()) && gain.album.map(replaygain::Loudness::tags) == Some(album.tags()) {
                    continue;
                }
                match tags::write_gain(path, *track, album) {
                    Ok(()) => written += 1,
                    Err(e) => on_event(Event::Log(format!("ReplayGain: {e}"))),
                }
            }
            if written > 0 {
                let (gain, _) = album.tags();
                on_event(Event::Log(format!("ReplayGain: album {gain}, {written} files written: {}", dir.display())));
            }
        }
    }
    Ok(())
}

fn cover_file(dir: &Path, cover: &Option<Option<Vec<u8>>>, on_event: &mut impl FnMut(Event)) {
    if let Some(Some(cover)) = cover
        && let Err(e) = tags::write_cover_file(dir, cover)
    {
        on_event(Event::Log(e));
    }
}

/// Removes what yt-dlp left of a failed or cancelled track (`.part` files,
/// unconverted downloads).
fn remove_temp(dir: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if !prefix.is_empty() && entry.file_name().to_string_lossy().starts_with(prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::fixture;
    use crate::{musicbrainz, ytm::fixture_album};

    /// A refresh of the check's songs leaves songs that lack only ReplayGain
    /// (here: nothing) to the local pass, without looking them up.
    #[test]
    fn refresh_without_lookup() {
        let root = std::env::temp_dir().join("dropdl-library-local");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("Daft Punk/Random Access Memories (2013)");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("01 - Give Life Back to Music.m4a");
        std::fs::copy(format!("{}/tests/fixtures/audio/silence.m4a", env!("CARGO_MANIFEST_DIR")), &path).unwrap();
        let mut album = fixture_album("ram");
        musicbrainz::apply(&mut album, &musicbrainz::parse_release(&fixture("mb_release_ram")).unwrap());
        tags::write(&path, &album, &album.tracks[0], Some(&[0xFF, 0xD8, 0xFF, 0xE0]), &Lyrics::Text("La".into()), Some("140")).unwrap();
        let loud = replaygain::Loudness { lufs: -12.0, peak: 1.0 };
        tags::write_gain(&path, loud, loud).unwrap();
        assert!(tags::missing(&path).is_empty());
        let req = Request {
            url: String::new(),
            mode: Mode::Audio,
            audio_format: AudioFormat::M4a,
            out_dir: root.clone(),
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        // No tool is run: the song was measured already.
        let tools = Tools { ytdlp: "unused".into(), deno: "unused".into(), ffmpeg: "unused".into() };
        let mut events = Vec::new();
        let result = run_refresh(&req, &tools, Some(std::slice::from_ref(&path)), None, &AtomicBool::new(false), |e| events.push(e));
        assert!(result.is_ok(), "{result:?}");
        assert!(events.iter().any(|e| matches!(e, Event::Outcome(p, Outcome::Refreshed) if *p == path)));
        assert!(!events.iter().any(|e| matches!(e, Event::Processing(s) if s.starts_with("Looking up"))));
        assert!(!events.iter().any(|e| matches!(e, Event::Done(_) | Event::Skipped(_))));
    }

    #[test]
    fn pasted_links() {
        let song = Some(Pasted::YouTube(Link::Song("dQw4w9WgXcQ".into())));
        assert_eq!(pasted("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=x"), song);
        assert_eq!(pasted(" https://youtu.be/dQw4w9WgXcQ "), song);
        assert_eq!(
            pasted("https://music.youtube.com/playlist?list=OLAK5uy_abc"),
            Some(Pasted::YouTube(Link::AlbumPlaylist("OLAK5uy_abc".into())))
        );
        assert_eq!(pasted("https://music.youtube.com/browse/MPREb_abc"), Some(Pasted::YouTube(Link::Album("MPREb_abc".into()))));
        let group = "https://musicbrainz.org/release-group/026877d9-c3cf-3ff4-b530-beb8b01094c8";
        assert!(matches!(pasted(group), Some(Pasted::MusicBrainz(musicbrainz::Pasted::ReleaseGroup(_)))));
        // An artist or a playlist is not one album.
        assert_eq!(pasted("https://music.youtube.com/channel/UCabc"), None);
        assert_eq!(pasted("https://music.youtube.com/playlist?list=PLabc"), None);
        assert_eq!(pasted("Blackwater Park"), None);
    }

    #[test]
    fn pasted_release_album() {
        let album = |title: &str, subtitle: &str| ytm::Hit {
            kind: ytm::Kind::Album,
            title: title.into(),
            subtitle: subtitle.into(),
            artist: String::new(),
            seconds: None,
            album: None,
            explicit: false,
            thumb: None,
            url: format!("https://music.youtube.com/browse/MPREb_{}", title.len()),
        };
        let hits = [
            album("Blackwater Park (Legacy Edition)", "Album · Opeth · 2001"),
            album("Blackwater Park", "Album · Tribute Band · 2010"),
            album("Blackwater Park", "Album · Opeth · 2001"),
        ];
        let opeth = ["Opeth".to_string()];
        assert_eq!(pick_album(&hits, "Blackwater Park", &opeth).map(|h| &h.subtitle), Some(&hits[2].subtitle));
        assert_eq!(pick_album(&hits[..1], "Blackwater Park", &opeth).map(|h| &h.title), Some(&hits[0].title), "the base title");
        assert!(pick_album(&hits, "Deliverance", &opeth).is_none());
    }

    #[test]
    fn failures_tell_why() {
        assert_eq!(Failures::default().result(3, "tracks"), Ok(()));
        let mut failed = Failures::default();
        failed.add(1);
        assert_eq!(Failures { count: 1, reason: None }.result(3, "tracks"), Err("1 of 3 tracks failed (see Log)".into()));
        let mut album = Failures::default();
        album.add_error("Network error".into());
        failed.merge(album);
        failed.merge(Failures::default());
        assert_eq!(failed.result(5, "files"), Err("2 of 5 files failed: Network error".into()));
    }

    #[test]
    fn stored_releases() {
        let old = |id: Option<&str>| tags::Old { musicbrainz: id.map(str::to_string), ..Default::default() };
        assert_eq!(stored_release(&[old(Some("a")), old(None), old(Some("a"))]), Some("a"));
        assert_eq!(stored_release(&[old(Some("a")), old(Some("b"))]), None, "files from two releases search again");
        assert_eq!(stored_release(&[old(None), old(None)]), None);
        assert_eq!(stored_release(&[]), None);
    }

    #[test]
    fn refresh_keeps_what_the_lookup_lacks() {
        let mut album = fixture_album("ram");
        album.genre = None;
        let old = tags::Old {
            genres: vec!["Disco".into()],
            lyrics: Some("[00:01.00] La\n[00:02.00] Lo".into()),
            cover: Some(vec![1, 2]),
            musicbrainz: None,
            instrumental: false,
        };
        let text = |t: &str| Lyrics::Text(t.into());
        let (a, lyrics, cover) = keep_old(&album, Lyrics::NotFound, None, &old, true);
        assert_eq!((a.genre.as_deref(), lyrics, cover), (Some("Disco"), text("[00:01.00] La\n[00:02.00] Lo"), Some(&[1u8, 2][..])));
        // Synced lyrics off: kept lyrics lose their timestamps.
        assert_eq!(keep_old(&album, Lyrics::NotFound, None, &old, false).1, text("La\nLo"));
        // Lyrics found earlier stay when the song now looks instrumental.
        assert_eq!(keep_old(&album, Lyrics::Instrumental, None, &old, true).1, text("[00:01.00] La\n[00:02.00] Lo"));
        // New values win.
        album.genre = Some("Electronic".into());
        let (a, lyrics, cover) = keep_old(&album, text("New"), Some(&[3]), &old, true);
        assert_eq!((a.genre.as_deref(), lyrics, cover), (Some("Electronic"), text("New"), Some(&[3u8][..])));
        // The instrumental mark stays while the lookup finds nothing, and goes when it finds lyrics.
        let marked = tags::Old { instrumental: true, ..Default::default() };
        assert_eq!(keep_old(&album, Lyrics::NotFound, None, &marked, true).1, Lyrics::Instrumental);
        assert_eq!(keep_old(&album, text("New"), None, &marked, true).1, text("New"));
        assert_eq!(keep_old(&album, Lyrics::NotFound, None, &tags::Old::default(), true).1, Lyrics::NotFound);
    }

    #[test]
    fn inferred_formats() {
        let source = |path: &str, kbps| rebuild::Source { path: path.into(), kbps: Some(kbps), ..Default::default() };
        assert_eq!(inferred_format(&source("a.m4a", 129)).as_deref(), Some("140"));
        assert_eq!(inferred_format(&source("a.M4A", 255)).as_deref(), Some("141"));
        assert_eq!(inferred_format(&source("a.mp3", 129)), None);
    }

    #[test]
    fn refresh_moves_to_the_layout() {
        let root = std::env::temp_dir().join("dropdl-library-move");
        let _ = std::fs::remove_dir_all(&root);
        let album = fixture_album("ram");
        let track = &album.tracks[0];
        let dir = root.join(album_dir(&album));
        let old_dir = root.join("Daft Punk/Random Access Memories (2012)");
        std::fs::create_dir_all(&old_dir).unwrap();
        let old = old_dir.join("1 - Give Life Back.m4a");
        std::fs::write(&old, b"a").unwrap();
        std::fs::write(old_dir.join("cover.jpg"), b"c").unwrap();
        let mut logs = Vec::new();
        let mut log = |e| {
            if let Event::Log(l) = e {
                logs.push(l)
            }
        };
        let moved = move_to_layout(&root, &old, &dir, &album, track, &mut log).unwrap();
        assert_eq!(moved, dir.join(file_name(&album, track, "m4a")));
        assert!(moved.exists() && !old_dir.exists(), "the old folder held only a cover");
        assert!(root.join("Daft Punk").exists());
        // In place: nothing to do.
        assert_eq!(move_to_layout(&root, &moved, &dir, &album, track, &mut log).unwrap(), moved);
        // Taken (in either format): the file stays where it is.
        std::fs::create_dir_all(&old_dir).unwrap();
        let other = old_dir.join("copy.mp3");
        std::fs::write(&other, b"b").unwrap();
        std::fs::write(old_dir.join("notes.txt"), b"n").unwrap();
        assert_eq!(move_to_layout(&root, &other, &dir, &album, track, &mut log).unwrap(), other);
        assert!(other.exists() && logs.last().unwrap().contains("is taken"));
        // A folder with other files stays.
        std::fs::remove_file(&other).unwrap();
        remove_empty_dirs(&root, &old_dir);
        assert!(old_dir.join("notes.txt").exists());
    }

    #[test]
    fn better_audio() {
        assert!(better(Some("140"), Some("141")));
        // Files from before DROPDL_FORMAT, and files whose audio came from a file.
        assert!(better(None, Some("141")));
        assert!(better(Some("file"), Some("141")));
        assert!(!better(Some("140"), Some("140")));
        assert!(!better(Some("141"), Some("141")));
        assert!(!better(Some("140"), None));
    }

    #[test]
    fn existing_in_either_format() {
        let album = fixture_album("ram");
        let track = &album.tracks[0];
        let dir = std::env::temp_dir().join("dropdl-library-existing");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(existing(&dir, &album, track), None);
        let mp3 = dir.join(file_name(&album, track, "mp3"));
        std::fs::write(&mp3, b"x").unwrap();
        assert_eq!(existing(&dir, &album, track), Some(mp3));
        let m4a = dir.join(file_name(&album, track, "m4a"));
        std::fs::write(&m4a, b"x").unwrap();
        assert_eq!(existing(&dir, &album, track), Some(m4a));
    }

    #[test]
    fn names() {
        assert_eq!(sanitize("CMND/CTRL"), "CMND_CTRL");
        assert_eq!(sanitize(r#"What? <A|B> "C:D" \E*"#), "What_ _A_B_ _C_D_ _E_");
        assert_eq!(sanitize("Tab\there"), "Tab_here");
        assert_eq!(sanitize("Album... "), "Album");
        assert_eq!(sanitize("   "), "_");
        assert_eq!(sanitize("CON"), "CON_");
        assert_eq!(sanitize("nul.txt"), "nul.txt_");
        assert_eq!(sanitize("Console"), "Console");
        assert_eq!(sanitize("¿Quién tú eres?"), "¿Quién tú eres_");
        let long = sanitize(&"é".repeat(100));
        assert!(long.len() <= MAX_NAME && long.chars().all(|c| c == 'é'));
    }

    #[test]
    fn layout() {
        let album = fixture_album("ram");
        assert_eq!(album_dir(&album), Path::new("Daft Punk").join("Random Access Memories (2013)"));
        let lucky = album.tracks.iter().find(|t| t.title.starts_with("Get Lucky")).unwrap();
        assert!(file_name(&album, lucky, "m4a").starts_with("08 - Get Lucky"));
        assert!(file_name(&album, lucky, "mp3").ends_with(".mp3"));

        let mut undated = album.clone();
        undated.date = None;
        assert_eq!(album_dir(&undated), Path::new("Daft Punk").join("Random Access Memories"));
        let various = fixture_album("various");
        assert!(album_dir(&various).starts_with("Various Artists"));

        let mut deftones = fixture_album("deftones");
        musicbrainz::apply(&mut deftones, &musicbrainz::parse_release(&fixture("mb_release_deftones")).unwrap());
        assert_eq!(file_name(&deftones, &deftones.tracks[11], "m4a"), "2-01 - My Own Summer (Shove It).m4a");
        assert_eq!(file_name(&deftones, &deftones.tracks[77], "m4a"), "7-11 - What Happened to You_.m4a");
    }

    #[test]
    fn selection() {
        let album = fixture_album("ram");
        assert_eq!(select(&album, &Link::Album("x".into())).unwrap().len(), 13);
        assert_eq!(select(&album, &Link::Song("zKSsP2084nU".into())), Some(vec![0]));
        assert_eq!(select(&album, &Link::Song("not-in-album".into())), None);
    }

    #[test]
    fn routing() {
        let song = "https://music.youtube.com/watch?v=zKSsP2084nU";
        assert!(handles(song, Mode::Auto) && handles(song, Mode::Audio));
        assert!(!handles(song, Mode::Video));
        assert!(handles("https://music.youtube.com/playlist?list=OLAK5uy_abc", Mode::Auto));
        assert!(handles("https://music.youtube.com/browse/MPREb_K8qWMWVqXGi", Mode::Auto));
        assert!(handles("https://music.youtube.com/playlist?list=PL123", Mode::Auto));
        assert!(handles("https://music.youtube.com/playlist?list=RDCLAK5uy_abc", Mode::Audio));
        assert!(!handles("https://music.youtube.com/playlist?list=PL123", Mode::Video));
        assert!(handles("https://music.youtube.com/channel/UCRr1xG_2WIDs18a6cIiCxeA", Mode::Auto));
        assert!(!handles("https://music.youtube.com/channel/UCRr1xG_2WIDs18a6cIiCxeA", Mode::Video));
        assert!(!handles("https://www.youtube.com/watch?v=zKSsP2084nU", Mode::Audio));
    }

    #[test]
    fn artist_links() {
        let artist = ytm::Artist { name: "A".into(), releases: vec!["MPREb_1".into(), "MPREb_2".into()] };
        assert_eq!(
            release_links(&artist).unwrap(),
            ["https://music.youtube.com/browse/MPREb_1", "https://music.youtube.com/browse/MPREb_2"]
        );
        // Every queued link goes through library mode again.
        assert!(release_links(&artist).unwrap().iter().all(|l| handles(l, Mode::Auto)));
        let empty = ytm::Artist { name: "A".into(), releases: Vec::new() };
        assert_eq!(release_links(&empty).unwrap_err(), "No albums or singles found for this artist");
    }

    fn item(video_id: Option<&str>, album: Option<&str>) -> ytm::PlaylistItem {
        ytm::PlaylistItem { video_id: video_id.map(str::to_string), title: "t".into(), album: album.map(str::to_string) }
    }

    #[test]
    fn playlist_groups() {
        let items = [
            item(Some("v1"), None),
            item(Some("a1"), Some("A")),
            item(Some("b1"), Some("B")),
            item(Some("a2"), Some("A")),
            item(None, None),
        ];
        let (albums, loose) = group_by_album(&items);
        assert_eq!(albums, [("A".to_string(), vec![1, 3]), ("B".to_string(), vec![2])]);
        assert_eq!(loose, [0, 4]);
    }

    #[test]
    fn playlist_tracks() {
        let album = fixture_album("ram");
        let lucky = album.tracks.iter().position(|t| t.title.starts_with("Get Lucky")).unwrap();
        let lucky_id = album.tracks[lucky].video_id.as_deref();
        let items = [item(Some("zKSsP2084nU"), Some("x")), item(Some("not-in-album"), Some("x")), item(lucky_id, Some("x"))];
        let (found, unmatched) = match_tracks(&album, &items, &[0, 1, 2]);
        assert_eq!(found, [(0, 0), (2, lucky)]);
        assert_eq!(unmatched, [1]);
        assert_eq!(match_tracks(&album, &[item(None, Some("x"))], &[0]), (Vec::new(), vec![0]));
    }

    #[test]
    fn temp_cleanup() {
        let dir = std::env::temp_dir().join("dropdl-library-temp");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [".dropdl-abc.webm.part", ".dropdl-abc.m4a", ".dropdl-xyz.m4a", "01 - Song.m4a"] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        remove_temp(&dir, ".dropdl-abc.");
        let mut left: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        left.sort();
        assert_eq!(left, [".dropdl-xyz.m4a", "01 - Song.m4a"]);
    }
}

/// Downloads a YouTube Music song into the library layout twice: the second
/// run skips it. Needs network. Run with:
/// `cargo test library::e2e -- --ignored --nocapture` (`DROPDL_TEST_OUT`, `DROPDL_HOME` as for job::e2e).
#[cfg(test)]
mod e2e {
    use super::*;
    use lofty::prelude::*;

    /// A search result's link downloads like a pasted one.
    #[test]
    #[ignore]
    fn search_result() {
        let tools = crate::job::e2e::install_tools();
        let out_dir = crate::job::e2e::out_dir().join("library-search");
        let _ = std::fs::remove_dir_all(&out_dir);
        let hits = ytm::Client::new().search("Daft Punk Motherboard", ytm::Kind::Song).unwrap().hits;
        let hit = hits.iter().find(|h| h.title == "Motherboard").expect("song not found");
        let req = Request {
            url: hit.url.clone(),
            mode: Mode::Audio,
            audio_format: AudioFormat::M4a,
            out_dir,
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        let mut files = Vec::new();
        let result = run(&req, &tools, &Arc::default(), &AtomicBool::new(false), |e| {
            if let Event::Done(p) = e {
                files.push(p);
            }
        });
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(files.len(), 1);
        assert!(files[0].to_string_lossy().ends_with("Motherboard.m4a"));
        assert!(lofty::read_from_path(&files[0]).unwrap().primary_tag().is_some());
    }

    /// Refreshes the library in `DROPDL_TEST_REFRESH_DIR` and prints how many
    /// songs got each outcome, and how long it took. Its files are rewritten:
    /// use a copy (on macOS `cp -Rc` clones a library without using space).
    #[test]
    #[ignore]
    fn refresh_folder() {
        let dir = std::env::var_os("DROPDL_TEST_REFRESH_DIR").expect("set DROPDL_TEST_REFRESH_DIR to a copy of a library");
        let tools = crate::job::e2e::install_tools();
        let req = Request {
            url: String::new(),
            mode: Mode::Audio,
            audio_format: AudioFormat::M4a,
            out_dir: dir.into(),
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        let start = std::time::Instant::now();
        let mut tally = std::collections::BTreeMap::new();
        let result = run_refresh(&req, &tools, None, None, &AtomicBool::new(false), |e| match e {
            Event::Outcome(_, outcome) => *tally.entry(format!("{outcome:?}")).or_insert(0) += 1,
            Event::Log(line) => println!("{line}"),
            _ => {}
        });
        println!("{result:?} in {} s: {tally:?}", start.elapsed().as_secs());
    }

    /// A download turned into an older dropdl file (no DROPDL_ID, genre,
    /// lyrics or cover, in another folder) gets all of it back, in its folder.
    #[test]
    #[ignore]
    fn refresh() {
        let tools = crate::job::e2e::install_tools();
        let root = crate::job::e2e::out_dir().join("refresh");
        let _ = std::fs::remove_dir_all(&root);
        let mut req = Request {
            url: "https://music.youtube.com/watch?v=zKSsP2084nU".into(),
            mode: Mode::Audio,
            audio_format: AudioFormat::M4a,
            out_dir: root.clone(),
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        let mut files = Vec::new();
        let result = run(&req, &tools, &Arc::default(), &AtomicBool::new(false), |e| {
            if let Event::Done(p) = e {
                files.push(p);
            }
        });
        assert!(result.is_ok(), "{result:?}");
        let path = files.pop().unwrap();
        let measured = tags::read_gain(&path).unwrap();
        assert!(measured.track.is_some() && measured.album.is_some(), "ReplayGain after the download: {measured:?}");

        let mut album = ytm::Client::new().album("MPREb_K8qWMWVqXGi").unwrap();
        album.genre = None;
        let mut track = album.tracks[0].clone();
        track.video_id = None;
        tags::write(&path, &album, &track, None, &Lyrics::NotFound, None).unwrap();
        let old_dir = root.join("Daft Punk/Old");
        std::fs::create_dir_all(&old_dir).unwrap();
        let old = old_dir.join("1 - Give Life Back to Music.m4a");
        std::fs::rename(&path, &old).unwrap();
        assert_eq!(tags::read_own(&old), (None, None));

        req.synced_lyrics = false;
        let refresh = || {
            let mut done = Vec::new();
            let result = run_refresh(&req, &tools, None, None, &AtomicBool::new(false), |e| match e {
                Event::Done(p) => done.push(p),
                Event::Log(l) => println!("{l}"),
                Event::Skipped(p) => panic!("skipped: {}", p.display()),
                _ => {}
            });
            assert!(result.is_ok(), "{result:?}");
            done
        };
        assert_eq!(refresh(), std::slice::from_ref(&path));
        assert!(!old_dir.exists());
        assert_eq!(tags::read_own(&path), (Some("zKSsP2084nU".into()), Some("140".into())));
        let now = tags::read_old(&path);
        assert!(!now.genres.is_empty() && now.cover.is_some() && now.musicbrainz.is_some(), "{now:?}");
        let lyrics = now.lyrics.expect("lyrics");
        assert!(!lyrics.contains("[00:"), "synced lyrics are off");
        // The loudness stays through the new tags; the album is now this one song.
        let gain = tags::read_gain(&path).unwrap();
        assert_eq!(gain.track, measured.track);
        assert_eq!(gain.album.map(replaygain::Loudness::tags), gain.track.map(replaygain::Loudness::tags));
        // Again: found by its DROPDL_ID, nothing moves.
        assert_eq!(refresh(), std::slice::from_ref(&path));

        // Pasted links: an album finds the file by its title (no DROPDL_ID),
        // and a MusicBrainz release group picks its release.
        tags::write(&path, &album, &track, None, &Lyrics::NotFound, None).unwrap();
        assert_eq!(tags::read_own(&path), (None, None));
        let pasted = |link: &str| {
            let mut done = Vec::new();
            let result = run_refresh(&req, &tools, Some(std::slice::from_ref(&path)), Some(link), &AtomicBool::new(false), |e| match e {
                Event::Done(p) => done.push(p),
                Event::Log(l) => println!("{l}"),
                _ => {}
            });
            assert!(result.is_ok(), "{result:?}");
            done
        };
        assert_eq!(pasted("https://music.youtube.com/browse/MPREb_K8qWMWVqXGi"), std::slice::from_ref(&path));
        assert_eq!(tags::read_own(&path).0.as_deref(), Some("zKSsP2084nU"));
        // Without DROPDL_ID, a MusicBrainz link finds its album on YouTube Music.
        tags::write(&path, &album, &track, None, &Lyrics::NotFound, None).unwrap();
        let group = "https://musicbrainz.org/release-group/aa997ea0-2936-40bd-884d-3af8a0e064dc";
        assert_eq!(pasted(group), std::slice::from_ref(&path));
        assert_eq!(tags::read_own(&path).0.as_deref(), Some("zKSsP2084nU"));
        assert!(tags::read_old(&path).musicbrainz.is_some());
        println!("OK {}", path.display());
    }

    #[test]
    #[ignore]
    fn song() {
        let tools = crate::job::e2e::install_tools();
        let out_dir = crate::job::e2e::out_dir().join("library");
        let req = Request {
            url: "https://music.youtube.com/watch?v=zKSsP2084nU".into(),
            mode: Mode::Auto,
            audio_format: AudioFormat::M4a,
            out_dir: out_dir.clone(),
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        let path = out_dir.join("Daft Punk/Random Access Memories (2013)/01 - Give Life Back to Music.m4a");
        let _ = std::fs::remove_file(&path);
        let mut logs = Vec::new();
        // Downloaded files, then skipped ones.
        let mut run_once = || {
            let (mut files, mut skipped) = (Vec::new(), Vec::new());
            let result = run(&req, &tools, &Arc::default(), &AtomicBool::new(false), |e| match e {
                Event::Done(p) => files.push(p),
                Event::Skipped(p) => skipped.push(p),
                Event::Log(l) => {
                    println!("{l}");
                    logs.push(l);
                }
                _ => {}
            });
            assert!(result.is_ok(), "{result:?}");
            (files, skipped)
        };
        assert_eq!(run_once(), (vec![path.clone()], Vec::new()));
        let tag = lofty::read_from_path(&path).unwrap().primary_tag().unwrap().clone();
        assert_eq!(tag.get_string(ItemKey::AlbumArtist), Some("Daft Punk"));
        assert_eq!((tag.track(), tag.track_total()), (Some(1), Some(13)));
        assert_eq!(tag.pictures().len(), 1);
        assert!(tag.get_string(ItemKey::Lyrics).is_some(), "no lyrics");
        assert_eq!(tag.get_string(ItemKey::Genre), Some("Electronic"));
        assert_eq!(tag.get_string(ItemKey::MusicBrainzReleaseType), Some("album"));
        assert!(tag.get_string(ItemKey::ReplayGainTrackGain).is_some_and(|g| g.ends_with(" dB")), "ReplayGain");
        assert_eq!(tag.get_string(ItemKey::OriginalReleaseDate), Some("2013-05-17"));
        assert!(tag.get_string(ItemKey::Label).is_some(), "label");
        let (id, format) = tags::read_own(&path);
        assert_eq!(id.as_deref(), Some("zKSsP2084nU"));
        assert!(format.is_some_and(|f| f.starts_with("14")), "format id");
        assert!(path.with_file_name("cover.jpg").exists());
        let leftovers = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten();
        assert!(leftovers.into_iter().all(|e| !e.file_name().to_string_lossy().starts_with(".dropdl-")));
        // Second run: skipped before downloading.
        assert_eq!(run_once(), (Vec::new(), vec![path.clone()]));
        assert!(logs.iter().any(|l| l.starts_with("exists, skipped")));
        println!("OK {}", path.display());
    }

    /// Release links an artist link queues.
    fn queued(channel: &str) -> Vec<String> {
        let mut links = Vec::new();
        let req = Request {
            url: format!("https://music.youtube.com/channel/{channel}"),
            mode: Mode::Auto,
            audio_format: AudioFormat::M4a,
            out_dir: "unused".into(),
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        let tools = Tools { ytdlp: "unused".into(), deno: "unused".into(), ffmpeg: "unused".into() };
        let result = run(&req, &tools, &Arc::default(), &AtomicBool::new(false), |e| match e {
            Event::Enqueue(l) => links = l,
            Event::Log(l) => println!("{l}"),
            _ => {}
        });
        assert!(result.is_ok(), "{result:?}");
        links
    }

    /// Downloads a release link into the library; returns every file and how
    /// many of them already existed.
    fn download_release(tools: &Tools, url: &str, out_dir: &Path) -> (Vec<PathBuf>, usize) {
        let req = Request {
            url: url.into(),
            mode: Mode::Auto,
            audio_format: AudioFormat::M4a,
            out_dir: out_dir.into(),
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        let (mut files, mut skipped) = (Vec::new(), 0);
        let result = run(&req, tools, &Arc::default(), &AtomicBool::new(false), |e| match e {
            Event::Done(p) => files.push(p),
            Event::Skipped(p) => {
                files.push(p);
                skipped += 1;
            }
            Event::Log(l) => println!("{l}"),
            _ => {}
        });
        assert!(result.is_ok(), "{url}: {result:?}");
        (files, skipped)
    }

    /// A small mixed playlist ("Downface alone", a public user playlist): 3
    /// songs from 2 albums go to the library, 3 videos to the playlist folder.
    /// A second run downloads nothing.
    #[test]
    #[ignore]
    fn playlist() {
        let tools = crate::job::e2e::install_tools();
        let out_dir = crate::job::e2e::out_dir().join("library");
        let folder = out_dir.join("Downface alone");
        let songs = [
            out_dir.join("Downface/Confidence (1998)/06 - Ocean.m4a"),
            out_dir.join("Downface/Within (2002)/02 - Cold and Overcome.m4a"),
            out_dir.join("Downface/Within (2002)/03 - Purge.m4a"),
        ];
        let _ = std::fs::remove_dir_all(&folder);
        for song in &songs {
            let _ = std::fs::remove_file(song);
        }
        let url = "https://music.youtube.com/playlist?list=PLVVKO43LKCzQ-A9Q6Wb8V23JFFRH2XJ2o";
        let (mut files, skipped) = download_release(&tools, url, &out_dir);
        assert_eq!(skipped, 0);
        files.sort();
        println!("{files:#?}");
        assert_eq!(files.len(), 6);
        assert!(songs.iter().all(|s| files.contains(s)), "songs missing");
        let videos: Vec<_> = files.iter().filter(|f| f.starts_with(&folder)).collect();
        assert_eq!(videos.len(), 3);
        assert!(videos.iter().all(|v| v.extension().is_some_and(|e| e == "m4a")));

        let started = std::time::SystemTime::now();
        let (again, skipped) = download_release(&tools, url, &out_dir);
        println!("second run: {} files in {:?}", again.len(), started.elapsed().unwrap_or_default());
        // Songs are skipped by dropdl, videos by yt-dlp: all are reported as skipped.
        assert_eq!((again.len(), skipped), (6, 6));
        let modified = |p: &PathBuf| std::fs::metadata(p).unwrap().modified().unwrap();
        assert!(files.iter().all(|f| modified(f) < started), "a file was downloaded again");
    }

    /// Two small artists: Downface (2 albums; *Within* is downloaded whole, 9
    /// tracks) and Glassjaw (3 albums, an EP and singles; one single is downloaded).
    #[test]
    #[ignore]
    fn artist() {
        let tools = crate::job::e2e::install_tools();
        let out_dir = crate::job::e2e::out_dir().join("library");

        let downface = queued("UCsbXa5iHrOr6eJN3ethzUKg");
        assert!(downface.len() >= 2, "{downface:?}");
        let mut yt = ytm::Client::new();
        let kind = |yt: &mut ytm::Client, url: &str| {
            let id = url.rsplit('/').next().unwrap();
            yt.album(id).map(|a| (a.kind, a.title)).unwrap()
        };
        let within = downface.iter().find(|u| kind(&mut yt, u).1 == "Within").expect("Within not queued");
        let dir = out_dir.join("Downface/Within (2002)");
        let _ = std::fs::remove_dir_all(&dir);
        let (files, _) = download_release(&tools, within, &out_dir);
        assert_eq!(files.len(), 9);
        assert!(files.iter().all(|f| f.starts_with(&dir) && f.exists()));
        assert!(dir.join("09 - Chavez.m4a").exists() && dir.join("cover.jpg").exists());

        let glassjaw = queued("UC7u7YhIifuby0fhcU3f4AjQ");
        let kinds: Vec<_> = glassjaw.iter().map(|u| (u.clone(), kind(&mut yt, u).0)).collect();
        assert!(kinds.iter().filter(|(_, k)| *k == music::ReleaseKind::Album).count() >= 3, "{glassjaw:?}");
        assert!(kinds.iter().any(|(_, k)| *k == music::ReleaseKind::Ep));
        let (single, _) = kinds.iter().find(|(_, k)| *k == music::ReleaseKind::Single).expect("no single");
        let (files, _) = download_release(&tools, single, &out_dir);
        assert_eq!(files.len(), 1);
        assert!(files[0].starts_with(out_dir.join("Glassjaw")), "{}", files[0].display());
        println!("OK {} and {}", dir.display(), files[0].display());
    }

    /// Adds files to the library: one keeps its audio, one is downloaded, then
    /// both again (skipped), then the download is "replaced" without
    /// Premium (kept, since the new audio isn't better).
    #[test]
    #[ignore]
    fn rebuild() {
        let tools = crate::job::e2e::install_tools();
        let out_dir = crate::job::e2e::out_dir().join("rebuild");
        let _ = std::fs::remove_dir_all(&out_dir);
        let source = out_dir.join("source/Some Rip.mp3");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::copy(format!("{}/tests/fixtures/audio/silence.mp3", env!("CARGO_MANIFEST_DIR")), &source).unwrap();
        let original = std::fs::read(&source).unwrap();
        let req = Request {
            url: String::new(),
            mode: Mode::Audio,
            audio_format: AudioFormat::M4a,
            out_dir: out_dir.join("library"),
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        let item = |source: &Path, id: &str, album: Option<&str>, action| RebuildItem {
            source: source.to_path_buf(),
            video_id: id.into(),
            album: album.map(str::to_string),
            action,
        };
        let run = |items: &[RebuildItem]| {
            let (mut done, mut skipped) = (Vec::new(), Vec::new());
            let result = run_rebuild(&req, &tools, &Arc::default(), &AtomicBool::new(false), items, |e| match e {
                Event::Done(p) => done.push(p),
                Event::Skipped(p) => skipped.push(p),
                Event::Log(l) => println!("{l}"),
                _ => {}
            });
            assert!(result.is_ok(), "{result:?}");
            (done, skipped)
        };
        let ram = out_dir.join("library/Daft Punk/Random Access Memories (2013)");
        let kept = ram.join("01 - Give Life Back to Music.mp3");
        let downloaded = ram.join("02 - The Game of Love.m4a");
        // Without an album id the song's album is looked up.
        let items = [item(&source, "zKSsP2084nU", None, Action::Keep), item(&source, "_vOcbrUsmjM", Some("MPREb_K8qWMWVqXGi"), Action::Download)];
        assert_eq!(run(&items), (vec![kept.clone(), downloaded.clone()], Vec::new()));
        assert_eq!(std::fs::read(&source).unwrap(), original, "the original changed");
        assert_eq!(tags::read_own(&kept), (Some("zKSsP2084nU".into()), Some("file".into())));
        let tag = lofty::read_from_path(&kept).unwrap().primary_tag().unwrap().clone();
        assert_eq!(tag.title().as_deref(), Some("Give Life Back to Music"));
        assert!(ram.join("cover.jpg").exists());
        assert!(std::fs::read_dir(&ram).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".dropdl-")));

        // Again: both exist (the kept one as MP3, while the format is M4A).
        assert_eq!(run(&items), (Vec::new(), vec![kept.clone(), downloaded.clone()]));

        // Replacing a 140 download without Premium gets 140 again: kept as it was.
        let before = std::fs::read(&downloaded).unwrap();
        assert_eq!(run(&[item(&downloaded, "_vOcbrUsmjM", Some("MPREb_K8qWMWVqXGi"), Action::Replace)]), (Vec::new(), vec![downloaded.clone()]));
        assert_eq!(std::fs::read(&downloaded).unwrap(), before);
        assert!(std::fs::read_dir(&ram).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".dropdl-")));
        println!("OK {}", ram.display());
    }
}
