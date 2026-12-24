# CLAUDE.md

Guidance for AI coding agents working on this repository.

## Project

dropdl is a minimal egui desktop app (Windows, macOS and Linux) that downloads media from a pasted link using yt-dlp. It auto-installs and updates its external tools (yt-dlp, deno, ffmpeg, ffprobe). See README.md for features and docs/ for details.

## Principles

- **Keep it simple and minimal.** One window, few controls, few dependencies. Before adding a setting, ask whether a good default would do.
- **UI text is in English.**
- **Compatibility first:** video → MP4 (H.264 + AAC), audio → M4A (AAC copied without re-encoding) or MP3. Rules live in `src/job.rs` and are documented in `docs/download-rules.md`. Keep the two in sync.
- **Never put personal or machine-specific information** (user names, absolute home paths, emails, installed apps) in code, docs or test fixtures. Use placeholders such as `%LOCALAPPDATA%`.
- **Git:** commit only when the user asks. Never push or rewrite history without explicit permission. Work happens on branches merged into `master` through pull requests that only the maintainer merges (CONTRIBUTING.md).
- **Distribution goal:** a single, portable `.exe` that is as small as possible, a small `dropdl.app` on macOS, and a single ELF binary on Linux (no AppImage: decided December 2026, see `docs/platforms.md`). Avoid dependencies that need DLLs, installers or platform-specific system libraries (e.g. prefer rustls over OpenSSL). Check the size impact and license of new dependencies, and regenerate `THIRD-PARTY-LICENSES.txt` (`docs/release.md`).

## Workflow

- **Plan, then execute.** For anything beyond a small fix, first write a short plan (files to change, tests, docs, open decisions) and wait for the user's go-ahead. Then implement it, run the tests, and update the docs in the same change.
- **Spike before designing on assumptions.** When behavior of an external service or tool is unknown, check it with a quick experiment and record the result (e.g. `docs/music-library.md`, Spike results).
- **Ask only when something is unclear** or is a genuine decision (trade-offs, scope, naming the user cares about). Otherwise pick the sensible default, say so, and proceed. Offer a recommended option when asking.
- **Current work:** v0.7.1 (fewer "MusicBrainz was busy": patient retries and the release ID from the tags; better MusicBrainz matching after an audit of a real library; an album's other versions) is the latest release, after v0.7.0 (ROADMAP v0.6 and v0.7: clearer errors and Retry, download history, a music library folder setting, the library check with what is missing and why, pasted YouTube Music or MusicBrainz links, more tags, ReplayGain). Next: ROADMAP's Next section, agreed with the user first. v0.5.2 (the Linux checks, including Chrome there) waits for a Linux machine. Every change goes through a branch and a pull request; releases are built by `.github/workflows/release.yml` from a tag (`docs/release.md`). The music library design and spike results stay in `docs/music-library.md`.

## Layout

```
src/main.rs    UI (eframe/egui), app state, message handling, job scheduling
src/job.rs     URL classification, yt-dlp argument building, process run + output parsing, cookie test
src/tools.rs   tool sources per platform, validation, download and update (into the bin dir)
src/paths.rs   data folders: bin/ and config/ next to the exe (fallback: per-user data dir; always inside a macOS .app)
src/library.rs music library downloads: Album Artist/Album (Year)/NN - Title.ext, skip existing, per-track download + tagging, rebuild, metadata refresh
src/music.rs   music library metadata: Album/Track, link classification, YouTube Music + MusicBrainz lookup
src/ytm.rs     YouTube Music innertube client and page parsers, including search
src/rebuild.rs library rebuild: folder scan, matching each file on YouTube Music, review state
src/search.rs  music search: results per tab, opened pages, covers, the result row
src/preview.rs song previews: Apple's clip or 30 s through yt-dlp, played with the system's player
src/check.rs   library check before a metadata refresh: missing tags per file (offline), grouped by album, why a refresh left them; from scratch on every check
src/history.rs the download list between runs: config/history.json, newest 500, queued and running jobs restored as queued
src/update.rs  updates dropdl itself from its GitHub releases: checksum, swap next to the running app, restart
src/musicbrainz.rs  MusicBrainz search, release matching, apply to Album
src/tags.rs    writes music tags, cover and lyrics into M4A/MP3 files (lofty), cover.jpg, ReplayGain tags
src/replaygain.rs  loudness measured with ffmpeg's ebur128 filter, album loudness from its songs, gain and peak tag values
src/lyrics.rs  lyrics lookup: LRCLIB (exact, then search filtered by length), then YouTube Music
tests/fixtures/     recorded, pruned API responses for offline tests (never from a logged-in session; lyrics replaced by placeholder lines); audio/: silent M4A and MP3 for tag tests
scripts/       build-release.ps1 (dist/dropdl.exe, optional UPX), check-deps.ps1 (PE import check), bundle-macos.sh (dist/dropdl.app + zip), build-linux.sh (dist/dropdl-linux-x64, NEEDED check), icons.sh (assets/ icons from the SVGs)
assets/        app icon: SVG sources and the generated .ico, .icns and PNG (checked in)
build.rs       Windows only: embeds the exe icon and version metadata (winresource)
.github/       CI (tests on push/PR) and Release (draft release from a v* tag) workflows, issue and PR templates
docs/          architecture, download rules, tooling, cookies, testing, release, platforms, plans (music-library)
ROADMAP.md     planned work
```

## Commands

```sh
cargo build                     # debug build (shows a console window)
cargo build --release           # release build (no console: windows_subsystem)
scripts/build-release.ps1 [-Upx]   # Windows: portable release in dist/, fails on non-system DLL imports
scripts/bundle-macos.sh            # macOS: dist/dropdl.app (ad-hoc signed) + zip, fails on non-system libraries
scripts/build-linux.sh             # Linux: dist/dropdl-linux-x64, fails on libraries beyond glibc
cargo test                      # offline unit tests
cargo test -- --ignored --nocapture   # e2e: installs tools + real downloads (network)
```

The e2e tests (`install_and_download`, `cancel`, `library::e2e::song`, `library::e2e::search_result`, `library::e2e::artist`, `library::e2e::playlist`, `library::e2e::rebuild`, `library::e2e::refresh`, `library::e2e::refresh_folder`) honor `DROPDL_TEST_URLS` (space-separated), `DROPDL_TEST_OUT` and `DROPDL_HOME` (data folder; set it to reuse an existing `bin/` instead of downloading ~400 MB of tools again). Don't run it against the user's real Downloads folder.

## Conventions

- Background work runs on `std::thread`s and reports to the UI via an `mpsc` channel of `Msg`, followed by `ctx.request_repaint()`. No async runtime.
- Spawn child processes with `tools::command()`, which sets `CREATE_NO_WINDOW` on Windows.
- yt-dlp output is machine-parsed through custom `--progress-template` / `--print` prefixes (`[dl]`, `[pp]`, `[done]`). If you change the templates, update `parse_line` and its tests.
- Cancel kills the whole process tree, because yt-dlp is a launcher that spawns a child process (and ffmpeg): `taskkill /T /F` on Windows; on Unix yt-dlp runs in its own process group, killed with `kill -KILL -<pgid>`.
- Platform-specific code uses `cfg!`/`#[cfg]` inline (`tools::sources`, `kill`, `reveal`, fonts); differences are listed in `docs/platforms.md`. Build and test only for the host target (macOS on a Mac, Windows on Windows, Linux on Linux); the other platforms' code is checked when work continues on that machine.
- eframe 0.36 API: implement `App::ui(&mut self, ui, frame)` (not `update`). eframe uses the **glow** renderer (default features are off); don't re-enable wgpu without measuring.
- Release profile uses `panic = "abort"`: don't rely on catching panics in threads; return `Result`s.
- On Windows a running `.exe` can't be replaced: tool updates only run when no download is active (on every platform), and failed updates keep the old copy.
- Match the existing style: short doc comments on non-obvious items, no comment noise.

## Gotchas

- MusicBrainz's 503s at busy times come from its **global** limit (`x-ratelimit-zone: global`, or `search` with `search-shed`), shared by all its users, not from dropdl's rate: in December 2026 80% of searches and 37% of lookups were refused, each with `Retry-After: 1`. `musicbrainz::get` keeps retrying for up to 90 s at one request per second, and a refresh looks up the release ID already in the tags instead of searching (`musicbrainz::known`).
- MusicBrainz matching browses whole release groups (`musicbrainz::group`): with `inc=recordings` a page stops near 500 tracks (25–30 releases of an album), not at `limit=100`, so page by the count received. Edition order is format first and closest lengths within a format: closest first picked CDs and vinyls over digital releases (December 2026, docs/music-library.md).
- YouTube needs a JS runtime (deno), passed via `--js-runtimes deno:<path>`.
- `--no-playlist` is always passed. It only affects links that point to both a video and a playlist. Pure playlist/album links still download fully.
- Cookies come from Firefox, plus Chrome on macOS only (`job::browsers`): Chrome can't be read on Windows (app-bound encryption), and Linux is untested. On macOS yt-dlp reads Chrome's key from the Keychain through `security`, which asks once (Always Allow); a denied key shows as "no key found" (`job::cookie_count`). `yt-dlp --cookies-from-browser firefox --list-impersonate-targets` loads cookies without network access; `test_cookies` uses this.
- macOS 27 blocks other apps from browser data folders ("Operation not permitted"; yt-dlp says "could not find firefox cookies database"). Only Full Disk Access lifts it, and apps can't request it with a prompt: `job::blocked` detects it and the UI links to the settings pane. The permission is tied to the code signature, so every ad-hoc build loses it (confirmed).
- egui's default font lacks CJK glyphs, so `add_fallback_fonts` loads system fonts (Windows `Fonts`, macOS `/System/Library/Fonts`).
- On macOS and Linux yt-dlp is the program-folder build (`bin/yt-dlp/yt-dlp_macos`, `yt-dlp_linux`, `yt-dlp_linux_aarch64`): the single-file build unpacks itself on every run (~10 s startup on macOS, ~0.7 s instead of ~0.3 s on Linux).
- Linux release builds run on the oldest Ubuntu runner (`ubuntu-22.04`): the binary needs the build machine's glibc or newer. A local build on a rolling distribution only runs on equally new systems.
- Latest tool versions are read from redirects, not the GitHub API (`tools::version_in`). martin-riedl.de answers `HEAD` with 404: use `GET` without following redirects.
- Without a login, YouTube Music album pages often list music videos instead of the songs. `ytm.rs` takes each song's id from the track menu's "View song credits" entry (`MPTC` + id).
- Innertube continuations need the `visitorData` of the first response. Keep it in memory only, and never record it in fixtures.
- Search pages repeat results, and the ranking changes between identical searches: keep results unique by link (`Search::add_page`), and don't assume a live order in tests.
- YouTube Music has no preview link, and `yt-dlp -g` URLs answered 403 to curl and ffmpeg (cause unknown): previews are Apple's clips, or `yt-dlp -o - | ffmpeg`. Compare artist and length as well as title, or covers play instead.
- The self-update reads the release file names (`update::asset`, `SHA256SUMS.txt`): renaming them in `release.yml` strands older copies. Start the new build from `on_exit`, after eframe saves the settings.
- `master`'s branch protection requires the CI checks by job name (`test (windows-latest)`, `test (macos-15)`, `test (ubuntu-22.04)`). Renaming a job or changing a runner in `ci.yml` blocks every pull request until the required checks are updated in the repository settings (happened when GitHub retired `macos-14`).
- lofty 0.25's generic `Tag` can't hold custom keys: `DROPDL_ID`/`DROPDL_FORMAT`/`DROPDL_LYRICS` go into the format's own tag (`Id3v2Tag`, `Ilst`) in `tags::write`. Their names are read back by later versions, so don't rename them.
- A library rebuild never modifies the user's files. It only replaces dropdl's own files (`DROPDL_ID`), and only with format 141 audio (`library::better`). It never converts MP3 to M4A (lossy transcode). A library song exists in either format (`library::existing`), so kept MP3s aren't downloaded again as M4A. The rebuild review is saved in dropdl's `config/` (`rebuild-<hash>.json`, after every change, with the search's match and the user's pick and pasted link), never in the scanned folder. Decided December 2026, see ROADMAP.
- Refresh metadata never loses data: new values win, values the lookup lacks are kept (`library::keep_old`), albums are skipped while MusicBrainz fails (`music::album_checked`), and files move when their path changes unless the new path is taken. Decided December 2026, see ROADMAP.
- ReplayGain is measured once per song (`library::replay_gain`): the audio never changes, so `tags::write` carries the gain tags over and a refresh only measures songs without them. Album gain comes from the songs' loudness weighted by length, not a second decode of the album.
- lofty 0.25.4 panics when an MP4 write fails halfway (fatal with `panic = "abort"`), and `TagType::remove_from_path` always fails (opens read-only). `tags::write` tags an in-memory copy and replaces the file via a temp file and a rename; keep it that way.
