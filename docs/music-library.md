# Music library mode

> Status: done in v0.3.0 (all steps of the [implementation plan](#implementation-plan)). YouTube Music songs, albums, artists and playlists are downloaded into the library layout with dropdl's tags, cover and lyrics (`src/library.rs`). Current audio behavior is described in [download-rules.md](download-rules.md).

Goal: YouTube Music songs, albums and whole artists become a clean local music library. Every file has complete, consistent tags, a cover and lyrics, so any music player or media server groups it correctly.

## Format

| Option | How | Notes |
|---|---|---|
| **M4A / AAC** (default) | copy YouTube Music's AAC stream (format 140, 128 kbps; 141, 256 kbps, needs a Premium session) | no re-encode, no quality loss |
| MP3 | re-encode, best VBR (`--audio-quality 0`) | maximum compatibility, lossy-to-lossy |
| Opus (maybe later) | copy the Opus stream (~160 kbps) | best source quality, weaker support in some car/hardware players |

The audio choice is a small setting (MP3 / M4A), not a format picker.

## Folder layout

The library root is `dropdl` in the user's Music folder (`~/Music/dropdl`, `%USERPROFILE%\Music\dropdl`; `library::root`), shown as "Music library" under "Save to". Without a Music folder (some Linux setups) the output folder is used. **Change…** picks another folder (`Settings::library_dir`, used through `Settings::library`) and **Reset** goes back to the default. Changing it moves nothing: new downloads, the skip check, Refresh metadata and rebuilds use the new folder, and songs already downloaded stay where they are. A picked folder that no longer exists (a drive that isn't connected) falls back to the default at startup (`Settings::repair`). Everything a library job downloads goes there, also playlist items without an album and the plain fallback when the lookup fails.

```
<library root>/
└── Album Artist/
    └── Album (Year)/
        ├── cover.jpg
        ├── 01 - Title.m4a
        └── 02 - Title.m4a        (multi-disc: 1-01 - Title.m4a)
```

Single songs go to the same layout, using their album when YouTube Music knows it. Multi-disc naming is only used when MusicBrainz provides the discs (see below).

Characters that Windows doesn't allow in names (`< > : " / \ | ? *` and control characters) become `_`, e.g. `CMND/CTRL` → `CMND_CTRL`. Trailing dots and spaces are removed. The tags keep the original text.

## Tag schema

The same fields for every format, written by dropdl after yt-dlp downloads the audio:

| Field | Source / rule |
|---|---|
| Title | track title, without "(Official Audio)"-style suffixes |
| Artist | **one line**, because players that read one value (iPods, iTunes) drop the rest: MusicBrainz's artist credit with its join phrases when matched ("Daft Punk feat. Pharrell Williams"), else the track artists as "A, B & C". YouTube Music leaves a track's artist empty when it equals the album artist, then the album artist is used |
| Artists | each track artist as a multi-value tag (ID3 `TXXX:ARTISTS`, MP4 `----:…:ARTISTS`), for players and servers that split artists |
| Artist sort, Album artist sort | from MusicBrainz's sort names ("Daft Punk feat. Williams, Pharrell", "Beatles, The"), so players sort by surname or without "The" |
| Album artist | the album's main artist, **identical on every track** of the album, otherwise players split the album |
| Album | album title |
| Track / total | from the album's track list, not from the playlist index |
| Disc / total | from MusicBrainz. Without a match, 1/1: YouTube Music numbers multi-disc albums as one continuous list (e.g. 1–78) |
| Genre | up to **three** genres, **the main one first**, because iPods and iTunes show only the first: the release group's most voted MusicBrainz genre (ties broken by the album artist's votes, then the response order), else the artist's; then at most two more with at least half its votes, since genres with a vote or two can be anything ("Electronic", "Disco", "Funk" for 17, 13 and 9 votes). One value each: several `©gen` in MP4, null-separated in ID3v2.4 `TCON`; servers list the album under each. Words capitalized ("French House", "R&B"). None without a MusicBrainz match: YouTube Music has no useful genres |
| Date | the album's original release date from MusicBrainz (its release group, not the reissue that matched), else the year from YouTube Music |
| MusicBrainz IDs | release, release group, recording and artist IDs when matched. Players and servers use them to group reliably |
| Compilation | set for "Various Artists" albums |
| Release type | the release group's types from MusicBrainz in lower case, one value each ("album", "compilation", "live"; ID3 `TXXX:MusicBrainz Album Type`, MP4 `----:…:MusicBrainz Album Type`), as Picard writes them. Servers use it to show an artist's albums, singles and EPs apart. Without a match, YouTube Music's "album", "single" or "ep", plus "compilation" for "Various Artists" |
| Original date, release date | with a MusicBrainz match: the original date again (ID3 `TDOR`, MP4 `----:…:ORIGINALDATE`) and the matched edition's own date (`TDRL`, `----:…:RELEASEDATE`), so players that know both can show a reissue's year next to the original's. Date stays the original, for players that read one date |
| Label, catalog number | the matched release's first label and catalog number from MusicBrainz (ID3 `TPUB` and `TXXX:CATALOGNUMBER`, MP4 `----:…:LABEL` and `----:…:CATALOGNUMBER`) |
| ReplayGain | track and album gain and peak (ReplayGain 2.0: EBU R128 loudness against −18 LUFS, sample peak; ID3 `TXXX:REPLAYGAIN_TRACK_GAIN` etc., MP4 `----:…:replaygain_track_gain` etc.), see ReplayGain below |
| Explicit | per track, from YouTube Music's "Explicit" badge: MP4 `rtng` = 1, ID3 `TXXX:ITUNESADVISORY` = 1. Nothing otherwise (YouTube Music doesn't mark clean versions) |
| Cover | embedded, square JPEG ~1200 px |
| Lyrics | embedded (see below) |
| `DROPDL_ID`, `DROPDL_FORMAT`, `DROPDL_LYRICS` | dropdl's own tags (ID3 `TXXX`, MP4 `----:com.apple.iTunes:…`): the YouTube Music id of the song, yt-dlp's format id of the source audio (`140`: AAC 128 kbps; `141`: AAC 256 kbps, YouTube Premium only), also for MP3s converted from it, and `instrumental` for songs without lyrics (see Lyrics sources). They mark files dropdl downloaded and allow upgrading them later. Playlist items without an album (tagged by yt-dlp, see Collections) don't have them. Kept in the file rather than in a database, which would go stale when files are moved or synced elsewhere |

Why dropdl writes the tags itself: yt-dlp's YouTube Music metadata is incomplete. The album artist is often missing, several artists come as one "A, B" string and track numbers come from the playlist index. dropdl reads the album page from YouTube Music's internal API (the one the web client uses): album artist, year, track list with numbers, and the high-resolution cover.

Tag library: [`lofty`](https://crates.io/crates/lofty) (pure Rust; ID3v2, MP4, Opus/Vorbis; covers and lyrics), about +0.53 MB on the release exe (see Spike results).

## MusicBrainz matching

Before tagging, dropdl looks up the album in [MusicBrainz](https://musicbrainz.org): open data (CC0), free, no API key. If there is no reliable match (common for small or very new artists), only the YouTube Music data is used. Discogs was not chosen because its search API needs a token.

1. Search, from strict to loose, until a search leads to a match (`musicbrainz::queries`, up to 100 results each):
   1. releases by the artist under the album title as YouTube Music shows it;
   2. the base title, without version notes: "I Never Loved a Man the Way I Love You (Mono)" → "… Love You";
   3. the base title cut at ": " or " - ", for subtitles YouTube Music adds ("Digan Lo Que Digan: Banda Sonora Original De La Pe" is MusicBrainz's "Digan lo que digan", "Galore - The Singles 1987-1997" is "Galore");
   4. each of those without words of symbols only, because a search phrase needs every word ("Three Dollar Bill, Y'all $" misses the explicit "Three Dollar Bill, Y’all");
   5. release groups by the artist (`/ws/2/release-group?query=artist:"…" AND "…"`), whose index includes aliases: Stone Temple Pilots' "No. 4" is "№4" on MusicBrainz, with "No. 4" as an alias;
   6. releases by anyone under the base title, because artist names can differ in punctuation ("RUN DMC" on YouTube Music, "Run‐D.M.C." on MusicBrainz).

   Variants equal to an earlier one are skipped. The search's own `tracks:` filter is not used: it missed the 78-track Deftones release.
2. Each search names release groups: those of the releases found with the album's total track count, or the groups found, by one of the album's artists (the artist credit contains it: YouTube Music may credit more, "Hillsong En Español, Hillsong UNITED" for Hillsong UNITED's album; compared simplified: lowercase letters and digits, no accents). Up to 3 new groups per search are browsed with every release and its tracks (`/ws/2/release?release-group=…&inc=recordings+…`), which carries everything a release lookup does. A page stops near 500 tracks (25 to 30 releases of an album, though it allows 100), and at most 4 pages are read, so a popular album's group (hundreds of releases) is only partly compared.
3. A release matches position by position (`musicbrainz::fit`): the same track count; durations within ±3 s except one track for albums of five or more, or 10% of a longer album (another edit: "White Cluster" on Opeth's *Still Life* is 4 s longer on YouTube Music than on all but one release); and at least 90% of the titles alike (`music::similar_title`): equal after normalizing, one starting with the other, or at least 0.8 similar (twice the longest common subsequence over both lengths).
   - Prefixes cover hidden tracks (MusicBrainz's "Kill You / Twist (a cappella)" is YouTube Music's "Kill You") and stylized characters that YouTube Music replaces ("K@#ø%!" and "K@#\*%!" normalize to "ko" and "k").
   - Similarity covers part numbers and articles: "Suicide Note, Pt. 1" and "Pt. I" are 0.93, "Languis" and "Los languis" 0.82, while "Faith" and "Fate" are 0.67 and "Intro" and "Outro" 0.60. It can't tell "Pt. 1" from "Pt. 2", which is why the lengths stay strict.
   - Normalizing removes trailing version and guest notes (`(feat. …)`, `(Mono)`, `- Remastered 2009`, `[Deluxe Edition]`, `(Remasterizado 2007)`: words feat, ft., with, mono, stereo, remaster, deluxe, edition, expanded, anniversary, bonus, version, versión, and live notes such as `(Live)`, `(En Vivo)` or `- Live at Wembley`), accents, case and punctuation. YouTube Music's "Get Lucky (feat. Pharrell Williams and Nile Rodgers)" is MusicBrainz's "Get Lucky", and "¿Quien Tu Eres?" is "¿Quién tú eres?".
4. Of the matching releases of a search, the best (`musicbrainz::best_index`): Official first (not Withdrawn or Promotion), then releases with every length known, then Digital Media, CD and anything else (vinyl editions split an album into sides), then the closest lengths, then the earliest date. No country order: YouTube Music doesn't say which, and the recordings are the same. Closest first picked CDs and vinyls over the digital edition for a second or two of difference (Spike results).
5. No release matches: YouTube Music data only.

From a match dropdl takes the disc numbers and totals, the original release date, the album and track titles, the track artist credits with their join phrases, the artists' sort names, the genre, and the MusicBrainz IDs (the release lookup includes `genres`, so this needs no extra request). The album artist keeps YouTube Music's spelling, also where it appears in track credits ("RUN DMC", not MusicBrainz's "Run‐D.M.C."), so all albums of an artist land in one folder whether they matched or not. Players and servers can still group by the MusicBrainz artist ID. The cover still comes from YouTube Music (always available, square). MusicBrainz allows 1 request per second with a User-Agent that identifies the app (`musicbrainz::wait_turn`, one queue for the whole app). One album needs two or three requests, more when the first searches find nothing. At busy times MusicBrainz refuses most requests from everyone with a 503 and `Retry-After: 1` (see Spike results), so a 503, a dropped connection or a timeout is retried after the time Retry-After asks (at least 1 s, at most 30 s) for up to 90 s (`musicbrainz::get`, `PATIENCE`), about 25 tries, still at most one request per second. Cancel stops the wait. A request still refused after that is "busy" (`musicbrainz::is_busy`), not "no match".

## Cover and lyrics: embedded, plus one cover.jpg

- **Cover:** embedded in every track, so a file stays complete when copied to a phone or a car. Also written once per album as `cover.jpg`, which servers and file browsers read without opening each track. JPEG rather than PNG, because it is several times smaller.
- **Lyrics:** embedded as text (ID3 `USLT`, MP4 `©lyr`). When synced lyrics are found, the LRC text with timestamps is stored there. Most players and servers read timestamps from this field. Some show them as text (iPods), so **Synced lyrics** can be turned off: then the record's plain lyrics are used, or, when a record has only synced lyrics, those without their timestamps (line and word timestamps removed, LRC metadata lines such as `[ar: …]` dropped). Separate `.lrc` files are not written by default: they get lost when files are moved, and they duplicate the data.

Lyrics sources, in order (`src/lyrics.rs`):
1. [LRCLIB](https://lrclib.net) exact lookup (`/api/get`): open API, no key, matched by artist, title, album and duration. Synced LRC when available, else its plain lyrics. A track marked instrumental skips the search and goes to YouTube Music: LRCLIB marks some songs with a few lines as instrumental (Korn's "Porno Creep", December 2026).
2. LRCLIB search (`/api/search`, title and artist) when the lookup returns 404 or a record without lyrics: only results within ±2 s of the track's length count (the same title can be another version), synced first.
3. YouTube Music's own lyrics (plain text only with the web client; `\r\n` line breaks become `\n`, the "Source: …" footer is dropped).
4. None. When LRCLIB said instrumental and YouTube Music has no lyrics either, the file gets `DROPDL_LYRICS=instrumental`: the library check counts it as complete, so a **Refresh incomplete** doesn't look it up again. Lyrics found later replace the mark, and a refresh that finds nothing keeps it.

Lyrics are looked up only for tracks that are downloaded: existing files that are skipped don't get lyrics afterwards.

## Collections

| Link | Result |
|---|---|
| Song | one file in its album folder |
| Album (`/browse/MPREb…` or `playlist?list=OLAK5uy_…`) | the whole album |
| Artist (`/channel/UC…`) | every album, single and EP of the artist, each queued as a separate album job |
| Playlist (`playlist?list=PL…`, `RDCLAK5uy_…`) | songs go into their album folders (library layout); items without an album (music videos, uploads) go to a `Playlist/Artist - Title.ext` folder with yt-dlp's metadata |

yt-dlp can't structure an artist page by album (it mixes everything into "Songs"), so dropdl lists the artist's releases through the internal API and queues each album.

Known limit: a single that is also on an album is downloaded twice, once in its own folder (`Artist/Single (Year)/01 - Title.ext`) and once in the album. Most library tools do the same; filtering would mean comparing tracks across releases.

## Existing tracks are skipped before downloading

Album data (album artist, album, year, track and disc numbers, title) is known before any audio is fetched, so dropdl computes each track's final path first. If that file already exists, the track is skipped and not downloaded. Downloading an artist or album again only fetches what is missing.

- A track exists in either format (`library::existing`): an MP3 counts when M4A is selected, and the other way round. A library rebuild can keep MP3s, and converting them would lose quality, so a song is never kept twice.
- A partial download never counts as existing: yt-dlp writes `*.part` files, and tagging happens before the final rename.
- Known limit: a file that was renamed or moved by hand is not recognized and gets downloaded again.

## Search

The text box searches YouTube Music when its text isn't a link (`job::parse_url`). Without a scheme, a link needs a host with a dot and a path, so `youtu.be/abc` is a link and `R.E.M.` or `will.i.am` are searched.

- Results (`src/search.rs`) replace the queue until **Close**, and the options are hidden meanwhile. A line next to **Log** shows the running download and how many jobs wait.
- Tabs: Songs (first), Albums, Artists, Playlists. A tab loads when opened. A new search stays on the open tab.
- Playlists list YouTube Music's own first, then the community's. Only the community search has more pages.
- **Load more** follows the continuation token. Pages can repeat results, so results are unique by link, and a page that adds nothing ends the list.
- A row shows the cover, title, subtitle (type, artist, year or length) and an **E** badge, because versions of an album can look nearly identical.
- Results always download as library audio (`Mode::Audio`), in the chosen audio format. Artists ask for confirmation first, because they queue every release.
- Covers: the smallest thumbnail of at least 112 px (56 px rows at 2x), or else the largest. They come only from Google's image hosts, up to 1 MiB and 4096 px, as JPEG, cropped to a square and reduced to 112 px. A failed cover keeps the gray placeholder.
- Nothing is saved: queries, results and covers stay in memory. A new search makes older background work stop (`live_search`), and late responses are dropped by their search id.
- **Opening a result** (`Search::stack`, `ytm::Client::detail`): albums list their songs, then their **Other versions** (`ytm::other_versions`: remasters, deluxe and other editions, which search results and artist pages leave out, since they show one version of each album; December 2026, *B-Sides & Rarities* by Deftones has a 15-song version found only there); artists their top songs, albums, singles and EPs and playlists; playlists their first 100 items, with `first 100 shown` when there are more. **See all** opens the whole list of a shelf. Pages stay in `Search::details` by link, so **Back** only drops the top of the stack, and every list keeps its own scroll position. Downloading from any level works like a search result: a track is a song link.
- **Song counts:** search results don't have them, so an album row reads its page when it's on screen, at most `MAX_DETAILS` at a time, each once per search. That page is what opening the album shows, so it opens instantly. A page that failed isn't read again until opened.
- **Large covers:** the same image at 720 px (the size is in the link), loaded on request. The small copy shows until it arrives, or if it fails.
- **Previews** (`src/preview.rs`): YouTube Music has no preview link, so a song plays Apple's 30-second clip when the iTunes search has one with the same title, artist and length (±3 s), which keeps covers and other edits out. Otherwise ffmpeg cuts 30 seconds from 30 % into the song while yt-dlp streams it, and stops reading there. One preview plays at a time. Clips go to the temp folder `dropdl-previews`, removed on exit and on the next start, and a clip plays again without loading. macOS plays through `afplay`, and Windows converts to WAV and plays through PowerShell's `Media.SoundPlayer`, so no audio library is needed; Linux has no preview yet. A running preview blocks **Check updates**, like a download.
- An album's preview is its most played song (the play counts of its page).

## Rebuild from a folder

**Rebuild from folder…** (next to the library folder) adds the songs of any music folder to the library: rips, other tools' downloads, a copy of an iPod. The folder is never changed. Code: `src/rebuild.rs` (scan, matching, review) and `library::run_rebuild` (adding).

1. **Scan** (`rebuild::files`): audio files (MP3, M4A, M4P, FLAC, OGG, Opus, WMA) found recursively, without following links. Each file is read with lofty: artists, title, length, bitrate and dropdl's own tags. Untagged files fall back to the file name (`Artist - Title`, `NN Title`) and the grandparent folder as the artist.
2. **Matching** (`rebuild::find`, `rebuild::judge`), one YouTube Music song search per file (about 0.6 s each; see Spike results). Artists are split on `/`, `,` and `;`, and channel names, `Artist - Title` titles and notes such as "(Official Video)" are cleaned first. A file not found is searched again with fewer words (the first artist and the title, or only the title), and a failed search is tried once more after 2 s. Matching is not fully repeatable: YouTube Music's ranking changes between identical searches, so a song near the 10th result can come and go.
   - **Found:** among the first 10 songs, same title (prefix rule of `music::same_title`), a shared artist, and a length within ±3 s. Checked by default.
   - **Probable:** title and artist match but the file has no length; or the artist matches with a length within ±1 s among the first 3 songs. Unchecked by default.
   - **Other version:** title and artist match, but the length doesn't (live, remaster, edit). Unchecked; when checked it is downloaded, never tagged as the other version.
   - **Not found**, and **From dropdl**: files with `DROPDL_ID` aren't searched.
   - Rows outside Found show both lengths ("5:27 → 5:21"), the usual reason a file isn't found. The add button says what happens to the checked files: "Add 451 to queue (438 copied, 13 downloaded)".
   - **Picking by hand:** clicking a file (or its ⏵) shows the first songs of its searches (up to 5 per search, kept from the scan, so no new request) with their links, and a box for a YouTube or YouTube Music song link (Ctrl+V anywhere fills it while the file is open). The song picked checks the file. Its audio is kept only when the lengths are within ±3 s, or the length is unknown (a pasted link): another length means another version, which is downloaded.
3. **Review:** the groups replace the queue until **Close**. While matching runs only their counts show, because the growing list would close a group the user opened. **All** / **None** check a whole group. Each matched file shows its song's id as a link that opens the song on YouTube Music to check the match: in the connected browser (its YouTube login applies), else in the default browser. One choice for the whole rebuild:
   - **Keep my audio, replace the tags** (default): MP3 and M4A files are copied into the library layout and get dropdl's tags, cover and lyrics, with `DROPDL_FORMAT=file`. Other tags in the copy (such as ID3v1) are removed. Other formats are downloaded, because tags are written only to MP3 and M4A.
   - **Download from YouTube Music**: one line warns when most checked files are at 192 kbps or more, because a download is AAC at 128 kbps without YouTube Premium (format 140) and 256 kbps with it (141).
   - No format conversion: an MP3 stays MP3, because a transcode loses quality.
   - **Saved review** (`rebuild::Saved`): after the scan and after every change (a checkbox, a song picked or a link pasted, the mode), the review is written to dropdl's `config/` folder as `rebuild-<hash of the folder path>.json`, never into the scanned folder, which can be read-only and is never changed. Per file it keeps the path relative to the folder, size and modification time, the group and the song the search matched, the search results, the checkbox, and the song picked by hand with the pasted link. Scanning the folder again reuses unchanged files (same size and time) without searching, so the review is the same and takes seconds; new and changed files, and files whose search failed, are searched. **Search again** searches every file, keeping the songs picked by hand. An interrupted scan is not saved, so it never drops an earlier one. Deleting the file only loses the review.
4. **Adding** (`library::run_rebuild`): one queue job. Songs without an album link are looked up (`ytm::Client::song_album`), grouped by album, and each album is read once (YouTube Music and MusicBrainz), as for playlists. A song that already exists in the library, in either format, is skipped.

**Replace lower-quality dropdl files** (shown when there are such files; needs a browser connected): dropdl files whose `DROPDL_FORMAT` isn't `141` (or `file`), and older dropdl downloads without own tags, which are M4As in the library below 160 kbps. Each is downloaded again next to itself, in its own format, and replaces it only when the new audio is format 141 (`library::better`); otherwise the file is kept and the Log says why. These are the only files a rebuild ever replaces.

## Refresh metadata

**Refresh metadata** (next to the library folder) works in two steps (decided December 2026):

1. **Check** (`src/check.rs`): a thread reads the tags of every MP3 and M4A in the library, without network, and lists what each file lacks (`tags::missing`): title, artist, album artist, album, track number, year, genre, cover, lyrics. A panel below the library row shows a summary ("240 songs · 15 incomplete: 12 without genre, 3 without cover") and the incomplete songs by folder, which is usually the album, since most gaps are an album's (`check::Report::groups`): "Opeth/Blackwater Park (2001) · 8 songs · no genre, lyrics (2)", a count when only some of its songs lack it. Opening a folder lists its songs with what each lacks; a click shows the file. Each count in the summary is a filter: clicking "12 without genre" shows only those songs, clicking it again shows all.
2. **Refresh incomplete** (the default) refreshes only the incomplete files, or **Refresh these** only the filtered ones; **Refresh all** refreshes every file; **Close** does nothing.
3. **Use link:** opening a folder also shows a field for a link, for songs the search can't find or matches wrongly (`library::pasted`). Ctrl+V anywhere fills it while only that folder is open. **Use link** queues a refresh of the folder's songs with it (`library::run_refresh`'s `link`, kept with the job in the list):
   - A **YouTube Music album** (`browse/MPREb_…`, `playlist?list=OLAK5uy_…`) or **song** (YouTube or YouTube Music `watch?v=`, `youtu.be`) replaces the search: one file with a song link becomes that song; otherwise each file takes the album's track with its `DROPDL_ID` or the same title (`music::same_title`), whatever the length, since the audio isn't changed (`library::pinned`). A song link for several files stands for its album. Files not on the album are logged and fail. Their `DROPDL_ID` is written, so later refreshes don't search.
   - A **MusicBrainz release or release group** (`musicbrainz::pasted`) replaces the MusicBrainz search (`music::album_with`, `musicbrainz::chosen`). Files with `DROPDL_ID` use their song; older files take the release's album on YouTube Music instead of a song search (`library::youtube_album`): an album search for its artist and title (`musicbrainz::named`), the result by one of its artists with the same title, else the same base title, and then the album's tracks by title as for a pasted album. So an older file whose YouTube Music version has another length is found with either link. A release must have the album's track count; for a group, its releases with that count (browsed with their tracks, as in the search) give the best match, else the first in edition order (Official, digital, CD, the rest, the earliest date). Titles and lengths aren't required to match: the user chose it.
4. **Check again:** when the last refresh in the queue ends (not when cancelled), the library is checked again by itself. The refresh reports what it did with each file (`Event::Outcome`, kept in memory only), and every song still incomplete says why, once per folder when all its songs share the reason: "no MusicBrainz match", "MusicBrainz was busy, try again", "not found on YouTube Music", "the refresh failed, see Log", or, for songs it did refresh, "no lyrics found", "MusicBrainz has no genre", "the sources don't have it". The summary also goes to the Log.

The check counts title, artist, album artist, album, track number, year, genre, release type, cover, lyrics and ReplayGain (`tags::Field`). Tags that are often missing for a good reason (explicit, label and catalog number, the MusicBrainz dates and IDs, which need a match) aren't counted, or many songs would stay incomplete for good. The release type is: dropdl always writes it, so only files from before v0.7 lack it.

Every check starts from scratch: songs a refresh couldn't complete are offered again, so a refresh that skipped albums while MusicBrainz was busy, or ran before LRCLIB had the lyrics, is simply repeated. Some songs never get everything (some albums have no genre on MusicBrainz) and stay in the list. Instrumentals don't: their `DROPDL_LYRICS=instrumental` counts as lyrics.

A finished refresh never just says "skipped": its row says what it did with every file, by outcome (`check::tally`): "✔ Refresh metadata — 228 refreshed, 8 kept: MusicBrainz was busy, 3 kept: not found on YouTube Music, 1 failed" (also "without a MusicBrainz match"). Clicking it, or **Details** on a failed or cancelled refresh, opens a dialog with the files of each outcome, problems first and refreshed ones closed, each a link to the file, and the refresh's own lines of the Log; **Copy** copies both. The counts are kept in the list (`history.json`); the files and the Log lines only until dropdl closes.

**ReplayGain** (`library::replay_gain`, `replaygain.rs`): after an album's downloads, and at the end of every refresh for each folder it read or wrote, ffmpeg's `ebur128` filter measures the songs that lack the tags (about 1000× real time: a 12-minute song in 0.7 s). An album is the songs of a folder with the same album tag; its loudness is the energy mean of its songs' loudness weighted by their length, close to measuring the whole album without decoding it again, and its peak the highest. Songs are measured once: the audio never changes, so new tags keep the gain (`tags::write`) and later runs only recompute the album values from the tags, writing a file only when a value changes. It needs no lookup, so songs a refresh kept (MusicBrainz busy, not found on YouTube Music) get it too. A failed measurement is logged and the song stays without it. A refresh of the check's songs (**Refresh incomplete**, **Refresh these**, without a pasted link) doesn't look up songs that lack only ReplayGain (`Field::local`): they count as refreshed and only get measured, so a complete album never costs MusicBrainz requests. **Refresh all** still looks up everything. iPods use Apple's Sound Check, which iTunes and Finder compute when syncing, not ReplayGain.

The refresh looks up the tags, cover and lyrics of the files again (`library::run_refresh`, limited to the check's files when `only` is given), as one queue job. The audio is never changed. It completes files downloaded before a tag existed (genre, sort names, `DROPDL_*`), applies the **Synced lyrics** setting to existing files, and picks up what MusicBrainz or LRCLIB added since.

- Files with `DROPDL_ID` use their song. Older dropdl files are matched by their own tags with the rebuild's matching (`rebuild::find`), and only found ones are refreshed; they get `DROPDL_ID`, and M4As a `DROPDL_FORMAT` read from their bitrate (below 160 kbps is 140, else 141). MP3s were re-encoded, so they get none.
- Songs are grouped by album, and each album is looked up once (YouTube Music and MusicBrainz).
- An album whose files were tagged from a MusicBrainz release (`MUSICBRAINZ_ALBUMID`, the same one in every file that has it: `library::stored_release`) looks that release up by its ID instead of searching (`musicbrainz::known`): one request instead of two to six, and lookups are refused less often than searches when MusicBrainz is busy. It also keeps an edition the user pasted. The release must still have the album's track count; otherwise, or when MusicBrainz no longer has it (an error other than busy), the album is searched as usual. A pasted MusicBrainz link replaces both.
- Nothing is lost (decided December 2026):
  - when MusicBrainz fails (still busy after the retries, not "no match"), the album's files are skipped and keep their tags, for a later refresh; with a pasted MusicBrainz link too ("MusicBrainz was busy", not "failed");
  - a file tagged from MusicBrainz that no longer matches is skipped too;
  - new values win, and a genre, lyrics or cover the new lookup lacks is kept from the file (kept synced lyrics lose their timestamps when Synced lyrics is off).
- When the new tags change a file's path (year, track number, album artist), the file moves to the new path, and folders left with nothing but a `cover.jpg` are removed. A path taken by another file, in either format, keeps the file where it is (logged).
- The job shows `✔ Refresh metadata (15 songs) — 15 tracks (3 skipped)`, or `Refresh metadata` for the whole library; skipped files and the reason are in the Log.

## Settings

Kept to the minimum:

| Setting | Values | Default |
|---|---|---|
| Audio format | M4A, MP3 | M4A |
| Synced lyrics | on, off | on |

The planned "Playlists: album layout / playlist folder" setting was dropped (step 6b): songs always go to their albums, and only items without an album use the playlist folder.

## Implementation plan

Each step ends with `cargo test` green and the docs updated (`download-rules.md` follows `job.rs`).

1. **Spikes (no UI):** done, see Spike results below.
2. **Format:** done. M4A copies the AAC stream (141 if available, else 140), MP3 is the existing re-encode path, and the audio format is a setting (see download-rules.md).
3. **Metadata module:** done. `src/music.rs` (`Album`/`Track`, link classification, `album()` = YouTube Music + MusicBrainz), `src/ytm.rs` (innertube client and parsers), `src/musicbrainz.rs` (search, matching, `apply`). Offline tests use recorded responses in `tests/fixtures/`; `music::tests::live` checks the live services. Normal playlists are left for step 6.
4. **Tagging:** done. `src/tags.rs`: `write(path, album, track, cover, lyrics)` replaces a file's tags with the tag schema, `fetch_cover` downloads `Album::cover_url` (already 1200 px; must be a JPEG), `write_cover_file` writes `cover.jpg` unless one exists. Tests tag silent 1 s M4A and MP3 fixtures (`tests/fixtures/audio/`) and read them back. Notes:
   - Mapping: multi-value `TrackArtist` and `TrackArtists`; MusicBrainz IDs as `ItemKey::MusicBrainzReleaseId`, `MusicBrainzReleaseGroupId`, `MusicBrainzReleaseArtistId` (album artists), `MusicBrainzRecordingId` and `MusicBrainzArtistId` (track artists, `Track::mb_artists`); `FlagCompilation`; lyrics as `UnsyncLyrics`; track total = tracks on that disc.
   - Saving replaces the whole tag of the file's main type (MP4 `ilst`, ID3v2), including what yt-dlp wrote, so no separate removal is needed.
   - lofty 0.25.4 gotchas: `TagType::remove_from_path` opens the file read-only and always fails ("failed to write to file"). An MP4 write that fails halfway **panics** (`AtomWriterCompanion` was not finished), which aborts the release build. So `write` tags a copy in memory (`Cursor<Vec<u8>>`) and replaces the file through a temporary file and a rename. MP4 covers have no picture type (read back as `Other`).
5. **Library layout and skip-existing:** done. `src/library.rs` handles audio downloads of YouTube Music songs, albums and album playlists (`library::handles`); see [download-rules.md](download-rules.md#youtube-music-library-layout) for the flow. Notes:
   - Paths come from the album data before downloading. Names are sanitized (`library::sanitize`): Windows-forbidden characters and control characters → `_`, trailing dots and spaces removed, Windows device names (`CON`, `NUL`, `COM1`…, also with an extension) get a `_`, and each name is cut to 120 bytes.
   - Each track is downloaded alone (`watch?v=<video_id>`) to `.dropdl-<id>.<ext>` in the album folder, tagged, then renamed. Leftovers of a failed or cancelled track (`.part` files) are removed.
   - A song link downloads only that track, into its album's folder. The lookup takes a few seconds (MusicBrainz allows 1 request per second).
   - If the lookup fails (API error, or a music video without an album), the link is downloaded the plain way and the Log says why.
   - Failed or unavailable tracks don't stop the album: the job ends as failed with "N of M tracks failed" and keeps the other tracks. Pasting the link again downloads only what is missing.
6. **Collections**, split in two:
   - **6a. Artists:** done. An artist link (audio mode) becomes one album job per release: `library::run` reads the artist page (`ytm::Client::artist`: name, "Albums" and "Singles & EPs", paginated discography pages) and sends `Event::Enqueue` with a `browse/MPREb_…` link per release, newest first as on the artist page. The UI queues them with the artist job's mode and audio format and shows "✔ Artist — N releases queued". A channel without releases fails with "No albums or singles found for this artist" (no plain yt-dlp fallback: it would mix everything into one folder).
   - **6b. Playlists:** done. `ytm::Client::playlist` reads the title and every item (pages of 100 via `continuationItemRenderer`). Songs are grouped by album in order of first appearance; each album is looked up once (YouTube Music + MusicBrainz) and only the playlist's tracks are downloaded (matched by video id) with the album code of step 5. Items without an album, or not found in their album, are downloaded one by one with the plain audio rules into `<library root>/<Playlist title>/`, where yt-dlp skips existing files. Progress shows the item's position in the playlist. If the playlist can't be read, the link is downloaded the plain way. No playlist-folder setting (see Settings), and music videos are not mapped to songs (see Spike results).
7. **Lyrics:** done. `lyrics::find` runs after each track's download, before tagging (UI step "Lyrics"), in the order under [Cover and lyrics](#cover-and-lyrics-embedded-plus-one-coverjpg). A lyrics failure never fails the download; LRCLIB's 503 ("The server is busy") is retried twice. The Log names the source per track (`lyrics: synced (LRCLIB): <title>`). Fixtures hold placeholder lines instead of real lyrics (`[00:01.32] line 1`), and LRCLIB's `lyricsfile` field (a YAML copy of the lyrics) is removed.
8. **UI and progress:** done. Album and playlist jobs send `Event::Collection` ("Album Artist – Album" or the playlist title), so the row shows `45% [3/9]  Downface – Within · Purge` instead of only the current track, and `Event::Skipped` for files that already existed: dropdl's own check for library tracks, and for playlist videos a file whose date is older than its yt-dlp run (yt-dlp skips existing files but says so only without `--print`; `--no-mtime` makes the file date the download date). Finished jobs show `✔ Downface – Within — 9 tracks (2 skipped)`, `(all skipped)`, or `✔ Get Lucky (already downloaded)` for a single song; playlists show `Looking up album 4 of 72` between albums.

Risks:
- The internal API is undocumented and can change. Keep the parsing in one module with fixture tests, and fall back to plain yt-dlp metadata when it fails.
- Rate limiting when downloading large discographies: downloads stay sequential, and lookups are spaced out.

## Spike results

Measured in October 2026 with throwaway code (not in the repo).

**Release size** (variant G, see [release.md](release.md)):

| Build | Size | Delta |
|---|---:|---:|
| current release | 7,174,656 B | |
| + `serde_json` (parse a `Value`) | 7,196,672 B | +22 KB |
| + `serde_json` + `lofty` (MP4 and ID3v2 writing, cover, lyrics) | 7,739,392 B | +551 KB |

Still only Windows system DLLs. `lofty` 0.25.4 does not compile with `default-features = false`, so keep its defaults (`flate2` is already pulled in by `zip`). HTTP stays on `ureq`.

**`lofty` tagging** (checked on generated M4A and MP3 files):
- MP4: title, artist, album, album artist, track, disc, `©lyr` and a 1200×1200 cover are written correctly.
- ID3v2 (MP3): writes ID3v2.4. Several artists become one `TXXX:ARTISTS` frame with null-separated values. With one `TrackArtist` item per artist, `TPE1` also holds all of them, null-separated (ID3v2.4 multi-value), which players that read one value cut to the first; `tags.rs` writes one credit line instead (see Tag schema).
- Custom keys (December 2026): lofty 0.25's generic `Tag` has no key for them (`ItemKey` has no `Unknown`), so `tags.rs` converts it into the format's own tag and adds them there: `Id3v2Tag::insert_user_text` (`TXXX`) and an `Ilst` freeform atom. ffprobe reads them back (`TAG:DROPDL_ID=…`), and a second write replaces them.
- Gotcha: lyrics in ID3v2 need `ItemKey::UnsyncLyrics` (→ `USLT`). `ItemKey::Lyrics` is silently dropped for ID3v2. The language defaults to `XXX`; a native `UnsynchronizedTextFrame` can set it.

**YouTube Music search** (November 2026, `POST …/youtubei/v1/search`, no login):
- `params` filters the results. The values in `ytm.rs` are the web client's and are undocumented. Each filtered search returned one `musicShelfRenderer`, with up to 20 items for songs, albums and community playlists, and about 10 for artists and YouTube Music playlists. Each took about 1 s.
- Ids: songs in `playlistItemData.videoId` (all `MUSIC_VIDEO_TYPE_ATV`), albums `MPREb_…`, artists `UC…`, playlists `VL` + the list id. All map to links that `music::classify` already reads.
- Ranking changes between identical searches, so tests must not assume a live order.
- Pages: `search` with `{ "continuation": token }` returns `continuationContents.musicShelfContinuation`. Pages repeat results (19 of 20 on one songs page), and the albums list for "daft punk" ended after 79 results. Artists and YouTube Music playlists have no token. Tokens also worked without `visitorData`, but dropdl sends it, as on other pages.
- Same-name results are common: "nevermind" gave one album and 11 singles by other artists in its first 12 albums, and "abbey road" gave *2019 Mix* and *Super Deluxe Edition* with nearly the same cover. The subtitle tells them apart. `label: "Explicit"` marks explicit versions.
- Thumbnails were JPEG for every kind, without an `Accept` header. Songs and artists offer 60 and 120 px; albums and YouTube Music playlists up to 544 px; community playlists 192 px and up, sometimes only 853 px wide. Some community thumbnails answer 404.
- The live test decoded 77 of 78 covers on its first pages.
- Decoding JPEG adds 99 KB to the macOS release binary (47 KB with gzip), with no new crates: `image` and `zune-jpeg` were already linked through eframe and arboard.

**YouTube Music internal API** (`POST https://music.youtube.com/youtubei/v1/{search,browse,next}`, client `WEB_REMIX`, no login needed):
- Album (`browse` with `MPREb_…`): `musicResponsiveHeaderRenderer` has the title, type (Album / EP / Single), year, the album artist with its channel id (`straplineTextOne`) and the cover. The track list (`secondaryContents…musicShelfRenderer`) has the track number (`index`), title, artists, duration and `videoId` per track. `microformat.urlCanonical` gives the album's `OLAK5uy_…` playlist.
- Several artists come as separate runs: artists carry a `browseEndpoint`, separators (`, `, ` & `) don't. Use the runs, not string splitting.
- Cover: replace the URL's size suffix with `=w1200-h1200-…` to get a square 1200 px JPEG directly. No cropping needed.
- No disc numbers: a double album (30 tracks) is numbered 1–30, and "Deftones – The Studio Album Collection" (7 albums) is one album numbered 1–78.
- A track's artist column is empty when it equals the album artist (all 78 tracks of the Deftones collection).
- `OLAK5uy_…` → album: `browse` with `VLOLAK5uy_…` returns the playlist page, which links to the album's `MPREb_…`.
- Artist (`browse` with `UC…`): the "Albums" and "Singles & EPs" shelves link to a discography page (`MPAD…` + `params`) with the complete list (11 albums and 25 singles/EPs for the artist tested). Check continuations on very large discographies.
- Lyrics: `next` with a `videoId` gives a lyrics browse id (`MPLY…`). Its `browse` returns plain text only, no timestamps.
- **The album page can list music videos instead of the audio tracks.** Without a login, many albums list music videos (`MUSIC_VIDEO_TYPE_OMV`, e.g. "Give Life Back to Music (Official Audio)", 4:44 instead of 4:36): all 13 tracks of Random Access Memories, 70 of 78 for the Deftones collection, none for a compilation. It doesn't depend on the region, the visitor session or API vs. HTML page; with a logged-in (Premium) session the page lists the songs. Every track's menu has a "View song credits" entry whose browse id is `MPTC` + the song's id (`MPTCzKSsP2084nU`). dropdl takes the ids from there: they match the album's playlist (`VLOLAK5uy_…`, `MUSIC_VIDEO_TYPE_ATV`) in order, the same ones yt-dlp gets. Checked on 17 albums (two per decade from the 1960s to the 2020s, rock, soul, pop, hip hop, grunge, Cuban son, Latin pop, reggaeton, folk, flamenco pop): 16 had the entry on every track. One track (Aretha Franklin, "Save Me (Mono)") had no credits entry, but its page id was already the song. So a track without the entry keeps its page id only if it is a song (`MUSIC_VIDEO_TYPE_ATV`); otherwise dropdl reads the album playlist and takes the id at the same position when the titles agree.
- Song → album: `next` with `videoId`, `playlistId=RDAMVM<videoId>`, `isAudioOnly`, `enablePersistentPlaylistPanel` and `tunerSettingValue=AUTOMIX_SETTING_NORMAL`. The current track's `longBylineText` links to the album. Music videos have no album link. A song can map to a collection: "Bored" maps to "The Studio Album Collection", not to "Adrenaline".
- Normal playlists: each item's third column links to its album, but only for audio tracks. Playlists made of music videos have no album links.
- Playlist spike (October 2026): playlists are **mostly music videos**, even YouTube Music's own: "Presenting Daft Punk" 32 videos (`OMV`) and 2 songs (`ATV`), "'00s Metal" 96 and 15, a user's "Glassjaw best of" 53 videos (`UGC`/`OMV`) and 13 songs, while "Nu Metal Top 100" is 99 songs from 72 albums. Only songs link to an album. Their video ids are the same as on the album page (8 of 8 checked).
- Music videos in playlists have no "View song credits" entry, and without a login the player's queue has no song counterpart (`playlistPanelVideoWrapperRenderer` doesn't appear). Searching songs by artist and title matched 17 of 34 videos of "Presenting Daft Punk" and picked doubtful albums ("Veridis Quo" → a single instead of *Discovery*), so videos are not mapped to songs.
- Playlists longer than 100 items end with a `continuationItemRenderer` (token in `continuationEndpoint.continuationCommand.token`); `browse` with `continuation` returns the next items in `onResponseReceivedActions[0].appendContinuationItemsAction.continuationItems`. The title is in `musicResponsiveHeaderRenderer`.
- Test playlist: "Downface alone" (`PLVVKO43LKCzQ-A9Q6Wb8V23JFFRH2XJ2o`, a public user playlist): 6 items, 3 songs from 2 Downface albums, 1 music video and 2 uploads.
- Discography pages are paginated (100 releases per page, 258 releases for Bob Dylan). The continuation (`browse` with `continuation`) only works with the `visitorData` of the first response, sent as `context.client.visitorData` and `X-Goog-Visitor-Id`. dropdl keeps it in memory only.
- "Various Artists" albums have an unlinked "Various Artists" as the album artist, and the track artists in the track list.
- Artist pages of small artists (checked October 2026) use the same `musicImmersiveHeaderRenderer` header as large ones; the name is its `title`. A "Singles & EPs" shelf with few items has no "more" button, so its items are read from the artist page itself.

**Test artists** (small discographies, for e2e tests and manual checks; counts from October 2026):

| Artist | Channel | Releases | MusicBrainz |
|---|---|---|---|
| Downface | `UCsbXa5iHrOr6eJN3ethzUKg` | 2 albums (*Confidence* 1998, 12 tracks; *Within* 2002, 9 tracks), no singles or EPs | both albums match |
| Glassjaw | `UC7u7YhIifuby0fhcU3f4AjQ` | 3 albums, 1 EP (*Coloring Book*), 2 singles (*shira*, *El Mark*) | the *shira* single has no match |

Larger options: Quicksand (5 albums, 10 singles/EPs), Will Haven (8 albums, 7 singles).

**LRCLIB** (`GET /api/get?artist_name&track_name&album_name&duration`):
- Matches with a duration tolerance of about ±2 s, also without an album name. Returns 404 (`TrackNotFound`) on a miss.
- Out of 4 real tracks (English, Spanish, Japanese): 3 had synced lyrics and 1 only plain lyrics, so LRCLIB's plain lyrics come before YouTube Music's.
- Title differences between YouTube Music and LRCLIB (e.g. "Remastered" or "feat." suffixes) are a likely source of misses. `/api/search` is a possible fallback.
- Second spike (October 2026, the test artists): "Downface – Lies" synced; "Chavez" plain; "Lowmen" a record **without lyrics** (later the same day it had plain lyrics: the data changes); "Glassjaw – shira" synced, but the search also returns a 151 s version from another album, so search results must be filtered by length; "Cosmopolitan Bloodloss" 404 with YouTube Music's album name "Worship And Tribute (U.S. Version)", found by the search under "Worship and Tribute"; "Daft Punk – Motherboard" is marked `instrumental`. LRCLIB answered 503 `ServerOverloaded` twice in a few minutes. Responses now include a `lyricsfile` field with a YAML copy of the lyrics.
- YouTube Music had plain lyrics (Musixmatch or LyricFind) for every test track, including "Lowmen". LyricFind texts use `\r\n` line breaks.

**MusicBrainz** (`GET https://musicbrainz.org/ws/2/release?query=…&fmt=json`, then `/release/<id>?inc=recordings+artist-credits+isrcs+release-groups`):
- "Deftones – The Studio Album Collection": one result, a digital release with 7 discs (11+10+12+11+12+11+11 = 78 tracks). Each disc is titled with the original album (Adrenaline … Koi no Yokan). All 78 tracks match YouTube Music by position, title and duration (±3 s).
- "Daft Punk – Random Access Memories": 27 releases (CD, vinyl, digital, anniversary editions with 22 tracks). The track-count filter and the format preference pick a 13-track single-disc edition.
- Releases include ISRCs and a Cover Art Archive flag.
- Korn's *Life Is Peachy* (December 2026): the edition with every length within 1 s of YouTube Music missed the title rule (12 of 14: "K@#ø%!" vs. "K@#\*%!", and a hidden track in the last title), while another edition had 13 of 14 titles but one track 6 s longer (another version). Accepting title prefixes picks the right one; loosening lengths would have picked the wrong one. On a busy day MusicBrainz answered 503 and reset connections for several minutes.
- Busy MusicBrainz (December 2026): 40 release searches at 1.1 s intervals got 7 answers and 32 503s; 30 release lookups by ID got 17 answers, 11 503s and 2 timeouts. Every 503 had `Retry-After: 1` and `x-ratelimit-zone: global` (or `search` with `x-ratelimit-who: search-shed` for searches): MusicBrainz's global limit, shared by all its users, not a limit on one client. Answers carried `x-ratelimit-limit: 400` with a remaining count that rose and fell within seconds. A refused request took about 2 s, an answer 0.7 to 3.5 s.
- Refresh of a real library under that load (797 songs, 74 albums; `library::e2e::refresh_folder`): with three tries per request (v0.7.0) 362 refreshed, 423 kept as busy and 12 without a match. With the 90 s patience and the release ID from the tags, in 36 minutes: 743 refreshed, 7 busy (one album, whose answer stalled past the 20 s timeout; such reads are now retried too), 46 without a match (5 albums without a release ID in their tags, which the busy service had hidden), 1 failed (a song YouTube Music gives no album). 67 albums used the release ID from their tags; 42 needed retries, 137 in all, at most 15 for one album.
- Matching audit of a real library (December 2026, 74 albums, a throwaway script with the YouTube Music data of each album): with the old rules 7 had no match. Their causes, checked against each release group: *Three Dollar Bill, Y'all $* (the "$" phrase found only the clean edition, rightly rejected: 5 songs 6–47 s off; the explicit digital edition matches 13/13 exactly), *Still Life* (one track 4 s off of 7: 86% < 90%), *The Great Southern Trendkill* ("Pt. 1" against "Pt. I": 9 of 11 titles), *Doble Vida* ("Languis" against "Los languis", and one track 5 s off of 9), *Galore - The Singles 1987-1997* (no search hit; MusicBrainz says "Galore"), *No. 4* (the release title is "№4", "No. 4" only an alias of its group), and *Life Is Peachy* (matched again). Ignoring the lengths would have tagged the explicit album with the clean edition. With the rules above all 7 match, and none of the other 67 loses its match or changes release group (checked with dropdl's code against the live service; two albums were busy that day). 15 albums change edition within their group: 13 from one digital release to another, one CD to digital, and *Toxicity* from a withdrawn digital release to an official CD. Requests stay about the same: a group browse (one or two pages) replaces up to three release lookups. Edition order, in the throwaway script: closest lengths first changed the edition of 33 albums, often to a CD or a vinyl (*Dirt*, *No. 4*) for a second or two, against 17 for format first and closest within one format. A relative margin (1.5% of the length) gave the same picks as one track off, so the simpler rule was kept.
- Genres (December 2026): `inc=…+genres` on the release lookup adds community-voted genres to the release group, each recording and each credited artist (with its `sort-name`), in the same request. *Random Access Memories*: electronic 17, disco 13, funk 9. *Un verano sin ti*: latin pop 5, reggaeton 5 (a tie; the artist has reggaeton 7). The release itself had none.
- Match rate on 17 albums (1960s–2020s, see the YouTube Music list above): 12 with the first version of the rules, 16 after adding base titles, accent folding, the title-only search and the 503 retry. The miss is a covers compilation that isn't on MusicBrainz. The first version also took the reissue's date (Nevermind 2011, Arrival 2012); the release group's first release date gives 1991 and 1976.

**Library rebuild matching** (December 2026, throwaway code): 5 songs downloaded with dropdl (Soda Stereo, YOASOBI, Nirvana, Bad Bunny, Radiohead), copied as other tools would leave them (a rip with basic tags under `Artist/Album/NN Title`, untagged 128 kbps MP3s named `Artist - Title`, YouTube-style tags with a `…VEVO` artist and `Artist - Title (Official Video)` titles), plus two real YouTube downloads (an official music video and a fan's live upload). Each file was matched with one YouTube Music song search (artist and title from tags, else the path) and checked against the original `DROPDL_ID`:
- Rule: a hit among the first 10 whose title equals or starts with the file's (normalized), whose artist matches, and whose length is within ±3 s. Before searching, channel suffixes (`VEVO`, ` - Topic`) are dropped from the artist, a title that repeats the artist (`Nirvana - Lithium`, `YOASOBI「アイドル」`) loses it, and `(Official Video)`-style notes are removed.
- Result: 16 of 17 right, **none wrong**. Without the clean-up only the rip and the MP3s matched (8 of 15). The live upload found nothing, which is right: it's another recording. The official video (255 s, the song 258 s) matched the song.
- A title in another language ("Idol", YouTube Music's "アイドル") can't match by title. Falling back to the artist plus the length within ±1 s among the first 3 hits found it; such matches are only "probable" and need a look.
- A real library (December 2026): 468 MP3s copied from an iPod, 320 kbps except 13 (about 135 kbps), tagged by a Deezer-based tool (Spanish genres such as "Alternativo", ISRC and barcode tags, several artists joined by `/` in 118 files, two files without tags). With artists split at `/` and `,`: 443 found, 4 probable, 10 with the right title and artist but another length, 11 nothing. A random sample of 25 found, the 3 found only by a title prefix ("BUTAKA REMIX" and "BUTAKA (REMIX)") and the 4 probable were all right; nothing wrong was seen. The other lengths were other versions (live against studio, 398 s against 249 s; compilations; remasters, 269 s against 273 s). The misses: the untagged files, live recordings that aren't on YouTube Music, and small artists missing from the first page. It took 5 minutes.
- Searching YouTube Music for an ISRC returns unrelated songs, so ISRC tags can't be used to match.
- A song goes to the album YouTube Music links it to, not the file's: a song from a compilation can land in its original album.
- Quality: those files were 320 kbps MP3s. Without YouTube Premium a rebuild gets AAC at 128 kbps (format 140), which is worse; with it AAC at 256 kbps (141). The review should say so.
- One search took about 0.6 s, so 1,000 files take about 10 minutes before any download. A song link looks up its album (YouTube Music and MusicBrainz, 2–6 s at MusicBrainz's 1 request per second), so matched songs should be grouped by album, as playlists already are, instead of queued one by one.

**Previews** (November 2026, macOS, one network):
- The web client's `player` answers `UNPLAYABLE` without a session, and neither it nor `next` has any preview or highlight field. yt-dlp reads a "most replayed" `heatmap`, but only through its 2–3 s extraction, and the one song checked peaked at second 0.
- Direct requests to the audio URL from `yt-dlp -g` answered 403, also with the headers yt-dlp reports; the cause is unknown. `--download-sections` failed (ffmpeg exit 251). Piping `yt-dlp -o -` into ffmpeg works: about 7.5–8.5 s and 490 KB for 30 seconds, while the whole song took 7.5 s and 4.4 MB.
- The iTunes search has no key: about 0.5 s to find a song and 0.7 s for its clip (30 s, 1 MB, AAC). With title, artist and length compared, 13 of 16 songs in several languages matched. The misses were a title in Japanese, listed in English at Apple, and two songs whose listed versions differ by more than 3 s. Without the artist check it picked a cover.
- `rodio` added about 1 MB (15 %), 34 crates and ALSA on Linux for the same result, so previews use the system's player.

**ReplayGain** (December 2026, Windows): `ffmpeg -af ebur128=peak=sample:framelog=quiet -f null -` prints the integrated loudness and sample peak at the end ("I: -12.1 LUFS", "Peak: 0.9 dBFS"; silence gives -70 LUFS and -inf dBFS). It ran at about 1000× real time on the M4As (4:35 in 0.28 s, 12:08 in 0.66 s). Peaks above 0 dBFS are normal for decoded AAC. `true` peaks would cost more time for little gain.

**More tags** (December 2026, Windows, throwaway code):
- YouTube Music album pages mark explicit songs one by one ("Explicit" badge on the track item; 4 of the 14 tracks of Kendrick Lamar's *DAMN.*), and the album header too. The pruned fixtures don't keep the badge.
- MusicBrainz's release lookup has the group's `primary-type` and `secondary-types` with `release-groups`, and the label and catalog number with `labels` (`label-info`, `"[none]"` for none).
- Gapless: the M4As dropdl downloads have an edit list (`elst`) that skips 1,600 priming samples and sets the exact length, and no `iTunSMPB` tag. Current Apple software reads the edit list; whether an iPod synced through iTunes or Finder plays them gapless is not checked (no iPod at hand).
- Covers (embedded and `cover.jpg`) are baseline JPEGs of 1200×1200 px, which iPods show (they don't show progressive JPEGs).
