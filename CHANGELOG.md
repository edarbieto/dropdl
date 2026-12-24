# Changelog

## Unreleased

- **Instrumentals stop counting as incomplete:** a song without lyrics is marked in its file (`DROPDL_LYRICS=instrumental`), so the library check no longer lists it as "without lyrics" and **Refresh incomplete** doesn't look it up every time.
- Songs LRCLIB calls instrumental but that do have a few lines (Korn's "Porno Creep") now get their lyrics from YouTube Music.
- An album or artist page YouTube Music answers in an unexpected layout is asked for again once: an artist sometimes showed only playlists (Oasis). When an album still fails, the Log names its folder.

## 0.7.1 (2026-12-23)

- **Fewer "MusicBrainz was busy":** when MusicBrainz is overloaded it turns most requests away for a few seconds at a time. dropdl now keeps trying for up to a minute and a half per request, at the pace MusicBrainz asks for, instead of giving up after a few seconds, so a refresh or a download gets its MusicBrainz data far more often. **Cancel** still stops at once.
- **Refresh metadata** reuses the MusicBrainz release a song was already tagged from instead of searching again: fewer requests, so fewer chances to find MusicBrainz busy, and an edition picked with a pasted link stays picked.
- A refresh with a pasted MusicBrainz link while MusicBrainz is busy keeps the songs as "MusicBrainz was busy" instead of failing them.
- **Other versions:** an opened album lists its other editions under its songs (remasters, deluxe editions, versions with extra songs). YouTube Music shows only one version of each album in search results and on artist pages, so these were out of reach without pasting a link.
- **More albums match MusicBrainz:** an album whose titles differ a little ("Pt. 1" and "Pt. I", "Languis" and "Los Languis", "(Remasterizado 2007)") or with one song a few seconds longer is now recognized, and so are albums whose MusicBrainz title has a symbol or another spelling ("Three Dollar Bill, Y'all $", "No. 4", "Galore - The Singles"). Clean and edited editions are still told apart by their lengths. In a library of 74 albums, the 7 that had no match all match now.
- **Better edition choice:** dropdl compares every edition of an album, not just the first three, and prefers official releases (not withdrawn ones), then the digital edition, then the one whose lengths are closest. Albums already tagged keep their edition on a refresh.

## 0.7.0 (2026-12-21)

- **Clearer errors:** common failures get a short explanation instead of yt-dlp's message: a login is needed (with a button to connect Firefox), private, not available in your country, the site is limiting requests, removed, unsupported link, or no network. yt-dlp's message is still in the Log. Albums and playlists say why their tracks failed.
- **Retry** on failed and cancelled downloads queues them again; albums skip the tracks they already have.
- **Choose the music library folder:** **Change…** next to Music library picks another folder, such as one on an external drive. Songs already downloaded stay where they are; **Reset** goes back to `Music/dropdl`.
- **Refresh metadata checks first:** it reads the library's tags in seconds, without going online, and shows how many songs lack an artist, year, genre, cover, lyrics and so on, with the list of files. **Refresh incomplete** looks up only those songs; **Refresh all** does the whole library as before. Every check starts from scratch, so songs a refresh couldn't complete are offered again.
- **See what's missing and why:** the check lists the incomplete songs by album ("Album (2001) · 8 songs · no genre"); a click on a count ("12 without genre") shows only those songs, and **Refresh these** looks up only them. After a refresh the library is checked again by itself, and each song still incomplete says why: no MusicBrainz match, MusicBrainz was busy, no lyrics found, not found on YouTube Music.
- **A refresh says what it did:** instead of "skipped", the row counts the songs it refreshed, kept (MusicBrainz was busy, not found on YouTube Music), left without a MusicBrainz match or failed. A click shows the songs of each kind and the refresh's Log, to copy.
- **Paste a link for an album the search misses:** in the check, an open album has a field for a YouTube Music album or song link, or a MusicBrainz release: **Use link** looks up its songs with it instead of searching, for older files whose YouTube Music version has another length (either link finds them) or albums MusicBrainz matches to another edition.
- **Up to three genres**, the main one first, for music servers that list an album under each; iPods and iTunes still show the main one. Only genres with at least half the main one's votes on MusicBrainz count.
- **More tags:** release type (album, single, EP, compilation, live), so music servers list an artist's albums, singles and EPs apart; explicit songs marked as in iTunes; the original date and the edition's date apart; label and catalog number. **Refresh all** adds them to songs already in the library.
- **ReplayGain:** every song's and album's loudness is measured (about a second a song, the audio isn't changed) and written as ReplayGain tags, so players and music servers that support it play songs and albums at the same volume. New downloads get it; **Refresh metadata** adds it to songs already in the library, also those it can't look up online, and the check counts the songs without it, and those without a release type (tagged by older versions). **Refresh incomplete** doesn't look up songs that lack only ReplayGain, so it doesn't ask MusicBrainz again for albums that are complete.
- **More albums match MusicBrainz**, so they get a genre and the other MusicBrainz data: live albums ("(Live)" in the titles), albums YouTube Music credits to more artists than MusicBrainz, titles with a subtitle YouTube Music added, and albums where one track has another length.
- **The list is kept** when dropdl closes: finished downloads are still there next time, and downloads that were waiting or running start again. **Clear list** removes the finished ones; the files stay.

## 0.5.1 (2026-12-15)

- **Chrome on macOS:** Connect browser can now use Chrome's login, so a YouTube Premium account signed in to Chrome gets the 256 kbps audio without signing in to Firefox too. macOS asks for your password once to unlock Chrome's cookies. Windows and Linux still connect Firefox only.

## 0.5.0 (2026-12-14)

### Rebuild a library

- **Rebuild from folder…** adds the songs of any music folder to the library: each file is matched on YouTube Music and shown for review (found, probable, other version, not found). MP3s and M4As can keep their audio and get dropdl's tags, cover and lyrics, or every song is downloaded again. The folder is never changed.
- Files that weren't found, or were matched wrongly, can get another song from the search results or from a pasted link, and each match opens in the browser to check it.
- The review is saved in dropdl's settings folder after every change: scanning the same folder again reuses it in seconds, with your choices, and only searches new or changed files.
- dropdl files downloaded without YouTube Premium (AAC 128 kbps) can be replaced by 256 kbps downloads once Firefox is signed in to Premium. A file is replaced only if better audio arrives.

### Refresh metadata

- **Refresh metadata** looks up the tags, cover and lyrics of the whole library again, without touching the audio: older downloads get the genre, sort names and dropdl's tags, the Synced lyrics setting applies to existing files, and files move to their folder if the new tags change it. Nothing is lost: values the new lookup lacks are kept, and albums are skipped while MusicBrainz is down.

### Tags and lyrics

- **Synced lyrics** can be turned off, for players that show the timestamps as text, such as iPods. Lyrics are then embedded as plain text.
- The Artist tag is one line with the full credit, such as "Daft Punk feat. Pharrell Williams": players that read only one artist, such as iPods, no longer drop the featured ones. Each artist is still in the Artists tag.
- New tags: a genre and artist sort names (both from MusicBrainz), and dropdl's own `DROPDL_ID` and `DROPDL_FORMAT` (the song's YouTube Music id and the source audio format).
- More albums match MusicBrainz: titles with hidden tracks or stylized characters ("K@#ø%!") are recognized, and dropped connections are retried.

### Changes

- A library song counts as downloaded in either format: switching between M4A and MP3 no longer downloads it twice.

## 0.4.0 (2026-12-12)

### Linux

- dropdl runs on 64-bit Linux: `dropdl-linux-x64` is a single file for distributions with glibc 2.35 or later (Ubuntu 22.04 and newer). Make it executable and run it.
- It downloads and updates its tools as on the other systems: yt-dlp, deno, and ffmpeg from martin-riedl.de.
- Song previews play through PipeWire, PulseAudio or ALSA, and titles in Chinese, Japanese or Korean use Noto Sans CJK when it's installed.
- Clicking a finished item opens its folder. **⬆ Update to …** works as on Windows.

## 0.3.1 (2026-11-01)

### Search

- Search YouTube Music from the text box: type anything that isn't a link and press Enter. Results for songs, albums, artists and playlists show their cover, title, artist, year or length, and an **E** for explicit versions.
- **⬇** adds a result to the queue, always as music library audio. An artist asks first, because it queues all their releases. **Load more** shows the next results, and a line below them shows the running download.
- **➡** opens an album, artist or playlist: an artist's top songs, albums, singles and EPs and playlists, and the songs of each, down to a single song. **Back** returns to the same place in the list, without loading it again.
- Albums show how many songs they have.
- **👁** shows a cover larger.
- **⏵** plays 30 seconds of a song, and an album's most played song. dropdl uses Apple's ready-made preview when it finds the same song, usually in about a second, and otherwise takes the clip from the song itself, which takes several seconds.
- Searches, pages and covers stay in memory only. Preview clips stay in a temp folder until dropdl closes.

### Updates

- When a new dropdl is out, **⬆ Update to …** installs it and restarts. If it can't, because of a read-only folder or a platform without a build, its download page opens. On macOS, Connect Firefox needs Full Disk Access again after each update.

### Changes

- Text without `http://` or `https://` only counts as a link when it has a path (`youtu.be/abc`). Names such as `R.E.M.` are searched, and a bare domain no longer starts a download.

## 0.3.0 (2026-10-26)

First public release. Builds for Windows (x64) and macOS (Apple Silicon).

### Downloads

- Copy a link and press Ctrl+V (⌘V on a Mac) in the window: the download starts right away. Links queue up and download one at a time, with progress, cancel and "show in folder".
- Auto mode picks the most compatible format: MP4 (H.264 + AAC) for video sites; M4A (the original AAC audio, not re-encoded) for YouTube Music, SoundCloud, Bandcamp, Mixcloud and Audiomack. MP3 is available as an option, and Video or Audio can be forced.
- Connect Firefox to reuse its login cookies for sites that need a session (Instagram, Facebook, private or age-restricted videos), with a connection test.

### Music library

- YouTube Music songs, albums, whole artists and playlists download into `Album Artist/Album (Year)/01 - Title.m4a` in a `dropdl` folder inside your Music folder.
- Songs instead of music videos, complete tags (album artist, track and disc numbers, date, MusicBrainz IDs when a release matches), an embedded square cover and `cover.jpg`.
- Lyrics embedded in each track: synced from LRCLIB when available, otherwise YouTube Music's plain lyrics.
- Tracks you already have are skipped, so downloading an album or playlist again only fetches what is missing.

### Tools and packaging

- yt-dlp, deno, ffmpeg and ffprobe are downloaded on first run and updated automatically when a new release exists.
- Windows: one portable `.exe` (under 8 MB, no installer, no DLLs). Tools and settings live next to it, so it runs from any folder or USB drive.
- macOS: a small `dropdl.app`, signed ad hoc (not notarized: allow it once in System Settings > Privacy & Security).
