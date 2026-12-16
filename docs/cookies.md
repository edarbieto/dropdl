# Connect a browser (cookies)

Some sites only serve content to logged-in users: Instagram, Facebook, private or age-restricted videos. Sometimes YouTube also shows "Sign in to confirm you're not a bot". yt-dlp can reuse the login session of a browser installed on the same computer by reading its cookies (`--cookies-from-browser`).

## How it works in dropdl

1. Log in to the site in the browser.
2. Click **Connect Firefox** (on macOS **Connect browser**, then pick Firefox or Chrome), then **Connect**. dropdl runs `yt-dlp --cookies-from-browser <browser> --list-impersonate-targets`. This loads the cookies **locally, without network access**, and reports how many were found. The command and yt-dlp's messages (profile, cookie count, errors; never cookie values) are written to the Log.
3. If it succeeds, the browser is remembered and `--cookies-from-browser <browser>` is added to every download. The button then shows "🍪 Firefox" or "🍪 Chrome".
4. **Disconnect** removes it.

dropdl never copies, stores or uploads cookies itself. yt-dlp reads them from the browser's profile at download time.

## Which browsers

| | Windows | macOS | Linux |
|---|---|---|---|
| Firefox | yes | yes | yes |
| Chrome | no | yes | not yet |

Firefox stores cookies in a plain SQLite file that yt-dlp reads the same way on every platform. Chromium browsers encrypt them:

- **macOS:** the key is the Keychain item "Chrome Safe Storage". yt-dlp reads it with `/usr/bin/security`, so macOS asks for your password the first time; **Always Allow** remembers the answer. Because the request comes from `security`, a system tool, the answer should survive dropdl updates (unlike Full Disk Access). If the key is denied, yt-dlp reports "cannot decrypt v10 cookies: no key found" and dropdl shows "Couldn't unlock Chrome's cookies…": click **Test again** and allow it. Checked December 2026: all of a Premium profile's cookies were read and YouTube Music offered format 141.
- **Windows:** since Chrome 127, cookies use *app-bound encryption*: the key is tied to the browser itself, so other programs can't decrypt them (yt-dlp issue #10927). Chromium browsers also lock the cookie file while they run (#7271). Checked December 2026 (yt-dlp 2026.11.23, Chrome 158): with Chrome open, yt-dlp stops at "Could not copy Chrome cookie database" (Permission denied); with Chrome fully closed, at "Failed to decrypt with DPAPI" (#10927). Starting Chrome with `--disable-features=LockProfileCookieDatabase` (the workaround in #7271) still removes the lock in Chrome 158, but the cookies then fail with the same DPAPI error (tested); the ChromeCookieUnlock plugin also only removes the lock. So Windows stays Firefox only. To check a newer yt-dlp, quit Chrome completely and run `yt-dlp -v --cookies-from-browser chrome --list-impersonate-targets`: the DPAPI error, or a `v20` in the "cookie version breakdown" line, means the cookies are still locked.
- **Linux:** yt-dlp gets the key from GNOME Keyring or KWallet, or uses Chrome's fixed "basic" key when there is no keyring (e.g. a plain window manager). Not tested yet, so not offered.

Other Chromium browsers (Edge, Brave, Vivaldi, Opera) use the same scheme, each with its own Keychain item, but aren't offered until tested. Versions before October 2026 offered them; a saved browser that this platform doesn't offer (also Chrome in a portable copy moved from a Mac) is disconnected on startup.

## macOS: Full Disk Access

This applies to Firefox and Chrome alike. macOS 27 protects the data folders of browsers and other apps that hold sessions (`~/Library/Application Support/Firefox`, `Google/Chrome`, `Discord`, …) from every other program: listing them fails with "Operation not permitted". yt-dlp then only reports `could not find firefox cookies database in '…/Firefox/Profiles'`.

dropdl checks the folder itself when the cookie test or a download with a browser connected fails. If macOS denies access, it shows "macOS blocks access to Firefox's data. Give dropdl Full Disk Access, then restart dropdl." (Chrome's for Chrome) with an **Open Privacy Settings** button, and writes the OS error to the Log.

To allow it:
1. System Settings > Privacy & Security > Full Disk Access (or **Open Privacy Settings** in dropdl).
2. Click **+** and add `dropdl.app`. When dropdl runs from a terminal (`cargo run`), add the terminal app instead: macOS checks the app that started the process.
3. Quit dropdl (⌘Q) and open it again.

An app can't ask for Full Disk Access with a dialog, and no `Info.plist` key requests it; the user has to add the app in System Settings. macOS ties the permission to the app's code signature. dropdl is signed ad hoc, so every new version of `dropdl.app` needs the permission again: remove dropdl from the list, add it again and restart it (see platforms.md).

## Troubleshooting

| Problem | What to try |
|---|---|
| "could not find firefox cookies database" | Firefox isn't installed or has never been opened, so it has no profile. On macOS, see Full Disk Access above. |
| "macOS blocks access to Firefox's data" (or Chrome's) | Give dropdl Full Disk Access (above). |
| "Couldn't unlock Chrome's cookies" | macOS's password prompt was denied or closed. Click **Test again** and choose **Always Allow**. |
| Still "login required" | Make sure you're logged in to that site in the connected browser, then click **Test again**. |
