#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod check;
mod history;
mod job;
mod library;
mod lyrics;
mod music;
mod musicbrainz;
mod paths;
mod preview;
mod rebuild;
mod replaygain;
mod search;
mod tags;
mod tools;
mod update;
mod ytm;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui;
use serde::{Deserialize, Serialize};

use job::{AudioFormat, Browser, Event, Mode, Request};
use search::{Click, Loaded, Play, Search, State};
use tools::{Tool, ToolState};
use ytm::{Hit, Kind};

const LOG_LIMIT: usize = 2000;
/// Lines of a refresh's own log, for its details.
const JOB_LOG_LIMIT: usize = 20_000;
/// Side of the enlarged cover.
const ZOOM_SIDE: f32 = 360.0;
const PASTE_KEY: &str = if cfg!(target_os = "macos") { "⌘V" } else { "Ctrl+V" };

fn main() -> eframe::Result {
    let dirs = paths::resolve();
    let options = eframe::NativeOptions {
        persistence_path: Some(dirs.config.join("app.ron")),
        viewport: egui::ViewportBuilder::default()
            .with_title("dropdl")
            .with_inner_size([560.0, 420.0])
            .with_min_inner_size([420.0, 300.0])
            .with_icon(app_icon()),
        ..Default::default()
    };
    eframe::run_native("dropdl", options, Box::new(|cc| Ok(Box::new(App::new(cc, dirs)))))
}

/// Window and taskbar icon. On macOS the empty icon keeps the bundle's `icon.icns`
/// (eframe would otherwise set its own at runtime).
fn app_icon() -> egui::IconData {
    #[cfg(target_os = "macos")]
    return egui::IconData::default();
    #[cfg(not(target_os = "macos"))]
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png"))
        .expect("embedded icon is a valid PNG")
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    out_dir: PathBuf,
    mode: Mode,
    audio_format: AudioFormat,
    /// Lyrics with timestamps; some players (iPods) show them as text.
    synced_lyrics: bool,
    /// yt-dlp browser name to read cookies from, if connected.
    browser: Option<String>,
    /// Music library folder picked by the user; `None` is `library::root`.
    library_dir: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            out_dir: dirs::download_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from(".")),
            mode: Mode::Auto,
            audio_format: AudioFormat::M4a,
            synced_lyrics: true,
            browser: None,
            library_dir: None,
        }
    }
}

impl Settings {
    /// Where YouTube Music audio goes.
    fn library(&self) -> PathBuf {
        self.library_dir.clone().unwrap_or_else(|| library::root(&self.out_dir))
    }

    /// Fixes values saved by older versions or on another computer.
    fn repair(mut self) -> Self {
        // The saved folder may not exist when the app is run from a USB drive on another PC.
        if !self.out_dir.is_dir() {
            self.out_dir = Settings::default().out_dir;
        }
        // A library on a drive that isn't connected goes back to the default.
        if self.library_dir.as_ref().is_some_and(|d| !d.is_dir()) {
            self.library_dir = None;
        }
        // Older versions offered more browsers, and a portable copy may come from another platform.
        if self.browser.as_deref().is_some_and(|b| job::browser(b).is_none()) {
            self.browser = None;
        }
        self
    }
}

enum Msg {
    Tool(Tool, ToolState),
    Job(usize, Event),
    JobEnd(usize, Result<(), String>),
    Cookies(String, Result<usize, String>),
    Log(String),
    ToolsChecked,
    Search(u64, search::Event),
    Preview(u64, preview::Event),
    Update(update::Event),
    Rebuild(u64, rebuild::Event),
    Check(u64, check::Event),
}

/// The library check before a metadata refresh.
enum LibraryCheck {
    /// `outcomes` come from the refresh that started this check.
    Reading { id: u64, cancel: Arc<AtomicBool>, done: usize, total: usize, outcomes: HashMap<PathBuf, check::Outcome> },
    /// `filter` shows only the songs that lack one field; `links` are the
    /// links typed or pasted per folder, `open` the folders shown open.
    Ready { report: check::Report, filter: Option<tags::Field>, links: HashMap<PathBuf, String>, open: Vec<PathBuf> },
}

/// dropdl's own update, once a newer release exists.
enum AppUpdate {
    Available(String),
    Installing(String, f32),
}

/// What a click on the results asks for.
enum Action {
    Add(Hit),
    Ask(String),
    Dismiss,
    Load,
    Open(Hit),
    Retry(Hit),
    Zoom(String),
    Play(Hit),
    Stop,
}

enum Status {
    Queued,
    Running,
    Processing(String),
    Done,
    Failed(String),
    Cancelled,
}

struct Job {
    id: usize,
    url: String,
    mode: Mode,
    audio_format: AudioFormat,
    status: Status,
    title: String,
    /// Shown instead of the link until the job has a title: the search result's name.
    label: String,
    frac: Option<f32>,
    item: Option<(u32, u32)>,
    /// The first file, for Show in folder.
    file: Option<PathBuf>,
    /// Files downloaded or skipped.
    count: usize,
    /// Album or playlist name; `title` is then the current track.
    collection: String,
    /// Files in `count` that already existed.
    skipped: usize,
    /// Release jobs an artist job added.
    queued: usize,
    /// A library rebuild's files, instead of a link.
    rebuild: Option<Arc<Vec<library::RebuildItem>>>,
    /// A metadata refresh of the library, instead of a link.
    refresh: bool,
    /// The files a refresh is limited to; `None` refreshes every file.
    refresh_paths: Option<Arc<Vec<PathBuf>>>,
    /// A link pasted in the library check for those files (`library::pasted`).
    refresh_link: Option<String>,
    /// What a refresh did with each file, for the check that follows it and
    /// its details; `log` is its lines of the Log. Both until dropdl closes.
    outcomes: HashMap<PathBuf, check::Outcome>,
    log: Vec<String>,
    /// How many files of a finished refresh had each outcome (kept in the list).
    tally: Vec<(check::Outcome, usize)>,
    pid: Arc<Mutex<Option<u32>>>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    fn new(id: usize, url: String, mode: Mode, audio_format: AudioFormat) -> Self {
        Job {
            id,
            url,
            mode,
            audio_format,
            status: Status::Queued,
            title: String::new(),
            label: String::new(),
            frac: None,
            item: None,
            file: None,
            count: 0,
            collection: String::new(),
            skipped: 0,
            queued: 0,
            rebuild: None,
            refresh: false,
            refresh_paths: None,
            refresh_link: None,
            outcomes: HashMap::new(),
            log: Vec::new(),
            tally: Vec::new(),
            pid: Arc::default(),
            cancel: Arc::default(),
        }
    }

    /// A job from the saved list; one that was running starts again.
    fn restore(id: usize, e: history::Entry) -> Self {
        let status = match e.state {
            history::State::Queued => Status::Queued,
            history::State::Done => Status::Done,
            history::State::Failed(error) => Status::Failed(error),
            history::State::Cancelled => Status::Cancelled,
        };
        Job {
            status,
            title: e.title,
            label: e.label,
            file: e.file,
            count: e.count,
            collection: e.collection,
            skipped: e.skipped,
            queued: e.queued,
            rebuild: e.rebuild,
            refresh: e.refresh,
            refresh_paths: e.refresh_paths,
            refresh_link: e.refresh_link,
            tally: e.refresh_tally,
            ..Job::new(id, e.url, e.mode, e.audio_format)
        }
    }

    fn entry(&self) -> history::Entry {
        let state = match &self.status {
            Status::Queued | Status::Running | Status::Processing(_) => history::State::Queued,
            Status::Done => history::State::Done,
            Status::Failed(e) => history::State::Failed(e.clone()),
            Status::Cancelled => history::State::Cancelled,
        };
        history::Entry {
            url: self.url.clone(),
            mode: self.mode,
            audio_format: self.audio_format,
            state,
            title: self.title.clone(),
            label: self.label.clone(),
            collection: self.collection.clone(),
            file: self.file.clone(),
            count: self.count,
            skipped: self.skipped,
            queued: self.queued,
            rebuild: self.rebuild.clone(),
            refresh: self.refresh,
            refresh_paths: self.refresh_paths.clone(),
            refresh_link: self.refresh_link.clone(),
            refresh_tally: self.tally.clone(),
        }
    }

    fn add_file(&mut self, path: PathBuf) {
        self.file.get_or_insert(path);
        self.count += 1;
    }

    fn finished(&self) -> bool {
        matches!(self.status, Status::Done | Status::Failed(_) | Status::Cancelled)
    }

    /// What the row shows while it runs: the link, the title, or
    /// "Album · Track" for albums and playlists.
    fn name(&self) -> String {
        match (self.collection.is_empty(), self.title.is_empty()) {
            (true, true) if self.label.is_empty() => self.url.clone(),
            (true, true) => self.label.clone(),
            (true, false) => self.title.clone(),
            (false, true) => self.collection.clone(),
            (false, false) => format!("{} · {}", self.collection, self.title),
        }
    }

    /// Queues a failed or cancelled job again. Albums skip the tracks that
    /// were downloaded before.
    fn retry(&mut self) {
        self.status = Status::Queued;
        self.frac = None;
        self.item = None;
        self.file = None;
        self.count = 0;
        self.skipped = 0;
        self.queued = 0;
        self.outcomes.clear();
        self.log.clear();
        self.tally.clear();
        self.cancel = Arc::default();
    }

    fn done_label(&self) -> String {
        let (n, k) = (self.count, self.skipped);
        // A refresh says what it did with every file, never just "skipped".
        if self.refresh && !self.tally.is_empty() {
            return format!("✔ {} — {}", self.collection, check::tally_line(&self.tally));
        }
        if self.queued > 0 {
            return format!("✔ {} — {} releases queued", self.title, self.queued);
        }
        if self.collection.is_empty() {
            return match (n, k) {
                (_, 1..) => format!("✔ {} (already downloaded)", self.name()),
                (0 | 1, _) => format!("✔ {}", self.name()),
                _ => format!("✔ {} ({n} files)", self.name()),
            };
        }
        let tracks = if n == 1 { "1 track".to_string() } else { format!("{n} tracks") };
        match k {
            0 => format!("✔ {} — {tracks}", self.collection),
            _ if k == n => format!("✔ {} — {tracks} (all skipped)", self.collection),
            _ => format!("✔ {} — {tracks} ({k} skipped)", self.collection),
        }
    }
}

enum CookieCheck {
    Idle,
    Testing,
    Result(Result<usize, String>),
}

struct App {
    settings: Settings,
    input: String,
    tools: Vec<(Tool, ToolState)>,
    jobs: Vec<Job>,
    next_id: usize,
    log: Vec<String>,
    show_log: bool,
    show_browser: bool,
    /// The browser picked in the Connect panel.
    pick: Browser,
    cookie_check: CookieCheck,
    dirs: paths::AppDirs,
    checking: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// Open results; they replace the queue until closed.
    search: Option<Search>,
    last_search: u64,
    /// Id of the open search, so background work for an older one stops.
    live_search: Arc<AtomicU64>,
    ytm: Arc<Mutex<ytm::Client>>,
    preview: Option<preview::Preview>,
    last_preview: u64,
    /// Songs that couldn't play, and why.
    no_preview: HashMap<String, String>,
    update: Option<AppUpdate>,
    /// The new build, started once this app has saved and closed.
    relaunch: Option<PathBuf>,
    /// A release page to show, when an update couldn't install itself.
    release_page: Option<String>,
    /// An open library rebuild review; it replaces the queue until closed.
    rebuild: Option<rebuild::Review>,
    last_rebuild: u64,
    /// The list changed since `config/history.json` was written.
    history_dirty: bool,
    check: Option<LibraryCheck>,
    last_check: u64,
    /// A refresh ended: check the library again once no refresh is left, with what the refreshes did.
    recheck: Option<HashMap<PathBuf, check::Outcome>>,
    /// The refresh job whose details are open.
    details: Option<usize>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, dirs: paths::AppDirs) -> Self {
        let settings = cc
            .storage
            .and_then(|s| eframe::get_value::<Settings>(s, eframe::APP_KEY))
            .unwrap_or_default()
            .repair();
        add_fallback_fonts(&cc.egui_ctx);
        let (tx, rx) = channel();
        let mut app = Self {
            settings,
            input: String::new(),
            tools: Tool::ALL.iter().map(|&t| (t, ToolState::Checking)).collect(),
            jobs: Vec::new(),
            next_id: 0,
            log: Vec::new(),
            show_log: false,
            show_browser: false,
            pick: job::browsers()[0],
            cookie_check: CookieCheck::Idle,
            dirs,
            checking: false,
            tx,
            rx,
            search: None,
            last_search: 0,
            live_search: Arc::default(),
            ytm: Arc::new(Mutex::new(ytm::Client::new())),
            preview: None,
            last_preview: 0,
            no_preview: HashMap::new(),
            update: None,
            relaunch: None,
            release_page: None,
            rebuild: None,
            last_rebuild: 0,
            history_dirty: false,
            check: None,
            last_check: 0,
            recheck: None,
            details: None,
        };
        let saved = history::load(&app.dirs.config);
        app.next_id = saved.len();
        app.jobs = saved.into_iter().enumerate().map(|(id, e)| Job::restore(id, e)).collect();
        preview::clear();
        update::clear();
        app.log(format!("dropdl {} ({} {})", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH));
        let kind = if app.dirs.portable { "portable" } else { "per-user" };
        let base = app.dirs.bin.parent().unwrap_or(&app.dirs.bin).display().to_string();
        app.log(format!("data folder ({kind}): {base}"));
        app.check_tools(&cc.egui_ctx);
        app
    }

    /// Validates, installs and updates the tools in the background.
    fn check_tools(&mut self, ctx: &egui::Context) {
        self.checking = true;
        let (tx, repaint, bin) = (self.tx.clone(), ctx.clone(), self.dirs.bin.clone());
        std::thread::spawn(move || {
            let send = |msg| {
                let _ = tx.send(msg);
                repaint.request_repaint();
            };
            tools::ensure_all(&bin, |tool, state| send(Msg::Tool(tool, state)), |line| send(Msg::Log(line)));
            send(Msg::ToolsChecked);
        });
        let (tx, repaint) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Some(version) = update::check() {
                let _ = tx.send(Msg::Update(update::Event::Available(version)));
                repaint.request_repaint();
            }
        });
    }

    fn updating(&self) -> bool {
        self.relaunch.is_some() || matches!(self.update, Some(AppUpdate::Installing(..)))
    }

    /// Downloads and installs `version` in the background.
    fn start_update(&mut self, ctx: &egui::Context, version: String) {
        self.log(format!("dropdl: updating to {version}"));
        self.update = Some(AppUpdate::Installing(version.clone(), 0.0));
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let send = |event| {
                let _ = tx.send(Msg::Update(event));
                ctx.request_repaint();
            };
            let result = update::install(&version, &mut |p| send(update::Event::Progress(p)));
            send(update::Event::Done(result));
        });
    }

    fn handle_update(&mut self, event: update::Event) {
        match (event, self.update.take()) {
            (update::Event::Available(_), running @ Some(AppUpdate::Installing(..))) => self.update = running,
            (update::Event::Available(version), _) => {
                self.log(format!("dropdl: {version} is available"));
                self.update = Some(AppUpdate::Available(version));
            }
            (update::Event::Progress(p), Some(AppUpdate::Installing(version, _))) => {
                self.update = Some(AppUpdate::Installing(version, p));
            }
            (update::Event::Done(Ok(path)), _) => {
                self.log("dropdl: update installed, restarting".into());
                self.relaunch = Some(path);
            }
            (update::Event::Done(Err(e)), Some(AppUpdate::Installing(version, _))) => {
                self.log(format!("dropdl: update failed: {e}"));
                self.release_page = Some(update::release_page(&version));
                self.update = Some(AppUpdate::Available(version));
            }
            (_, other) => self.update = other,
        }
    }

    /// Shown only when there's something to install. A running download or
    /// preview would be cut off by the restart, so it waits for them.
    fn update_row(&mut self, ui: &mut egui::Ui) {
        match &self.update {
            Some(AppUpdate::Installing(version, p)) => {
                ui.small(format!("Updating to {version}: {:.0}%", p * 100.0));
            }
            Some(AppUpdate::Available(version)) => {
                let version = version.clone();
                let busy = self.preview.is_some()
                    || self.jobs.iter().any(|j| matches!(j.status, Status::Running | Status::Processing(_)));
                let hint = if busy {
                    "Waiting for the download or preview to finish".to_string()
                } else if let (true, Some(b)) = (cfg!(target_os = "macos"), self.connected()) {
                    format!("Installs it and restarts. {} will need Full Disk Access again.", b.name)
                } else {
                    "Installs it and restarts".to_string()
                };
                let button = egui::Button::new(format!("⬆ Update to {version}")).small();
                let response = ui.add_enabled(!busy && !self.checking, button);
                if response.on_hover_text(&hint).on_disabled_hover_text(&hint).clicked() {
                    self.start_update(ui.ctx(), version);
                }
            }
            None => {}
        }
    }

    fn tool_path(&self, tool: Tool) -> Option<PathBuf> {
        self.tools
            .iter()
            .find(|(t, _)| *t == tool)
            .and_then(|(_, s)| s.path().map(PathBuf::from))
    }

    fn job_tools(&self) -> Option<job::Tools> {
        let ffmpeg = self.tool_path(Tool::Ffmpeg)?;
        self.tool_path(Tool::Ffprobe)?;
        Some(job::Tools {
            ytdlp: self.tool_path(Tool::YtDlp)?,
            deno: self.tool_path(Tool::Deno)?,
            ffmpeg: ffmpeg.parent()?.to_path_buf(),
        })
    }

    fn enqueue(&mut self, text: &str) -> bool {
        let Some(url) = job::parse_url(text) else {
            return false;
        };
        self.push_job(url, self.settings.mode, self.settings.audio_format);
        true
    }

    fn push_job(&mut self, url: String, mode: Mode, audio_format: AudioFormat) {
        self.jobs.insert(0, Job::new(self.next_id, url, mode, audio_format));
        self.next_id += 1;
        self.history_dirty = true;
    }

    fn save_history(&mut self) {
        self.history_dirty = false;
        let entries: Vec<_> = self.jobs.iter().map(Job::entry).collect();
        if let Err(e) = history::save(&self.dirs.config, &entries) {
            self.log(format!("history not saved: {e}"));
        }
    }

    /// Removes the finished rows; queued and running jobs stay.
    fn clear_finished(&mut self) {
        self.jobs.retain(|j| !j.finished());
        self.history_dirty = true;
    }

    /// Queues a search result. Results are music, so they always go to the
    /// library as audio, whatever the mode.
    fn add_hit(&mut self, hit: &Hit) {
        self.push_job(hit.url.clone(), Mode::Audio, self.settings.audio_format);
        self.jobs[0].label = hit.title.clone();
    }

    /// Scans a folder for a library rebuild and opens its review. A saved
    /// review of the folder is reused, unless `again` searches every file.
    fn start_rebuild(&mut self, dir: PathBuf, again: bool, ctx: &egui::Context) {
        self.close_search();
        self.close_rebuild();
        self.last_rebuild += 1;
        let mut review = rebuild::Review::new(self.last_rebuild, dir.clone());
        let saved = rebuild::load(&self.dirs.config, &dir);
        if let Some(s) = &saved {
            (review.keep_audio, review.replace) = (s.keep_audio, s.replace);
        }
        let saved = saved.map(rebuild::Saved::files).unwrap_or_default();
        let (id, tx, repaint) = (review.id, self.tx.clone(), ctx.clone());
        let library = self.settings.library();
        rebuild::spawn(dir, library, saved, again, review.cancel.clone(), move |event| {
            let _ = tx.send(Msg::Rebuild(id, event));
            repaint.request_repaint();
        });
        self.rebuild = Some(review);
    }

    fn close_rebuild(&mut self) {
        self.save_rebuild();
        if let Some(review) = self.rebuild.take() {
            review.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Saves the review after every change, so choices survive closing the app.
    fn save_rebuild(&mut self) {
        let Some(r) = self.rebuild.as_mut().filter(|r| r.dirty && r.done) else { return };
        r.dirty = false;
        if let Err(e) = r.save(&self.dirs.config) {
            self.log(format!("review not saved: {e}"));
        }
    }

    /// Queues the review's files as one job and closes it.
    fn add_rebuild(&mut self) {
        let Some(review) = self.rebuild.as_ref() else { return };
        let items = review.items();
        if items.is_empty() {
            return;
        }
        let name = review.dir.file_name().map_or_else(|| display_path(&review.dir), |n| n.to_string_lossy().to_string());
        self.push_job(String::new(), Mode::Audio, self.settings.audio_format);
        self.jobs[0].label = format!("Rebuild: {name} ({} files)", items.len());
        self.jobs[0].collection = self.jobs[0].label.clone();
        self.jobs[0].rebuild = Some(Arc::new(items));
        self.close_rebuild();
    }

    /// Opens results for `query`, on the open tab or else on Songs.
    fn start_search(&mut self, query: String, ctx: &egui::Context) {
        self.close_rebuild();
        self.stop_preview();
        self.last_search += 1;
        self.live_search.store(self.last_search, Ordering::Relaxed);
        let tab = self.search.as_ref().map_or(Kind::Song, |s| s.tab);
        self.search = Some(Search::new(self.last_search, query, tab));
        self.load_results(tab, ctx);
    }

    fn close_search(&mut self) {
        self.stop_preview();
        self.search = None;
        self.live_search.store(0, Ordering::Relaxed);
    }

    /// Loads a tab's first page, or its next one when it has a token.
    fn load_results(&mut self, kind: Kind, ctx: &egui::Context) {
        let sender = self.search_sender(ctx);
        let Some(s) = self.search.as_mut() else { return };
        let results = s.results.entry(kind).or_default();
        results.state = State::Loading;
        let task = search::Task { id: s.id, query: s.query.clone(), kind, token: results.next.clone() };
        search::spawn(task, self.ytm.clone(), self.live_search.clone(), ctx.clone(), sender);
    }

    /// Opens a result's page, read before or not.
    fn open_hit(&mut self, hit: Hit, ctx: &egui::Context) {
        let Some(s) = self.search.as_mut() else { return };
        s.confirm = None;
        s.stack.push(hit.clone());
        if !matches!(s.details.get(&hit.url), Some(Loaded::Ready(_) | Loaded::Loading)) {
            self.load_detail(hit, ctx);
        }
    }

    fn load_detail(&mut self, hit: Hit, ctx: &egui::Context) {
        let Some(s) = self.search.as_mut() else { return };
        s.details.insert(hit.url.clone(), Loaded::Loading);
        search::spawn_detail(hit, s.id, self.live_search.clone(), self.search_sender(ctx));
    }

    /// Sends the open search's background results to the UI.
    fn search_sender(&self, ctx: &egui::Context) -> impl Fn(search::Event) + Clone + Send + 'static {
        let id = self.search.as_ref().map_or(0, |s| s.id);
        let (tx, repaint) = (self.tx.clone(), ctx.clone());
        move |event| {
            let _ = tx.send(Msg::Search(id, event));
            repaint.request_repaint();
        }
    }

    fn zoom_cover(&mut self, url: String, ctx: &egui::Context) {
        let sender = self.search_sender(ctx);
        let Some(s) = self.search.as_mut() else { return };
        if !s.zooms.contains_key(&url) {
            search::spawn_zoom(url.clone(), ctx.clone(), sender);
        }
        s.zoom = Some(url);
    }

    fn play_preview(&mut self, song: Hit, ctx: &egui::Context) {
        self.stop_preview();
        self.last_preview += 1;
        let id = self.last_preview;
        let (tx, repaint) = (self.tx.clone(), ctx.clone());
        self.preview = Some(preview::Preview::start(id, song, self.job_tools(), move |event| {
            let _ = tx.send(Msg::Preview(id, event));
            repaint.request_repaint();
        }));
    }

    fn stop_preview(&mut self) {
        if let Some(preview) = self.preview.take() {
            preview.stop();
        }
    }

    /// Adds a line to the Log, with paths in the home folder shortened to `~` (see `display_path`).
    fn log(&mut self, line: String) {
        self.log.push(tilde_in(&line, dirs::home_dir().as_deref()));
        if self.log.len() > LOG_LIMIT {
            self.log.drain(..self.log.len() - LOG_LIMIT);
        }
    }

    fn handle_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Tool(tool, state) => {
                    match &state {
                        ToolState::Ready { path, version } => {
                            self.log(format!("{} {version} at {}", tool.name(), path.display()))
                        }
                        ToolState::Failed(e) => self.log(format!("{}: {e}", tool.name())),
                        _ => {}
                    }
                    if let Some(slot) = self.tools.iter_mut().find(|(t, _)| *t == tool) {
                        slot.1 = state;
                    }
                }
                // Release jobs keep the artist job's mode and audio format.
                Msg::Job(id, Event::Enqueue(links)) => {
                    let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) else { continue };
                    j.queued = links.len();
                    let (mode, audio_format) = (j.mode, j.audio_format);
                    for url in links {
                        self.push_job(url, mode, audio_format);
                    }
                }
                Msg::Job(id, event) => {
                    let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) else { continue };
                    match event {
                        Event::Progress { frac, item, title } => {
                            j.status = Status::Running;
                            j.frac = frac;
                            if item.is_some() {
                                j.item = item;
                            }
                            if !title.is_empty() && title != "NA" {
                                j.title = title;
                            }
                        }
                        Event::Processing(step) => j.status = Status::Processing(step),
                        Event::Done(path) => {
                            j.add_file(path);
                            j.status = Status::Running;
                        }
                        Event::Skipped(path) => {
                            j.add_file(path);
                            j.skipped += 1;
                        }
                        Event::Collection(name) => j.collection = name,
                        Event::Outcome(path, outcome) => {
                            j.outcomes.insert(path, outcome);
                        }
                        Event::Log(line) => {
                            if j.refresh && j.log.len() < JOB_LOG_LIMIT {
                                j.log.push(tilde_in(&line, dirs::home_dir().as_deref()));
                            }
                            self.log(line);
                        }
                        Event::Format(_) | Event::Enqueue(_) => {}
                    }
                }
                Msg::JobEnd(id, result) => {
                    let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) else { continue };
                    j.status = match result {
                        _ if j.cancel.load(Ordering::Relaxed) => Status::Cancelled,
                        Ok(()) => Status::Done,
                        Err(e) => Status::Failed(e),
                    };
                    // A finished refresh checks the library again, to show what is still missing and why.
                    if j.refresh {
                        j.tally = check::tally(j.outcomes.values());
                        if !matches!(j.status, Status::Cancelled) {
                            self.recheck.get_or_insert_default().extend(j.outcomes.clone());
                        }
                    }
                    self.history_dirty = true;
                }
                Msg::Cookies(browser, result) => {
                    if result.is_ok() {
                        self.settings.browser = Some(browser);
                    }
                    self.cookie_check = CookieCheck::Result(result);
                }
                Msg::Log(line) => self.log(line),
                Msg::ToolsChecked => self.checking = false,
                Msg::Search(id, event) => {
                    let Some(s) = self.search.as_mut().filter(|s| s.id == id) else { continue };
                    match event {
                        search::Event::Page(kind, page) => {
                            let error = page.as_ref().err().cloned();
                            s.add_page(kind, page);
                            if let Some(e) = error {
                                self.log(e);
                            }
                        }
                        search::Event::Thumb(url, texture) => {
                            s.thumbs.insert(url, texture);
                        }
                        search::Event::Detail(url, detail) => {
                            let error = detail.as_ref().err().cloned();
                            s.details.insert(url, detail.map_or_else(Loaded::Failed, Loaded::Ready));
                            if let Some(e) = error {
                                self.log(e);
                            }
                        }
                        search::Event::Zoom(url, texture) => {
                            s.zooms.insert(url, texture);
                        }
                    }
                }
                Msg::Update(event) => self.handle_update(event),
                Msg::Rebuild(id, event) => {
                    let Some(review) = self.rebuild.as_mut().filter(|r| r.id == id) else { continue };
                    match event {
                        rebuild::Event::Files(n) => review.files = Some(n),
                        rebuild::Event::Entry(entry) => {
                            let error = entry.error.as_ref().map(|e| format!("{}: {e}", display_path(&entry.source.path)));
                            review.entries.push(*entry);
                            if let Some(line) = error {
                                self.log(line);
                            }
                        }
                        rebuild::Event::Done => {
                            review.done = true;
                            review.dirty = true;
                            self.save_rebuild();
                        }
                    }
                }
                Msg::Check(id, event) => {
                    let Some(LibraryCheck::Reading { id: live, done, total, outcomes, .. }) = self.check.as_mut() else { continue };
                    if *live != id {
                        continue;
                    }
                    match event {
                        check::Event::Progress(d, t) => (*done, *total) = (d, t),
                        check::Event::Done(mut report) => {
                            report.explain(outcomes);
                            self.log(format!("Library check: {}", report.summary()));
                            self.check = Some(LibraryCheck::Ready { report, filter: None, links: HashMap::new(), open: Vec::new() });
                        }
                    }
                }
                Msg::Preview(id, event) => {
                    let Some(p) = self.preview.as_mut().filter(|p| p.id == id) else { continue };
                    match event {
                        preview::Event::Playing => p.playing = true,
                        preview::Event::Ended(result) => {
                            if let Err(e) = result {
                                self.no_preview.insert(p.url.clone(), e.clone());
                                self.log(e);
                            }
                            self.preview = None;
                        }
                    }
                }
            }
        }
    }

    /// Starts the next queued job if nothing is running.
    fn schedule(&mut self, ctx: &egui::Context) {
        let busy = self
            .jobs
            .iter()
            .any(|j| matches!(j.status, Status::Running | Status::Processing(_)));
        if busy || self.updating() {
            return;
        }
        let Some(tools) = self.job_tools() else { return };
        // Oldest first: jobs are stored newest first.
        let Some(j) = self.jobs.iter_mut().rev().find(|j| matches!(j.status, Status::Queued)) else {
            return;
        };
        j.status = Status::Running;
        let (items, refresh, only, link) = (j.rebuild.clone(), j.refresh, j.refresh_paths.clone(), j.refresh_link.clone());
        let in_library = items.is_some() || refresh || library::handles(&j.url, j.mode);
        let req = Request {
            url: j.url.clone(),
            mode: j.mode,
            audio_format: j.audio_format,
            out_dir: if in_library { self.settings.library() } else { self.settings.out_dir.clone() },
            browser: self.settings.browser.clone(),
            template: None,
            synced_lyrics: self.settings.synced_lyrics,
        };
        let (id, pid, cancel, tx, ctx) = (j.id, j.pid.clone(), j.cancel.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let send = |event| {
                let _ = tx.send(Msg::Job(id, event));
                ctx.request_repaint();
            };
            let result = if refresh {
                library::run_refresh(&req, &tools, only.as_deref().map(Vec::as_slice), link.as_deref(), &cancel, send)
            } else if let Some(items) = items {
                library::run_rebuild(&req, &tools, &pid, &cancel, &items, send)
            } else if in_library {
                library::run(&req, &tools, &pid, &cancel, send)
            } else {
                job::run(&req, &tools, &pid, send)
            };
            let _ = tx.send(Msg::JobEnd(id, result));
            ctx.request_repaint();
        });
    }

    /// The browser whose cookies downloads use.
    fn connected(&self) -> Option<Browser> {
        self.settings.browser.as_deref().and_then(job::browser)
    }

    fn test_browser(&mut self, ctx: &egui::Context) {
        let Some(ytdlp) = self.tool_path(Tool::YtDlp) else { return };
        self.cookie_check = CookieCheck::Testing;
        let (tx, ctx, browser) = (self.tx.clone(), ctx.clone(), self.pick);
        std::thread::spawn(move || {
            let result = job::test_cookies(&ytdlp, browser, |line| {
                let _ = tx.send(Msg::Log(line));
            });
            let _ = tx.send(Msg::Cookies(browser.id.to_string(), result));
            ctx.request_repaint();
        });
    }

    // ---- UI ----

    fn tools_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (tool, state) in &self.tools {
                let (color, hint) = match state {
                    ToolState::Checking => (ui.visuals().weak_text_color(), "checking…".to_string()),
                    ToolState::Downloading(p) => {
                        (ui.visuals().warn_fg_color, format!("downloading {:.0}%", p * 100.0))
                    }
                    ToolState::Ready { version, .. } => (egui::Color32::from_rgb(80, 180, 100), version.clone()),
                    ToolState::Failed(e) => (ui.visuals().error_fg_color, e.clone()),
                };
                ui.label(egui::RichText::new("●").color(color))
                    .on_hover_text(&hint);
                ui.label(tool.name()).on_hover_text(hint);
                ui.add_space(4.0);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Replacing a binary that a download is using would fail.
                let busy = self.preview.is_some()
                    || self.jobs.iter().any(|j| matches!(j.status, Status::Running | Status::Processing(_)));
                if ui
                    .add_enabled(!self.checking && !busy && !self.updating(), egui::Button::new("Check updates").small())
                    .on_hover_text("Check for a new dropdl, and re-check and update the tools")
                    .clicked()
                {
                    self.check_tools(ui.ctx());
                }
                let label = match self.connected() {
                    Some(b) => format!("🍪 {}", b.name),
                    None => connect_label(),
                };
                if ui.small_button(label).clicked() {
                    self.show_browser = !self.show_browser;
                }
            });
        });
        self.update_row(ui);

        let installing: Vec<_> = self
            .tools
            .iter()
            .filter_map(|(t, s)| match s {
                ToolState::Downloading(p) => Some((t.name(), *p)),
                _ => None,
            })
            .collect();
        if let Some((name, p)) = installing.first() {
            ui.add(egui::ProgressBar::new(*p).text(format!("Downloading {name}…")));
        }
    }

    fn browser_panel(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            let connected = self.connected();
            let testing = matches!(self.cookie_check, CookieCheck::Testing);
            if connected.is_none() && job::browsers().len() > 1 {
                ui.add_enabled_ui(!testing, |ui| {
                    ui.horizontal(|ui| {
                        for b in job::browsers() {
                            if ui.radio_value(&mut self.pick, *b, b.name).changed() {
                                self.cookie_check = CookieCheck::Idle;
                            }
                        }
                    });
                });
            }
            let shown = connected.unwrap_or(self.pick);
            ui.label(format!(
                "Use your {} login for sites that need it (YouTube Premium, Instagram, private videos).",
                shown.name
            ));
            let note = if shown == job::CHROME {
                "Log in to the site in Chrome first. macOS asks for your password once: choose Always Allow."
            } else if job::browsers().len() > 1 {
                "Log in to the site in Firefox first."
            } else {
                "Log in to the site in Firefox first. Other browsers keep their cookies locked."
            };
            ui.label(egui::RichText::new(note).weak().small());
            ui.horizontal(|ui| {
                let label = if self.settings.browser.is_some() { "Test again" } else { "Connect" };
                if ui.add_enabled(!testing, egui::Button::new(label)).clicked() {
                    self.test_browser(ui.ctx());
                }
                if self.settings.browser.is_some() && ui.button("Disconnect").clicked() {
                    self.settings.browser = None;
                    self.cookie_check = CookieCheck::Idle;
                }
            });
            match &self.cookie_check {
                CookieCheck::Idle => {}
                CookieCheck::Testing => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Reading cookies…");
                    });
                }
                CookieCheck::Result(Ok(n)) => {
                    ui.label(format!("Connected ({n} cookies found)."));
                }
                CookieCheck::Result(Err(e)) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                    if job::needs_full_disk_access(e) && ui.button("Open Privacy Settings").clicked() {
                        open_privacy_settings();
                    }
                }
            }
        });
    }

    fn input_row(&mut self, ui: &mut egui::Ui) {
        let ready = self.job_tools().is_some();
        ui.horizontal(|ui| {
            let button_w = 90.0;
            let edit = egui::TextEdit::singleline(&mut self.input)
                .hint_text(format!("Paste a link ({PASTE_KEY}) or search music"))
                .desired_width(ui.available_width() - button_w - ui.spacing().item_spacing.x);
            let resp = ui.add(edit);
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let is_link = job::parse_url(&self.input).is_some();
            let query = self.input.trim().to_string();
            let label = if is_link || query.is_empty() { "Download" } else { "Search" };
            let clicked = ui
                .add_enabled(!query.is_empty(), egui::Button::new(label).min_size([button_w, 0.0].into()))
                .clicked();
            if (clicked || enter) && is_link {
                let text = std::mem::take(&mut self.input);
                self.enqueue(&text);
                self.close_search();
            } else if (clicked || enter) && !query.is_empty() {
                self.start_search(query, ui.ctx());
            }
        });
        if !ready {
            ui.label(egui::RichText::new("Preparing tools… downloads will start when ready.").weak().small());
        }
    }

    fn options(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Mode:");
            ui.radio_value(&mut self.settings.mode, Mode::Auto, "Auto")
                .on_hover_text("Audio sites (YouTube Music, SoundCloud, …) → audio, everything else → MP4");
            ui.radio_value(&mut self.settings.mode, Mode::Video, "Video (MP4)");
            ui.radio_value(&mut self.settings.mode, Mode::Audio, "Audio");
        });
        ui.horizontal(|ui| {
            ui.label("Audio:");
            ui.radio_value(&mut self.settings.audio_format, AudioFormat::M4a, "M4A")
                .on_hover_text("Keeps the original AAC audio when possible (no quality loss)");
            ui.radio_value(&mut self.settings.audio_format, AudioFormat::Mp3, "MP3")
                .on_hover_text("Re-encoded, for players that don't support M4A");
            ui.checkbox(&mut self.settings.synced_lyrics, "Synced lyrics")
                .on_hover_text("Lyrics with timestamps for players that scroll them. Turn off for players that show the timestamps as text, such as iPods");
        });
        ui.horizontal(|ui| {
            ui.label("Save to:");
            if ui
                .link(display_path(&self.settings.out_dir))
                .on_hover_text("Open folder")
                .clicked()
            {
                open_path(&self.settings.out_dir);
            }
            if ui.small_button("Change…").clicked()
                && let Some(dir) = rfd::FileDialog::new()
                    .set_directory(&self.settings.out_dir)
                    .pick_folder()
            {
                self.settings.out_dir = dir;
            }
        });
        let library = self.settings.library();
        let mut rebuild = None;
        ui.horizontal(|ui| {
            ui.label("Music library:");
            if ui.link(display_path(&library)).on_hover_text("YouTube Music audio downloads go here. Open folder").clicked() {
                let _ = std::fs::create_dir_all(&library);
                open_path(&library);
            }
            if ui
                .small_button("Change…")
                .on_hover_text("New downloads go to the folder you pick. Songs already downloaded stay where they are")
                .clicked()
                && let Some(dir) = rfd::FileDialog::new().set_directory(&library).pick_folder()
            {
                self.settings.library_dir = Some(dir);
                self.close_check();
            }
            let default = library::root(&self.settings.out_dir);
            if self.settings.library_dir.is_some()
                && ui.small_button("Reset").on_hover_text(format!("Back to {}", display_path(&default))).clicked()
            {
                self.settings.library_dir = None;
                self.close_check();
            }
            let refresh = ui
                .add_enabled(!self.refreshing() && self.check.is_none(), egui::Button::new("Refresh metadata").small())
                .on_hover_text("Checks which songs lack tags, cover or lyrics, then looks them up again. The audio isn't changed")
                .clicked();
            if refresh {
                self.start_check(ui.ctx(), HashMap::new());
            }
            if ui
                .small_button("Rebuild from folder…")
                .on_hover_text("Find the songs of a music folder on YouTube Music and add them to the library. The folder isn't changed")
                .clicked()
            {
                rebuild = rfd::FileDialog::new().pick_folder();
            }
        });
        if let Some(dir) = rebuild {
            self.start_rebuild(dir, false, ui.ctx());
        }
        if self.check.is_some() {
            self.check_panel(ui);
        }
    }

    fn refreshing(&self) -> bool {
        self.jobs.iter().any(|j| j.refresh && matches!(j.status, Status::Queued | Status::Running | Status::Processing(_)))
    }

    /// Reads the library's tags on a thread; the panel shows the result.
    /// `outcomes` say why songs a refresh just looked up are still incomplete.
    fn start_check(&mut self, ctx: &egui::Context, outcomes: HashMap<PathBuf, check::Outcome>) {
        self.close_check();
        self.last_check += 1;
        let (id, cancel) = (self.last_check, Arc::new(AtomicBool::new(false)));
        let (tx, repaint) = (self.tx.clone(), ctx.clone());
        check::spawn(self.settings.library(), cancel.clone(), move |event| {
            let _ = tx.send(Msg::Check(id, event));
            repaint.request_repaint();
        });
        self.check = Some(LibraryCheck::Reading { id, cancel, done: 0, total: 0, outcomes });
    }

    fn close_check(&mut self) {
        if let Some(LibraryCheck::Reading { cancel, .. }) = self.check.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Queues a metadata refresh; `only` limits it to some files, and `link`
    /// is one pasted for them.
    fn queue_refresh(&mut self, only: Option<Vec<PathBuf>>, link: Option<String>) {
        let songs = match &only {
            Some(paths) if paths.len() == 1 => Some("1 song".to_string()),
            Some(paths) => Some(format!("{} songs", paths.len())),
            None => None,
        };
        let name = match (songs, &link) {
            (Some(songs), Some(_)) => format!("Refresh metadata ({songs}, pasted link)"),
            (Some(songs), None) => format!("Refresh metadata ({songs})"),
            (None, _) => "Refresh metadata".into(),
        };
        self.push_job(String::new(), Mode::Audio, self.settings.audio_format);
        let j = &mut self.jobs[0];
        j.label = name.clone();
        j.collection = name;
        j.refresh = true;
        j.refresh_paths = only.map(Arc::new);
        j.refresh_link = link;
    }

    fn check_panel(&mut self, ui: &mut egui::Ui) {
        let library = self.settings.library();
        let (mut close, mut refresh) = (false, None);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match &mut self.check {
                Some(LibraryCheck::Reading { done, total, .. }) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        let progress = if *total > 0 { format!(" {done}/{total}") } else { String::new() };
                        ui.label(format!("Checking the library…{progress}"));
                        close = ui.small_button("Cancel").clicked();
                    });
                }
                Some(LibraryCheck::Ready { report, filter, links, open }) => {
                    // The counts filter the list: click one to see only those songs, again to see all.
                    ui.horizontal_wrapped(|ui| {
                        ui.label(report.heading());
                        for (n, field) in report.counts() {
                            let on = *filter == Some(field);
                            if ui.selectable_label(on, check::without(n, field)).on_hover_text("Show only these songs").clicked() {
                                *filter = if on { None } else { Some(field) };
                            }
                        }
                    });
                    let groups = report.groups(*filter);
                    if !groups.is_empty() {
                        let mut now_open = Vec::new();
                        egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                            for group in &groups {
                                let dir = group.dir.strip_prefix(&library).unwrap_or(group.dir);
                                let songs = if group.songs.len() == 1 { "1 song".to_string() } else { format!("{} songs", group.songs.len()) };
                                let mut head = format!("{} · {songs} · {}", dir.display(), group.lacks());
                                let shared = group.why();
                                if let Some(why) = shared {
                                    head = format!("{head} — {why}");
                                }
                                let shown = egui::CollapsingHeader::new(egui::RichText::new(head).small()).id_salt((group.dir, *filter)).show(ui, |ui| {
                                    for song in &group.songs {
                                        let name = song.path.file_name().unwrap_or_default().to_string_lossy();
                                        let mut line = format!("{name} — {}", song.lacks());
                                        if let (None, Some(why)) = (shared, song.why()) {
                                            line = format!("{line} — {why}");
                                        }
                                        if ui.link(egui::RichText::new(line).small()).on_hover_text("Show in folder").clicked() {
                                            reveal(&song.path);
                                        }
                                    }
                                    // The search can't find some songs, or finds another version: a link says which.
                                    let text = links.entry(group.dir.to_path_buf()).or_default();
                                    ui.horizontal(|ui| {
                                        ui.add(egui::TextEdit::singleline(text).hint_text("YouTube Music or MusicBrainz link").desired_width(280.0));
                                        let valid = library::pasted(text).is_some();
                                        if ui
                                            .add_enabled(valid, egui::Button::new("Use link").small())
                                            .on_hover_text("Looks up these songs with this YouTube Music album or song instead of searching, or with this MusicBrainz release")
                                            .clicked()
                                        {
                                            let paths = group.songs.iter().map(|s| s.path.clone()).collect();
                                            refresh = Some((Some(paths), Some(text.trim().to_string())));
                                        }
                                        if !text.trim().is_empty() && !valid {
                                            ui.label(egui::RichText::new("not a YouTube Music album or song, or a MusicBrainz release").small().weak());
                                        }
                                    });
                                });
                                if shown.openness > 0.0 {
                                    now_open.push(group.dir.to_path_buf());
                                }
                            }
                        });
                        *open = now_open;
                    }
                    ui.horizontal(|ui| {
                        let incomplete = report.incomplete(*filter);
                        let (label, hover) = match filter {
                            Some(f) => (format!("Refresh these ({})", incomplete.len()), format!("Looks up the songs without {}", f.label())),
                            None => (format!("Refresh incomplete ({})", incomplete.len()), "Looks up the songs that lack something".to_string()),
                        };
                        if ui.add_enabled(!incomplete.is_empty(), egui::Button::new(label)).on_hover_text(hover).clicked() {
                            refresh = Some((Some(incomplete), None));
                        }
                        if ui
                            .add_enabled(report.total > 0, egui::Button::new(format!("Refresh all ({})", report.total)))
                            .on_hover_text("Looks up every song again: applies Synced lyrics, picks up newer MusicBrainz data and moves files to their folder")
                            .clicked()
                        {
                            refresh = Some((None, None));
                        }
                        close = ui.button("Close").clicked();
                    });
                }
                None => {}
            }
        });
        if let Some((only, link)) = refresh {
            self.queue_refresh(only, link);
            close = true;
        }
        if close {
            self.close_check();
        }
    }

    fn rebuild_header(&mut self, ui: &mut egui::Ui) {
        let premium = self.settings.browser.is_some();
        let Some(r) = self.rebuild.as_mut() else { return };
        let (mut close, mut add, mut again) = (false, false, false);
        ui.horizontal(|ui| {
            ui.label(format!("Rebuild from {}", display_path(&r.dir)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.small_button("✖ Close").on_hover_text("Back to the queue").clicked();
                again = ui
                    .add_enabled(r.done, egui::Button::new("Search again").small())
                    .on_hover_text("Searches every file again. Songs picked by hand are kept")
                    .clicked();
            });
        });
        ui.horizontal(|ui| {
            let keep = ui.radio_value(&mut r.keep_audio, true, "Keep my audio, replace the tags").on_hover_text(
                "MP3 and M4A files are copied into the library with dropdl's tags, cover and lyrics. Other files and other versions are downloaded",
            );
            let download = ui.radio_value(&mut r.keep_audio, false, "Download from YouTube Music");
            r.dirty |= keep.changed() || download.changed();
        });
        let upgradable = r.entries.iter().filter(|e| e.upgradable).count();
        if upgradable > 0 {
            ui.add_enabled_ui(premium, |ui| {
                let replace = ui.checkbox(&mut r.replace, format!("Replace lower-quality dropdl files ({upgradable})"));
                r.dirty |= replace
                    .on_hover_text("Downloads them again and replaces each only if YouTube Premium's 256 kbps audio arrives")
                    .changed();
            })
            .response
            .on_disabled_hover_text(format!("Needs YouTube Premium: {} first", connect_label()));
        }
        if let Some(note) = r.quality_note() {
            ui.label(egui::RichText::new(note).weak());
        }
        ui.horizontal(|ui| {
            let label = if r.done { r.add_label() } else { "Add to queue".into() };
            let ready = r.done && !r.items().is_empty();
            add = ui.add_enabled(ready, egui::Button::new(label)).clicked();
            match (r.done, r.files) {
                (true, _) => ui.label(egui::RichText::new(format!("{} files checked", r.entries.len())).weak()),
                (false, None) => ui.label("Looking for audio files…"),
                (false, Some(n)) => {
                    ui.spinner();
                    ui.label(format!("Matching {} of {n}", r.entries.len()))
                }
            };
        });
        if add {
            self.add_rebuild();
        } else if close {
            self.close_rebuild();
        } else if again {
            let dir = r.dir.clone();
            self.start_rebuild(dir, true, ui.ctx());
        }
    }

    fn rebuild_list(&mut self, ui: &mut egui::Ui) {
        let browser = self.connected();
        let Some(r) = self.rebuild.as_mut() else { return };
        // While matching, only counts: the list grows on every result, which
        // would close a group the user just opened.
        if !r.done {
            ui.horizontal_wrapped(|ui| {
                for (group, name) in rebuild::GROUPS {
                    ui.label(format!("{name}: {}", r.count(group)));
                }
            });
            return;
        }
        let mut open_url = None;
        for (group, name) in rebuild::GROUPS {
            let count = r.count(group);
            if count == 0 {
                continue;
            }
            // Files dropdl tagged aren't searched: nothing to pick.
            let checkable = group != rebuild::Group::FromDropdl;
            let open = matches!(group, rebuild::Group::Probable | rebuild::Group::OtherVersion);
            let header = egui::CollapsingHeader::new(format!("{name} ({count})")).id_salt(("rebuild", name));
            header.default_open(open).show(ui, |ui| {
                if checkable {
                    ui.horizontal(|ui| {
                        let all = ui.small_button("All").clicked();
                        let none = ui.small_button("None").clicked();
                        if all || none {
                            let rows = r.entries.iter_mut().filter(|e| e.group == group && e.hit.is_some());
                            rows.for_each(|e| e.checked = all);
                            r.dirty = true;
                        }
                    });
                }
                let (entries, opened, link, dirty) = (&mut r.entries, &mut r.open, &mut r.link, &mut r.dirty);
                for (i, e) in entries.iter_mut().enumerate().filter(|(_, e)| e.group == group) {
                    ui.horizontal(|ui| {
                        if checkable {
                            *dirty |= ui.add_enabled(e.hit.is_some(), egui::Checkbox::without_text(&mut e.checked)).changed();
                        }
                        if let Some(id) = e.video_id() {
                            let link = ui.link(egui::RichText::new(&id).monospace().small());
                            if link.on_hover_text("Open in the browser to check the match").clicked() {
                                open_url = Some(format!("https://music.youtube.com/watch?v={id}"));
                            }
                        }
                        let own = e.source.own_format.as_deref().map(|f| format!("  [{f}]")).unwrap_or_default();
                        let file = format!("{} – {}{own}", e.source.artists.join(", "), e.source.title);
                        let found = match &e.hit {
                            Some(h) if h.title.is_empty() => format!("  →  {}", h.subtitle),
                            Some(h) => format!("  →  {} · {}", h.title, h.subtitle),
                            None => String::new(),
                        };
                        // Found songs are within ±3 s: lengths only explain the other groups.
                        let lengths = e.lengths().filter(|_| group != rebuild::Group::Found || e.chosen);
                        let lengths = lengths.map(|l| format!("  ({l})")).unwrap_or_default();
                        let picked = if e.chosen { "  (picked)" } else { "" };
                        let mut hover = display_path(&e.source.path);
                        if let Some(err) = &e.error {
                            hover = format!("{hover}\n{err}");
                        }
                        let label = egui::Label::new(format!("{file}{found}{lengths}{picked}")).truncate();
                        if !checkable {
                            ui.add(label).on_hover_text(hover);
                            return;
                        }
                        let arrow = if *opened == Some(i) { "⏷" } else { "⏵" };
                        let toggle = ui.small_button(arrow).on_hover_text("Pick another song").clicked();
                        let row = ui.add(label.sense(egui::Sense::click()));
                        if row.on_hover_text(format!("{hover}\nClick to pick another song")).clicked() || toggle {
                            *opened = if *opened == Some(i) { None } else { Some(i) };
                            link.clear();
                        }
                    });
                    if *opened != Some(i) {
                        continue;
                    }
                    let mut pick: Option<(Hit, Option<String>)> = None;
                    ui.indent(("pick", i), |ui| {
                        for c in &e.candidates {
                            ui.horizontal(|ui| {
                                if e.hit.as_ref() == Some(c) {
                                    ui.label("✔");
                                } else if ui.small_button("Use").clicked() {
                                    pick = Some((c.clone(), None));
                                }
                                let id = c.url.rsplit("v=").next().unwrap_or_default();
                                if ui.link(egui::RichText::new(id).monospace().small()).clicked() {
                                    open_url = Some(c.url.clone());
                                }
                                ui.add(egui::Label::new(format!("{} · {}", c.title, c.subtitle)).truncate());
                            });
                        }
                        if e.candidates.is_empty() {
                            ui.label(egui::RichText::new("No search results").weak());
                        }
                        ui.horizontal(|ui| {
                            let song = rebuild::pasted_song(link);
                            let edit = ui.add(
                                egui::TextEdit::singleline(link).hint_text("Paste a song link").desired_width(320.0),
                            );
                            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let used = ui.add_enabled(song.is_some(), egui::Button::new("Use").small()).clicked();
                            if used || enter {
                                pick = song.map(|s| (s, Some(link.trim().to_string())));
                            }
                        });
                    });
                    if let Some((hit, pasted)) = pick {
                        e.choose(hit, pasted);
                        *opened = None;
                        link.clear();
                        *dirty = true;
                    }
                }
            });
        }
        if let Some(url) = open_url {
            open_in_browser(&url, browser, ui.ctx());
        }
    }

    fn search_tabs(&mut self, ui: &mut egui::Ui) {
        let Some(s) = self.search.as_mut() else { return };
        let (mut open, mut close, mut back) = (None, false, false);
        ui.horizontal(|ui| {
            if s.stack.is_empty() {
                for (kind, name) in search::TABS {
                    if ui.selectable_label(s.tab == kind, name).clicked() {
                        open = Some(kind);
                    }
                }
            } else {
                back = ui.button("⏴ Back").clicked();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.small_button("✖ Close").on_hover_text("Back to the queue").clicked();
                let path: Vec<&str> = s.stack.iter().map(|h| h.title.as_str()).collect();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(path.join(" › ")).weak()).truncate());
                });
            });
        });
        if back {
            s.stack.pop();
            s.confirm = None;
        }
        if let Some(kind) = open {
            s.tab = kind;
            s.confirm = None;
            if s.results.get(&kind).is_none_or(|r| r.state == State::Idle) {
                self.load_results(kind, ui.ctx());
            }
        }
        if close {
            self.close_search();
        }
    }

    /// A result's row. Asks for its action through `action`, and for its page
    /// through `wanted` when it needs it for the song count.
    fn result_row(&self, ui: &mut egui::Ui, hit: &Hit, opened: bool, action: &mut Option<Action>, wanted: &mut Vec<Hit>) {
        let Some(s) = self.search.as_ref() else { return };
        let detail = s.detail(&hit.url);
        let summary = detail.map_or("", |d| d.summary.as_str());
        // A song plays itself and an album its most played song.
        let song = match hit.kind {
            Kind::Song if !hit.url.is_empty() => Some(hit),
            Kind::Album => detail.and_then(|d| d.top.as_ref()),
            _ => None,
        };
        let live = song.and_then(|song| self.preview.as_ref().filter(|p| p.url == song.url));
        let play = match (hit.kind, song, live) {
            (_, _, Some(p)) if p.playing => Play::Playing,
            (_, _, Some(_)) => Play::Loading,
            (Kind::Song, Some(song), _) | (Kind::Album, Some(song), _) => match self.no_preview.get(&song.url) {
                Some(why) => Play::Off(why.clone()),
                None if hit.kind == Kind::Album => Play::Ready(format!("Preview: {}", song.title)),
                None => Play::Ready("Preview".into()),
            },
            (Kind::Album, None, _) => Play::Off("Reading the album…".into()),
            _ => Play::None,
        };
        let shown = search::Row {
            thumb: hit.thumb.as_ref().and_then(|t| s.thumbs.get(t)),
            added: self.jobs.iter().any(|j| j.url == hit.url),
            asking: s.confirm.as_ref() == Some(&hit.url),
            play,
            // The list shows the count; the opened page all of it.
            note: if opened { summary } else { summary.split(" · ").next().unwrap_or_default() },
            open: !opened && hit.kind != Kind::Song,
        };
        let (visible, click) = search::row(ui, hit, shown);
        if visible && hit.kind == Kind::Album && !s.details.contains_key(&hit.url) {
            wanted.push(hit.clone());
        }
        match click {
            Some(Click::Add) => *action = Some(Action::Add(hit.clone())),
            Some(Click::Ask) => *action = Some(Action::Ask(hit.url.clone())),
            Some(Click::No) => *action = Some(Action::Dismiss),
            Some(Click::Open) => *action = Some(Action::Open(hit.clone())),
            Some(Click::Zoom) => *action = hit.thumb.clone().map(Action::Zoom),
            Some(Click::Play) => *action = song.cloned().map(Action::Play),
            Some(Click::Stop) => *action = Some(Action::Stop),
            None => {}
        }
    }

    /// The open page: its own row, then its lists.
    fn page(&self, ui: &mut egui::Ui, opened: &Hit, action: &mut Option<Action>, wanted: &mut Vec<Hit>) {
        let Some(s) = self.search.as_ref() else { return };
        if opened.kind != Kind::Shelf {
            self.result_row(ui, opened, true, action, wanted);
            ui.separator();
        }
        match s.details.get(&opened.url) {
            None | Some(Loaded::Loading) => {
                ui.vertical_centered(|ui| ui.spinner());
            }
            Some(Loaded::Failed(e)) => {
                ui.vertical_centered(|ui| {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                    if ui.button("Try again").clicked() {
                        *action = Some(Action::Retry(opened.clone()));
                    }
                });
            }
            Some(Loaded::Ready(detail)) => {
                for section in &detail.sections {
                    if !section.title.is_empty() {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(&section.title).strong());
                    }
                    for hit in &section.hits {
                        self.result_row(ui, hit, false, action, wanted);
                    }
                    if let Some(more) = &section.more
                        && ui.small_button("See all").clicked()
                    {
                        *action = Some(Action::Open(more.clone()));
                    }
                }
            }
        }
    }

    fn search_list(&mut self, ui: &mut egui::Ui) {
        let Some(s) = self.search.as_ref() else { return };
        let (mut action, mut wanted) = (None, Vec::new());
        if let Some(opened) = s.stack.last() {
            self.page(ui, opened, &mut action, &mut wanted);
        } else if let Some(results) = s.results.get(&s.tab) {
            for hit in &results.hits {
                self.result_row(ui, hit, false, &mut action, &mut wanted);
            }
            ui.add_space(4.0);
            ui.vertical_centered(|ui| match &results.state {
                State::Idle => {}
                State::Loading => {
                    ui.spinner();
                }
                State::Ready if results.hits.is_empty() => {
                    ui.label(egui::RichText::new("No results.").weak());
                }
                State::Ready => {
                    if results.next.is_some() && ui.button("Load more").clicked() {
                        action = Some(Action::Load);
                    }
                }
                State::Failed(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                    if ui.button("Try again").clicked() {
                        action = Some(Action::Load);
                    }
                }
            });
        }
        let ctx = ui.ctx().clone();
        let free = self.search.as_ref().map_or(0, |s| search::MAX_DETAILS.saturating_sub(s.loading_details()));
        for hit in wanted.into_iter().take(free) {
            self.load_detail(hit, &ctx);
        }
        self.load_page_covers(&ctx);
        match action {
            Some(Action::Add(hit)) => {
                self.add_hit(&hit);
                self.search.iter_mut().for_each(|s| s.confirm = None);
            }
            Some(Action::Ask(url)) => self.search.iter_mut().for_each(|s| s.confirm = Some(url.clone())),
            Some(Action::Dismiss) => self.search.iter_mut().for_each(|s| s.confirm = None),
            Some(Action::Load) => {
                let tab = self.search.as_ref().map(|s| s.tab);
                tab.into_iter().for_each(|tab| self.load_results(tab, &ctx));
            }
            Some(Action::Open(hit)) => self.open_hit(hit, &ctx),
            Some(Action::Retry(hit)) => self.load_detail(hit, &ctx),
            Some(Action::Zoom(url)) => self.zoom_cover(url, &ctx),
            Some(Action::Play(song)) => self.play_preview(song, &ctx),
            Some(Action::Stop) => self.stop_preview(),
            None => {}
        }
    }

    /// Loads the covers of the open page, once. Search pages load their own.
    fn load_page_covers(&mut self, ctx: &egui::Context) {
        let sender = self.search_sender(ctx);
        let Some(s) = self.search.as_mut() else { return };
        let Some(url) = s.stack.last().map(|h| h.url.clone()) else { return };
        let Some(Loaded::Ready(detail)) = s.details.remove(&url) else { return };
        let urls = s.missing_thumbs(detail.sections.iter().flat_map(|section| &section.hits));
        s.details.insert(url, Loaded::Ready(detail));
        if !urls.is_empty() {
            search::fetch_thumbs(urls, s.id, self.live_search.clone(), ctx.clone(), sender);
        }
    }

    /// The enlarged cover. Its small copy stands in until the large one loads,
    /// and for good if that fails.
    fn zoom_dialog(&mut self, ctx: &egui::Context) {
        let Some(s) = self.search.as_mut() else { return };
        let Some(url) = s.zoom.clone() else { return };
        let large = s.zooms.get(&url);
        let texture = large.and_then(Option::as_ref).or(s.thumbs.get(&url));
        let loading = large.is_none();
        let modal = egui::Modal::new(egui::Id::new("cover")).show(ctx, |ui| {
            let side = ui.ctx().content_rect().size().min_elem().min(ZOOM_SIDE + 48.0) - 48.0;
            let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::click());
            match texture {
                Some(texture) => {
                    egui::Image::new(texture).corner_radius(3.0).paint_at(ui, rect);
                }
                None => {
                    ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.inactive.bg_fill);
                }
            }
            if loading {
                ui.put(egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(24.0)), egui::Spinner::new());
            }
            response.clicked()
        });
        if modal.inner || modal.should_close() {
            s.zoom = None;
        }
    }

    /// The running download and the queue's length, for while results hide the queue.
    fn queue_strip(&self, ui: &mut egui::Ui) {
        let waiting = self.jobs.iter().filter(|j| matches!(j.status, Status::Queued)).count();
        let active = self.jobs.iter().find(|j| matches!(j.status, Status::Running | Status::Processing(_)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if waiting > 0 {
                ui.label(egui::RichText::new(format!("+{waiting} queued")).small());
            }
            let Some(j) = active else { return };
            let item = j.item.map(|(i, n)| format!(" [{i}/{n}]")).unwrap_or_default();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| match &j.status {
                Status::Processing(step) => {
                    ui.spinner();
                    ui.add(egui::Label::new(format!("{step}{item}  {}", j.name())).truncate());
                }
                _ => {
                    let frac = j.frac.unwrap_or(0.0);
                    ui.add(egui::ProgressBar::new(frac).text(format!("{:.0}%{item}  {}", frac * 100.0, j.name())));
                }
            });
        });
    }

    fn job_list(&mut self, ui: &mut egui::Ui) {
        let (mut remove, mut connect, mut retried, mut details) = (None, false, false, None);
        let (out_dir, library) = (self.settings.out_dir.clone(), self.settings.library());
        let offer_connect = self.settings.browser.is_none() && !self.show_browser;
        for j in &mut self.jobs {
            ui.horizontal(|ui| {
                let name = j.name();
                let kind = match () {
                    // A rebuild keeps MP3s and M4As as they are.
                    _ if j.rebuild.is_some() || j.refresh => "Library",
                    _ if job::wants_audio(&j.url, j.mode) => j.audio_format.label(),
                    _ => "MP4",
                };
                let item = j.item.map(|(i, n)| format!(" [{i}/{n}]")).unwrap_or_default();

                let active = matches!(j.status, Status::Running | Status::Processing(_));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if active {
                        if ui.small_button("✖").on_hover_text("Cancel").clicked() {
                            j.cancel.store(true, Ordering::Relaxed);
                            if let Some(pid) = *j.pid.lock().unwrap() {
                                job::kill(pid);
                            }
                        }
                    } else if ui.small_button("🗙").on_hover_text("Remove from list").clicked() {
                        remove = Some(j.id);
                    }
                    if matches!(j.status, Status::Failed(_) | Status::Cancelled)
                        && ui.small_button("Retry").on_hover_text("Queue it again").clicked()
                    {
                        j.retry();
                        retried = true;
                    }
                    if j.refresh
                        && matches!(j.status, Status::Done | Status::Failed(_) | Status::Cancelled)
                        && ui.small_button("Details").on_hover_text("What this refresh did with each song, and its Log").clicked()
                    {
                        details = Some(j.id);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(kind).small().weak());
                        match &j.status {
                            Status::Queued => {
                                ui.label(format!("{name} — queued"));
                            }
                            Status::Running => {
                                let frac = j.frac.unwrap_or(0.0);
                                ui.add(
                                    egui::ProgressBar::new(frac)
                                        .text(format!("{:.0}%{item}  {name}", frac * 100.0)),
                                );
                            }
                            Status::Processing(step) => {
                                ui.spinner();
                                ui.label(format!("{step}{item}  {name}"));
                            }
                            Status::Done if j.refresh => {
                                if ui.link(j.done_label()).on_hover_text("What this refresh did with each song, and its Log").clicked() {
                                    details = Some(j.id);
                                }
                            }
                            Status::Done => {
                                if ui.link(j.done_label()).on_hover_text("Show in folder").clicked() {
                                    match &j.file {
                                        Some(f) => reveal(f),
                                        None if j.rebuild.is_some() || j.refresh || library::handles(&j.url, j.mode) => {
                                            open_path(&library)
                                        }
                                        None => open_path(&out_dir),
                                    }
                                }
                            }
                            Status::Failed(e) => {
                                let name = if j.collection.is_empty() { &name } else { &j.collection };
                                ui.colored_label(ui.visuals().error_fg_color, format!("✖ {name}"))
                                    .on_hover_text(e);
                            }
                            Status::Cancelled => {
                                let name = if j.collection.is_empty() { &name } else { &j.collection };
                                ui.label(egui::RichText::new(format!("{name} — cancelled")).weak());
                            }
                        }
                    });
                });
            });
            if let Status::Failed(e) = &j.status {
                ui.label(egui::RichText::new(e).small().color(ui.visuals().error_fg_color));
                if offer_connect && job::needs_login(e) && ui.small_button(connect_label()).clicked() {
                    connect = true;
                }
            }
        }
        if let Some(id) = remove {
            self.jobs.retain(|j| j.id != id);
        }
        self.history_dirty |= remove.is_some() || retried;
        self.show_browser |= connect;
        self.details = details.or(self.details);
    }

    /// What a refresh did: its files by outcome, problems first, and its Log lines.
    fn details_dialog(&mut self, ctx: &egui::Context) {
        let Some(j) = self.details.and_then(|id| self.jobs.iter().find(|j| j.id == id)) else {
            self.details = None;
            return;
        };
        let library = self.settings.library();
        let relative = |p: &Path| p.strip_prefix(&library).unwrap_or(p).display().to_string();
        let tally = if j.outcomes.is_empty() { j.tally.clone() } else { check::tally(j.outcomes.values()) };
        // Problems first; refreshed songs last and closed.
        let groups: Vec<(check::Outcome, Vec<&PathBuf>)> = check::Outcome::ALL
            .into_iter()
            .rev()
            .map(|o| {
                let mut files: Vec<&PathBuf> = j.outcomes.iter().filter(|(_, x)| **x == o).map(|(p, _)| p).collect();
                files.sort();
                (o, files)
            })
            .filter(|(_, files)| !files.is_empty())
            .collect();
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("refresh details")).show(ctx, |ui| {
            let screen = ui.ctx().content_rect().size();
            ui.set_width((screen.x - 80.0).clamp(300.0, 760.0));
            let list_height = ((screen.y - 260.0) / 2.0).max(80.0);
            ui.strong(&j.collection);
            ui.label(match tally.is_empty() {
                true => "No song was looked up.".to_string(),
                false => check::tally_line(&tally),
            });
            if let Status::Failed(e) = &j.status {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            if j.outcomes.is_empty() && j.log.is_empty() {
                ui.label(egui::RichText::new("The songs and the Log of a refresh are kept until dropdl closes.").weak());
            }
            for (outcome, files) in &groups {
                egui::CollapsingHeader::new(format!("{} {}", files.len(), outcome.done()))
                    .default_open(*outcome != check::Outcome::Refreshed)
                    .show(ui, |ui| {
                        let row = ui.text_style_height(&egui::TextStyle::Small) + ui.spacing().item_spacing.y;
                        egui::ScrollArea::vertical().id_salt(outcome).max_height(list_height).auto_shrink([false, true]).show_rows(ui, row, files.len(), |ui, rows| {
                            for file in &files[rows] {
                                if ui.link(egui::RichText::new(relative(file)).small()).on_hover_text("Show in folder").clicked() {
                                    reveal(file);
                                }
                            }
                        });
                    });
            }
            if !j.log.is_empty() {
                egui::CollapsingHeader::new(format!("Log ({} lines)", j.log.len())).show(ui, |ui| {
                    let row = ui.text_style_height(&egui::TextStyle::Small) + ui.spacing().item_spacing.y;
                    egui::ScrollArea::both().id_salt("refresh log").max_height(list_height).auto_shrink([false, true]).show_rows(ui, row, j.log.len(), |ui, rows| {
                        for line in &j.log[rows] {
                            ui.label(egui::RichText::new(line).monospace().small());
                        }
                    });
                });
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if !groups.is_empty() && ui.button("Copy").on_hover_text("Copies the songs by outcome and the Log").clicked() {
                    let mut text = vec![j.collection.clone(), check::tally_line(&tally)];
                    for (outcome, files) in &groups {
                        text.push(format!("\n{} {}:", files.len(), outcome.done()));
                        text.extend(files.iter().map(|f| relative(f)));
                    }
                    text.push("\nLog:".into());
                    text.extend(j.log.iter().cloned());
                    ui.ctx().copy_text(text.join("\n"));
                }
                close = ui.button("Close").clicked();
            });
        });
        if close || modal.should_close() {
            self.details = None;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.handle_messages();
        let ctx = ui.ctx().clone();
        if self.recheck.is_some() && !self.refreshing() {
            let outcomes = self.recheck.take().unwrap_or_default();
            self.start_check(&ctx, outcomes);
        }
        if let Some(url) = self.release_page.take() {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        if self.relaunch.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // Ctrl+V (⌘V) anywhere outside the text box downloads the clipboard link right away.
        if !ctx.egui_wants_keyboard_input() {
            let pasted = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Paste(s) => Some(s.clone()),
                    _ => None,
                })
            });
            // With a review row open, a link is meant for that row; with one
            // folder of the library check open, a YouTube Music or MusicBrainz link is meant for it.
            let check_folder = match &mut self.check {
                Some(LibraryCheck::Ready { links, open, .. }) if open.len() == 1 => Some((links, open[0].clone())),
                _ => None,
            };
            if let Some(r) = self.rebuild.as_mut().filter(|r| r.open.is_some())
                && let Some(text) = &pasted
            {
                r.link = text.trim().to_string();
            } else if let Some((links, dir)) = check_folder
                && let Some(text) = pasted.as_ref().filter(|t| library::pasted(t).is_some())
            {
                links.insert(dir, text.trim().to_string());
            } else if let Some(text) = pasted
                && !self.enqueue(&text)
            {
                self.input = text;
            }
        }
        self.schedule(&ctx);
        if self.history_dirty {
            self.save_history();
        }

        egui::Frame::central_panel(ui.style()).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            self.tools_bar(ui);
            if self.show_browser {
                self.browser_panel(ui);
            }
            ui.add_space(6.0);
            self.input_row(ui);
            if self.rebuild.is_some() {
                self.rebuild_header(ui);
            } else if self.search.is_some() {
                self.search_tabs(ui);
            } else {
                self.options(ui);
            }
            ui.separator();

            let log_h = if self.show_log { 140.0 } else { 0.0 };
            // Each results tab keeps its own scroll position.
            let area = self.search.as_ref().map(|s| (s.tab, s.stack.last().map(|h| h.url.clone())));
            egui::ScrollArea::vertical()
                .id_salt(("jobs", area))
                .max_height((ui.available_height() - log_h - 28.0).max(60.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if self.rebuild.is_some() {
                        self.rebuild_list(ui);
                        return;
                    }
                    if self.search.is_some() {
                        self.search_list(ui);
                        return;
                    }
                    if self.jobs.is_empty() {
                        ui.add_space(20.0);
                        ui.vertical_centered(|ui| {
                            ui.label(egui::RichText::new(format!("Copy a link and press {PASTE_KEY} here.")).weak());
                        });
                    }
                    self.job_list(ui);
                });

            ui.separator();
            ui.horizontal(|ui| {
                let arrow = if self.show_log { "⏷" } else { "⏵" };
                if ui.small_button(format!("{arrow} Log")).clicked() {
                    self.show_log = !self.show_log;
                }
                if self.show_log && ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(self.log.join("\n"));
                }
                if self.search.is_some() || self.rebuild.is_some() {
                    self.queue_strip(ui);
                } else if self.jobs.iter().any(Job::finished) {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Clear list").on_hover_text("Removes the finished downloads from the list. The files stay").clicked() {
                            self.clear_finished();
                        }
                    });
                }
            });
            if self.show_log {
                egui::ScrollArea::vertical()
                    .id_salt("log")
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.label(egui::RichText::new(line).monospace().small());
                        }
                    });
            }
        });
        self.zoom_dialog(&ctx);
        self.details_dialog(&ctx);
        self.save_rebuild();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Running jobs are saved as queued, so they start again next time.
        self.save_history();
        self.stop_preview();
        preview::clear();
        // eframe has saved the settings by now, so the new build reads them.
        if let Some(path) = &self.relaunch
            && let Err(e) = update::relaunch(path)
        {
            eprintln!("could not start {}: {e}", path.display());
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}

/// egui's built-in font has no CJK/Korean glyphs; borrow them from the system
/// so titles in those scripts don't render as boxes.
fn add_fallback_fonts(ctx: &egui::Context) {
    let fonts: Vec<PathBuf> = if cfg!(windows) {
        let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or("C:\\Windows".into())).join("Fonts");
        ["msyh.ttc", "malgun.ttf"].iter().map(|f| dir.join(f)).collect()
    } else if cfg!(target_os = "macos") {
        ["Hiragino Sans GB.ttc", "AppleSDGothicNeo.ttc"]
            .iter()
            .map(|f| PathBuf::from("/System/Library/Fonts").join(f))
            .collect()
    } else {
        // Noto Sans CJK covers Chinese, Japanese and Korean; its folder differs per distribution.
        [
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc",
        ]
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .take(1)
        .collect()
    };
    let mut defs = egui::FontDefinitions::default();
    for path in fonts {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        defs.font_data.insert(name.clone(), Arc::new(egui::FontData::from_owned(bytes)));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            defs.families.entry(family).or_default().push(name.clone());
        }
    }
    ctx.set_fonts(defs);
}

/// Opens a folder in Explorer / Finder.
fn open_path(path: &std::path::Path) {
    let program = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = tools::command(program).arg(path).spawn();
}

/// Opens System Settings at Privacy & Security > Full Disk Access (macOS).
/// "Connect Firefox", or "Connect browser" where there's a choice.
fn connect_label() -> String {
    match job::browsers() {
        [only] => format!("Connect {}", only.name),
        _ => "Connect browser".into(),
    }
}

/// Opens a link in the connected browser, whose YouTube login then applies,
/// or else in the system's default browser.
fn open_in_browser(url: &str, browser: Option<Browser>, ctx: &egui::Context) {
    if let Some(browser) = browser {
        let mut cmd = if cfg!(windows) {
            // `start` finds the browser through its App Paths entry, which `PATH` often lacks.
            let mut c = tools::command("cmd");
            c.args(["/C", "start", "", browser.id]);
            c
        } else if cfg!(target_os = "macos") {
            let mut c = tools::command("open");
            c.args(["-a", browser.app]);
            c
        } else {
            tools::command(browser.id)
        };
        if cmd.arg(url).spawn().is_ok() {
            return;
        }
    }
    ctx.open_url(egui::OpenUrl::new_tab(url));
}

fn open_privacy_settings() {
    let _ = tools::command("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        .spawn();
}

/// `path` with the home folder shortened to `~`, so screenshots and logs don't show the user name.
fn display_path(path: &Path) -> String {
    tilde(path, dirs::home_dir().as_deref())
}

fn tilde(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

/// Replaces every path inside `home` in `text` with `~`. Only `home` followed by a separator
/// matches, so `/Users/ana` doesn't change `/Users/anabel`.
fn tilde_in(text: &str, home: Option<&Path>) -> String {
    let Some(home) = home else { return text.to_string() };
    let sep = std::path::MAIN_SEPARATOR;
    text.replace(&format!("{}{sep}", home.display()), &format!("~{sep}"))
}

/// Shows `file` selected in Explorer / Finder.
fn reveal(file: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = tools::command("explorer")
            .raw_arg(format!("/select,\"{}\"", file.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    let _ = tools::command("open").arg("-R").arg(file).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    open_path(file.parent().unwrap_or(file));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_settings() {
        let saved = |browser: &str| Settings {
            out_dir: std::env::temp_dir(),
            browser: Some(browser.into()),
            ..Settings::default()
        };
        assert_eq!(saved("edge").repair().browser, None);
        let chrome = cfg!(target_os = "macos").then_some("chrome");
        assert_eq!(saved("chrome").repair().browser.as_deref(), chrome);
        assert_eq!(saved("firefox").repair().browser.as_deref(), Some("firefox"));
        let missing = Settings { out_dir: "/no/such/folder".into(), ..Settings::default() };
        assert_eq!(missing.repair().out_dir, Settings::default().out_dir);
    }

    #[test]
    fn library_folder() {
        let default = Settings::default();
        assert_eq!(default.library(), library::root(&default.out_dir));
        let picked = Settings { library_dir: Some(std::env::temp_dir()), ..Settings::default() };
        assert_eq!(picked.repair().library(), std::env::temp_dir());
        // A library on a drive that isn't connected goes back to the default.
        let gone = Settings { library_dir: Some("/no/such/folder".into()), ..Settings::default() };
        assert_eq!(gone.repair().library_dir, None);
    }

    #[test]
    fn tilde_paths() {
        let home = Path::new("/home/user");
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(tilde(&home.join("Downloads"), Some(home)), format!("~{sep}Downloads"));
        assert_eq!(tilde(home, Some(home)), "~");
        assert_eq!(tilde(Path::new("/home/username/x"), Some(home)), "/home/username/x");
        assert_eq!(tilde(Path::new("/media/usb"), Some(home)), "/media/usb");
        assert_eq!(tilde(Path::new("/media/usb"), None), "/media/usb");
    }

    #[test]
    fn tilde_log_lines() {
        let home = Path::new("/home/user");
        let s = std::path::MAIN_SEPARATOR;
        let line = format!("-P /home/user{s}Music{s}dropdl --ffmpeg-location /home/user{s}bin /home/username{s}x");
        assert_eq!(
            tilde_in(&line, Some(home)),
            format!("-P ~{s}Music{s}dropdl --ffmpeg-location ~{s}bin /home/username{s}x")
        );
        assert_eq!(tilde_in(&line, None), line);
    }

    /// An app without a window, and a sender for its messages.
    #[test]
    fn update_states() {
        let (mut app, tx) = test_app();
        let send = |e| tx.send(Msg::Update(e)).unwrap();

        send(update::Event::Available("9.9.9".into()));
        app.handle_messages();
        assert!(matches!(&app.update, Some(AppUpdate::Available(v)) if v == "9.9.9"));
        assert!(!app.updating());

        app.update = Some(AppUpdate::Installing("9.9.9".into(), 0.0));
        // A check that ends during the install doesn't bring the button back.
        send(update::Event::Available("9.9.9".into()));
        send(update::Event::Progress(0.5));
        app.handle_messages();
        assert!(matches!(app.update, Some(AppUpdate::Installing(_, p)) if p == 0.5));
        assert!(app.updating());

        // A failure shows the download page and allows another try.
        send(update::Event::Done(Err("read-only folder".into())));
        app.handle_messages();
        assert!(matches!(&app.update, Some(AppUpdate::Available(_))));
        assert_eq!(app.release_page.as_deref(), Some("https://github.com/edarbieto/dropdl/releases/tag/v9.9.9"));
        assert!(app.log.iter().any(|l| l.contains("read-only folder")));

        app.update = Some(AppUpdate::Installing("9.9.9".into(), 1.0));
        send(update::Event::Done(Ok("new".into())));
        app.handle_messages();
        assert_eq!(app.relaunch.as_deref(), Some(Path::new("new")));
        assert!(app.updating());
    }

    /// A job started now would be cut off by the restart.
    #[test]
    fn no_new_jobs_during_an_update() {
        let (mut app, _tx) = test_app();
        app.tools = Tool::ALL.iter().map(|&t| (t, ToolState::Ready { path: "bin/tool".into(), version: "1".into() })).collect();
        app.enqueue("https://example.com/video");
        app.update = Some(AppUpdate::Installing("9.9.9".into(), 0.0));
        app.schedule(&egui::Context::default());
        assert!(matches!(app.jobs[0].status, Status::Queued));
    }

    fn test_app() -> (App, Sender<Msg>) {
        let (tx, rx) = channel();
        let app = App {
            settings: Settings::default(),
            input: String::new(),
            tools: Vec::new(),
            jobs: Vec::new(),
            next_id: 0,
            log: Vec::new(),
            show_log: false,
            show_browser: false,
            pick: job::browsers()[0],
            cookie_check: CookieCheck::Idle,
            dirs: paths::AppDirs { bin: "bin".into(), config: "config".into(), portable: false },
            checking: false,
            tx: tx.clone(),
            rx,
            search: None,
            last_search: 0,
            live_search: Arc::default(),
            ytm: Arc::new(Mutex::new(ytm::Client::new())),
            preview: None,
            last_preview: 0,
            no_preview: HashMap::new(),
            update: None,
            relaunch: None,
            release_page: None,
            rebuild: None,
            last_rebuild: 0,
            history_dirty: false,
            check: None,
            last_check: 0,
            recheck: None,
            details: None,
        };
        (app, tx)
    }

    fn hit(url: &str) -> Hit {
        Hit {
            kind: Kind::Album,
            title: "Title".into(),
            subtitle: String::new(),
            artist: String::new(),
            seconds: None,
            album: None,
            explicit: false,
            thumb: None,
            url: url.into(),
        }
    }

    fn page(url: &str) -> search::Event {
        search::Event::Page(Kind::Song, Ok(ytm::SearchPage { hits: vec![hit(url)], next: None }))
    }

    #[test]
    fn search_results_are_library_audio() {
        let (mut app, _) = test_app();
        app.settings.mode = Mode::Video;
        app.settings.audio_format = AudioFormat::Mp3;
        app.add_hit(&hit("https://music.youtube.com/browse/MPREb_1"));
        let j = &app.jobs[0];
        assert_eq!(j.mode, Mode::Audio);
        assert_eq!(j.audio_format, AudioFormat::Mp3);
        assert!(library::handles(&j.url, j.mode));
        assert_eq!(j.name(), "Title");
    }

    #[test]
    fn late_search_results_are_dropped() {
        let (mut app, tx) = test_app();
        app.search = Some(Search::new(2, "new".into(), Kind::Song));
        tx.send(Msg::Search(1, page("old"))).unwrap();
        tx.send(Msg::Search(2, page("new"))).unwrap();
        app.handle_messages();
        let hits = &app.search.as_ref().unwrap().results[&Kind::Song].hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "new");
        app.close_search();
        tx.send(Msg::Search(2, page("closed"))).unwrap();
        app.handle_messages();
        assert!(app.search.is_none());
    }

    fn detail(hits: Vec<Hit>) -> ytm::Detail {
        ytm::Detail {
            summary: "2 songs · 8 minutes".into(),
            sections: vec![ytm::Section { title: String::new(), hits, more: None }],
            top: None,
        }
    }

    #[test]
    fn going_back_keeps_what_was_open() {
        let (mut app, tx) = test_app();
        let ctx = egui::Context::default();
        app.search = Some(Search::new(1, "q".into(), Kind::Album));
        app.search.as_mut().unwrap().add_page(Kind::Album, Ok(ytm::SearchPage { hits: vec![hit("album")], next: None }));
        app.open_hit(hit("album"), &ctx);
        tx.send(Msg::Search(1, search::Event::Detail("album".into(), Ok(detail(vec![hit("song")]))))).unwrap();
        app.handle_messages();
        app.open_hit(hit("artist"), &ctx);
        let s = app.search.as_mut().unwrap();
        assert_eq!(s.stack.len(), 2);
        s.stack.pop();
        s.stack.pop();
        // Results and the page read before are still there: nothing loads again.
        assert_eq!(s.results[&Kind::Album].hits.len(), 1);
        assert!(s.detail("album").is_some());
    }

    #[test]
    fn opening_a_read_page_is_instant() {
        let (mut app, _tx) = test_app();
        let ctx = egui::Context::default();
        let mut search = Search::new(1, "q".into(), Kind::Album);
        search.details.insert("album".into(), Loaded::Ready(detail(Vec::new())));
        app.search = Some(search);
        app.open_hit(hit("album"), &ctx);
        assert!(app.search.as_ref().unwrap().detail("album").is_some());
    }

    #[test]
    fn failed_pages_can_be_opened_again() {
        let (mut app, tx) = test_app();
        app.search = Some(Search::new(1, "q".into(), Kind::Album));
        tx.send(Msg::Search(1, search::Event::Detail("album".into(), Err("offline".into())))).unwrap();
        app.handle_messages();
        assert!(matches!(app.search.as_ref().unwrap().details["album"], Loaded::Failed(_)));
        app.open_hit(hit("album"), &egui::Context::default());
        assert!(matches!(app.search.as_ref().unwrap().details["album"], Loaded::Loading));
    }

    #[test]
    fn a_failed_preview_says_why_and_a_stopped_one_is_ignored() {
        let (mut app, tx) = test_app();
        app.preview = Some(preview::Preview::start(2, Hit { url: "x".into(), ..hit("x") }, None, |_| {}));
        tx.send(Msg::Preview(1, preview::Event::Ended(Err("old".into())))).unwrap();
        app.handle_messages();
        assert!(app.preview.is_some() && app.no_preview.is_empty());
        tx.send(Msg::Preview(2, preview::Event::Ended(Err("no clip".into())))).unwrap();
        app.handle_messages();
        assert!(app.preview.is_none());
        assert_eq!(app.no_preview["x"], "no clip");
    }

    #[test]
    fn artist_releases_keep_settings() {
        let (mut app, tx) = test_app();
        app.push_job("https://music.youtube.com/channel/UC1".into(), Mode::Audio, AudioFormat::Mp3);
        let links = vec!["https://music.youtube.com/browse/MPREb_1".into(), "https://music.youtube.com/browse/MPREb_2".into()];
        tx.send(Msg::Job(0, Event::Enqueue(links))).unwrap();
        app.handle_messages();
        assert_eq!(app.jobs.len(), 3);
        assert_eq!(app.jobs.iter().find(|j| j.id == 0).unwrap().queued, 2);
        // Newest first: the first release is the oldest new job, so it runs first.
        let releases: Vec<_> = app.jobs.iter().rev().skip(1).collect();
        assert!(releases[0].url.ends_with("MPREb_1") && releases[1].url.ends_with("MPREb_2"));
        assert!(releases.iter().all(|j| j.mode == Mode::Audio && j.audio_format == AudioFormat::Mp3));
        assert!(releases.iter().all(|j| matches!(j.status, Status::Queued)));
    }

    #[test]
    fn album_progress_and_summary() {
        let (mut app, tx) = test_app();
        app.push_job("https://music.youtube.com/browse/MPREb_1".into(), Mode::Auto, AudioFormat::M4a);
        let send = |e| tx.send(Msg::Job(0, e)).unwrap();
        let progress = |title: &str| Event::Progress { frac: Some(0.5), item: Some((2, 3)), title: title.into() };
        send(Event::Collection("Downface – Within".into()));
        send(Event::Skipped("01 - Lowmen.m4a".into()));
        send(progress("Cold and Overcome"));
        app.handle_messages();
        let j = &app.jobs[0];
        // Track titles don't replace the album name.
        assert_eq!(j.name(), "Downface – Within · Cold and Overcome");
        send(Event::Done("02 - Cold and Overcome.m4a".into()));
        send(progress("Purge"));
        send(Event::Done("03 - Purge.m4a".into()));
        tx.send(Msg::JobEnd(0, Ok(()))).unwrap();
        app.handle_messages();
        let j = &app.jobs[0];
        assert!(matches!(j.status, Status::Done));
        assert_eq!(j.done_label(), "✔ Downface – Within — 3 tracks (1 skipped)");
    }

    #[test]
    fn retry_queues_a_failed_job_again() {
        let (mut app, tx) = test_app();
        app.push_job("https://music.youtube.com/browse/MPREb_1".into(), Mode::Auto, AudioFormat::M4a);
        tx.send(Msg::Job(0, Event::Skipped("01 - Lowmen.m4a".into()))).unwrap();
        tx.send(Msg::JobEnd(0, Err("1 of 3 tracks failed: Network error".into()))).unwrap();
        app.handle_messages();
        app.jobs[0].cancel.store(true, Ordering::Relaxed);
        app.jobs[0].retry();
        let j = &app.jobs[0];
        assert!(matches!(j.status, Status::Queued));
        assert!(j.file.is_none() && j.count == 0 && j.skipped == 0 && !j.cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn history_restores_the_list() {
        let (mut app, tx) = test_app();
        app.push_job("https://music.youtube.com/browse/MPREb_1".into(), Mode::Auto, AudioFormat::M4a);
        app.push_job("https://x.com/a".into(), Mode::Video, AudioFormat::Mp3);
        let send = |id, e| tx.send(Msg::Job(id, e)).unwrap();
        send(0, Event::Collection("Downface – Within".into()));
        send(0, Event::Skipped("01 - Lowmen.m4a".into()));
        send(0, Event::Done("02 - Purge.m4a".into()));
        tx.send(Msg::JobEnd(0, Ok(()))).unwrap();
        send(1, Event::Processing("Converting".into()));
        app.handle_messages();
        assert!(app.history_dirty);

        let restored: Vec<Job> = app.jobs.iter().map(Job::entry).enumerate().map(|(i, e)| Job::restore(i, e)).collect();
        // The running job starts again; the finished one keeps its row.
        assert!(matches!(restored[0].status, Status::Queued));
        assert_eq!((restored[0].mode, restored[0].audio_format), (Mode::Video, AudioFormat::Mp3));
        assert!(matches!(restored[1].status, Status::Done));
        assert_eq!(restored[1].done_label(), "✔ Downface – Within — 2 tracks (1 skipped)");
        assert_eq!(restored[1].file, Some("01 - Lowmen.m4a".into()));

        app.clear_finished();
        assert_eq!(app.jobs.len(), 1);
        assert_eq!(app.jobs[0].url, "https://x.com/a");
    }

    #[test]
    fn check_then_refresh_incomplete() {
        let (mut app, tx) = test_app();
        app.check = Some(LibraryCheck::Reading { id: 1, cancel: Arc::default(), done: 0, total: 0, outcomes: HashMap::new() });
        tx.send(Msg::Check(1, check::Event::Progress(20, 40))).unwrap();
        app.handle_messages();
        assert!(matches!(app.check, Some(LibraryCheck::Reading { done: 20, total: 40, .. })));
        // An older check's result is ignored.
        tx.send(Msg::Check(0, check::Event::Done(check::Report::default()))).unwrap();
        app.handle_messages();
        assert!(matches!(app.check, Some(LibraryCheck::Reading { .. })));
        tx.send(Msg::Check(1, check::Event::Done(check::Report { total: 40, songs: vec![] }))).unwrap();
        app.handle_messages();
        assert!(matches!(app.check, Some(LibraryCheck::Ready { filter: None, .. })));

        app.queue_refresh(Some(vec!["a.m4a".into(), "b.m4a".into()]), None);
        let j = &app.jobs[0];
        assert!(j.refresh && j.refresh_paths.as_ref().unwrap().len() == 2);
        assert_eq!(j.name(), "Refresh metadata (2 songs)");
        // Retry after a restart refreshes the same files.
        assert_eq!(Job::restore(0, j.entry()).refresh_paths.unwrap().len(), 2);
        app.queue_refresh(Some(vec!["c.m4a".into()]), Some("https://youtu.be/dQw4w9WgXcQ".into()));
        assert_eq!(app.jobs[0].name(), "Refresh metadata (1 song, pasted link)");
        assert_eq!(Job::restore(0, app.jobs[0].entry()).refresh_link.as_deref(), Some("https://youtu.be/dQw4w9WgXcQ"));
        app.jobs.remove(0);
        let j = &app.jobs[0];

        // The refresh's outcomes go to the check that follows it.
        let id = j.id;
        tx.send(Msg::Job(id, Event::Outcome("a.m4a".into(), check::Outcome::NoMatch))).unwrap();
        tx.send(Msg::Job(id, Event::Log("no MusicBrainz match now, kept as it is: a.m4a".into()))).unwrap();
        tx.send(Msg::JobEnd(id, Ok(()))).unwrap();
        app.handle_messages();
        let outcomes = app.recheck.take().unwrap();
        assert!(!app.refreshing());
        // The row says what the refresh did; the counts stay in the list.
        assert_eq!(app.jobs[0].done_label(), "✔ Refresh metadata (2 songs) — 1 without a MusicBrainz match");
        assert_eq!(Job::restore(0, app.jobs[0].entry()).done_label(), app.jobs[0].done_label());
        assert_eq!(app.jobs[0].log, ["no MusicBrainz match now, kept as it is: a.m4a"]);
        let mut again = Job::restore(1, app.jobs[0].entry());
        again.retry();
        assert!(again.tally.is_empty());
        app.check = Some(LibraryCheck::Reading { id: 2, cancel: Arc::default(), done: 0, total: 0, outcomes });
        let song = check::Song { path: "a.m4a".into(), missing: vec![tags::Field::Genre], outcome: None };
        tx.send(Msg::Check(2, check::Event::Done(check::Report { total: 40, songs: vec![song] }))).unwrap();
        app.handle_messages();
        let Some(LibraryCheck::Ready { report, .. }) = &app.check else { panic!("no report") };
        assert_eq!(report.songs[0].why(), Some("no MusicBrainz match"));
    }

    #[test]
    fn rebuild_review_queues_one_job() {
        let (mut app, tx) = test_app();
        app.close_search();
        let mut review = rebuild::Review::new(7, "/music/old".into());
        let song = |id: &str| Hit { kind: Kind::Song, url: format!("https://music.youtube.com/watch?v={id}"), ..hit(id) };
        let source = |name: &str| rebuild::Source { path: format!("/music/old/{name}.mp3").into(), ..Default::default() };
        let found = |name: &str| rebuild::entry(source(name), Ok(rebuild::Match::Found(song(name))), Vec::new(), Path::new("/lib"));
        review.entries = vec![found("a"), found("b"), rebuild::entry(source("c"), Ok(rebuild::Match::NotFound), Vec::new(), Path::new("/lib"))];
        review.entries[1].checked = false;
        let cancel = review.cancel.clone();
        app.rebuild = Some(review);
        // Results of an older scan are dropped.
        tx.send(Msg::Rebuild(6, rebuild::Event::Done)).unwrap();
        app.handle_messages();
        assert!(!app.rebuild.as_ref().unwrap().done);
        tx.send(Msg::Rebuild(7, rebuild::Event::Done)).unwrap();
        app.handle_messages();
        assert!(app.rebuild.as_ref().unwrap().done);

        app.add_rebuild();
        assert!(app.rebuild.is_none() && cancel.load(Ordering::Relaxed));
        let job = &app.jobs[0];
        let items = job.rebuild.as_ref().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].video_id.as_str(), items[0].action), ("a", library::Action::Keep));
        assert_eq!(job.name(), "Rebuild: old (1 files)");
    }

    #[test]
    fn done_labels() {
        let (mut app, _) = test_app();
        app.push_job("https://x.com/a".into(), Mode::Auto, AudioFormat::M4a);
        let j = &mut app.jobs[0];
        assert_eq!(j.done_label(), "✔ https://x.com/a");
        j.title = "Get Lucky".into();
        j.count = 1;
        assert_eq!(j.done_label(), "✔ Get Lucky");
        j.skipped = 1;
        assert_eq!(j.done_label(), "✔ Get Lucky (already downloaded)");
        j.skipped = 0;
        j.count = 2;
        assert_eq!(j.done_label(), "✔ Get Lucky (2 files)");
        j.collection = "Downface alone".into();
        assert_eq!(j.done_label(), "✔ Downface alone — 2 tracks");
        j.skipped = 2;
        assert_eq!(j.done_label(), "✔ Downface alone — 2 tracks (all skipped)");
        j.count = 1;
        j.skipped = 0;
        assert_eq!(j.done_label(), "✔ Downface alone — 1 track");
        j.queued = 6;
        j.title = "Glassjaw".into();
        assert_eq!(j.done_label(), "✔ Glassjaw — 6 releases queued");
    }
}
