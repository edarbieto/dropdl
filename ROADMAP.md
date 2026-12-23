# Roadmap

## v0.1

- [x] Single-window egui UI, Ctrl+V to queue a link
- [x] Auto-detect and install yt-dlp, deno, ffmpeg, ffprobe
- [x] Auto mode: audio sites → MP3, everything else → MP4 (H.264/AAC)
- [x] YouTube Music songs, albums and playlists (folder per album, track numbers, square cover)
- [x] Manual Video/Audio override
- [x] Connect browser (cookies) with a connection test
- [x] Sequential queue with progress, cancel, reveal in Explorer
- [x] Persisted settings (output folder, mode, browser)

## v0.2: portable single executable

- [x] Single, portable `.exe`: static CRT, only Windows system DLLs (verified by `scripts/check-deps.ps1`)
- [x] Portable data: `bin/` and `config/` next to the exe, with a per-user fallback when the folder is read-only
- [x] Startup check of folders, tool contents and versions; auto-update of yt-dlp and deno
- [x] Smaller executable: glow renderer, `opt-level = "s"`, `panic = "abort"` (15.1 MB → 6.9 MB, see docs/release.md)
- [x] Optional UPX compression in `scripts/build-release.ps1 -Upx` (→ 2.7 MB)
- [x] Decided: ship variant G (glow, `opt-level = "s"`, `panic = "abort"`, accesskit kept, no UPX by default)
- [x] Test on a clean machine (Windows Sandbox / VM without the VC++ Redistributable or a GPU driver)

## v0.3: music library mode

Design and implementation plan: [docs/music-library.md](docs/music-library.md). Done in v0.3.0.

- [x] M4A/AAC output without re-encoding (default for all audio), MP3 as an option
- [x] Album metadata from YouTube Music's internal API: songs (not music videos), track artists, cover, artist discographies
- [x] MusicBrainz matching (disc numbers, original dates, IDs), falling back to YouTube Music data
- [x] Library layout: `Album Artist/Album (Year)/01 - Title.ext`, plus `cover.jpg` per album (songs and albums)
- [x] Complete tags written by dropdl (album artist, multi-value artists, track/disc numbers, date, MusicBrainz IDs)
- [x] Embedded square cover (~1200 px JPEG) and `cover.jpg`
- [x] Embedded lyrics: synced from LRCLIB, fallback to YouTube Music's plain lyrics
- [x] Whole artists: queue every album, single and EP as an album job
- [x] Playlists: songs in their album folders, items without an album (music videos) in a playlist folder
- [x] Skip tracks whose file already exists, checked before downloading

## v0.3.0 release: first public release (published 2026-10-26)

Published on [GitHub Releases](https://github.com/edarbieto/dropdl/releases/tag/v0.3.0). The open Windows items carry over to the next release.

Testing (the manual checklist and e2e tests are in [docs/testing.md](docs/testing.md)):

- [x] macOS (Apple Silicon): `cargo test`, all e2e tests, the basic manual checks with the bundled `dist/dropdl.app` (song download, skip, paste, reveal, `~` paths; the rest of the checklist skipped), and a quarantined copy of the zip (Gatekeeper "Open Anyway"). October 2026
- [x] Windows: the manual checklist with the v0.4.0 release exe (December 2026)
- [x] Windows: the e2e tests on a Windows machine, and a local `scripts/build-release.ps1` run (December 2026, v0.5.1: all e2e tests pass, the exe is 8.09 MB and imports only Windows DLLs)
- [x] Windows first run on a clean copy (December 2026, v0.4.0): SmartScreen's "Windows protected your PC" → "More info" → "Run anyway", the tools download
- [x] Measure the Windows release size again: 7.55 MB from the Release workflow (docs/release.md)

Release contents:

- [x] Third-party license notices: `THIRD-PARTY-LICENSES.txt` generated from `Cargo.lock` with `cargo-about`, next to `dropdl.exe` and inside `dropdl.app` (see docs/release.md, License notices)
- [x] App icon (Windows and macOS) and Windows version metadata (file version, product name): the CI-built exe has the icon and version resources (October 2026), and the taskbar icon shows on Windows (December 2026)
- [x] `CHANGELOG.md` with the v0.3.0 notes (they also become the GitHub release notes)
- [x] README for people who download it: a Download section that links to GitHub Releases, first-launch warnings (SmartScreen, Gatekeeper), and a Privacy note (no telemetry; connects only to the sites you paste, YouTube Music, MusicBrainz, LRCLIB and the tool download sites)
- [x] Screenshot for the README: `docs/screenshot.png` (an album and a video; paths in the home folder show as `~`, so no user name)

Publishing (steps in [docs/release.md](docs/release.md#publishing-a-release)):

- [x] CI: tests on every push and pull request, release builds from a tag (`.github/workflows/`)
- [x] Tag `v0.3.0` on `master`; the Release workflow creates the draft with `dropdl-windows-x64.exe`, `dropdl-macos-arm64.zip`, `THIRD-PARTY-LICENSES.txt` and `SHA256SUMS.txt`; review and publish it
- [x] Issue templates (bug report asking for the system and the Log, whose first line is the version), pull request template, CONTRIBUTING.md
- [x] Repository: description, topics, branch protection for `master` (pull requests with passing CI only)
- [ ] Social preview image (Settings > General > Social preview)

## v0.3.1: music search

Design: [docs/music-library.md](docs/music-library.md#search).

- [x] Search YouTube Music from the text box: Songs (first tab), Albums, Artists and Playlists
- [x] Result rows with a 56 px cover, title, subtitle and explicit badge; covers in memory only
- [x] Add to the queue as library audio, confirmation for artists, a progress line while results hide the queue
- [x] Load more, without repeated results
- [x] Open albums, artists and playlists down to single songs, with Back
- [x] Song counts on albums, and larger covers
- [x] 30-second previews of songs, and of an album's most played song
- [x] Update dropdl itself from a button, with the download page as the fallback
- [x] Manual search checks on macOS
- [x] The first real update on Windows: v0.3.1 updated itself to v0.4.0 (December 2026)
- [x] The first real update on macOS, from a quarantined copy (December 2026)
- [x] Windows: the search checks and the self-update (December 2026); the v0.4.0 release exe is 8.16 MB

## v0.4: macOS and Linux (v0.4.0 published 2026-12-12)

Published on [GitHub Releases](https://github.com/edarbieto/dropdl/releases/tag/v0.4.0). A `v0.4.0-rc.1` pre-release tried the Linux release build first: the binary from `ubuntu-22.04` needs glibc 2.35, links only glibc's libraries and passed its checksum and provenance checks.

Design: [docs/platforms.md](docs/platforms.md).

- [x] Per-platform tool downloads (OS + arch, executable bit), yt-dlp as a program folder on macOS, ffmpeg from martin-riedl.de
- [x] ffmpeg/ffprobe auto-update on all platforms (Windows moved from BtbN master builds to gyan.dev release builds)
- [x] Process-group kill, reveal in Finder, fallback fonts, ⌘V hint
- [x] Cookies from Firefox only (Chromium browsers can't be read reliably)
- [x] macOS `.app` (Apple Silicon, ad-hoc signed): `scripts/bundle-macos.sh`
- [x] Linux (x86_64): tool downloads (martin-riedl.de zips for ffmpeg, so no `.tar.xz`), yt-dlp as a program folder, previews through WAV, Noto CJK fonts, self-update; a single ELF binary built on `ubuntu-22.04` (no AppImage for now, see platforms.md)
- [x] Linux: `cargo test` and all e2e tests on x86_64 (Arch Linux, December 2026)
- [x] Linux: the manual checklist on X11 (December 2026): paste, folder picker, cancel, open folder, previews, CJK titles, read-only folder fallback, and Connect Firefox with the distribution's package (a YouTube Premium login gets the higher-quality formats)
- [ ] Linux: the CI-built binary on Ubuntu 22.04 (glibc 2.35), a Wayland session, Snap and Flatpak Firefox
- [ ] arm64 Linux test (the downloads are in place, no release build)
- [ ] Intel Mac test, or a universal binary
- [x] CI builds on GitHub Actions (release artifacts built from the tagged commit, with checksums and build provenance), Linux included

## v0.5: music library upkeep (v0.5.0 published 2026-12-14)

Published on [GitHub Releases](https://github.com/edarbieto/dropdl/releases/tag/v0.5.0). Agreed December 2026, one branch each. Design: [docs/music-library.md](docs/music-library.md#rebuild-from-a-folder).

- [x] **Synced lyrics** switch: off embeds plain lyrics, for players that show timestamps as text (iPods)
- [x] Tags: Artist as one string with MusicBrainz's join phrases ("Daft Punk feat. Pharrell Williams"; iPods read only the first of several values) plus the multi-value Artists tag; artist sort names; one genre (the release group's most voted, else the artist's; iPods take one genre); a dropdl tag with the YouTube Music id and the audio format (140/141), instead of a database file that goes stale when files move
- [x] Rebuild a library from a folder: scan recursively, match each song on YouTube Music, review, then queue; originals are never changed. Song granularity. Option to overwrite dropdl files in a lower format (140 → 141 after getting Premium). Decided: "Keep my audio, replace the tags" is the default (MP3/M4A only, found matches only), probable matches start unchecked, only dropdl files are ever replaced, no MP3 → M4A conversion (it loses quality), and a song exists in either format
- [x] **Refresh metadata** for files downloaded before a feature existed (e.g. lyrics), or when LRCLIB or MusicBrainz have more data later. Decided: new values win, values the lookup lacks are kept, albums are skipped while MusicBrainz fails, and files move when their path changes (unless the new path is taken)

## v0.5.1: Chrome on macOS (published 2026-12-15)

Published on [GitHub Releases](https://github.com/edarbieto/dropdl/releases/tag/v0.5.1). Decided December 2026: Chrome cookies one platform at a time, Firefox stays the default. Design: [docs/cookies.md](docs/cookies.md).

- [x] macOS: Chrome offered next to Firefox, key from the Keychain (tested: Premium login, format 141)

## v0.5.2: Windows and Linux checks

- [x] Windows: check whether yt-dlp can read Chrome's app-bound encrypted cookies now: no (December 2026, yt-dlp 2026.11.23: locked while Chrome runs, "Failed to decrypt with DPAPI" when closed), so Firefox only
- [ ] Linux: Chrome with GNOME Keyring or KWallet and without a keyring (window manager only), then offer it
- [x] Windows: the e2e tests and a local `build-release.ps1` run (December 2026)
- [ ] The open Linux checks above (CI binary on Ubuntu 22.04, Wayland, Snap and Flatpak Firefox)
- [ ] Other Chromium browsers (Edge, Brave, Vivaldi): only once tested

## v0.6: history and library care (released in v0.7.0, 2026-12-21)

Agreed December 2026, one branch each, in this order. Released together with v0.7 as [v0.7.0](https://github.com/edarbieto/dropdl/releases/tag/v0.7.0).

- [x] Clearer error messages for common failures (login required, private, geo-blocked, rate-limited, unavailable, unsupported, network), with a button to connect Firefox; albums and playlists show the last track's error
- [x] "Retry" button on failed and cancelled items
- [x] Download history: the list survives a restart (`config/history.json`, last 500 entries, Clear list); queued jobs are restored and start again
- [x] Choose the music library folder (default stays `Music/dropdl`; changing it doesn't move files)
- [x] Refresh metadata checks first: read the library's tags offline, show what's missing (title, artist, album artist, album, track number, year, genre, cover, lyrics), then **Refresh incomplete** (default) or **Refresh all**. Every check starts from scratch, so songs a refresh couldn't complete are offered again

## v0.7: see what's missing in the tags, fill it in, and more tags (v0.7.0, 2026-12-21)

Agreed December 2026, one branch each, in this order. Released as [v0.7.0](https://github.com/edarbieto/dropdl/releases/tag/v0.7.0), with v0.6.

- [x] The check lists the incomplete songs by album, a count filters the list, and after a refresh the library is checked again with the reason each song is still incomplete
- [x] Paste a link for an album the search misses: a YouTube Music album or song (older files whose YouTube Music version has another length), or a MusicBrainz release or release group (another edition)
- [x] More tags: up to three genres (the main one first), release type (album, single, EP, compilation, live), explicit, original and release date apart, label and catalog number; existing files get them with Refresh all. Spike: the M4As have gapless information in an edit list (no `iTunSMPB`, unchecked on an iPod) and the covers are baseline JPEGs
- [x] ReplayGain: track and album gain and peak measured with ffmpeg (EBU R128, ReplayGain 2.0), without changing the audio; downloads and every refresh add it, and the check counts songs without it (and without a release type); Refresh incomplete doesn't look up songs that lack only ReplayGain

Decided December 2026: no tag editor for now. Pasted links fixed every album the search missed; the idea stays in Next.

## v0.7.1: fewer "MusicBrainz was busy", better matching (2026-12-23)

Released as [v0.7.1](https://github.com/edarbieto/dropdl/releases/tag/v0.7.1). Spike and results in [docs/music-library.md](docs/music-library.md#spike-results).

- [x] Keep trying for up to 90 s while MusicBrainz is busy (its global limit refuses most requests at busy times), at the pace Retry-After asks; Cancel stops the wait
- [x] Refresh looks up the release ID already in the tags instead of searching; a busy MusicBrainz with a pasted link keeps the songs as busy
- [x] The Log says how many tries MusicBrainz took and when the release came from the tags
- [x] Audit the matches of a real library (right edition, titles, lengths): 7 of 74 albums had no match
- [x] Match more albums: similar titles, one length off in albums of five or more, searches without symbol-only words, with " - " subtitles and by release group (aliases); every release of a group compared, and editions ranked Official, complete lengths, digital/CD/other, closest
- [x] An opened album shows its other versions (YouTube Music's "Other versions" shelf)

## Next

- [ ] Edit missing tags by hand from the check panel (album artist, album, year, genre, cover; title, artist, track number, lyrics), with hand-edited values kept by a later refresh
- [ ] Show the total size and speed of the current download
- [ ] Better names for YouTube Music items without an album (playlist videos, loose songs): uploads repeat the uploader (`Sean Williams - Sean Williams - Where You Left Me (Official Studio Music Video).m4a`); computing the name in dropdl would allow dropping the uploader and "(Official … Video)" suffixes

## Later / maybe

- [ ] Accept links dropped as `.url` files, and text drag-and-drop if winit adds support
- [ ] Zoom passcode-protected recordings (passcode prompt)
- [ ] Cookies from an exported `cookies.txt` file (fallback when browser reading fails)
- [ ] Parallel downloads (configurable, default 1)

## Non-goals

- Format pickers, resolution menus or advanced yt-dlp options. The point is one good default (the only exception is a small audio choice: M4A / MP3).
