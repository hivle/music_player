# To do

Planned work, not started. Newest requests at the bottom.

## Linux version

In progress. Audio output is done (cpal). Next: a second drawing and window backend for wp-ui, then the app shell (tray, notifications, media keys).

- Replace the Windows-only layers behind the existing crate boundaries:
  audio output (WASAPI -> a cross-platform backend), window and drawing
  (Direct2D/DirectWrite -> a cross-platform 2D renderer), tray, media keys,
  file dialogs.
- `wp-core` and the decoders in `wp-audio` are already portable.
- macOS is a possible third target, best effort (cannot be tested here).

## Update reminder

Built, inert until a neutral address is chosen: set `WP_UPDATE_URL` at
build time.

- Requirement (kept): the app must not reveal the author's GitHub account.
  No GitHub URL or user name in the exe, the request, or the UI. The
  address is not in the source: it is read from the `WP_UPDATE_URL`
  environment variable when the exe is built
  (`WP_UPDATE_URL=https://… scripts/build-win.sh`). Without it there is no
  update check at all: no request, no menu item, and the exe does not even
  load `winhttp.dll`. That is how the exe is built today.
- Still to decide: a neutral place to host the version file and the
  download (own domain or a neutral host). Then set the variable in the
  release build (CI) and nowhere in the repository.
- The file at that address is plain text, at most 4 KB:

      version=2.1.0
      url=https://…          (optional: the download page)
      notes=One line.        (optional)

- What a build with an address does: a few seconds after start-up, at
  most once a day, off the UI thread, it fetches the file over HTTPS
  (5 s timeouts, user agent `WinPlayer/<version>`, no cookies, nothing
  else sent) and fails silently. A newer version shows a one-line banner
  at the top of the main window, under the title bar: "Version X is
  available", a Download link (opens `url` in the browser; https only)
  and a × that hides that version for good; plus one tray notification
  if the window is hidden. Mini mode shows no banner. Settings ▾ → Options →
  "Check for updates" turns it off. No auto-download, no auto-install.
- Settings keys: `update.check`, `update.last`, `update.seen`,
  `update.url`, `update.notes`, `update.dismissed`.
- Code: `crates/winplayer/src/update.rs` (file format, version compare,
  WinHTTP) and `crates/winplayer/src/app/notices.rs` (when to check, what
  to show).
- This is the app's only network use; the README says so.
- The README may keep its GitHub links and info as they are (it lives on
  the GitHub repo anyway); only the app itself must stay neutral.

## Always on top, mini mode when I click away, the × question

Built (`crates/winplayer/src/shell/front.rs`, `ui/screens.rs`, `ui/popup.rs`).
Tested under Wine 9, which sends neither the foreground nor the location
event of `SetWinEventHook`; a small test program sent them instead. Still to
check on a real Windows PC:

- an exclusive Direct3D game (nothing to test with under Wine), also on a
  second monitor, and one that runs through "full-screen optimizations";
- a full-screen video in a browser (F11 and the player's own button);
- the taskbar buttons of the window and of the strip (Windows 10 and 11);
- a game run as administrator.

Settings keys: `window.on_top`, `window.mini.on_top`,
`window.over_borderless`, `window.auto_mini`; `general.close_to_tray`
missing = never chosen.

## Same close behaviour on every system

Next, once the Linux screens and the macOS layer are merged. The music must
be able to go on after the window is closed, whether or not there is a tray:

| System | Close button, "keep playing" | Way back |
|---|---|---|
| Windows, Linux with a tray | hides to the tray | tray icon |
| Linux without a tray (GNOME without the extension) | minimises | dock or window list, starting WinPlayer again, the desktop's media controls |
| macOS | hides the window | Dock icon, menu-bar icon |

- Today Linux without a tray exits on close, without asking. It should ask
  the same first-time question, worded without "tray" ("Keep playing in the
  background, or exit?"), and the option should be shown there too.
- If the tray disappears while the window is hidden, the window comes back.
- Alt+F4 asks the same first-time question as the close button (today it
  exits). Exit in the menus, shutdown and task managers never ask.
  On macOS Cmd+W closes the window like the button, and Cmd+Q always quits.

## Remove WinPlayer from inside the app

There is no installer, so removing the app leaves its data folder behind.

- Options -> "Remove WinPlayer...": asks first, naming what goes (playlists,
  history, settings) and that music files are not touched; Cancel is the
  default. Then it stops, deletes only the files and folders WinPlayer itself
  creates in its data folder (never anything else found there, never a folder
  reached through a link), and exits without saving again.
- Move the exe to the Recycle Bin too if Windows allows that for a running
  program; otherwise open its folder with the exe selected. No helper scripts
  (they look like malware to antivirus programs).
- Portable mode: a `WinPlayerData` folder next to the exe is used instead of
  `%APPDATA%\WinPlayer` when it exists. Existing users' data does not move.
