# Platforms

> Status: Windows (x64), macOS (Apple Silicon) and Linux (x86_64, glibc 2.35 or newer) are supported. macOS on Intel and Linux on arm64 should work (their downloads are in the table) but are untested, and have no release build.

## Approach: download the tools at runtime

All tools publish standalone binaries, so every platform works the same way: dropdl downloads them into its data folder and keeps them up to date (see tooling.md).

| Tool | Windows | macOS | Linux |
|---|---|---|---|
| yt-dlp | `yt-dlp.exe` | `yt-dlp_macos.zip` (program folder, universal2) | `yt-dlp_linux.zip` / `yt-dlp_linux_aarch64.zip` (program folder) |
| deno | `deno-x86_64-pc-windows-msvc.zip` | `deno-aarch64-apple-darwin.zip` / `deno-x86_64-apple-darwin.zip` | `deno-x86_64-unknown-linux-gnu.zip` / `deno-aarch64-unknown-linux-gnu.zip` |
| ffmpeg, ffprobe | gyan.dev `ffmpeg-release-essentials.zip` (both in one zip) | martin-riedl.de `macos/{arm64,amd64}/release/{ffmpeg,ffprobe}.zip` (one zip each) | martin-riedl.de `linux/{amd64,arm64}/release/{ffmpeg,ffprobe}.zip` (one zip each) |

On a platform without downloads (`tools::sources` returns nothing), dropdl uses tools found on `PATH`.

Alternatives that were rejected:
- **Bundle the tools inside the `.app`/AppImage:** 150–200 MB, and the bundle is read-only, so the tools could not update. yt-dlp has to stay current because sites change often.
- **Require system packages (brew, apt):** distribution packages of yt-dlp are often too old to work. A tool on `PATH` (including Homebrew's folders) stays as the fallback.

## Per-platform differences

| | Windows | macOS | Linux |
|---|---|---|---|
| Data folder | next to `dropdl.exe`, else `%LOCALAPPDATA%\dropdl` | next to the binary, except inside an `.app`: `~/Library/Application Support/dropdl` | next to the binary, else `~/.local/share/dropdl` |
| yt-dlp in `bin/` | `yt-dlp.exe` | `yt-dlp/yt-dlp_macos` + `yt-dlp/_internal/` | `yt-dlp/yt-dlp_linux` + `yt-dlp/_internal/` |
| Cancel | `taskkill /T /F` on the yt-dlp process tree | yt-dlp runs in its own process group (`process_group(0)`); `kill -KILL -<pgid>` | as on macOS |
| Show in folder | `explorer /select,` | `open -R` | `xdg-open` on the folder (the file isn't selected) |
| Song preview | ffmpeg to WAV, then PowerShell's `Media.SoundPlayer` | `afplay` | ffmpeg to WAV, then the first of `pw-play`, `paplay`, `aplay` on `PATH` |
| Update dropdl | renames the running exe to `.dropdl-old`, puts the new one in its place (v0.3.1 → v0.4.0 confirmed December 2026) | `ditto` and `codesign --verify`, renames the `.app` to `.dropdl-old`, `open -n` (confirmed from a quarantined copy, December 2026) | as on Windows (untested) |
| CJK fallback fonts | `msyh.ttc`, `malgun.ttf` | `Hiragino Sans GB.ttc`, `AppleSDGothicNeo.ttc` | `NotoSansCJK-Regular.ttc` in the Arch, Debian/Ubuntu or Fedora folder |
| Cookies (`job::browsers`) | Firefox (Chrome: app-bound encryption) | Firefox, Chrome (key from the Keychain) | Firefox (Chrome untested) |
| Paste hint | Ctrl+V | ⌘V (egui maps both to `Event::Paste`) | Ctrl+V |
| `tools::command()` | sets `CREATE_NO_WINDOW` | plain `Command` | plain `Command` |

## Spike results (macOS)

Measured in October 2026 on Apple Silicon (macOS 27).

- **yt-dlp single file vs. program folder:** the single-file `yt-dlp_macos` (PyInstaller onefile, 37 MB) unpacks itself into a new temporary folder on every run, and macOS scans it each time: `--version` took ~10–11 s **on every run**. The program folder from `yt-dlp_macos.zip` (54 MB download, 175 MB unpacked) takes ~11 s on its first run only, then 0.18 s. dropdl uses the folder.
- **Gatekeeper:** files downloaded by dropdl itself (`ureq`) get no quarantine attribute, only `com.apple.provenance`. All four tools ran without a prompt.
- **ffmpeg (martin-riedl.de):** statically linked (only system frameworks), GPL with libx264, libmp3lame and AAC. The `redirect/latest/...` URL answers 307 with the version in the path (`/download/macos/arm64/1789931890_9.0.2/ffmpeg.zip`), so updates can be detected. A `HEAD` request returns 404; use `GET` without following the redirect. evermeet.cx's download URL now returns 410.
- **deno:** a single binary in a zip that keeps the executable bit.
- **Browser data is blocked (macOS 27):** listing `~/Library/Application Support/Firefox`, `Google/Chrome` or `Discord` fails with "Operation not permitted" for every other program, while other apps' folders stay readable. yt-dlp reports this as "could not find firefox cookies database". Granting **Full Disk Access** (to `dropdl.app`, or to the terminal for `cargo run`) lifts it: the cookie test then found the profile's cookies. Apps can't request Full Disk Access with a prompt; dropdl detects the error and links to the settings pane (see cookies.md).
- **Chrome cookies (December 2026, yt-dlp 2026.12.12):** `--cookies-from-browser chrome` read the `Default` profile's cookies (all `v10`, key from the Keychain item "Chrome Safe Storage" through `/usr/bin/security`), and with a Premium login a YouTube Music song listed format 141. The first read waits for the Keychain prompt.
- **PATH:** apps started from Finder get a minimal `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`), so Homebrew's `/opt/homebrew/bin` and `/usr/local/bin` are searched explicitly.

## Spike results (Linux)

Measured in December 2026 on x86_64 (Arch Linux, glibc 2.43).

- **ffmpeg (martin-riedl.de):** the same site as on macOS has Linux zips (`linux/amd64`, `linux/arm64`) with the same `redirect/latest/...` URL, so no `.tar.xz` support is needed (BtbN, the earlier plan, only ships `.tar.xz`). The build has libx264, AAC and libmp3lame, links only glibc and libstdc++, and needs glibc 2.35.
- **yt-dlp single file vs. program folder:** `yt-dlp_linux` (onefile) took ~0.7 s for `--version` on every run, the program folder from `yt-dlp_linux.zip` ~0.3 s. dropdl runs yt-dlp once per album track, so it uses the folder, as on macOS. The aarch64 zip names its executable `yt-dlp_linux_aarch64`.
- **dropdl itself:** the binary links only `libc`, `libm` and `libgcc_s`; winit and glow load X11, Wayland, EGL and GL at runtime. The folder picker goes through the XDG desktop portal (D-Bus), without GTK. The release binary is 11.4 MB.
- **Previews:** `pw-play` and `paplay` don't play AAC, so the clip is converted to WAV first, as on Windows.
- **CJK fonts:** `fc-match 'sans-serif:lang=zh'` returned a Latin font on this machine, so dropdl looks for Noto Sans CJK at fixed paths instead of asking fontconfig.

## Packaging

| Platform | Artifact | Notes |
|---|---|---|
| Windows | `dropdl.exe` | `scripts/build-release.ps1` (see release.md) |
| macOS (Apple Silicon) | `dropdl.app` in `dropdl-macos-arm64.zip` | `scripts/bundle-macos.sh`. Signed ad hoc (`codesign -s -`): without an Apple Developer ID and notarization, Gatekeeper blocks the first launch of a downloaded copy ("Open Anyway" in System Settings > Privacy & Security). Privacy permissions such as Full Disk Access are tied to the signature, which changes with every ad-hoc build: an updated app needs them again (confirmed October 2026: remove dropdl from the Full Disk Access list and add it again). A Developer ID signature would keep them. Intel builds later (or a universal binary via `lipo`). |
| Linux (x86_64) | `dropdl-linux-x64`, a single ELF binary | `scripts/build-linux.sh`, on the `ubuntu-22.04` runner: the binary needs the build machine's glibc (2.35) or newer, the same as the ffmpeg build. A static musl build isn't an option, because winit/glow load GL, X11 and Wayland libraries at runtime. Decided December 2026: no AppImage or `.tar.gz` for now. A bare binary updates itself like the Windows exe, needs no packaging tool and no libfuse2; what it lacks is a menu entry and an icon. |

Release builds run on GitHub Actions (`.github/workflows/release.yml`): `windows-latest`, `macos-15` (arm64) and `ubuntu-22.04` (x86_64).
