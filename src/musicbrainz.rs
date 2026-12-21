//! MusicBrainz lookup: finds the release that matches a YouTube Music album
//! track by track. Matching rules in docs/music-library.md.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::music::{self, Album, MbIds};

const API: &str = "https://musicbrainz.org/ws/2/";
/// MusicBrainz asks for an app name, version and contact.
const USER_AGENT: &str = concat!("dropdl/", env!("CARGO_PKG_VERSION"), " ( ", env!("CARGO_PKG_REPOSITORY"), " )");
/// Release details fetched per album at most (one request each).
const MAX_CANDIDATES: usize = 3;
/// Allowed difference between YouTube Music and MusicBrainz track lengths.
const MAX_LENGTH_DIFF: u32 = 3;
/// How long a request keeps trying while MusicBrainz is busy. At busy times
/// its global limit refuses most requests from everyone (in December 2026,
/// 80% of searches and 37% of lookups), each with "Retry-After: 1" after
/// about 2 s: some 25 tries, enough for 99% of searches to get through.
const PATIENCE: Duration = Duration::from_secs(90);
/// Start of the error of a request MusicBrainz kept refusing: busy, not "no match".
const BUSY: &str = "MusicBrainz is busy";
const INC: &str = "recordings+artist-credits+release-groups+genres+labels";

thread_local! {
    /// Requests this thread retried while MusicBrainz was busy, for the Log.
    static RETRIES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The retries of this thread's requests since the last call.
pub fn take_retries() -> u32 {
    RETRIES.take()
}

/// Whether `error` says MusicBrainz was busy (or the request was cancelled),
/// rather than that the release doesn't fit.
pub fn is_busy(error: &str) -> bool {
    error.starts_with(BUSY) || error == "cancelled"
}

pub struct Release {
    pub id: String,
    pub release_group: String,
    pub title: String,
    /// The original release date of the album (release group), not of this edition.
    pub date: Option<String>,
    pub artists: Vec<Credit>,
    pub discs: Vec<Vec<MbTrack>>,
    pub genre: Option<String>,
    pub more_genres: Vec<String>,
    /// The release group's primary and secondary types, in lower case.
    pub types: Vec<String>,
    /// This edition's date.
    pub edition_date: Option<String>,
    pub label: Option<String>,
    pub catalog: Option<String>,
}

pub struct Credit {
    /// The name as credited, which can differ from the artist's own.
    pub name: String,
    pub id: String,
    pub sort_name: String,
    /// What follows the name in the credit line: " feat. ", " & ", "".
    pub join: String,
}

pub struct MbTrack {
    pub title: String,
    pub artists: Vec<Credit>,
    /// Seconds.
    pub length: Option<u32>,
    pub recording: String,
}

/// Waits until a second has passed since the previous request (MusicBrainz's rate limit).
fn wait_turn() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = *last {
        std::thread::sleep(Duration::from_millis(1100).saturating_sub(t.elapsed()));
    }
    *last = Some(Instant::now());
}

/// The wait before a retry: what Retry-After asks, from 1 to 30 s.
fn retry_delay(retry_after: Option<u64>) -> Duration {
    Duration::from_secs(retry_after.unwrap_or(1).clamp(1, 30))
}

/// Sleeps for `d` unless cancelled first.
fn pause(d: Duration, cancel: &AtomicBool) -> Result<(), String> {
    let end = Instant::now() + d;
    while let Some(left) = end.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
    Ok(())
}

fn get(path: &str, query: &[(&str, &str)], cancel: &AtomicBool) -> Result<Value, String> {
    let err = |e: &dyn std::fmt::Display| format!("MusicBrainz: {e}");
    let agent: ureq::Agent =
        ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(20))).build().into();
    let start = Instant::now();
    let mut attempt = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        attempt += 1;
        wait_turn();
        let mut req = agent.get(&format!("{API}{path}")).header("User-Agent", USER_AGENT).query("fmt", "json");
        for (k, v) in query {
            req = req.query(k, v);
        }
        let (why, retry_after) = match req.call() {
            // A busy service can also stall the answer until the timeout.
            Ok(mut resp) if resp.status() == 200 => match resp.body_mut().read_to_string() {
                Ok(text) => return serde_json::from_str(&text).map_err(|e| err(&e)),
                Err(e) => (e.to_string(), None),
            },
            // 503 means "slow down": the service is busy or requests came too fast.
            Ok(resp) if resp.status() == 503 => {
                let after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()?.trim().parse().ok());
                ("503".to_string(), after)
            }
            Ok(resp) => return Err(format!("MusicBrainz: HTTP {}", resp.status().as_u16())),
            // A busy service also resets connections and times out (December 2026).
            Err(e @ (ureq::Error::Io(_) | ureq::Error::ConnectionFailed | ureq::Error::Timeout(_))) => (e.to_string(), None),
            Err(e) => return Err(err(&e)),
        };
        let delay = retry_delay(retry_after);
        if start.elapsed() + delay > PATIENCE {
            return Err(format!("{BUSY} ({why} after {attempt} tries)"));
        }
        RETRIES.set(RETRIES.get() + 1);
        pause(delay, cancel)?;
    }
}

/// A release with its tracks and the details dropdl writes.
fn release(id: &str, cancel: &AtomicBool) -> Result<Release, String> {
    parse_release(&get(&format!("release/{id}"), &[("inc", INC)], cancel)?)
}

fn track_count(release: &Release) -> usize {
    release.discs.iter().map(Vec::len).sum()
}

/// The release an album's files were tagged from, when it still has the
/// album's track count: one lookup instead of a search, which also keeps an
/// edition the user pasted. `None` for another track count.
pub fn known(album: &Album, id: &str, cancel: &AtomicBool) -> Result<Option<Release>, String> {
    let release = release(id, cancel)?;
    Ok((track_count(&release) == album.tracks.len()).then_some(release))
}

/// The release that matches `album`, if any. Searches from strict to loose,
/// and stops after `MAX_CANDIDATES` release lookups in total.
pub fn find(album: &Album, cancel: &AtomicBool) -> Result<Option<Release>, String> {
    let Some(artist) = album.artists.first() else { return Ok(None) };
    let base = music::base_title(&album.title);
    let mut queries = vec![format!("artist:\"{}\" AND release:\"{}\"", quote(artist), quote(&album.title))];
    if base != album.title {
        // "I Never Loved a Man the Way I Love You (Mono)" is not a title on MusicBrainz.
        queries.push(format!("artist:\"{}\" AND release:\"{}\"", quote(artist), quote(base)));
    }
    // Artist names can differ in punctuation ("RUN DMC", "Run‐DMC"): candidates() checks the artist.
    queries.push(format!("release:\"{}\"", quote(base)));
    // YouTube Music adds subtitles ("Digan Lo Que Digan: Banda Sonora Original De La Pe").
    if let Some((title, _)) = base.split_once(": ").filter(|(t, _)| !t.trim().is_empty()) {
        queries.push(format!("artist:\"{}\" AND release:\"{}\"", quote(artist), quote(title.trim())));
    }

    let mut tried = Vec::new();
    for query in queries {
        let search = get("release", &[("query", &query), ("limit", "100")], cancel)?;
        for id in candidates(&search, album.tracks.len(), &album.artists) {
            if tried.len() == MAX_CANDIDATES {
                return Ok(None);
            }
            if tried.contains(&id) {
                continue;
            }
            let release = release(&id, cancel)?;
            if matches(album, &release) {
                return Ok(Some(release));
            }
            tried.push(id);
        }
    }
    Ok(None)
}

/// A release or release group the user pasted, used instead of the search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pasted {
    Release(String),
    ReleaseGroup(String),
}

/// `https://musicbrainz.org/release/<id>` or `…/release-group/<id>`.
pub fn pasted(text: &str) -> Option<Pasted> {
    let text = text.trim();
    let rest = text.split("://").nth(1).unwrap_or(text);
    let (host, path) = rest.split_once('/')?;
    if !matches!(host.strip_prefix("www.").unwrap_or(host), "musicbrainz.org" | "beta.musicbrainz.org") {
        return None;
    }
    let mut parts = path.split(['/', '?', '#']);
    let (kind, id) = (parts.next()?, parts.next()?.to_ascii_lowercase());
    let uuid = id.len() == 36 && id.bytes().enumerate().all(|(i, b)| if [8, 13, 18, 23].contains(&i) { b == b'-' } else { b.is_ascii_hexdigit() });
    match kind {
        "release" if uuid => Some(Pasted::Release(id)),
        "release-group" if uuid => Some(Pasted::ReleaseGroup(id)),
        _ => None,
    }
}

/// The title and artist names of a pasted release or release group.
pub fn named(link: &Pasted, cancel: &AtomicBool) -> Result<(String, Vec<String>), String> {
    let path = match link {
        Pasted::Release(id) => format!("release/{id}"),
        Pasted::ReleaseGroup(id) => format!("release-group/{id}"),
    };
    let v = get(&path, &[("inc", "artist-credits")], cancel)?;
    let title = v["title"].as_str().ok_or("MusicBrainz: unexpected answer")?.to_string();
    Ok((title, credits(&v["artist-credit"]).into_iter().map(|c| c.name).collect()))
}

/// The pasted release, or the release of a pasted group with the album's
/// track count that matches best. Titles and lengths aren't required to
/// match: the user chose it. Another track count is an error, because tracks
/// are taken in order.
pub fn chosen(album: &Album, link: &Pasted, cancel: &AtomicBool) -> Result<Release, String> {
    let fetch = |id: &str| release(id, cancel);
    let count = track_count;
    let tracks = album.tracks.len();
    match link {
        Pasted::Release(id) => {
            let release = fetch(id)?;
            match count(&release) {
                n if n == tracks => Ok(release),
                n => Err(format!("MusicBrainz: the pasted release has {n} tracks, the album {tracks}")),
            }
        }
        Pasted::ReleaseGroup(id) => {
            let browse = get("release", &[("release-group", id), ("inc", "media"), ("limit", "100")], cancel)?;
            let ids = in_group(&browse, tracks);
            if ids.is_empty() {
                return Err(format!("MusicBrainz: no release of the pasted group has {tracks} tracks"));
            }
            let mut first = None;
            for id in ids {
                let release = fetch(&id)?;
                if matches(album, &release) {
                    return Ok(release);
                }
                first.get_or_insert(release);
            }
            first.ok_or_else(|| "MusicBrainz: no release found".into())
        }
    }
}

/// A group's releases with `tracks` tracks, best first, like [`candidates`].
fn in_group(browse: &Value, tracks: usize) -> Vec<String> {
    let mut found: Vec<(u8, &str, &str)> = browse["releases"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|r| {
            let media = r["media"].as_array()?;
            let count: u64 = media.iter().filter_map(|m| m["track-count"].as_u64()).sum();
            let worst = media.iter().map(|m| rank(m["format"].as_str())).max()?;
            (count == tracks as u64).then_some(())?;
            Some((worst, r["date"].as_str().filter(|d| !d.is_empty()).unwrap_or("9999"), r["id"].as_str()?))
        })
        .collect();
    found.sort();
    found.into_iter().take(MAX_CANDIDATES).map(|(_, _, id)| id.to_string()).collect()
}

/// Digital, then CD, then anything else (vinyl splits albums into sides).
fn rank(format: Option<&str>) -> u8 {
    match format {
        Some("Digital Media") => 0,
        Some("CD") => 1,
        _ => 2,
    }
}

/// Escapes text for a quoted search term.
fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Releases by one of `artists` with `tracks` tracks in total, best first:
/// digital, then CD, then anything else (vinyl splits albums into sides), then
/// the earliest date. YouTube Music may credit more artists than MusicBrainz
/// ("Hillsong En Español, Hillsong UNITED" for Hillsong UNITED's album).
fn candidates(search: &Value, tracks: usize, artists: &[String]) -> Vec<String> {
    let mut found: Vec<(u8, &str, &str)> = search["releases"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|r| r["track-count"].as_u64() == Some(tracks as u64))
        .filter(|r| artists.iter().any(|a| by_artist(r, a)))
        .filter_map(|r| {
            let media = r["media"].as_array()?;
            let worst = media.iter().map(|m| rank(m["format"].as_str())).max()?;
            Some((worst, r["date"].as_str().filter(|d| !d.is_empty()).unwrap_or("9999"), r["id"].as_str()?))
        })
        .collect();
    found.sort();
    found.into_iter().take(MAX_CANDIDATES).map(|(_, _, id)| id.to_string()).collect()
}

/// Whether a release's artist credit ("Daft Punk", "Run‐DMC", "A & B") names `artist`.
fn by_artist(release: &Value, artist: &str) -> bool {
    let credits = release["artist-credit"].as_array().map(Vec::as_slice).unwrap_or_default();
    let credited: String =
        credits.iter().map(|c| format!("{}{}", c["name"].as_str().unwrap_or_default(), c["joinphrase"].as_str().unwrap_or_default())).collect();
    music::simplify(&credited).contains(&music::simplify(artist))
}

fn credits(v: &Value) -> Vec<Credit> {
    let credits = v.as_array().map(Vec::as_slice).unwrap_or_default();
    credits
        .iter()
        .filter_map(|c| {
            Some(Credit {
                name: c["name"].as_str()?.to_string(),
                id: c["artist"]["id"].as_str()?.to_string(),
                sort_name: c["artist"]["sort-name"].as_str().unwrap_or_default().to_string(),
                join: c["joinphrase"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect()
}

/// Genre names with acronyms that capitalizing words would spoil.
const ACRONYMS: [&str; 6] = ["edm", "idm", "ebm", "r&b", "uk", "us"];

/// Genres after the main one, at most.
const MORE_GENRES: usize = 2;

/// The album's genres, the main one first: the release group's most voted,
/// ties broken by the first artist's votes, then the response order; the
/// artist's when the album has none. The others need at least half the
/// main one's votes, since a vote or two can be anything.
fn genres(v: &Value) -> Vec<String> {
    let votes = |genres: &Value| -> Vec<(String, u64)> {
        let genres = genres.as_array().map(Vec::as_slice).unwrap_or_default();
        genres.iter().filter_map(|g| Some((g["name"].as_str()?.to_string(), g["count"].as_u64().unwrap_or(0)))).collect()
    };
    let album = votes(&v["release-group"]["genres"]);
    let artist = votes(&v["artist-credit"][0]["artist"]["genres"]);
    let by_artist = |name: &str| artist.iter().find(|(n, _)| n == name).map_or(0, |(_, c)| *c);
    let mut ranked: Vec<(u64, u64, usize, &str)> = if album.is_empty() { &artist } else { &album }
        .iter()
        .enumerate()
        .map(|(i, (name, count))| (*count, if album.is_empty() { 0 } else { by_artist(name) }, i, name.as_str()))
        .collect();
    // Most votes first; equal votes keep the response order.
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let Some(&(top, ..)) = ranked.first() else { return Vec::new() };
    ranked.iter().filter(|(count, ..)| count * 2 >= top).take(1 + MORE_GENRES).map(|(.., name)| capitalize(name)).collect()
}

/// "french house" → "French House", "synth-pop" → "Synth-Pop", "r&b" → "R&B".
fn capitalize(genre: &str) -> String {
    let word = |w: &str| {
        if ACRONYMS.contains(&w) {
            return w.to_uppercase();
        }
        let mut chars = w.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
    };
    genre.split(' ').map(|w| w.split('-').map(word).collect::<Vec<String>>().join("-")).collect::<Vec<_>>().join(" ")
}

/// A credit line, with each artist's name from `name`.
fn credit_line(credits: &[Credit], name: impl Fn(&Credit) -> String) -> String {
    credits.iter().map(|c| format!("{}{}", name(c), c.join)).collect()
}

pub fn parse_release(v: &Value) -> Result<Release, String> {
    let labels = v["label-info"].as_array().map(Vec::as_slice).unwrap_or_default();
    let id = v["id"].as_str().ok_or("MusicBrainz: unexpected release")?;
    let discs = v["media"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|m| m["tracks"].as_array().filter(|t| !t.is_empty()))
        .map(|tracks| {
            tracks
                .iter()
                .map(|t| MbTrack {
                    title: t["title"].as_str().unwrap_or_default().to_string(),
                    artists: credits(&t["artist-credit"]),
                    length: t["length"].as_u64().map(|ms| ((ms + 500) / 1000) as u32),
                    recording: t["recording"]["id"].as_str().unwrap_or_default().to_string(),
                })
                .collect()
        })
        .collect();
    Ok(Release {
        id: id.to_string(),
        release_group: v["release-group"]["id"].as_str().unwrap_or_default().to_string(),
        title: v["title"].as_str().unwrap_or_default().to_string(),
        date: [&v["release-group"]["first-release-date"], &v["date"]]
            .into_iter()
            .find_map(|d| d.as_str().filter(|d| !d.is_empty()))
            .map(str::to_string),
        artists: credits(&v["artist-credit"]),
        discs,
        genre: genres(v).first().cloned(),
        more_genres: genres(v).into_iter().skip(1).collect(),
        types: release_types(&v["release-group"]),
        edition_date: v["date"].as_str().filter(|d| !d.is_empty()).map(str::to_string),
        label: labels.iter().find_map(|l| l["label"]["name"].as_str()).map(str::to_string),
        // "[none]" marks a release known to have no catalog number.
        catalog: labels.iter().filter_map(|l| l["catalog-number"].as_str()).find(|c| !c.is_empty() && *c != "[none]").map(str::to_string),
    })
}

/// "album", then secondary types such as "compilation" or "live", as
/// MusicBrainz Picard writes them.
fn release_types(group: &Value) -> Vec<String> {
    let secondary = group["secondary-types"].as_array().map(Vec::as_slice).unwrap_or_default();
    [&group["primary-type"]].into_iter().chain(secondary).filter_map(Value::as_str).map(str::to_lowercase).collect()
}

/// Same track count, every length within a few seconds, and at least 90% of
/// the titles equal after normalizing (see [`music::same_title`]).
fn matches(album: &Album, release: &Release) -> bool {
    let mb: Vec<&MbTrack> = release.discs.iter().flatten().collect();
    if mb.is_empty() || mb.len() != album.tracks.len() {
        return false;
    }
    let pairs = || album.tracks.iter().zip(&mb);
    let lengths = pairs()
        .filter(|(t, m)| match (t.duration, m.length) {
            (Some(a), Some(b)) => a.abs_diff(b) <= MAX_LENGTH_DIFF,
            _ => true,
        })
        .count();
    let titles = pairs().filter(|(t, m)| music::same_title(&t.title, &m.title)).count();
    // At least 90% of each, so one track of a longer album may differ (another edit).
    lengths * 10 >= mb.len() * 9 && titles * 10 >= mb.len() * 9
}

/// Takes disc and track numbers, titles, track artists and credits, sort
/// names, the date, the genre and the IDs from a matched release. The album artist keeps YouTube Music's spelling
/// ("RUN DMC", not "Run‐D.M.C."), also in track credits, so an artist's
/// albums stay in one folder whether they matched or not.
pub fn apply(album: &mut Album, release: &Release) {
    let own: Vec<(String, String)> = album.artists.iter().map(|a| (music::simplify(a), a.clone())).collect();
    let spelled = |c: &Credit| own.iter().find(|(s, _)| *s == music::simplify(&c.name)).map_or_else(|| c.name.clone(), |(_, a)| a.clone());
    let sort_line = |credits: &[Credit]| Some(credit_line(credits, |c| c.sort_name.clone())).filter(|s| !s.is_empty());
    let numbered = release
        .discs
        .iter()
        .enumerate()
        .flat_map(|(d, disc)| disc.iter().enumerate().map(move |(n, t)| (d as u32 + 1, n as u32 + 1, t)));
    for (track, (disc, number, mb)) in album.tracks.iter_mut().zip(numbered) {
        track.disc = disc;
        track.number = number;
        track.title = mb.title.clone();
        if !mb.artists.is_empty() {
            track.artists = mb.artists.iter().map(spelled).collect();
            track.mb_artists = mb.artists.iter().map(|c| c.id.clone()).collect();
            track.credit = Some(credit_line(&mb.artists, spelled));
            track.credit_sort = sort_line(&mb.artists);
        }
        track.mb_recording = Some(mb.recording.clone());
    }
    album.discs = release.discs.len() as u32;
    album.title = release.title.clone();
    if release.date.is_some() {
        album.date = release.date.clone();
    }
    album.artist_sort = sort_line(&release.artists);
    album.genre = release.genre.clone();
    album.more_genres = release.more_genres.clone();
    album.release_types = release.types.clone();
    album.release_date = release.edition_date.clone();
    album.label = release.label.clone();
    album.catalog = release.catalog.clone();
    album.mb = Some(MbIds {
        release: release.id.clone(),
        release_group: release.release_group.clone(),
        artists: release.artists.iter().map(|c| c.id.clone()).collect(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::fixture;

    #[test]
    fn pasted_links() {
        let id = "38876ec2-1277-47f3-8a91-481a20e65022";
        assert_eq!(pasted(&format!("https://musicbrainz.org/release-group/{id}")), Some(Pasted::ReleaseGroup(id.into())));
        assert_eq!(pasted(&format!(" musicbrainz.org/release/{} ", id.to_uppercase())), Some(Pasted::Release(id.into())));
        assert_eq!(pasted(&format!("https://beta.musicbrainz.org/release/{id}/discids?x=1")), Some(Pasted::Release(id.into())));
        assert_eq!(pasted(&format!("https://musicbrainz.org/artist/{id}")), None);
        assert_eq!(pasted("https://musicbrainz.org/release/38876ec2"), None);
        assert_eq!(pasted(&format!("https://example.com/release/{id}")), None);
    }

    #[test]
    fn group_releases() {
        // Raphael's "Digan lo que digan": three vinyl editions and a CD, all with 12 tracks.
        let browse = fixture("mb_release_group_browse");
        let ids = in_group(&browse, 12);
        assert_eq!(ids.len(), MAX_CANDIDATES);
        assert_eq!(ids[0], "92fd4a2c-2527-3d6b-b52e-c7d3904ec94f", "the CD first");
        assert!(in_group(&browse, 11).is_empty());
    }

    #[test]
    fn retry_delays() {
        let secs = |after| retry_delay(after).as_secs();
        assert_eq!([secs(None), secs(Some(0)), secs(Some(1)), secs(Some(10)), secs(Some(3600))], [1, 1, 1, 10, 30]);
        // A refused request took about 2 s (December 2026): at least 20 tries
        // fit, so a search that gets through 1 time in 5 fails in under 1%.
        let tries = PATIENCE.as_secs_f64() / (2.0 + retry_delay(Some(1)).as_secs_f64());
        assert!(tries >= 20.0 && 0.8_f64.powf(tries) < 0.01, "{tries}");
    }

    #[test]
    fn busy_errors() {
        assert!(is_busy(&format!("{BUSY} (503 after 25 tries)")));
        assert!(is_busy("cancelled"));
        assert!(!is_busy("MusicBrainz: HTTP 404"));
        assert!(!is_busy("MusicBrainz: the pasted release has 11 tracks, the album 12"));
    }

    #[test]
    fn pause_stops_on_cancel() {
        let start = Instant::now();
        assert_eq!(pause(Duration::from_secs(5), &AtomicBool::new(true)), Err("cancelled".into()));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(pause(Duration::from_millis(10), &AtomicBool::new(false)), Ok(()));
    }

    #[test]
    fn user_agent() {
        assert_eq!(USER_AGENT, format!("dropdl/{} ( https://github.com/edarbieto/dropdl )", env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn quoting() {
        assert_eq!(quote(r#"A "B" \ C"#), r#"A \"B\" \\ C"#);
    }

    #[test]
    fn candidate_order() {
        let ram = candidates(&fixture("mb_search_ram"), 13, &["Daft Punk".into()]);
        assert_eq!(ram.len(), MAX_CANDIDATES);
        assert_eq!(ram[0], "5000a285-b67e-4cfc-b54b-2b98f1810d2e");
        assert!(candidates(&fixture("mb_search_ram"), 13, &["Someone Else".into()]).is_empty());
        let deftones = fixture("mb_search_deftones");
        assert_eq!(candidates(&deftones, 78, &["DEFTONES".into()]), ["9d69611c-2d01-411f-9e09-225698d8ef3c"]);
        assert!(candidates(&deftones, 77, &["Deftones".into()]).is_empty());
    }

    #[test]
    fn single_disc_match() {
        let mut album = crate::ytm::fixture_album("ram");
        let release = parse_release(&fixture("mb_release_ram")).unwrap();
        assert!(matches(&album, &release));
        apply(&mut album, &release);
        assert_eq!((album.discs, album.date.as_deref()), (1, Some("2013-05-17")));
        assert_eq!(album.artists, ["Daft Punk"]);
        assert_eq!(album.release_types, ["album"]);
        assert_eq!((album.release_date.as_deref(), album.label.as_deref()), (Some("2013-05-17"), Some("Columbia")));
        assert_eq!(album.catalog.as_deref(), Some("G010002958055U"));
        let mb = album.mb.as_ref().unwrap();
        assert_eq!(mb.release, "5000a285-b67e-4cfc-b54b-2b98f1810d2e");
        assert_eq!(mb.release_group, "aa997ea0-2936-40bd-884d-3af8a0e064dc");
        let lucky = album.tracks.iter().find(|t| t.title == "Get Lucky").unwrap();
        assert_eq!(lucky.artists, ["Daft Punk", "Pharrell Williams"]);
        assert_eq!(lucky.artist_line(), "Daft Punk feat. Pharrell Williams");
        assert_eq!(lucky.credit_sort.as_deref(), Some("Daft Punk feat. Williams, Pharrell"));
        assert_eq!(album.artist_sort.as_deref(), Some("Daft Punk"));
        assert_eq!(album.genre.as_deref(), Some("Electronic"));
        assert_eq!(lucky.mb_artists.len(), 2);
        assert_eq!(lucky.mb_artists[0], mb.artists[0]);
        assert!(album.tracks.iter().all(|t| t.disc == 1 && t.mb_recording.is_some()));
    }

    #[test]
    fn keeps_album_artist_spelling() {
        let mut album = crate::ytm::fixture_album("ram");
        album.artists = vec!["DAFT PUNK".into()];
        apply(&mut album, &parse_release(&fixture("mb_release_ram")).unwrap());
        assert_eq!(album.artists, ["DAFT PUNK"]);
        let lucky = album.tracks.iter().find(|t| t.title == "Get Lucky").unwrap();
        assert_eq!(lucky.artists, ["DAFT PUNK", "Pharrell Williams"]);
        assert_eq!(lucky.artist_line(), "DAFT PUNK feat. Pharrell Williams");
    }

    #[test]
    fn genres() {
        // "alternative rock" and "nu metal" have 3 votes each; the artist has more for nu metal.
        let deftones = parse_release(&fixture("mb_release_deftones")).unwrap();
        assert_eq!(deftones.genre.as_deref(), Some("Nu Metal"));
        // Then those with at least half its votes (3): 3 and 2, not the 1-vote ones.
        assert_eq!(deftones.more_genres, ["Alternative Rock", "Rock"]);
        // At most two more: Electronic 17, Disco 13, Funk 9 (Electro 4 is under half).
        assert_eq!(parse_release(&fixture("mb_release_ram")).unwrap().more_genres, ["Disco", "Funk"]);
        let g = |v: Value| super::genres(&v).first().cloned();
        let artist = serde_json::json!([{"artist": {"genres": [{"name": "house", "count": 2}, {"name": "r&b", "count": 5}]}}]);
        assert_eq!(g(serde_json::json!({"artist-credit": artist})).as_deref(), Some("R&B"));
        // Equal votes everywhere: the first in the response.
        let tie = serde_json::json!([{"name": "b", "count": 1}, {"name": "a", "count": 1}]);
        assert_eq!(g(serde_json::json!({"release-group": {"genres": tie}})).as_deref(), Some("B"));
        assert_eq!(g(serde_json::json!({})), None);
        assert_eq!(capitalize("french house"), "French House");
        assert_eq!(capitalize("synth-pop"), "Synth-Pop");
        assert_eq!(capitalize("uk garage"), "UK Garage");
    }

    #[test]
    fn multi_disc_match() {
        let mut album = crate::ytm::fixture_album("deftones");
        let release = parse_release(&fixture("mb_release_deftones")).unwrap();
        assert!(matches(&album, &release));
        assert_eq!(release.types, ["album", "compilation"]);
        assert!(release.label.is_none() && release.catalog.is_none(), "no label-info in this fixture");
        apply(&mut album, &release);
        assert_eq!(album.discs, 7);
        let at = |i: usize| (album.tracks[i].disc, album.tracks[i].number, album.tracks[i].title.as_str());
        assert_eq!(at(0), (1, 1, "Bored"));
        assert_eq!(at(11), (2, 1, "My Own Summer (Shove It)"));
        assert_eq!(album.genre.as_deref(), Some("Nu Metal"));
        assert_eq!(at(77), (7, 11, "What Happened to You?"));
        // Video ids are kept.
        assert_eq!(album.tracks[0].video_id.as_deref(), Some("6R0QthZqOp4"));
    }

    #[test]
    fn hidden_track_and_stylized_titles() {
        // As on Life Is Peachy (Korn): two titles that only start alike. With
        // equal titles required, 11 of 13 (85%) would miss the 90% rule.
        let mut album = crate::ytm::fixture_album("ram");
        let release = parse_release(&fixture("mb_release_ram")).unwrap();
        album.tracks[0].title = "Give Life".into();
        album.tracks[1].title = "The Game of Love (feat. Someone)".into();
        assert!(matches(&album, &release));
    }

    #[test]
    fn no_match() {
        let ram = parse_release(&fixture("mb_release_ram")).unwrap();
        assert!(!matches(&crate::ytm::fixture_album("deftones"), &ram));
        let mut album = crate::ytm::fixture_album("ram");
        for t in &mut album.tracks[3..5] {
            t.duration = t.duration.map(|d| d + MAX_LENGTH_DIFF + 1);
        }
        assert!(!matches(&album, &ram));
        // One track of 13 may have another length.
        album.tracks[3].duration = album.tracks[3].duration.map(|d| d - MAX_LENGTH_DIFF - 1);
        assert!(matches(&album, &ram));
        let mut album = crate::ytm::fixture_album("ram");
        for t in &mut album.tracks[..2] {
            t.title = "Something else".into();
        }
        assert!(!matches(&album, &ram));
    }
}
