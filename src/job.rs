//! Turning a link into yt-dlp arguments, running yt-dlp and parsing its output.
//! The format rules are documented in docs/download-rules.md.

use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::tools::command;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Auto,
    Video,
    Audio,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum AudioFormat {
    /// Copies the source's AAC stream when there is one, otherwise converts.
    #[default]
    M4a,
    Mp3,
}

impl AudioFormat {
    pub fn label(self) -> &'static str {
        match self {
            AudioFormat::M4a => "M4A",
            AudioFormat::Mp3 => "MP3",
        }
    }
}

/// A browser dropdl can read cookies from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Browser {
    /// yt-dlp's name, also the saved setting.
    pub id: &'static str,
    pub name: &'static str,
    /// Data folder inside the platform's data dir (checked for macOS's block).
    dir: &'static str,
    /// macOS app name, for `open -a`.
    pub app: &'static str,
}

pub const FIREFOX: Browser = Browser { id: "firefox", name: "Firefox", dir: "Firefox", app: "Firefox" };
pub const CHROME: Browser = Browser { id: "chrome", name: "Chrome", dir: "Google/Chrome", app: "Google Chrome" };

/// The browsers offered on this platform, the default first. Chrome only on
/// macOS: on Windows app-bound encryption locks its cookies, and Linux is
/// untested (see docs/cookies.md).
pub fn browsers() -> &'static [Browser] {
    if cfg!(target_os = "macos") { &[FIREFOX, CHROME] } else { &[FIREFOX] }
}

pub fn browser(id: &str) -> Option<Browser> {
    browsers().iter().copied().find(|b| b.id == id)
}

/// Start of the error shown when macOS blocks a browser's data folder (macOS 27
/// protects browser data from other apps; Full Disk Access lifts it).
const FULL_DISK_ACCESS: &str = "macOS blocks access to ";

pub fn needs_full_disk_access(error: &str) -> bool {
    error.starts_with(FULL_DISK_ACCESS)
}

fn full_disk_access_hint(browser: Browser) -> String {
    format!("{FULL_DISK_ACCESS}{}'s data. Give dropdl Full Disk Access, then restart dropdl.", browser.name)
}

/// Shown when Chrome's cookies were found but its key wasn't: on macOS the
/// key is in the Keychain, which asks before handing it out.
const KEYCHAIN_HINT: &str =
    "Couldn't unlock Chrome's cookies. Click Test again and choose Always Allow when macOS asks for your password.";

/// Start of the error shown when a download needs a login.
const LOGIN: &str = "This needs a login";

/// Whether an error asks for a login, so the UI can offer to connect a browser.
pub fn needs_login(error: &str) -> bool {
    error.contains(LOGIN)
}

/// Replaces yt-dlp's error with a short explanation for common failures;
/// other errors are returned as they are. yt-dlp's own message stays in the Log.
/// `browser` is the connected browser, if any.
pub fn explain(err: &str, browser: Option<Browser>) -> String {
    let e = err.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    let connect = match browsers() {
        [only] => only.name.to_string(),
        _ => "a browser".into(),
    };
    if has(&["private video", "video is private"]) {
        "This video is private".to_string()
    } else if has(&["sign in to confirm", "members-only", "join this channel", "login required", "--cookies", "requires authentication", "inappropriate for some users"]) {
        match browser {
            None => format!("{LOGIN}: connect {connect} (🍪) while logged in to the site, then Retry"),
            Some(b) => format!("{LOGIN} that {} doesn't have: log in to the site in {}, then Retry", b.name, b.name),
        }
    } else if has(&["your country", "geo restrict", "geo-restrict", "not available in your region"]) {
        "Not available in your country".into()
    } else if has(&["http error 429", "too many requests", "rate-limit", "rate limit"]) {
        "The site is limiting requests: wait a while, then Retry".into()
    } else if has(&["video unavailable", "has been removed", "no longer available", "does not exist", "http error 404", "account associated with this video has been terminated"]) {
        "Unavailable: the video was removed or the link is wrong".into()
    } else if has(&["unsupported url"]) {
        "This site or link isn't supported".into()
    } else if has(&["getaddrinfo", "failed to resolve", "name or service not known", "nodename nor servname", "timed out", "connection refused", "connection reset", "network is unreachable", "unable to download webpage"]) {
        "Network error: check the internet connection, then Retry".into()
    } else {
        err.to_string()
    }
}

/// Paths to the binaries a download needs.
#[derive(Clone)]
pub struct Tools {
    pub ytdlp: PathBuf,
    pub deno: PathBuf,
    pub ffmpeg: PathBuf,
}

pub struct Request {
    pub url: String,
    pub mode: Mode,
    pub audio_format: AudioFormat,
    pub out_dir: PathBuf,
    pub browser: Option<String>,
    /// Output template of a music library track (`library.rs`), which dropdl
    /// tags itself: no embedded metadata or thumbnail.
    pub template: Option<String>,
    /// Library tracks: embed synced lyrics (LRC) when found, else plain text.
    pub synced_lyrics: bool,
}

/// Something worth showing that yt-dlp reported.
pub enum Event {
    Progress {
        frac: Option<f32>,
        item: Option<(u32, u32)>,
        title: String,
    },
    Processing(String),
    Done(PathBuf),
    /// yt-dlp's format id of a library track's audio ("140", "141").
    Format(String),
    /// A file that already existed and was not downloaded again.
    Skipped(PathBuf),
    /// The name of the album or playlist a job downloads; track titles then
    /// arrive through `Progress`.
    Collection(String),
    Log(String),
    /// Links to queue as new jobs with the same settings (an artist's releases).
    Enqueue(Vec<String>),
    /// What a metadata refresh did with a file, for the next library check.
    Outcome(PathBuf, crate::check::Outcome),
}

/// Returns a normalized URL if `text` looks like a single link.
pub fn parse_url(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        return Some(t.to_string());
    }
    // Accept "youtu.be/abc" style links without a scheme. A path is required:
    // the text box also searches, and "R.E.M." or "will.i.am" are not links.
    let (host, path) = t.split_once('/')?;
    (!path.is_empty() && host.contains('.') && !host.starts_with('.')).then(|| format!("https://{t}"))
}

fn host(url: &str) -> &str {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.strip_prefix("www.").unwrap_or(host)
}

fn is_youtube_music(url: &str) -> bool {
    host(url) == "music.youtube.com"
}

/// Whether the link points at a whole collection (playlist, album) rather
/// than a single item that merely sits inside one.
fn is_collection(url: &str) -> bool {
    let has_video = url.contains("v=") || url.contains("youtu.be/") || url.contains("/shorts/");
    url.contains("/playlist") || url.contains("/browse/") || (url.contains("list=") && !has_video)
}

/// Sites that only serve audio; Auto mode downloads them as audio.
const AUDIO_HOSTS: [&str; 5] = [
    "music.youtube.com",
    "soundcloud.com",
    "bandcamp.com",
    "mixcloud.com",
    "audiomack.com",
];

/// Whether this request ends up as audio only.
pub fn wants_audio(url: &str, mode: Mode) -> bool {
    match mode {
        Mode::Audio => true,
        Mode::Video => false,
        Mode::Auto => {
            let h = host(url);
            AUDIO_HOSTS.iter().any(|a| h == *a || h.ends_with(&format!(".{a}")))
        }
    }
}

pub fn build_args(req: &Request, tools: &Tools) -> Vec<String> {
    let audio = wants_audio(&req.url, req.mode);
    let music = is_youtube_music(&req.url);
    let collection = is_collection(&req.url);

    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));

    push(&["--newline", "--progress", "--no-simulate", "--no-mtime", "--no-playlist", "--encoding", "utf-8"]);
    push(&[
        "--progress-template",
        "download:[dl]%(progress.downloaded_bytes)s|%(progress.total_bytes,progress.total_bytes_estimate)s|%(info.playlist_index)s|%(info.n_entries)s|%(info.title)s",
        "--progress-template",
        "postprocess:[pp]%(progress.postprocessor)s",
        "--print",
        "after_move:[done]%(filepath)s",
    ]);
    push(&["--ffmpeg-location", &tools.ffmpeg.to_string_lossy()]);
    push(&["--js-runtimes", &format!("deno:{}", tools.deno.display())]);
    push(&["-P", &req.out_dir.to_string_lossy()]);
    if let Some(browser) = &req.browser {
        push(&["--cookies-from-browser", browser]);
    }

    if let (true, Some(template)) = (audio, &req.template) {
        push(&audio_format_args(req.audio_format));
        push(&["--print", "after_move:[fmt]%(format_id)s", "-o", template]);
    } else if audio {
        push(&audio_format_args(req.audio_format));
        push(&["--embed-metadata", "--embed-thumbnail"]);
        if music {
            // YouTube Music covers are 16:9 frames with the art in the middle: crop to square.
            push(&[
                "--ppa",
                r#"ThumbnailsConvertor+FFmpeg_o:-c:v mjpeg -vf crop="'if(gt(ih,iw),iw,ih)':'if(gt(iw,ih),ih,iw)'""#,
            ]);
        }
        let template = match (music, collection) {
            (_, true) => {
                push(&["--parse-metadata", "playlist_index:%(track_number)s"]);
                "%(album,playlist_title)s/%(playlist_index)02d - %(title)s.%(ext)s"
            }
            (true, false) => "%(artist,creator,uploader|Unknown)s - %(title)s.%(ext)s",
            (false, false) => "%(title).150B.%(ext)s",
        };
        push(&["-o", template]);
    } else {
        push(&["-t", "mp4", "--embed-metadata"]);
        let template = if collection {
            "%(playlist_title)s/%(playlist_index)03d - %(title).120B.%(ext)s"
        } else {
            "%(title).120B [%(id)s].%(ext)s"
        };
        push(&["-o", template]);
    }

    a.push("--".into());
    a.push(req.url.clone());
    a
}

fn audio_format_args(format: AudioFormat) -> Vec<&'static str> {
    match format {
        // m4a keeps an AAC source as is (YouTube's 140/141); anything else is converted.
        AudioFormat::M4a => vec!["-f", "ba[acodec^=mp4a]/ba/b", "-x", "--audio-format", "m4a"],
        AudioFormat::Mp3 => vec!["-t", "mp3", "--audio-quality", "0"],
    }
}

fn parse_line(line: &str) -> Event {
    if let Some(rest) = line.strip_prefix("[dl]") {
        let mut f = rest.splitn(5, '|');
        let mut num = || f.next().and_then(|s| s.trim().parse::<f64>().ok());
        let (done, total, index, count) = (num(), num(), num(), num());
        let title = f.next().unwrap_or("").trim().to_string();
        let frac = match (done, total) {
            (Some(d), Some(t)) if t > 0.0 => Some((d / t).clamp(0.0, 1.0) as f32),
            _ => None,
        };
        let item = match (index, count) {
            (Some(i), Some(n)) => Some((i as u32, n as u32)),
            _ => None,
        };
        return Event::Progress { frac, item, title };
    }
    if let Some(pp) = line.strip_prefix("[pp]") {
        return Event::Processing(pp.trim().to_string());
    }
    if let Some(path) = line.strip_prefix("[done]") {
        return Event::Done(PathBuf::from(path.trim()));
    }
    if let Some(format) = line.strip_prefix("[fmt]") {
        return Event::Format(format.trim().to_string());
    }
    Event::Log(line.to_string())
}

/// Runs yt-dlp to completion, forwarding events. `pid` is filled while the
/// process runs so it can be cancelled with [`kill`].
pub fn run(
    req: &Request,
    tools: &Tools,
    pid: &Arc<Mutex<Option<u32>>>,
    mut on_event: impl FnMut(Event),
) -> Result<(), String> {
    let args = build_args(req, tools);
    on_event(Event::Log(format!("> yt-dlp {}", args.join(" "))));

    let mut cmd = command(&tools.ytdlp);
    // Own process group, so `kill` reaches the launcher's child too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .args(&args)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start yt-dlp: {e}"))?;
    *pid.lock().unwrap() = Some(child.id());

    let stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        BufReader::new(stderr)
            .split(b'\n')
            .map_while(Result::ok)
            .map(|l| String::from_utf8_lossy(&l).trim_end().to_string())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
    });

    for line in BufReader::new(child.stdout.take().unwrap()).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line).trim_end().to_string();
        if !line.is_empty() {
            on_event(parse_line(&line));
        }
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    *pid.lock().unwrap() = None;
    let errors = err_thread.join().unwrap_or_default();
    for line in &errors {
        on_event(Event::Log(line.clone()));
    }

    if status.success() {
        return Ok(());
    }
    let connected = req.browser.as_deref().and_then(browser);
    let err = last_error(&errors).map_or_else(|| format!("yt-dlp exited with {status}"), |e| explain(&e, connected));
    let Some(browser) = connected else {
        return Err(err);
    };
    let mut log = |line| on_event(Event::Log(line));
    Err(explain_cookie_error(err, browser, blocked(browser), &mut log))
}

fn last_error(lines: &[String]) -> Option<String> {
    lines
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix("ERROR:"))
        .map(|e| e.trim().to_string())
}

/// Kills a running yt-dlp and its children (the executable is a launcher that
/// spawns the real Python process).
pub fn kill(pid: u32) {
    #[cfg(windows)]
    let _ = command("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .output();
    // yt-dlp leads its own process group (see `run`): kill the whole group.
    #[cfg(unix)]
    let _ = command("kill").args(["-KILL", "--", &format!("-{pid}")]).output();
}

/// Checks that yt-dlp can read the browser's cookies; returns how many it found.
/// `--list-impersonate-targets` makes yt-dlp load cookies without touching the network.
/// yt-dlp's output goes to `log` (it names the profile and the count, never cookie values).
pub fn test_cookies(ytdlp: &Path, browser: Browser, mut log: impl FnMut(String)) -> Result<usize, String> {
    let args = ["--cookies-from-browser", browser.id, "--list-impersonate-targets"];
    log(format!("> yt-dlp {}", args.join(" ")));
    let out = command(ytdlp)
        .args(args)
        .env("PYTHONUTF8", "1")
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
    let lines: Vec<String> = text.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect();
    // The impersonate target table that follows is noise here.
    for line in lines.iter().take_while(|l| !l.starts_with("[info] Available impersonate targets")) {
        log(line.clone());
    }
    if let Some(found) = cookie_count(&lines) {
        return found;
    }
    let err = last_error(&lines).unwrap_or_else(|| "could not read cookies".into());
    Err(explain_cookie_error(err, browser, blocked(browser), &mut log))
}

/// Reads yt-dlp's "Extracted N cookies from chrome (M could not be decrypted)".
/// When the key is missing (Keychain denied) every encrypted cookie fails.
fn cookie_count(lines: &[String]) -> Option<Result<usize, String>> {
    let no_key = lines.iter().any(|l| l.contains("no key found"));
    lines.iter().find_map(|line| {
        let rest = line.trim().strip_prefix("Extracted ")?;
        let n = rest.split_whitespace().next()?.parse().ok()?;
        Some(if no_key && rest.contains("could not be decrypted") { Err(KEYCHAIN_HINT.into()) } else { Ok(n) })
    })
}

/// The error macOS gives when reading the browser's data folder is not allowed.
/// yt-dlp only reports "could not find firefox cookies database" in that case.
fn blocked(browser: Browser) -> Option<io::Error> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let dir = dirs::data_dir()?.join(browser.dir);
    match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            Some(io::Error::new(e.kind(), format!("{}: {e}", dir.display())))
        }
        _ => None,
    }
}

/// Replaces a cookie error with the Full Disk Access hint when the folder is
/// blocked, keeping the OS error in the Log.
fn explain_cookie_error(
    err: String,
    browser: Browser,
    blocked: Option<io::Error>,
    log: &mut impl FnMut(String),
) -> String {
    match blocked {
        Some(e) => {
            log(format!("cannot read {}'s data: {e}", browser.name));
            full_disk_access_hint(browser)
        }
        None => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(parse_url(" https://x.com/a "), Some("https://x.com/a".into()));
        assert_eq!(parse_url("youtu.be/abc"), Some("https://youtu.be/abc".into()));
        assert_eq!(parse_url("hello world"), None);
        assert_eq!(parse_url("hello"), None);
        assert_eq!(parse_url("R.E.M."), None);
        assert_eq!(parse_url("will.i.am"), None);
        assert_eq!(parse_url("AC/DC"), None);
    }

    #[test]
    fn classification() {
        let song = "https://music.youtube.com/watch?v=abc&list=RDAMVMabc";
        let album = "https://music.youtube.com/playlist?list=OLAK5uy_xyz";
        let video = "https://www.youtube.com/watch?v=abc&list=PL123";
        assert!(wants_audio(song, Mode::Auto) && !is_collection(song));
        assert!(wants_audio(album, Mode::Auto) && is_collection(album));
        assert!(!wants_audio(video, Mode::Auto) && !is_collection(video));
        assert!(wants_audio(video, Mode::Audio));
        assert!(!wants_audio("https://www.tiktok.com/@u/video/1", Mode::Auto));
        assert!(wants_audio("https://soundcloud.com/a/b", Mode::Auto));
        assert!(wants_audio("https://artist.bandcamp.com/album/x", Mode::Auto));
    }

    #[test]
    fn audio_args() {
        let tools = Tools { ytdlp: "y".into(), deno: "d".into(), ffmpeg: "f".into() };
        let args = |audio_format| {
            let req = Request {
                url: "https://music.youtube.com/watch?v=abc".into(),
                mode: Mode::Auto,
                audio_format,
                out_dir: "o".into(),
                browser: None,
                template: None,
                synced_lyrics: true,
            };
            build_args(&req, &tools).join(" ")
        };
        let m4a = args(AudioFormat::M4a);
        assert!(m4a.contains("-f ba[acodec^=mp4a]/ba/b -x --audio-format m4a --embed-metadata --embed-thumbnail"));
        assert!(!m4a.contains("mp3"));
        let mp3 = args(AudioFormat::Mp3);
        assert!(mp3.contains("-t mp3 --audio-quality 0 --embed-metadata --embed-thumbnail"));
        assert!(!mp3.contains("m4a"));
    }

    #[test]
    fn library_track_args() {
        let tools = Tools { ytdlp: "y".into(), deno: "d".into(), ffmpeg: "f".into() };
        let req = Request {
            url: "https://music.youtube.com/watch?v=abc".into(),
            mode: Mode::Audio,
            audio_format: AudioFormat::M4a,
            out_dir: "o".into(),
            browser: None,
            template: Some(".dropdl-abc.%(ext)s".into()),
            synced_lyrics: true,
        };
        let args = build_args(&req, &tools).join(" ");
        assert!(args.contains("-f ba[acodec^=mp4a]/ba/b -x --audio-format m4a --print after_move:[fmt]%(format_id)s -o .dropdl-abc.%(ext)s --"));
        assert!(!args.contains("--embed") && !args.contains("--ppa") && !args.contains("--parse-metadata"));
    }

    #[test]
    fn cookie_errors() {
        let mut logged = Vec::new();
        let mut log = |l| logged.push(l);
        let err = "could not find firefox cookies database".to_string();
        assert_eq!(explain_cookie_error(err.clone(), FIREFOX, None, &mut log), err);
        let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "Operation not permitted");
        let hint = explain_cookie_error(err.clone(), FIREFOX, Some(denied()), &mut log);
        assert!(needs_full_disk_access(&hint) && hint.contains("Firefox's data"));
        let hint = explain_cookie_error(err, CHROME, Some(denied()), &mut log);
        assert!(needs_full_disk_access(&hint) && hint.contains("Chrome's data"));
        assert!(!needs_full_disk_access(KEYCHAIN_HINT));
        assert_eq!(
            logged,
            ["cannot read Firefox's data: Operation not permitted", "cannot read Chrome's data: Operation not permitted"]
        );
    }

    #[test]
    fn cookie_counts() {
        let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let ok = lines(&["Extracting cookies from chrome", "Extracted 1427 cookies from chrome"]);
        assert_eq!(cookie_count(&ok), Some(Ok(1427)));
        // A few undecryptable cookies with a working key are fine.
        let some = lines(&["Extracted 1400 cookies from chrome (27 could not be decrypted)"]);
        assert_eq!(cookie_count(&some), Some(Ok(1400)));
        let denied = lines(&[
            "WARNING: cannot decrypt v10 cookies: no key found",
            "Extracted 3 cookies from chrome (1549 could not be decrypted)",
        ]);
        assert_eq!(cookie_count(&denied), Some(Err(KEYCHAIN_HINT.into())));
        assert_eq!(cookie_count(&lines(&["ERROR: could not find firefox cookies database"])), None);
    }

    #[test]
    fn explained_errors() {
        // Messages as yt-dlp prints them after "ERROR:".
        let bot = "[youtube] abc: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication.";
        assert!(needs_login(&explain(bot, None)) && explain(bot, None).contains("connect"));
        let age = "[youtube] abc: Sign in to confirm your age. This video may be inappropriate for some users.";
        assert!(explain(age, Some(FIREFOX)).contains("log in to the site in Firefox"));
        let members = "[youtube] abc: Join this channel to get access to members-only content like this video, and other exclusive perks.";
        assert!(needs_login(&explain(members, None)));
        assert_eq!(explain("[youtube] abc: Private video. Sign in if you've been granted access to this video", None), "This video is private");
        let geo = "[youtube] abc: The uploader has not made this video available in your country";
        assert_eq!(explain(geo, None), "Not available in your country");
        let rate = "[youtube] abc: Unable to download webpage: HTTP Error 429: Too Many Requests";
        assert!(explain(rate, None).starts_with("The site is limiting requests"));
        let gone = "[youtube] abc: Video unavailable. This video has been removed by the uploader";
        assert!(explain(gone, None).starts_with("Unavailable"));
        assert!(explain("Unsupported URL: https://example.com/", None).contains("isn't supported"));
        let offline = "[generic] Unable to download webpage: <urlopen error [Errno 11001] getaddrinfo failed>";
        assert!(explain(offline, None).starts_with("Network error"));
        let other = "Postprocessing: Conversion failed!";
        assert_eq!(explain(other, None), other);
        assert!(!needs_login(other));
    }

    #[test]
    fn offered_browsers() {
        assert_eq!(browser("firefox"), Some(FIREFOX));
        assert_eq!(browser("chrome").is_some(), cfg!(target_os = "macos"));
        assert_eq!(browser("edge"), None);
        assert_eq!(browsers()[0], FIREFOX);
    }

    #[test]
    fn progress_line() {
        match parse_line("[dl]500|1000|2|10|Some | title") {
            Event::Progress { frac, item, title } => {
                assert_eq!(frac, Some(0.5));
                assert_eq!(item, Some((2, 10)));
                assert_eq!(title, "Some | title");
            }
            _ => panic!(),
        }
        match parse_line("[dl]500|NA|NA|NA|t") {
            Event::Progress { frac, item, .. } => assert!(frac.is_none() && item.is_none()),
            _ => panic!(),
        }
        assert!(matches!(parse_line("[fmt]141"), Event::Format(f) if f == "141"));
    }
}

/// End-to-end check: installs missing tools and downloads a short public video
/// as MP4 and as M4A. Needs network. Run with:
/// `cargo test -- --ignored --nocapture` (set DROPDL_TEST_OUT to choose the folder).
#[cfg(test)]
pub mod e2e {
    use super::*;
    use crate::tools::{self, Tool, ToolState};

    /// Installs missing tools into the data folder (`DROPDL_HOME`).
    pub fn install_tools() -> Tools {
        let found = std::sync::Mutex::new(std::collections::HashMap::new());
        let dirs = crate::paths::resolve();
        let report = |tool: Tool, state: ToolState| {
            if !matches!(state, ToolState::Downloading(_)) {
                println!("{} {state:?}", tool.name());
            }
            if let ToolState::Ready { path, .. } = state {
                found.lock().unwrap().insert(tool.name(), path);
            }
        };
        tools::ensure_all(&dirs.bin, report, |line| println!("{line}"));
        let found = found.into_inner().unwrap();
        assert_eq!(found.len(), Tool::ALL.len(), "some tools are missing");
        Tools {
            ytdlp: found["yt-dlp"].clone(),
            deno: found["deno"].clone(),
            ffmpeg: found["ffmpeg"].parent().unwrap().to_path_buf(),
        }
    }

    pub fn out_dir() -> PathBuf {
        std::env::var_os("DROPDL_TEST_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("dropdl-test"))
    }

    #[test]
    #[ignore]
    fn install_and_download() {
        let tools = install_tools();
        let out_dir = out_dir();
        let urls = std::env::var("DROPDL_TEST_URLS").unwrap_or_else(|_| {
            "https://www.youtube.com/watch?v=jNQXAC9IVRw https://music.youtube.com/watch?v=jNQXAC9IVRw".into()
        });
        for url in urls.split_whitespace() {
            let req = Request {
                url: url.into(),
                mode: Mode::Auto,
                audio_format: AudioFormat::M4a,
                out_dir: out_dir.clone(),
                browser: None,
                template: None,
                synced_lyrics: true,
            };
            let mut files = Vec::new();
            let result = run(&req, &tools, &Arc::default(), |e| match e {
                Event::Done(p) => files.push(p),
                Event::Log(l) => println!("{l}"),
                _ => {}
            });
            assert!(result.is_ok(), "{url}: {result:?}");
            assert_eq!(files.len(), 1, "{url}");
            let ext = files[0].extension().unwrap().to_string_lossy().to_string();
            assert_eq!(ext, if wants_audio(url, Mode::Auto) { "m4a" } else { "mp4" });
            println!("OK {}", files[0].display());
        }
    }

    /// Cancelling a long download ends yt-dlp and every process it started.
    #[test]
    #[ignore]
    fn cancel() {
        let tools = install_tools();
        let req = Request {
            url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(),
            mode: Mode::Video,
            audio_format: AudioFormat::M4a,
            out_dir: out_dir(),
            browser: None,
            template: None,
            synced_lyrics: true,
        };
        let pid: Arc<Mutex<Option<u32>>> = Arc::default();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let worker = {
            let pid = pid.clone();
            std::thread::spawn(move || {
                run(&req, &tools, &pid, |e| {
                    if let Event::Progress { frac: Some(_), .. } = e {
                        let _ = started_tx.send(());
                    }
                })
            })
        };
        started_rx.recv_timeout(std::time::Duration::from_secs(120)).expect("download did not start");
        let id = pid.lock().unwrap().expect("no pid");
        kill(id);
        let result = worker.join().unwrap();
        assert!(result.is_err(), "{result:?}");
        #[cfg(unix)]
        {
            let left = command("pgrep").args(["-g", &id.to_string()]).output().unwrap();
            assert!(left.stdout.is_empty(), "still running: {}", String::from_utf8_lossy(&left.stdout));
        }
        println!("cancelled: {result:?}");
    }
}
