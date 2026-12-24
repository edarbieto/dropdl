//! Writes dropdl's own tags to downloaded M4A and MP3 files. Tag schema in
//! docs/music-library.md.

use std::borrow::Cow;
use std::io::{Cursor, Seek};
use std::path::Path;
use std::time::Duration;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::id3::v2::Id3v2Tag;
use lofty::mp4::{AdvisoryRating, Atom, AtomData, AtomIdent, Ilst};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::{ItemValue, Tag, TagItem, TagType};

use crate::lyrics::Lyrics;
use crate::music::{Album, Track};
use crate::replaygain::Loudness;

/// dropdl's own tags (ID3 `TXXX`, MP4 `----:com.apple.iTunes:…`): the
/// YouTube Music id of the song, yt-dlp's format id of its audio, and
/// `instrumental` for a song without lyrics (`lyrics::Lyrics::Instrumental`).
/// Later versions read these names: never rename them.
pub const SOURCE_ID: &str = "DROPDL_ID";
pub const SOURCE_FORMAT: &str = "DROPDL_FORMAT";
pub const LYRICS: &str = "DROPDL_LYRICS";
pub const INSTRUMENTAL: &str = "instrumental";
/// `DROPDL_FORMAT` of audio that came from a file, not from a download.
pub const FROM_FILE: &str = "file";
/// The namespace of iTunes-style MP4 tags, which players and taggers read.
const MP4_MEAN: &str = "com.apple.iTunes";

/// Larger covers are refused (YouTube Music's 1200 px JPEGs are ~200 KB).
const MAX_COVER: u64 = 10 * 1024 * 1024;

/// Downloads an album cover; it must be a JPEG.
pub fn fetch_cover(url: &str) -> Result<Vec<u8>, String> {
    let err = |e: &dyn std::fmt::Display| format!("cover: {e}");
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into();
    let mut resp = agent.get(url).call().map_err(|e| err(&e))?;
    let data = resp.body_mut().with_config().limit(MAX_COVER).read_to_vec().map_err(|e| err(&e))?;
    if !is_jpeg(&data) {
        return Err("cover: not a JPEG image".into());
    }
    Ok(data)
}

fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// Writes `cover.jpg` into an album folder, keeping an existing one.
pub fn write_cover_file(dir: &Path, cover: &[u8]) -> Result<(), String> {
    let path = dir.join("cover.jpg");
    if path.exists() {
        return Ok(());
    }
    std::fs::write(&path, cover).map_err(|e| format!("{}: {e}", path.display()))
}

/// Replaces the file's tags with the album and track data, the cover, the
/// lyrics and dropdl's own tags (`format`: yt-dlp's format id, or `file`
/// for audio that came from a file). Other tag types are removed.
pub fn write(path: &Path, album: &Album, track: &Track, cover: Option<&[u8]>, lyrics: &Lyrics, format: Option<&str>) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    // Tagged in memory: lofty 0.25 panics when an MP4 write fails halfway
    // (and the release build aborts on panics), so no I/O happens inside it.
    let mut data = Cursor::new(std::fs::read(path).map_err(|e| err(&e))?);
    let file = Probe::new(&mut data).guess_file_type().map_err(|e| err(&e))?.read().map_err(|e| err(&e))?;
    data.rewind().map_err(|e| err(&e))?;
    // Saving replaces the whole tag of that type, including what yt-dlp wrote.
    let text = match lyrics {
        Lyrics::Text(text) => Some(text.as_str()),
        _ => None,
    };
    let mut tag = build(file.primary_tag_type(), album, track, cover, text);
    // The audio doesn't change, so its measured loudness stays.
    if let Some(old) = file.primary_tag() {
        for key in GAIN_KEYS {
            if let Some(value) = old.get_string(key) {
                tag.insert_text(key, value.to_string());
            }
        }
    }
    // lofty's generic tag has no custom keys: add them to the format's own tag.
    let instrumental = (*lyrics == Lyrics::Instrumental).then_some(INSTRUMENTAL);
    let own = [(SOURCE_ID, track.video_id.as_deref()), (SOURCE_FORMAT, format), (LYRICS, instrumental)];
    let own = own.into_iter().filter_map(|(key, value)| Some((key, value?.to_string())));
    let options = WriteOptions::default();
    match tag.tag_type() {
        TagType::Mp4Ilst => {
            let mut ilst = Ilst::from(tag);
            // The advisory is a number in MP4 (`rtng`), which the generic tag can't hold.
            if track.explicit {
                ilst.set_advisory_rating(AdvisoryRating::Explicit);
            }
            for (key, value) in own {
                let ident = AtomIdent::Freeform { mean: Cow::Borrowed(MP4_MEAN), name: Cow::Borrowed(key) };
                ilst.insert(Atom::new(ident, AtomData::UTF8(value)));
            }
            ilst.save_to(&mut data, options)
        }
        TagType::Id3v2 => {
            let mut id3 = Id3v2Tag::from(tag);
            if track.explicit {
                id3.insert_user_text("ITUNESADVISORY".into(), "1".into());
            }
            for (key, value) in own {
                id3.insert_user_text(key.to_string(), value);
            }
            id3.save_to(&mut data, options)
        }
        _ => tag.save_to(&mut data, options),
    }
    .map_err(|e| err(&e))?;
    // Other tag types (ID3v1 next to ID3v2, APE) would keep a file's old data
    // for players that read them.
    let primary = file.primary_tag_type();
    for other in file.tags().iter().map(Tag::tag_type).filter(|&t| t != primary) {
        data.rewind().map_err(|e| err(&e))?;
        other.remove_from(&mut data, options).map_err(|e| err(&e))?;
    }
    replace_file(path, data.into_inner())
}

/// A temporary file and a rename, so a failure never leaves a half-written file.
fn replace_file(path: &Path, data: Vec<u8>) -> Result<(), String> {
    let tmp = path.with_extension("tagging");
    std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

/// Track gain and peak, album gain and peak.
const GAIN_KEYS: [ItemKey; 4] =
    [ItemKey::ReplayGainTrackGain, ItemKey::ReplayGainTrackPeak, ItemKey::ReplayGainAlbumGain, ItemKey::ReplayGainAlbumPeak];
/// Their names in MP4 (`----:com.apple.iTunes:…`, lower case as other
/// taggers write them) and ID3 (`TXXX`), in the order of `GAIN_KEYS`.
const GAIN_NAMES: [&str; 4] = ["replaygain_track_gain", "replaygain_track_peak", "replaygain_album_gain", "replaygain_album_peak"];

/// What `library::replay_gain` needs of a file: its ReplayGain tags, album
/// title and length.
#[derive(Debug, Default)]
pub struct GainTags {
    pub track: Option<Loudness>,
    pub album: Option<Loudness>,
    pub album_title: Option<String>,
    pub seconds: f64,
}

/// A file's `GainTags`; `None` for unreadable files.
pub fn read_gain(path: &Path) -> Option<GainTags> {
    let file = lofty::read_from_path(path).ok()?;
    let seconds = file.properties().duration().as_secs_f64();
    let Some(tag) = file.primary_tag().or(file.first_tag()) else { return Some(GainTags { seconds, ..GainTags::default() }) };
    let pair = |gain, peak| Loudness::from_tags(tag.get_string(gain)?, tag.get_string(peak)?);
    Some(GainTags {
        track: pair(ItemKey::ReplayGainTrackGain, ItemKey::ReplayGainTrackPeak),
        album: pair(ItemKey::ReplayGainAlbumGain, ItemKey::ReplayGainAlbumPeak),
        album_title: tag.get_string(ItemKey::AlbumTitle).map(str::to_string),
        seconds,
    })
}

/// Writes a file's track and album ReplayGain into its own tag, keeping the rest.
pub fn write_gain(path: &Path, track: Loudness, album: Loudness) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let (track_gain, track_peak) = track.tags();
    let (album_gain, album_peak) = album.tags();
    let values = GAIN_NAMES.into_iter().zip([track_gain, track_peak, album_gain, album_peak]);
    let mut data = Cursor::new(std::fs::read(path).map_err(|e| err(&e))?);
    let options = ParseOptions::new();
    let write = WriteOptions::default();
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("m4a") => {
            let file = lofty::mp4::Mp4File::read_from(&mut data, options).map_err(|e| err(&e))?;
            let mut ilst = file.ilst().cloned().unwrap_or_default();
            for (name, value) in values {
                let ident = AtomIdent::Freeform { mean: Cow::Borrowed(MP4_MEAN), name: Cow::Borrowed(name) };
                ilst.remove(&ident).for_each(drop);
                ilst.insert(Atom::new(ident, AtomData::UTF8(value)));
            }
            data.rewind().map_err(|e| err(&e))?;
            ilst.save_to(&mut data, write)
        }
        Some("mp3") => {
            let file = lofty::mpeg::MpegFile::read_from(&mut data, options).map_err(|e| err(&e))?;
            let mut id3 = file.id3v2().cloned().unwrap_or_default();
            for (name, value) in values {
                id3.insert_user_text(name.to_ascii_uppercase(), value);
            }
            data.rewind().map_err(|e| err(&e))?;
            id3.save_to(&mut data, write)
        }
        _ => return Err(err(&"not an M4A or MP3 file")),
    }
    .map_err(|e| err(&e))?;
    replace_file(path, data.into_inner())
}

fn build(tag_type: TagType, album: &Album, track: &Track, cover: Option<&[u8]>, lyrics: Option<&str>) -> Tag {
    let mut tag = Tag::new(tag_type);
    let mut text = |key: ItemKey, value: &str| {
        tag.push(TagItem::new(key, ItemValue::Text(value.to_string())));
    };
    text(ItemKey::TrackTitle, &track.title);
    // One line for players that read one value (iPods); each artist in Artists.
    text(ItemKey::TrackArtist, &track.artist_line());
    for artist in &track.artists {
        text(ItemKey::TrackArtists, artist);
    }
    if let Some(sort) = &track.credit_sort {
        text(ItemKey::TrackArtistSortOrder, sort);
    }
    text(ItemKey::AlbumTitle, &album.title);
    text(ItemKey::AlbumArtist, &album.artists.join(", "));
    if let Some(sort) = &album.artist_sort {
        text(ItemKey::AlbumArtistSortOrder, sort);
    }
    // The main genre first: iPods and iTunes show only one.
    for genre in album.genre.iter().chain(&album.more_genres) {
        text(ItemKey::Genre, genre);
    }
    if let Some(date) = &album.date {
        text(ItemKey::RecordingDate, date);
    }
    if let Some(lyrics) = lyrics {
        // ID3v2 drops `ItemKey::Lyrics`; MP4 maps both to ©lyr.
        text(ItemKey::UnsyncLyrics, lyrics);
    }
    if album.compilation {
        text(ItemKey::FlagCompilation, "1");
    }
    // Servers group an artist's albums, singles and EPs by it.
    for kind in &album.release_types {
        text(ItemKey::MusicBrainzReleaseType, kind);
    }
    if let Some(label) = &album.label {
        text(ItemKey::Label, label);
    }
    if let Some(catalog) = &album.catalog {
        text(ItemKey::CatalogNumber, catalog);
    }
    if let Some(mb) = &album.mb {
        // `date` is the original release; players that know both show the edition's too.
        if let Some(date) = &album.date {
            text(ItemKey::OriginalReleaseDate, date);
        }
        if let Some(date) = &album.release_date {
            text(ItemKey::ReleaseDate, date);
        }
        text(ItemKey::MusicBrainzReleaseId, &mb.release);
        text(ItemKey::MusicBrainzReleaseGroupId, &mb.release_group);
        for id in &mb.artists {
            text(ItemKey::MusicBrainzReleaseArtistId, id);
        }
    }
    if let Some(id) = &track.mb_recording {
        text(ItemKey::MusicBrainzRecordingId, id);
    }
    for id in &track.mb_artists {
        text(ItemKey::MusicBrainzArtistId, id);
    }
    tag.set_track(track.number);
    tag.set_track_total(album.tracks.iter().filter(|t| t.disc == track.disc).count() as u32);
    tag.set_disk(track.disc);
    tag.set_disk_total(album.discs);
    if let Some(cover) = cover {
        let picture = Picture::unchecked(cover.to_vec()).pic_type(PictureType::CoverFront).mime_type(MimeType::Jpeg);
        tag.push_picture(picture.build());
    }
    tag
}

/// What a file's tags hold that a metadata refresh keeps when a new lookup
/// lacks it.
#[derive(Debug, Default)]
pub struct Old {
    /// The main genre first.
    pub genres: Vec<String>,
    pub lyrics: Option<String>,
    pub cover: Option<Vec<u8>>,
    /// The MusicBrainz release it was tagged from.
    pub musicbrainz: Option<String>,
    /// Marked as a song without lyrics (`DROPDL_LYRICS`).
    pub instrumental: bool,
}

/// The values of `Old` in a file's tags; empty for unreadable files.
pub fn read_old(path: &Path) -> Old {
    let Ok(file) = lofty::read_from_path(path) else { return Old::default() };
    let Some(tag) = file.primary_tag().or(file.first_tag()) else { return Old::default() };
    let text = |key: ItemKey| tag.get_string(key).map(str::to_string).filter(|s| !s.trim().is_empty());
    Old {
        genres: tag.get_strings(ItemKey::Genre).filter(|g| !g.trim().is_empty()).map(str::to_string).collect(),
        lyrics: text(ItemKey::UnsyncLyrics).or_else(|| text(ItemKey::Lyrics)),
        cover: tag.pictures().first().map(|p| p.data().to_vec()),
        musicbrainz: text(ItemKey::MusicBrainzReleaseId),
        instrumental: instrumental(path),
    }
}

/// dropdl's own tags (id, format), read from the format's own tag; none for
/// other formats or unreadable files.
pub fn read_own(path: &Path) -> (Option<String>, Option<String>) {
    let [id, format] = own(path, [SOURCE_ID, SOURCE_FORMAT]);
    (id, format)
}

/// Whether the file is marked as a song without lyrics.
pub fn instrumental(path: &Path) -> bool {
    let [lyrics] = own(path, [LYRICS]);
    lyrics.as_deref() == Some(INSTRUMENTAL)
}

/// These own tags of a file, from the format's own tag.
fn own<const N: usize>(path: &Path, keys: [&str; N]) -> [Option<String>; N] {
    let none = || std::array::from_fn(|_| None);
    let Ok(mut f) = std::fs::File::open(path) else { return none() };
    let options = ParseOptions::new();
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("m4a") => {
            let Some(ilst) = lofty::mp4::Mp4File::read_from(&mut f, options).ok().and_then(|file| file.ilst().cloned()) else {
                return none();
            };
            keys.map(|key| {
                let ident = AtomIdent::Freeform { mean: Cow::Borrowed(MP4_MEAN), name: Cow::Borrowed(key) };
                ilst.get(&ident)?.data().find_map(|d| match d {
                    AtomData::UTF8(s) => Some(s.clone()),
                    _ => None,
                })
            })
        }
        Some("mp3") => {
            let Some(id3) = lofty::mpeg::MpegFile::read_from(&mut f, options).ok().and_then(|file| file.id3v2().cloned()) else {
                return none();
            };
            keys.map(|key| id3.get_user_text(key).map(str::to_string))
        }
        _ => none(),
    }
}

/// Tags a library song should have, for the library check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum Field {
    Title,
    Artist,
    AlbumArtist,
    Album,
    Track,
    Year,
    Genre,
    ReleaseType,
    Cover,
    Lyrics,
    ReplayGain,
}

impl Field {
    pub const ALL: [Field; 11] = [
        Field::Title,
        Field::Artist,
        Field::AlbumArtist,
        Field::Album,
        Field::Track,
        Field::Year,
        Field::Genre,
        Field::ReleaseType,
        Field::Cover,
        Field::Lyrics,
        Field::ReplayGain,
    ];

    /// Measured from the file, without looking anything up.
    pub fn local(self) -> bool {
        self == Field::ReplayGain
    }

    pub fn label(self) -> &'static str {
        match self {
            Field::Title => "title",
            Field::Artist => "artist",
            Field::AlbumArtist => "album artist",
            Field::Album => "album",
            Field::Track => "track number",
            Field::Year => "year",
            Field::Genre => "genre",
            Field::ReleaseType => "release type",
            Field::Cover => "cover",
            Field::Lyrics => "lyrics",
            Field::ReplayGain => "ReplayGain",
        }
    }
}

/// The fields a file's tags lack; all of them for an unreadable file or one
/// without tags.
pub fn missing(path: &Path) -> Vec<Field> {
    let Ok(file) = lofty::read_from_path(path) else { return Field::ALL.to_vec() };
    let Some(tag) = file.primary_tag().or(file.first_tag()) else { return Field::ALL.to_vec() };
    let has = |key: ItemKey| tag.get_string(key).is_some_and(|s| !s.trim().is_empty());
    Field::ALL
        .into_iter()
        .filter(|field| match field {
            Field::Title => !has(ItemKey::TrackTitle),
            Field::Artist => !has(ItemKey::TrackArtist),
            Field::AlbumArtist => !has(ItemKey::AlbumArtist),
            Field::Album => !has(ItemKey::AlbumTitle),
            Field::Track => tag.track().is_none(),
            Field::Year => !has(ItemKey::RecordingDate) && !has(ItemKey::Year),
            Field::Genre => !has(ItemKey::Genre),
            // Always written since v0.7 (MusicBrainz, else YouTube Music): older files lack it.
            Field::ReleaseType => !has(ItemKey::MusicBrainzReleaseType),
            Field::Cover => tag.pictures().is_empty(),
            Field::Lyrics => !has(ItemKey::UnsyncLyrics) && !has(ItemKey::Lyrics) && !instrumental(path),
            Field::ReplayGain => !has(ItemKey::ReplayGainTrackGain) || !has(ItemKey::ReplayGainAlbumGain),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::fixture;
    use crate::{musicbrainz, ytm};

    /// Starts like a JPEG; lofty stores cover data as given.
    const COVER: [u8; 8] = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4];

    /// A copy of a silent 1 s fixture (`m4a` or `mp3`) in its own temporary folder.
    fn audio(test: &str, ext: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dropdl-tags-{test}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("track.{ext}"));
        std::fs::copy(format!("{}/tests/fixtures/audio/silence.{ext}", env!("CARGO_MANIFEST_DIR")), &path).unwrap();
        path
    }

    #[test]
    fn old_values() {
        for ext in ["m4a", "mp3"] {
            let path = audio(&format!("old-{ext}"), ext);
            assert!(read_old(&path).musicbrainz.is_none());
            let album = matched("ram");
            write(&path, &album, &album.tracks[0], Some(&COVER), &Lyrics::Text("[00:01.00] La".into()), Some("140")).unwrap();
            let old = read_old(&path);
            assert_eq!((old.genres.first(), old.lyrics.as_deref()), (album.genre.as_ref(), Some("[00:01.00] La")), "{ext}");
            assert_eq!((old.cover.as_deref(), old.musicbrainz.is_some()), (Some(&COVER[..]), true), "{ext}");
        }
    }

    #[test]
    fn missing_fields() {
        for ext in ["m4a", "mp3"] {
            let path = audio(&format!("missing-{ext}"), ext);
            assert_eq!(missing(&path), Field::ALL, "{ext}");
            let mut album = matched("ram");
            album.genre = None;
            album.more_genres.clear();
            // Files tagged before the release type existed.
            let types = std::mem::take(&mut album.release_types);
            write(&path, &album, &album.tracks[0], None, &Lyrics::NotFound, Some("140")).unwrap();
            assert_eq!(missing(&path), [Field::Genre, Field::ReleaseType, Field::Cover, Field::Lyrics, Field::ReplayGain], "{ext}");
            album.release_types = types;
            album.genre = Some("Electronic".into());
            write(&path, &album, &album.tracks[0], Some(&COVER), &Lyrics::Text("La".into()), Some("140")).unwrap();
            assert_eq!(missing(&path), [Field::ReplayGain], "{ext}");
            write_gain(&path, LOUD, LOUD).unwrap();
            assert!(missing(&path).is_empty(), "{ext}");
        }
        assert_eq!(missing(Path::new("/no/such/file.m4a")), Field::ALL);
    }

    #[test]
    fn instrumental_mark() {
        for ext in ["m4a", "mp3"] {
            let path = audio(&format!("instrumental-{ext}"), ext);
            let album = matched("ram");
            write(&path, &album, &album.tracks[0], Some(&COVER), &Lyrics::Instrumental, Some("140")).unwrap();
            write_gain(&path, LOUD, LOUD).unwrap();
            // A song without lyrics is complete, and keeps its other own tags.
            assert!(instrumental(&path), "{ext}");
            assert!(read_old(&path).instrumental, "{ext}");
            assert!(missing(&path).is_empty(), "{ext}");
            assert_eq!(read_own(&path), (album.tracks[0].video_id.clone(), Some("140".into())), "{ext}");
            // Lyrics found later replace the mark.
            write(&path, &album, &album.tracks[0], Some(&COVER), &Lyrics::Text("La".into()), Some("140")).unwrap();
            assert!(!instrumental(&path), "{ext}");
            write(&path, &album, &album.tracks[0], Some(&COVER), &Lyrics::NotFound, Some("140")).unwrap();
            assert_eq!(missing(&path), [Field::Lyrics], "{ext}");
        }
        assert!(!instrumental(Path::new("/no/such/file.m4a")));
    }

    const LOUD: Loudness = Loudness { lufs: -12.1, peak: 1.109175 };

    #[test]
    fn replay_gain() {
        let album = matched("ram");
        let quieter = Loudness { lufs: -14.0, peak: 0.8 };
        for ext in ["m4a", "mp3"] {
            let path = audio(&format!("gain-{ext}"), ext);
            let none = read_gain(&path).unwrap();
            assert!(none.track.is_none() && none.album.is_none() && none.seconds >= 0.9, "{ext}: {none:?}");
            write(&path, &album, &album.tracks[0], Some(&COVER), &Lyrics::NotFound, Some("140")).unwrap();
            // Twice: the second replaces the first.
            write_gain(&path, quieter, quieter).unwrap();
            write_gain(&path, LOUD, quieter).unwrap();
            let tag = read(&path);
            assert_eq!(strings(&tag, ItemKey::ReplayGainTrackGain), ["-5.90 dB"], "{ext}");
            assert_eq!(strings(&tag, ItemKey::ReplayGainTrackPeak), ["1.109175"], "{ext}");
            assert_eq!(strings(&tag, ItemKey::ReplayGainAlbumGain), ["-4.00 dB"], "{ext}");
            assert_eq!(strings(&tag, ItemKey::ReplayGainAlbumPeak), ["0.800000"], "{ext}");
            // The rest of the tags stays, dropdl's own included.
            assert_eq!(strings(&tag, ItemKey::TrackTitle), [album.tracks[0].title.as_str()], "{ext}");
            assert_eq!(tag.pictures().len(), 1, "{ext}");
            assert_eq!(read_own(&path).1.as_deref(), Some("140"), "{ext}");
            assert_single_own(&path);
            let gain = read_gain(&path).unwrap();
            assert_eq!(gain.track.map(Loudness::tags), Some(LOUD.tags()), "{ext}");
            assert_eq!(gain.album_title.as_deref(), Some(album.title.as_str()), "{ext}");
            // New tags keep the measured loudness: the audio didn't change.
            write(&path, &album, &album.tracks[1], None, &Lyrics::NotFound, Some("140")).unwrap();
            let again = read_gain(&path).unwrap();
            assert_eq!((again.track.map(Loudness::tags), again.album.map(Loudness::tags)), (Some(LOUD.tags()), Some(quieter.tags())), "{ext}");
            assert_eq!(strings(&read(&path), ItemKey::ReplayGainTrackGain), ["-5.90 dB"], "{ext}");
        }
    }

    fn matched(name: &str) -> Album {
        let mut album = ytm::fixture_album(name);
        musicbrainz::apply(&mut album, &musicbrainz::parse_release(&fixture(&format!("mb_release_{name}"))).unwrap());
        album
    }

    /// Each of dropdl's own tags appears at most once.
    fn assert_single_own(path: &Path) {
        let mut f = std::fs::File::open(path).unwrap();
        for key in [SOURCE_ID, SOURCE_FORMAT] {
            let count = if path.extension().is_some_and(|e| e == "m4a") {
                let file = lofty::mp4::Mp4File::read_from(&mut f, ParseOptions::new()).unwrap();
                let ident = AtomIdent::Freeform { mean: Cow::Borrowed(MP4_MEAN), name: Cow::Borrowed(key) };
                file.ilst().unwrap().get(&ident).map_or(0, |a| a.data().count())
            } else {
                let file = lofty::mpeg::MpegFile::read_from(&mut f, ParseOptions::new()).unwrap();
                let id3 = file.id3v2().unwrap();
                id3.into_iter().filter(|f| matches!(f, lofty::id3::v2::Frame::UserText(t) if t.description == key)).count()
            };
            assert!(count <= 1, "{key}: {count} values in {}", path.display());
            f.rewind().unwrap();
        }
    }

    fn read(path: &Path) -> Tag {
        let file = lofty::read_from_path(path).unwrap();
        assert_eq!(file.tags().len(), 1, "{}", path.display());
        assert!(file.properties().duration().as_millis() >= 900, "audio lost");
        file.primary_tag().unwrap().clone()
    }

    fn strings(tag: &Tag, key: ItemKey) -> Vec<&str> {
        tag.get_strings(key).collect()
    }

    #[test]
    fn full_tags() {
        let album = matched("ram");
        let track = album.tracks.iter().find(|t| t.title == "Get Lucky").unwrap();
        let mb = album.mb.as_ref().unwrap();
        for ext in ["m4a", "mp3"] {
            let path = audio(&format!("full-{ext}"), ext);
            // A second write replaces the first one.
            write(&path, &album, track, None, &Lyrics::NotFound, Some("140")).unwrap();
            write(&path, &album, track, Some(&COVER), &Lyrics::Text("[00:01.00]Like the legend of the phoenix".into()), Some("141")).unwrap();
            let tag = read(&path);
            assert_eq!(strings(&tag, ItemKey::TrackTitle), ["Get Lucky"], "{ext}");
            assert_eq!(strings(&tag, ItemKey::TrackArtist), ["Daft Punk feat. Pharrell Williams"], "{ext}");
            assert_eq!(strings(&tag, ItemKey::TrackArtists), ["Daft Punk", "Pharrell Williams"], "{ext}");
            assert_eq!(tag.get_string(ItemKey::TrackArtistSortOrder), Some("Daft Punk feat. Williams, Pharrell"), "{ext}");
            assert_eq!(tag.get_string(ItemKey::AlbumTitle), Some("Random Access Memories"));
            assert_eq!(tag.get_string(ItemKey::AlbumArtist), Some("Daft Punk"));
            assert_eq!(tag.get_string(ItemKey::AlbumArtistSortOrder), Some("Daft Punk"), "{ext}");
            // The main genre first, for iPods.
            assert_eq!(strings(&tag, ItemKey::Genre), ["Electronic", "Disco", "Funk"], "{ext}");
            assert_eq!(read_old(&path).genres, ["Electronic", "Disco", "Funk"], "{ext}");
            // Replaced, not added: one value each.
            assert_eq!(read_own(&path), (track.video_id.clone(), Some("141".into())), "{ext}");
            assert_single_own(&path);
            assert_eq!(tag.get_string(ItemKey::RecordingDate), Some("2013-05-17"), "{ext}");
            assert_eq!((tag.track(), tag.track_total(), tag.disk(), tag.disk_total()), (Some(8), Some(13), Some(1), Some(1)));
            let lyrics = tag.get_string(ItemKey::UnsyncLyrics).or(tag.get_string(ItemKey::Lyrics));
            assert_eq!(lyrics, Some("[00:01.00]Like the legend of the phoenix"), "{ext}");
            assert_eq!(tag.get_string(ItemKey::MusicBrainzReleaseId), Some(mb.release.as_str()));
            assert_eq!(tag.get_string(ItemKey::MusicBrainzReleaseGroupId), Some(mb.release_group.as_str()));
            assert_eq!(strings(&tag, ItemKey::MusicBrainzReleaseArtistId), mb.artists);
            assert_eq!(tag.get_string(ItemKey::MusicBrainzRecordingId), track.mb_recording.as_deref(), "{ext}");
            assert_eq!(strings(&tag, ItemKey::MusicBrainzArtistId), track.mb_artists);
            assert!(tag.get_string(ItemKey::FlagCompilation).is_none());
            assert_eq!(strings(&tag, ItemKey::MusicBrainzReleaseType), ["album"], "{ext}");
            assert_eq!(tag.get_string(ItemKey::OriginalReleaseDate), Some("2013-05-17"), "{ext}");
            assert_eq!(tag.get_string(ItemKey::ReleaseDate), Some("2013-05-17"), "{ext}");
            // ID3's TPUB holds the label, read back as the publisher.
            assert_eq!(tag.get_string(ItemKey::Label).or(tag.get_string(ItemKey::Publisher)), Some("Columbia"), "{ext}");
            assert_eq!(tag.get_string(ItemKey::CatalogNumber), Some("G010002958055U"), "{ext}");
            assert!(tag.get_string(ItemKey::ParentalAdvisory).is_none(), "{ext}");
            assert_eq!(tag.pictures().len(), 1);
            if ext == "mp3" {
                // MP4 covers have no picture type.
                assert_eq!(tag.pictures()[0].pic_type(), PictureType::CoverFront);
            }
            assert_eq!(tag.pictures()[0].data(), COVER);
            assert!(!path.with_extension("tagging").exists());
        }
    }

    #[test]
    fn without_musicbrainz() {
        let album = ytm::fixture_album("ram");
        for ext in ["m4a", "mp3"] {
            let path = audio(&format!("plain-{ext}"), ext);
            write(&path, &album, &album.tracks[0], None, &Lyrics::NotFound, None).unwrap();
            let tag = read(&path);
            assert_eq!(tag.get_string(ItemKey::RecordingDate), Some("2013"), "{ext}");
            assert!(tag.get_string(ItemKey::Genre).is_none());
            assert!(tag.get_string(ItemKey::TrackArtistSortOrder).is_none());
            assert_eq!(read_own(&path), (album.tracks[0].video_id.clone(), None), "{ext}");
            assert!(tag.get_string(ItemKey::MusicBrainzReleaseId).is_none());
            assert!(tag.get_string(ItemKey::MusicBrainzRecordingId).is_none());
            assert!(tag.get_string(ItemKey::UnsyncLyrics).or(tag.get_string(ItemKey::Lyrics)).is_none());
            assert!(tag.pictures().is_empty());
            // YouTube Music's type; the dates and the label come only from MusicBrainz.
            assert_eq!(strings(&tag, ItemKey::MusicBrainzReleaseType), ["album"], "{ext}");
            assert!(tag.get_string(ItemKey::OriginalReleaseDate).is_none() && tag.get_string(ItemKey::Label).is_none());
        }
    }

    #[test]
    fn explicit() {
        let album = ytm::fixture_album("ram");
        let track = Track { explicit: true, ..album.tracks[0].clone() };
        for ext in ["m4a", "mp3"] {
            let path = audio(&format!("explicit-{ext}"), ext);
            write(&path, &album, &track, None, &Lyrics::NotFound, None).unwrap();
            assert_eq!(read(&path).get_string(ItemKey::ParentalAdvisory), Some("1"), "{ext}");
            // A clean version loses the mark.
            write(&path, &album, &album.tracks[0], None, &Lyrics::NotFound, None).unwrap();
            assert!(read(&path).get_string(ItemKey::ParentalAdvisory).is_none(), "{ext}");
        }
    }

    #[test]
    fn other_tags_removed() {
        use lofty::id3::v1::Id3v1Tag;
        let path = audio("id3v1", "mp3");
        // Another tool's tags: ID3v1 next to ID3v2, as an iPod's MP3s had.
        let mut data = Cursor::new(std::fs::read(&path).unwrap());
        let mut old = Id3v1Tag::new();
        old.title = Some("Old title".into());
        old.save_to(&mut data, WriteOptions::default()).unwrap();
        std::fs::write(&path, data.into_inner()).unwrap();
        assert!(lofty::read_from_path(&path).unwrap().tag(TagType::Id3v1).is_some());

        let album = ytm::fixture_album("ram");
        write(&path, &album, &album.tracks[0], None, &Lyrics::NotFound, Some("file")).unwrap();
        let file = lofty::read_from_path(&path).unwrap();
        assert_eq!(file.tags().iter().map(Tag::tag_type).collect::<Vec<_>>(), [TagType::Id3v2]);
        assert_eq!(read(&path).title().as_deref(), Some("Give Life Back to Music"));
        assert_eq!(read_own(&path).1.as_deref(), Some("file"));
    }

    #[test]
    fn multi_disc_numbers() {
        let album = matched("deftones");
        let path = audio("discs", "m4a");
        write(&path, &album, &album.tracks[11], None, &Lyrics::NotFound, None).unwrap();
        let tag = read(&path);
        // "My Own Summer (Shove It)" opens disc 2 of 7, which has 10 tracks.
        assert_eq!((tag.track(), tag.track_total(), tag.disk(), tag.disk_total()), (Some(1), Some(10), Some(2), Some(7)));
    }

    #[test]
    fn compilation() {
        let album = ytm::fixture_album("various");
        let track = &album.tracks[0];
        for ext in ["m4a", "mp3"] {
            let path = audio(&format!("various-{ext}"), ext);
            write(&path, &album, track, None, &Lyrics::NotFound, None).unwrap();
            let tag = read(&path);
            assert!(tag.get_string(ItemKey::FlagCompilation).is_some(), "{ext}");
            assert_eq!(tag.get_string(ItemKey::AlbumArtist), Some("Various Artists"));
            assert_eq!(strings(&tag, ItemKey::TrackArtist), [track.artist_line()]);
            assert_eq!(strings(&tag, ItemKey::TrackArtists), track.artists);
        }
    }

    #[test]
    fn not_audio() {
        let path = audio("not-audio", "m4a");
        std::fs::write(&path, b"not audio").unwrap();
        let album = ytm::fixture_album("ram");
        assert!(write(&path, &album, &album.tracks[0], None, &Lyrics::NotFound, None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"not audio");
        assert!(!path.with_extension("tagging").exists());
    }

    #[test]
    fn cover_file() {
        let dir = audio("cover", "m4a").parent().unwrap().to_path_buf();
        write_cover_file(&dir, &COVER).unwrap();
        assert_eq!(std::fs::read(dir.join("cover.jpg")).unwrap(), COVER);
        // An existing cover.jpg is kept.
        write_cover_file(&dir, &[0xFF, 0xD8, 0xFF, 0]).unwrap();
        assert_eq!(std::fs::read(dir.join("cover.jpg")).unwrap(), COVER);
        assert!(is_jpeg(&COVER) && !is_jpeg(b"\x89PNG"));
    }
}
