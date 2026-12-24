//! Lyrics for a library track: LRCLIB (synced, else plain), then YouTube
//! Music's plain lyrics. Synced lyrics can be turned off for players that
//! show the timestamps as text. Rules in docs/music-library.md.

use std::time::Duration;

use serde_json::Value;

use crate::music::{Album, Track};
use crate::ytm;

const API: &str = "https://lrclib.net/api/";
/// LRCLIB asks clients to identify themselves.
const USER_AGENT: &str = concat!("dropdl/", env!("CARGO_PKG_VERSION"), " (", env!("CARGO_PKG_REPOSITORY"), ")");
/// Allowed difference between the track and an LRCLIB search result, in seconds.
const MAX_LENGTH_DIFF: f64 = 2.0;

/// What an LRCLIB record offers.
#[derive(Debug, PartialEq)]
enum Record {
    /// LRC text with timestamps.
    Synced(String),
    Plain(String),
    Instrumental,
    /// A record without lyrics.
    Empty,
}

/// A record's lyrics. Without `synced`, its plain lyrics, else its synced
/// lyrics without timestamps (some records have only those).
fn record(v: &Value, synced: bool) -> Record {
    let text = |key: &str| v[key].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    if v["instrumental"].as_bool() == Some(true) {
        return Record::Instrumental;
    }
    let lrc = text("syncedLyrics");
    match (lrc, text("plainLyrics")) {
        (Some(lrc), _) if synced => Record::Synced(lrc),
        (_, Some(plain)) => Record::Plain(plain),
        (Some(lrc), None) => Some(strip_timestamps(&lrc)).filter(|t| !t.is_empty()).map_or(Record::Empty, Record::Plain),
        (None, None) => Record::Empty,
    }
}

/// LRC text as plain lines: line (`[01:02.03]`) and word (`<01:02.03>`)
/// timestamps removed, and metadata lines (`[ar: …]`) dropped.
pub fn strip_timestamps(lrc: &str) -> String {
    let is_stamp = |s: &str| s.starts_with(|c: char| c.is_ascii_digit()) && s.contains(':');
    let mut lines = Vec::new();
    for line in lrc.lines() {
        let mut rest = line.trim();
        let mut stamped = false;
        while let Some(inner) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            if !is_stamp(inner.0) {
                break;
            }
            stamped = true;
            rest = inner.1.trim_start();
        }
        let tag = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')).and_then(|r| r.split_once(':'));
        if !stamped && tag.is_some_and(|(key, _)| !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase())) {
            continue;
        }
        let mut text = String::new();
        let mut chars = rest;
        while let Some(start) = chars.find('<') {
            match chars[start + 1..].split_once('>') {
                Some((inner, after)) if is_stamp(inner) => {
                    text.push_str(&chars[..start]);
                    chars = after;
                }
                _ => {
                    text.push_str(&chars[..=start]);
                    chars = &chars[start + 1..];
                }
            }
        }
        text.push_str(chars);
        lines.push(text.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    lines.join("\n").trim().to_string()
}

/// The search result of about the same length, preferring synced lyrics.
fn best_match(results: &Value, duration: u32, synced: bool) -> Record {
    let close = |r: &&Value| r["duration"].as_f64().is_some_and(|d| (d - f64::from(duration)).abs() <= MAX_LENGTH_DIFF);
    let found: Vec<Record> = results.as_array().map(Vec::as_slice).unwrap_or_default().iter().filter(close).map(|r| record(r, synced)).collect();
    let synced = found.iter().position(|r| matches!(r, Record::Synced(_)));
    let plain = found.iter().position(|r| matches!(r, Record::Plain(_)));
    match synced.or(plain) {
        Some(i) => found.into_iter().nth(i).unwrap_or(Record::Empty),
        None => Record::Empty,
    }
}

/// An LRCLIB request; `None` when LRCLIB has no such track (404).
fn get(path: &str, query: &[(&str, &str)]) -> Result<Option<Value>, String> {
    let err = |e: &dyn std::fmt::Display| format!("LRCLIB: {e}");
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into();
    let mut attempt = 0;
    loop {
        attempt += 1;
        let mut req = agent.get(&format!("{API}{path}")).header("User-Agent", USER_AGENT);
        for (k, v) in query {
            req = req.query(k, v);
        }
        match req.call() {
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            // 503: "The server is busy, please retry in a moment".
            Err(ureq::Error::StatusCode(503)) if attempt < 3 => std::thread::sleep(Duration::from_secs(2 * attempt)),
            Err(e) => return Err(err(&e)),
            Ok(mut resp) => {
                let text = resp.body_mut().read_to_string().map_err(|e| err(&e))?;
                return serde_json::from_str(&text).map(Some).map_err(|e| err(&e));
            }
        }
    }
}

/// LRCLIB's record for the track: an exact lookup, then a search by title
/// and artist (album names often differ, e.g. "(U.S. Version)").
fn lrclib(album: &Album, track: &Track, artist: &str, synced: bool) -> Result<Record, String> {
    let duration = track.duration.map(|d| d.to_string());
    let mut query = vec![("artist_name", artist), ("track_name", track.title.as_str()), ("album_name", album.title.as_str())];
    if let Some(d) = &duration {
        query.push(("duration", d));
    }
    let exact = get("get", &query)?.as_ref().map_or(Record::Empty, |r| record(r, synced));
    if exact != Record::Empty {
        return Ok(exact);
    }
    // Without a length, a search can't tell versions of a song apart.
    let Some(duration) = track.duration else { return Ok(Record::Empty) };
    let results = get("search", &[("artist_name", artist), ("track_name", track.title.as_str())])?;
    Ok(results.map_or(Record::Empty, |r| best_match(&r, duration, synced)))
}

/// The lyrics found for a track.
#[derive(Debug, PartialEq)]
pub enum Lyrics {
    Text(String),
    /// A song without words: LRCLIB says so and YouTube Music has none.
    Instrumental,
    NotFound,
}

/// The lyrics to embed in a track: synced LRC text when LRCLIB has it and
/// `synced` asks for it, else plain text from LRCLIB or YouTube Music.
/// Problems are logged, never fatal.
pub fn find(album: &Album, track: &Track, synced: bool, log: &mut impl FnMut(String)) -> Lyrics {
    let artist = track.artists.first().or(album.artists.first()).map_or("", String::as_str);
    let mut instrumental = false;
    match lrclib(album, track, artist, synced) {
        Ok(Record::Synced(lrc)) => {
            log(format!("lyrics: synced (LRCLIB): {}", track.title));
            return Lyrics::Text(lrc);
        }
        Ok(Record::Plain(text)) => {
            log(format!("lyrics: plain (LRCLIB): {}", track.title));
            return Lyrics::Text(text);
        }
        // LRCLIB calls some songs with few words instrumental (Korn's "Porno
        // Creep", December 2026): YouTube Music may have their lyrics.
        Ok(Record::Instrumental) => instrumental = true,
        Ok(Record::Empty) => {}
        Err(e) => log(e),
    }
    let found = match track.video_id.as_deref() {
        Some(id) => ytm::Client::new().lyrics(id),
        None => Ok(None),
    };
    let text = found.unwrap_or_else(|e| {
        log(e);
        None
    });
    if let Some(text) = text {
        log(format!("lyrics: plain (YouTube Music): {}", track.title));
        Lyrics::Text(text)
    } else if instrumental {
        log(format!("lyrics: instrumental (LRCLIB): {}", track.title));
        Lyrics::Instrumental
    } else {
        if track.video_id.is_some() {
            log(format!("lyrics: none found: {}", track.title));
        }
        Lyrics::NotFound
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::fixture;
    use serde_json::json;

    #[test]
    fn records() {
        let lies = fixture("lrclib_get_synced");
        assert!(matches!(record(&lies, true), Record::Synced(lrc) if lrc.starts_with("[00:01.32] line 1\n")));
        assert!(matches!(record(&lies, false), Record::Plain(text) if text.starts_with("line 1\nline 2\n")));
        for synced in [true, false] {
            assert_eq!(record(&fixture("lrclib_get_instrumental"), synced), Record::Instrumental);
            assert_eq!(record(&json!({"plainLyrics": "line 1", "syncedLyrics": null}), synced), Record::Plain("line 1".into()));
            // A record that exists but has no lyrics (seen for "Downface – Lowmen", October 2026).
            assert_eq!(record(&json!({"plainLyrics": "", "syncedLyrics": null, "instrumental": false}), synced), Record::Empty);
            assert_eq!(record(&json!({"plainLyrics": null, "syncedLyrics": " \n"}), synced), Record::Empty);
        }
        // Synced lyrics only: plain lines from them.
        let synced_only = json!({"plainLyrics": null, "syncedLyrics": "[00:01.00] line 1\n[00:02.00] line 2"});
        assert_eq!(record(&synced_only, false), Record::Plain("line 1\nline 2".into()));
    }

    #[test]
    fn timestamps_removed() {
        let lrc = "[ar: Artist]\n[ti:Title]\n[00:01.00] line 1\n[00:02.00][01:30.50]Chorus\n[00:03.00]\n[00:04.00] <00:04.00> word <00:04.50> by word\n[00:05.00] a [bracketed] <note>\n[Chorus: Artist]";
        assert_eq!(strip_timestamps(lrc), "line 1\nChorus\n\nword by word\na [bracketed] <note>\n[Chorus: Artist]");
        assert_eq!(strip_timestamps("plain text\n\nverse 2"), "plain text\n\nverse 2");
        assert_eq!(strip_timestamps("[00:01.00]"), "");
    }

    #[test]
    fn search_by_length() {
        let shira = fixture("lrclib_search_shira");
        // 151 s (another version, synced) is too short; of the 237/238 s results the synced one wins.
        assert!(matches!(best_match(&shira, 238, true), Record::Synced(_)));
        assert!(matches!(best_match(&shira, 151, true), Record::Synced(_)));
        assert!(matches!(best_match(&shira, 238, false), Record::Plain(_)));
        assert_eq!(best_match(&shira, 300, true), Record::Empty);
        let plain_only = json!([{"duration": 238.0, "plainLyrics": "line 1", "syncedLyrics": null}]);
        assert_eq!(best_match(&plain_only, 237, true), Record::Plain("line 1".into()));
        assert_eq!(best_match(&json!([]), 238, true), Record::Empty);
    }

    #[test]
    fn user_agent() {
        assert_eq!(USER_AGENT, format!("dropdl/{} (https://github.com/edarbieto/dropdl)", env!("CARGO_PKG_VERSION")));
    }

    /// The source order against the live services. Needs network. Run with:
    /// `cargo test lyrics::tests::live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live() {
        let album = |title: &str, artist: &str| Album {
            title: title.into(),
            artists: vec![artist.into()],
            kind: crate::music::ReleaseKind::Album,
            compilation: false,
            date: None,
            cover_url: None,
            browse_id: String::new(),
            tracks: Vec::new(),
            discs: 1,
            mb: None,
            artist_sort: None,
            genre: None,
            more_genres: Vec::new(),
            release_types: Vec::new(),
            release_date: None,
            label: None,
            catalog: None,
        };
        let track = |title: &str, artist: &str, duration: u32, video_id: &str| Track {
            title: title.into(),
            artists: vec![artist.into()],
            disc: 1,
            number: 1,
            duration: Some(duration),
            video_id: Some(video_id.into()),
            mb_recording: None,
            mb_artists: Vec::new(),
            credit: None,
            credit_sort: None,
            explicit: false,
        };
        let mut lines = Vec::new();
        let mut log = |l: String| {
            println!("{l}");
            lines.push(l);
        };
        // Exact LRCLIB match with synced lyrics.
        let lies = find(&album("Confidence", "Downface"), &track("Lies", "Downface", 233, "0szwP1wUs28"), true, &mut log);
        assert!(matches!(lies, Lyrics::Text(l) if l.starts_with('[')));
        // Without timestamps.
        let lies = find(&album("Confidence", "Downface"), &track("Lies", "Downface", 233, "0szwP1wUs28"), false, &mut log);
        assert!(matches!(lies, Lyrics::Text(l) if !l.contains('[')));
        // The album name differs on LRCLIB ("Worship and Tribute"): found by the search.
        let wt = album("Worship And Tribute (U.S. Version)", "Glassjaw");
        assert!(matches!(find(&wt, &track("Cosmopolitan Bloodloss", "Glassjaw", 190, "x"), true, &mut log), Lyrics::Text(_)));
        // An instrumental gets no lyrics.
        let ram = album("Random Access Memories", "Daft Punk");
        assert_eq!(find(&ram, &track("Motherboard", "Daft Punk", 342, "x"), true, &mut log), Lyrics::Instrumental);
        // Instrumental on LRCLIB, but YouTube Music has its few lines.
        let peachy = album("Life Is Peachy", "Korn");
        assert!(matches!(find(&peachy, &track("Porno Creep", "Korn", 121, "KEyxr6skDZU"), true, &mut log), Lyrics::Text(_)));
        // Not on LRCLIB at all: YouTube Music's plain lyrics.
        let none = track("Give Life Back to Music zzz", "Daft Punk", 275, "zKSsP2084nU");
        assert!(matches!(find(&ram, &none, true, &mut log), Lyrics::Text(_)));
        assert!(lines.last().unwrap().contains("YouTube Music"));
    }
}
