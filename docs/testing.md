# Testing

## Unit tests (offline)

```sh
cargo test
```

These cover URL parsing, audio/video and single/collection classification, and parsing of yt-dlp progress lines (`src/job.rs`), tool download sources per platform, the ReplayGain summary from ffmpeg, its tag values and an album's loudness (`src/replaygain.rs`), version parsing from redirects and the program-folder install (`src/tools.rs`), loading of saved settings (`src/main.rs`), plus the music metadata: YouTube Music page parsing (`src/ytm.rs`), MusicBrainz search queries, release groups from searches, matching (one length off, similar titles, the clean edition rejected), edition order, credits, genres (the main one and up to two more), release types, label and catalog number (`src/musicbrainz.rs`), link classification and title normalization (`src/music.rs`, also similar titles), tag writing (`src/tags.rs`: tags, the release type, dates, label and explicit mark, dropdl's own tags (the instrumental mark included, which completes a song without lyrics), cover, lyrics and ReplayGain (kept by later tags) written to the silent M4A and MP3 files in `tests/fixtures/audio/`, then read back), the library layout (`src/library.rs`: name sanitizing, folder and file names, track selection, routing, temp file cleanup, existing tracks in either format, when a download replaces a file, what a metadata refresh keeps (lyrics and the instrumental mark included), the format read from the bitrate, moves to the layout and empty folder removal), the old values read back from tags (`src/tags.rs`), the library check (`src/tags.rs`: missing fields of the silent fixtures before and after tagging; `src/library.rs`: a refresh of songs that lack nothing online makes no lookup; `src/check.rs`: the summary, the scan, folders and filters, the reasons; `src/musicbrainz.rs`: pasted MusicBrainz links and a group's releases, the waits between retries while MusicBrainz is busy, busy errors, and a wait that stops on cancel; `src/library.rs`: the release ID an album's files agree on; `src/library.rs`: pasted links; `src/main.rs`: the check's messages, the limited refresh job, a pasted link kept in the list, outcomes passed to the next check), the library rebuild (`src/rebuild.rs`: folder scan, tag and file name reading, artist and title cleaning, match groups, actions per group and mode, songs picked by hand and pasted links, the saved review (written, restored without searching, a changed file's stamp), kept search results and the second search text, upgradable files, the quality line; `src/main.rs`: the review queues one job), lyrics (`src/lyrics.rs`: LRCLIB records with and without synced lyrics, timestamp removal, search results filtered by length; `src/ytm.rs`: the lyrics tab and text), the self-update (`src/update.rs`: version order, release file per platform, app bundles, checksums, the swap and its rollback; `src/main.rs`: update states, no new jobs meanwhile), and music search (`src/ytm.rs`: result parsing, links and thumbnail choice, an album's other versions; `src/search.rs`: repeated results, the end of the list, allowed image hosts and covers; `src/main.rs`: results as library audio, late responses dropped).

The music tests read recorded responses from `tests/fixtures/`. They are minified and stripped of `responseContext` (which holds a visitor id), tracking fields and menus (except the "View song credits" entry, which holds the song id). Recorded responses must never come from a logged-in session. Lyrics in fixtures (LRCLIB, YouTube Music) are replaced by placeholder lines such as `[00:01.32] line 1`, and LRCLIB's `lyricsfile` field is removed.

```sh
cargo test lyrics::tests::live -- --ignored --nocapture
```

checks each lyrics source against the live services: an exact LRCLIB match (synced, and plain with **Synced lyrics** off), a search match (album name differs), an instrumental, a song LRCLIB calls instrumental whose lyrics YouTube Music has, and a title only YouTube Music has.

```sh
cargo test music::tests::live -- --ignored --nocapture
```

checks the same lookups against the live YouTube Music and MusicBrainz services (network). To see what dropdl finds for any link (song, album, album playlist or artist; several separated by spaces):

```sh
DROPDL_TEST_MUSIC_URL="https://music.youtube.com/watch?v=zKSsP2084nU" cargo test music::tests::show -- --ignored --nocapture
```

(PowerShell: set `$env:DROPDL_TEST_MUSIC_URL` first.)

```sh
cargo test search::tests::live -- --ignored --nocapture
```

searches every tab against live YouTube Music: results, links, decoded covers and a second page without repeats. It also opens an album, an artist with a full shelf and top songs, and a playlist (`search::tests::live_pages`).

```sh
cargo test preview::tests::live -- --ignored --nocapture
```

fetches Apple's clip of a real song, and cuts 30 seconds of another through yt-dlp into `DROPDL_TEST_OUT` (it needs the tools, so set `DROPDL_HOME`).

It prints each album as `Album artist/Album (Year)` with its tracks, artists, song links and the MusicBrainz match. An artist link prints every release (slow: MusicBrainz allows one request per second).

```sh
cargo test update::tests::live -- --ignored --nocapture
```

downloads the latest release's build for this platform and checks it against `SHA256SUMS.txt`. It installs nothing.

To try a whole update, copy the repo somewhere else, set an older `version` in its `Cargo.toml`, run `scripts/bundle-macos.sh` there and open that app: **⬆ Update to …** installs the published release over it.

## End-to-end test (network)

```sh
cargo test -- --ignored --nocapture
```

`job::e2e::install_and_download`:

1. Runs `tools::ensure_all`, which installs any missing tools into the data folder's `bin/`. By default that is next to the test binary (`target/debug/deps/bin`); set `DROPDL_HOME` to reuse an existing folder.
2. Downloads each test URL in Auto mode, then checks that exactly one file is produced with the expected extension (`.m4a` for audio sites, `.mp4` otherwise).

`library::e2e::song` downloads a YouTube Music song into `DROPDL_TEST_OUT/library/` in the library layout, checks the tags (genre, release type, original date, label, ReplayGain, `DROPDL_ID` and `DROPDL_FORMAT` included), the lyrics, the cover and `cover.jpg`, then runs again and checks that the song is skipped.

`library::e2e::search_result` searches for a song and downloads the result into `DROPDL_TEST_OUT/library-search/`.

`library::e2e::artist` uses two small artists (see music-library.md, Test artists): it checks that Downface queues its 2 albums and downloads *Within* whole (9 tracks, ~40 MB), and that Glassjaw queues its albums, EP and singles, then downloads one single into its own folder. It takes a few minutes.

`library::e2e::playlist` downloads the small public playlist "Downface alone" (see music-library.md, Spike results): its 3 songs must land in their album folders and its 3 videos in `Downface alone/`; a second run must not download any file again. If the playlist disappears, any short playlist that mixes songs and videos will do.

`library::e2e::refresh` downloads a song (which must get ReplayGain), rewrites it as an older dropdl file (no `DROPDL_ID`, genre, lyrics or cover) in another folder, and refreshes the library with synced lyrics off: the file must return to its folder with `DROPDL_ID`, `DROPDL_FORMAT=140` (from its bitrate, without Premium), a genre, a cover and plain lyrics, the same track gain and an album gain equal to it (one song), and the old folder must be gone. A second refresh finds it by `DROPDL_ID`. Then, with its `DROPDL_ID` removed again, a refresh with the album's YouTube Music link pasted must find the file by its title and write `DROPDL_ID`, and, with `DROPDL_ID` removed once more, one with the album's MusicBrainz release group link must find the album on YouTube Music, pick a release and tag it.

`library::e2e::refresh_folder` refreshes the library in `DROPDL_TEST_REFRESH_DIR` and prints how many songs got each outcome (refreshed, busy, no match, …) and how long it took. It rewrites the files' tags, so give it a copy; on macOS `cp -Rc` clones a library in a second without using space:

```sh
cp -Rc ~/Music/dropdl /tmp/library-copy
DROPDL_HOME=<data folder> DROPDL_TEST_REFRESH_DIR=/tmp/library-copy cargo test library::e2e::refresh_folder -- --ignored --nocapture
```

`library::e2e::rebuild` adds two songs of *Random Access Memories* to `DROPDL_TEST_OUT/rebuild/library/`: a silent MP3 fixture keeps its audio (tags with `DROPDL_FORMAT=file`, the original unchanged, its album looked up from the song) and one is downloaded. A second run must skip both, and replacing the download without YouTube Premium must keep it, since the new audio is not better.

`rebuild::tests::live` matches every audio file of `DROPDL_REBUILD_DIR` against YouTube Music and prints the groups. It only reads the folder:

```sh
DROPDL_REBUILD_DIR=~/Music/old cargo test rebuild::tests::live -- --ignored --nocapture
```

`job::e2e::cancel` starts a long download, kills it once progress arrives, and checks that yt-dlp exited and (on macOS/Linux) that no process of its group is left.

Environment variables:

| Variable | Default |
|---|---|
| `DROPDL_TEST_URLS` | a short public YouTube video, via youtube.com and music.youtube.com |
| `DROPDL_TEST_OUT` | `dropdl-test` in the system temp folder |
| `DROPDL_HOME` | folder of the test binary |

`tools::tests::latest_versions` (also `--ignored`) checks that the latest version of every tool source of the current platform can be read.

Some networks are rate-limited or blocked by YouTube, TikTok or Vimeo ("Sign in to confirm you're not a bot", "IP address is blocked"). In that case, use other public links, e.g.:

```sh
DROPDL_TEST_URLS="https://soundcloud.com/ethmusic/lostin-powers-she-so-heavy https://www.bilibili.com/video/BV13x41117TL" cargo test -- --ignored --nocapture
```

To test an update, replace a tool in `bin/` with an older release (or a script that prints an old version) and run the test again: the Log shows `<tool>: updating <old> → <new>`.

The Windows code can be type-checked from macOS with `cargo check --target x86_64-pc-windows-gnu` (after `rustup target add x86_64-pc-windows-gnu`). The `ring` crate compiles C code for the target, which needs a MinGW toolchain (`brew install mingw-w64`) or `CC_x86_64_pc_windows_gnu=clang` with C headers. This only checks that it compiles; Windows behavior needs a Windows machine.

## Manual checklist

Run it on every platform before a release (see ROADMAP, v0.3.0 release).

All platforms:

- [ ] Ctrl+V / ⌘V with a link (focus outside the text box) starts the download immediately.
- [ ] Ctrl+V / ⌘V with non-link text puts it in the text box instead.
- [ ] A YouTube Music song gives `Album Artist/Album (Year)/NN - Title.m4a` with a square cover and `cover.jpg`, and the Log shows "Not converting audio".
- [ ] A YouTube Music album gives the same folder with every track; the row shows `NN% [i/n]  Album Artist – Album · Track` and ends with `✔ Album Artist – Album — N tracks`. Pasting it again ends with `(all skipped)` (Log: "exists, skipped").
- [ ] Pasting a song that already exists ends with `✔ Title (already downloaded)`.
- [ ] A failed track (e.g. no network halfway) ends the album with `✖ Album Artist – Album` and "N of M tracks failed: Network error: …" below it. **Retry** queues it again and skips the tracks it already has.
- [ ] A private or removed video fails with a short message ("This video is private", "Unavailable: …"); yt-dlp's own `ERROR:` line is in the Log.
- [ ] An age-restricted YouTube video without a connected browser says "This needs a login" with a **Connect Firefox** button that opens the Connect panel.
- [ ] **Retry** also appears on cancelled rows.
- [ ] Closing and reopening dropdl keeps the list: finished rows show the same labels and **Show in folder** works; a download that was queued or running starts again (albums skip the tracks they have). A deleted file opens its folder instead.
- [ ] **Change…** next to **Music library** picks another folder: the link shows it, a YouTube Music song lands there, and the skip check, **Refresh metadata** and **Rebuild from folder…** use it. **Reset** goes back to `Music/dropdl`. A picked folder that was deleted or on a disconnected drive goes back to the default after a restart.
- [ ] **Refresh metadata** shows "Checking the library…" with a count, then a summary and the incomplete songs by album ("· 8 songs · no genre"); opening an album lists its songs with what each lacks, and a click shows the file in its folder. Clicking a count ("2 without genre") shows only those songs and the button becomes **Refresh these (2)**; clicking it again shows all. **Refresh incomplete (N)** queues `Refresh metadata (N songs)`; when it ends the check runs again by itself and each song still incomplete says why (for example "no MusicBrainz match"). **Refresh all** queues the whole library. A complete library says "all complete ✔".
- [ ] A finished refresh's row says what it did ("228 refreshed, 8 kept: MusicBrainz was busy, …"), never just "skipped". Clicking it, or **Details** on a failed or cancelled refresh, shows the files of each outcome (problems open, a click shows the file) and the refresh's Log lines; **Copy** copies them. After a restart the row keeps its counts and the dialog says the details are gone.
- [ ] After a fresh update the check counts the songs "without ReplayGain"; **Refresh incomplete** shows "Measuring loudness [n/N]" at the end, adds it also to songs it kept, and the next check no longer counts them. Songs that lacked only ReplayGain aren't looked up (Details/Log: "lacks only ReplayGain, not looked up"), so a filter on "without ReplayGain" makes no MusicBrainz request. Songs tagged before v0.7 are counted "without release type" until a refresh. A downloaded album has the same album gain in every song (Mp3tag: Alt+T, or `ffprobe`), and a second refresh measures nothing again.
- [ ] In an open album of the check, a YouTube Music album or song link (pasted in the field, or with Ctrl+V anywhere while only that album is open) enables **Use link**, which queues `Refresh metadata (N songs, pasted link)` for that album's songs; text that is no such link says so. A song the search can't find (an older file whose YouTube Music version has another length) gets its tags, cover, lyrics and `DROPDL_ID`. A MusicBrainz release or release group link tags the album with that release.
- [ ] **Clear list** removes the finished rows and keeps queued and running ones; after a restart they stay gone.
- [ ] Cancelling an album mid-way leaves no `.dropdl-*` file in the album folder.
- [ ] A YouTube Music playlist with songs and videos puts the songs in their album folders and the videos in a folder named after the playlist; progress shows `[i/n]` over the whole playlist.
- [ ] A YouTube Music artist link (e.g. Glassjaw, `https://music.youtube.com/channel/UC7u7YhIifuby0fhcU3f4AjQ`) shows "✔ Glassjaw — 6 releases queued" and one job per release, all with the same audio format; each lands in `Glassjaw/<Release> (Year)/`.
- [ ] A YouTube Music music video without an album still downloads (Log: "downloading without the library layout").
- [ ] Typing `abbey road` and pressing Enter opens Songs with covers; each tab loads once, **Load more** adds results without repeats, and a dead cover stays gray.
- [ ] `R.E.M.` searches; a link in the box still shows **Download** and goes back to the queue.
- [ ] **⬇** with the mode on Video downloads audio into the library; the row shows `✔ added`, the line next to **Log** shows the progress, and **Close** shows the job by name while it waits.
- [ ] An artist asks `All releases?`: **No** cancels, **Yes** queues the artist job.
- [ ] Without a network, a search shows the error and **Try again** works once it's back.
- [ ] Albums show their song count while the rows are on screen, and scrolling loads the rest.
- [ ] **👁** shows a sharp cover; clicking it, outside it or Esc closes it.
- [ ] **➡** on an album lists its songs; **⬇** on a song, and on the album's own row, add to the queue. An artist goes down to an album and a song; **See all** shows the whole list, **Back** returns to the same scroll position, and **Close** to the queue.
- [ ] An album with other editions (e.g. *B-Sides & Rarities* by Deftones) shows **Other versions** under its songs; each opens, previews and downloads like an album result, and the page's recommendations don't appear.
- [ ] **⏵** plays within a couple of seconds, shows **⏹**, and **⏹** stops it. Starting another song stops the first. On an album the hint names the song it plays.
- [ ] A song without a clip at Apple (e.g. `アイドル` by YOASOBI) plays after a spinner of several seconds. Clicking the spinner stops it.
- [ ] While a preview plays, **Check updates** is disabled. Closing the app stops the sound and removes the `dropdl-previews` temp folder.
- [ ] With an older build (see above), **⬆ Update to …** is disabled during a download or preview. Clicking it shows the progress, restarts on the new version with the same settings, and removes `.dropdl-old` next to the app. A link pasted meanwhile waits in the queue.
- [ ] From a read-only folder the update changes nothing, opens the release page, and the button stays.
- [ ] With Audio: MP3, the same song gives one MP3 with a square cover.
- [ ] With **Synced lyrics** off, a song with synced lyrics on LRCLIB (e.g. Downface – Lies) gets lyrics without timestamps (Log: "lyrics: plain (LRCLIB)").
- [ ] A YouTube video inside a playlist gives only that video.
- [ ] A title in Chinese, Japanese or Korean renders without boxes.
- [ ] Connect Firefox → Connect shows "Connected (N cookies found)".
- [ ] Settings survive a restart.
- [ ] Save to, Music library and the Log (including yt-dlp's command lines, and **Copy**) show paths in the home folder as `~/…` (`~\…` on Windows), never the user name.

Windows:

- [ ] `scripts/build-release.ps1` passes the dependency check.
- [ ] `dist/dropdl.exe` shows the dropdl icon in Explorer, the window title bar and the taskbar, and Properties > Details shows product name dropdl and version 0.3.1. Task Manager lists the process as "dropdl".
- [ ] Copy `dist/dropdl.exe` to an empty folder and run it: `bin/` and `config/` are created and all four indicators go from yellow (downloading) to green.
- [ ] With an existing BtbN ffmpeg (version `N-…`) in `bin/`, the app replaces ffmpeg and ffprobe with the gyan.dev build (Log: `ffmpeg: updating N-… → 9.x`).
- [ ] Replace `bin/yt-dlp.exe` with an older release and restart the app: it updates to the latest one.
- [ ] Run from a read-only folder: data falls back to the per-user folder (second Log line, after the version).
- [ ] Cancel stops the download (no leftover yt-dlp or ffmpeg process in Task Manager).
- [ ] Clicking a finished item reveals the file in Explorer.
- [ ] Music library names on NTFS: an album or track title with `: ? " / *` (e.g. "CMND/CTRL") or a trailing dot gets `_`, and a deep `Album Artist/Album (Year)/NN - Title.m4a` path inside a long output folder still downloads.
- [ ] A library track whose final file is open in another program (e.g. a player) fails with a clear message in the Log and leaves no `.dropdl-*` file.
- [ ] A fresh `dist/dropdl.exe` downloaded with a browser shows SmartScreen's "Windows protected your PC" and runs after "More info" → "Run anyway".

macOS:

- [ ] `scripts/bundle-macos.sh` passes the library check and signs the app.
- [ ] `dropdl.app` shows the dropdl icon in Finder and in the Dock while running (not the egui logo, and not inside a gray rounded square).
- [ ] Open `dist/dropdl.app`: tools go to `~/Library/Application Support/dropdl/bin` (second Log line, after the version), and nothing is written inside the bundle (`codesign --verify dist/dropdl.app` still passes).
- [ ] A copy of the zip downloaded with a browser opens after "Open Anyway" in System Settings > Privacy & Security.
- [ ] Cancel stops the download (`pgrep -fl yt-dlp` shows nothing).
- [ ] Clicking a finished item reveals the file in Finder.
- [ ] Connect browser → Chrome → Connect: macOS asks for the "Chrome Safe Storage" Keychain item once; with **Always Allow** it shows "Connected (N cookies found)" and the button "🍪 Chrome". **Deny** shows the Keychain message instead. With Premium in Chrome, a YouTube Music song downloads as format 141 (Log).
- [ ] With Chrome connected, a match link in the rebuild review opens in Chrome.
- [ ] Without Full Disk Access, Connect Firefox (and Chrome) shows the Full Disk Access message and **Open Privacy Settings** opens the pane; the Log shows "Operation not permitted". After adding `dropdl.app` and restarting, it connects.
- [ ] After rebuilding with `scripts/bundle-macos.sh`, the Full Disk Access message appears again (the permission is tied to the ad-hoc signature); re-adding the app fixes it.

Linux:

- [ ] `scripts/build-linux.sh` passes the library check; the CI-built `dropdl-linux-x64` runs on a distribution with glibc 2.35 (Ubuntu 22.04) after `chmod +x`.
- [ ] The window opens on Wayland and on X11 (e.g. `WAYLAND_DISPLAY= ./dropdl-linux-x64`), and Ctrl+V pastes in both.
- [ ] In a read-only folder, tools go to `~/.local/share/dropdl/bin` (second Log line).
- [ ] **Change…** opens the folder picker (XDG desktop portal).
- [ ] Cancel stops the download (`pgrep -fl yt-dlp` shows nothing), and clicking a finished item opens its folder.
- [ ] **⏵** plays a preview (PipeWire or PulseAudio), and a CJK title renders with Noto Sans CJK installed.
- [ ] Connect Firefox connects with Firefox from the distribution's package (Snap and Flatpak Firefox: note what happens).
