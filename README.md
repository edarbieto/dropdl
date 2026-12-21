# dropdl

A small desktop app for Windows, macOS and Linux that downloads video or audio from a link. Copy a link, press **Ctrl+V** (**⌘V** on a Mac) in the window, and the download starts in a format that plays almost anywhere.

![dropdl after downloading an album and a video](docs/screenshot.png)

## Download

Get the latest version from [**GitHub Releases**](https://github.com/edarbieto/dropdl/releases/latest):

| System | File |
|---|---|
| Windows 10 or 11 (64-bit) | `dropdl-windows-x64.exe` |
| macOS 11 or later, Apple Silicon (M1 and newer) | `dropdl-macos-arm64.zip` |
| Linux (64-bit), Ubuntu 22.04 or newer, or another distribution with glibc 2.35 or later | `dropdl-linux-x64` |

Each release lists SHA-256 checksums and build provenance (`gh attestation verify <file> --repo edarbieto/dropdl`) so you can check that a file was built from this repository.

There is nothing to install. On Windows, put `dropdl.exe` in any folder (or on a USB drive) and run it. On macOS, unzip the file and move `dropdl.app` to Applications. On Linux, put `dropdl-linux-x64` in any folder, make it executable (`chmod +x dropdl-linux-x64`, or Properties > Permissions in a file manager) and run it.

### First launch

dropdl is free and not signed with a paid certificate, so the system warns you the first time:

- **Windows:** SmartScreen says "Windows protected your PC". Click **More info**, then **Run anyway**.
- **macOS:** the first open is blocked ("dropdl" can't be opened / Apple could not verify it). Open **System Settings > Privacy & Security**, scroll down and click **Open Anyway** next to the dropdl message, then confirm.

On the first run dropdl downloads the tools it uses (about 200 MB): [yt-dlp](https://github.com/yt-dlp/yt-dlp), [deno](https://deno.com) and [ffmpeg](https://ffmpeg.org). Wait until the four indicators at the top turn green. dropdl keeps them up to date on its own.

When a new dropdl is out, **⬆ Update to …** appears below the indicators: click it and dropdl installs the new version and restarts. Copies older than 0.3.1 don't have this button, so replace those by hand once.

## How to use

1. Copy a link (YouTube, YouTube Music, TikTok, Instagram, X, Vimeo, SoundCloud, …).
2. Click the dropdl window and press **Ctrl+V** (**⌘V**). The download starts right away. You can also paste into the box and press Enter.
3. Click a finished item to show the file in Explorer or Finder (on Linux, its folder opens).

Paste as many links as you like: they wait in a queue and download one after another. Files go to your **Downloads** folder; use **Change…** to pick another one.

The list is kept when you close dropdl: finished downloads are still there next time, and downloads that were waiting or running start again. **Clear list** removes the finished ones (the files stay). A failed or cancelled download can be started again with **Retry**.

### Search music

Type something that isn't a link in the box and press Enter to search YouTube Music. Pick **Songs**, **Albums**, **Artists** or **Playlists**, and press **⬇** on a result to add it to the queue. Results always go to the music library as audio, whatever the mode. An artist asks first, because it queues all their releases. **Load more** shows the next results, and **Close** goes back to the queue.

On a result, **➡** opens an album, artist or playlist so you can pick single songs, and **Back** returns to the list. **👁** shows the cover larger, and **⏵** plays 30 seconds of a song, or of an album's most played song.

## What you get

- **Video sites** (YouTube, TikTok, Instagram, Facebook, X, Vimeo, Zoom, …): an **MP4** file (H.264 video, AAC audio) that plays on phones, TVs and editors.
- **Audio sites** (SoundCloud, Bandcamp, Mixcloud, Audiomack): an **M4A** file with the original audio (not re-encoded), cover art and tags. Choose **MP3** instead if your player needs it.
- **YouTube Music** songs, albums, artists and playlists go into a music library in the **dropdl** folder inside your **Music** folder (**Change…** next to **Music library** picks another one; songs already downloaded stay where they are):

  ```
  Music/dropdl/
    Album Artist/
      Album (Year)/
        01 - Title.m4a
        02 - Title.m4a
        cover.jpg
  ```

  Each track gets complete tags (artist, album, track and disc number, year, genre, release type, label, explicit, ReplayGain), the album cover and lyrics (synced when available, or plain for players that show the timestamps as text). An artist link downloads all their albums, singles and EPs. Tracks you already have are skipped, so pasting an album again only fetches what is missing.

  **Rebuild from folder…** adds an existing music folder to the library: each song is matched on YouTube Music and shown for review. MP3s and M4As can keep their audio and only get new tags, cover and lyrics, or everything can be downloaded again. Your folder is never changed.

  **Refresh metadata** first checks which songs lack tags, a cover or lyrics (in seconds, without going online) and shows a summary. **Refresh incomplete** then looks up only those songs; **Refresh all** looks up the whole library again, for songs downloaded with an older version or when more data is available. The audio isn't changed.

To get only the audio of a video (or a video from a music site), switch the mode from **Auto** to **Audio** or **Video**.

## Sites that need a login

Instagram, Facebook, and private or age-restricted videos only work when you are logged in. dropdl can use your **Firefox** login, or on macOS your **Chrome** login:

1. Log in to the site in that browser.
2. In dropdl, click **Connect Firefox** (on macOS **Connect browser**, then pick the browser), then **Connect**. With Chrome, macOS asks for your password once to unlock Chrome's cookies: choose **Always Allow**.

dropdl never copies or uploads your cookies: yt-dlp reads them from the browser on your computer at download time. On Windows and Linux only Firefox is supported for now, because Chrome locks its cookies away from other apps on Windows.

With a login, yt-dlp gets what your account can already play. For example, a YouTube Premium account gets the higher-quality formats it streams. dropdl doesn't unlock anything your account doesn't have, and what you download is still subject to the site's terms and your local law.

**macOS:** macOS blocks apps from reading other apps' data. If dropdl says so, click **Open Privacy Settings**, add `dropdl.app` under **Full Disk Access**, and restart dropdl. After updating dropdl, remove it from that list and add it again. More in [docs/cookies.md](docs/cookies.md).

## Privacy

dropdl has no account, no telemetry and no ads. It only connects to:

- the sites of the links you paste (through yt-dlp),
- YouTube Music, [MusicBrainz](https://musicbrainz.org) and [LRCLIB](https://lrclib.net), for music library tags, covers and lyrics,
- YouTube Music and Google's image servers when you search: what you type goes to YouTube Music, and dropdl doesn't save it,
- Apple's iTunes search when you preview a song: only its artist and title,
- GitHub, gyan.dev (Windows) and martin-riedl.de (macOS and Linux), to download and update its tools. GitHub also tells dropdl whether a new version of it exists, and serves that version when you update.

## Limitations

- Windows (64-bit), Macs with Apple Silicon and 64-bit Linux (x86_64) only. Intel Macs and arm64 Linux can build it from source.
- On Linux, song previews need PipeWire, PulseAudio or ALSA (`pw-play`, `paplay` or `aplay`), and titles in Chinese, Japanese or Korean need the Noto Sans CJK fonts.
- Only Firefox can be connected for logins, and Chrome on macOS.
- Zoom recordings protected by a passcode are not supported.
- Some sites block certain networks or need a login (see above).
- Only download content you have the right to download.

If something fails, open the **Log** in dropdl and include it when you [report an issue](https://github.com/edarbieto/dropdl/issues).

## For developers

dropdl is written in Rust with [egui](https://github.com/emilk/egui). It requires Rust (stable, edition 2024).

```sh
scripts/build-release.ps1      # Windows → dist/dropdl.exe (portable, dependency-checked)
scripts/bundle-macos.sh        # macOS → dist/dropdl.app + zip (ad-hoc signed)
scripts/build-linux.sh         # Linux → dist/dropdl-linux-x64 (dependency-checked)
cargo test                     # unit tests (offline)
cargo test -- --ignored --nocapture   # end-to-end tests (network, see docs/testing.md)
```

Contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).

Documentation:

- [docs/architecture.md](docs/architecture.md): how the code is organized
- [docs/download-rules.md](docs/download-rules.md): which format each link gets, and why
- [docs/tooling.md](docs/tooling.md): data folders, and how tools are validated, installed and updated
- [docs/cookies.md](docs/cookies.md): connecting a browser for logins, and troubleshooting
- [docs/music-library.md](docs/music-library.md): music library mode for YouTube Music
- [docs/platforms.md](docs/platforms.md): differences between Windows, macOS and Linux
- [docs/testing.md](docs/testing.md): how to test
- [docs/release.md](docs/release.md): release builds, size measurements, icon, license notices and publishing
- [CHANGELOG.md](CHANGELOG.md) and [ROADMAP.md](ROADMAP.md)

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option. The licenses of the Rust crates compiled into dropdl are in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in dropdl by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

dropdl downloads [yt-dlp](https://github.com/yt-dlp/yt-dlp) (Unlicense), [deno](https://deno.com) (MIT) and an ffmpeg build (GPL; [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) on Windows, [martin-riedl.de](https://ffmpeg.martin-riedl.de) on macOS) from their official releases at runtime and runs them as separate programs. They are not part of dropdl and keep their own licenses.
