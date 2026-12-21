# Architecture

dropdl is a single binary. `paths.rs` resolves the data folders (`bin/`, `config/`) before the window opens. `main.rs`, `tools.rs` and `job.rs` are shown below. `library.rs` runs music library downloads (YouTube Music songs, albums, artists and playlists): `music.rs`, `ytm.rs` and `musicbrainz.rs` look up the album, `job.rs` downloads each track, `lyrics.rs` finds lyrics, and `tags.rs` writes the tags. `search.rs` holds search results, opened pages and covers, using `ytm.rs`, `preview.rs` plays song previews, and `rebuild.rs` scans a folder and matches its files for a library rebuild, which `library.rs` then adds (see music-library.md). `update.rs` replaces dropdl with a newer release (see release.md). `history.rs` keeps the download list between runs. `replaygain.rs` measures loudness with ffmpeg for the ReplayGain tags, which `library.rs` adds after an album's downloads and at the end of a refresh. `check.rs` reads the library's tags for the check before a metadata refresh, groups the incomplete songs by folder and says why a refresh left them incomplete.

```
┌──────────── main.rs (UI thread) ─────────────┐
│ App state: settings, tool states, jobs, log  │
│ ui(): drain channel → schedule → draw        │
└───────▲───────────────────────────┬──────────┘
        │ Msg (mpsc) + request_repaint│ std::thread::spawn
┌───────┴─────────┐        ┌────────▼─────────┐
│ tools.rs        │        │ job.rs           │
│ ensure_all()    │        │ build_args()     │
│ local()/latest  │        │ run() → yt-dlp   │
│ download/unzip  │        │ parse_line()     │
└─────────────────┘        └──────────────────┘
```

## Flow

1. **Startup:** `main` resolves the data folders (`paths::resolve`). `App::new` loads persisted `Settings` from `config/app.ron` and the download list from `config/history.json` (`history::load`), adds fallback fonts, and spawns `tools::ensure_all` on a thread. Each tool reports `Checking → Ready | Downloading(p) → Ready | Failed`, and log lines (updates, failures) arrive as `Msg::Log`.
2. **Queue:** a link enters through Ctrl+V / ⌘V (`egui::Event::Paste` when no text box has focus), or through the text box + Enter/Download. `enqueue` adds a `Job` in `Queued` state. The list is shown newest first. Other text in the box starts a search (`start_search`), whose results replace the list until closed; `add_hit` queues a result as library audio.
3. **Schedule:** on every frame, if nothing is running and all tools are ready, the oldest queued job starts on a thread. It calls `library::run` for YouTube Music songs and albums in audio mode (`library::handles`), which looks up the album and calls `job::run` once per track, and `job::run` otherwise.
4. **Run:** `job::run` spawns yt-dlp with piped stdout/stderr. Stdout lines are parsed into `Event`s (`Progress`, `Processing`, `Done`, `Log`) and sent to the UI. Stderr is collected; the last `ERROR:` line becomes the failure message, shortened by `job::explain` for common causes (login, private, geo-blocked, rate-limited, unavailable, unsupported link, network). yt-dlp's own line stays in the Log. Albums and playlists count failed tracks and end with the last track's error (`library::Failures`).
5. **Finish:** `Msg::JobEnd` sets the status to `Done`, `Failed`, or `Cancelled`. **Retry** on a failed or cancelled row resets it to `Queued` (`Job::retry`); albums then skip the tracks they already have. A login error without a connected browser shows the Connect button below the row (`job::needs_login`).

Cancel sets the job's shared `cancel` flag and kills the running yt-dlp; `library::run` checks the flag between tracks.

## Messages

| Msg | Sent by | Effect |
|---|---|---|
| `Tool(tool, state)` | tools thread | updates the indicator, logs version/path |
| `Job(id, event)` | job thread | progress / title / produced files / log; `Event::Collection` names an album or playlist job (track titles then come with `Progress`), `Event::Skipped` adds a file that already existed, `Event::Enqueue` (artist jobs) queues release jobs with the same mode and audio format |
| `JobEnd(id, result)` | job thread | final status |
| `Cookies(browser, result)` | cookie test thread | connects the browser if cookies were read |
| `Log(line)` | tools thread | appends to the Log (update notices, download failures) |
| `ToolsChecked` | tools thread | re-enables **Check updates** |
| `Update(event)` | update threads | shows **⬆ Update to …** and its progress; on success closes the app, which starts the new build from `on_exit`, after eframe has saved the settings; on failure opens the release page |
| `Search(id, event)` | search threads | adds a page of results, an opened page or a cover to the open search; other ids are dropped |
| `Preview(id, event)` | preview thread | marks the preview as playing or ended; other ids are dropped |
| `Check(id, event)` | library check thread | updates the check's progress, then shows its report; other ids are dropped |

## Persistence

eframe's `persistence` feature stores `Settings` (output dir, mode, audio format, browser, music library folder) in `config/app.ron` (`NativeOptions::persistence_path`). `Settings::repair` fixes loaded values: if the saved output folder doesn't exist, e.g. when running from a USB drive on another PC, the default Downloads folder is used, a missing music library folder goes back to `Music/dropdl`, and a browser this platform doesn't offer (`job::browsers`: Chromium browsers in older versions, Chrome from a portable copy made on a Mac) is disconnected.

The download list is saved in `config/history.json` (`history::save`, through a temp file and a rename) on the next frame after it changes (a job added, ended, retried or removed, **Clear list**) and on exit. It keeps the newest 500 jobs (`history::MAX`) with their link, mode, audio format, end state, names, first file and counts. Jobs that were queued or running are saved as queued, so they start again on the next run; a rebuild keeps its file list until it is done, so **Retry** works after a restart. An unreadable file starts an empty list.

## Processes

All child processes use `tools::command`, which sets `CREATE_NO_WINDOW` on Windows. Windows release builds use `windows_subsystem = "windows"`, so no console window appears.

yt-dlp is a launcher that starts the real Python process, and it starts ffmpeg too, so Cancel (`job::kill`) ends the whole tree: `taskkill /T /F` on Windows; on macOS/Linux yt-dlp runs in its own process group, which is killed with `kill -KILL -<pgid>`. Platform differences are listed in platforms.md.
