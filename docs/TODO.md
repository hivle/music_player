# To do

Planned work, not started. Newest requests at the bottom.

## Before moving to a newer Rust

CI builds with Rust 1.97.0 on purpose. The same code (2.1.8) built with 1.100.1
does not end after WM_CLOSE under Wine: it saves and closes its window, then
the process stays, busy. `scripts/e2e-wine.sh` shows it (step 3). The cause is
not known, nor whether real Windows is affected. Run that script with the new
toolchain first. (1.100 also has a new clippy lint, `chunks_exact_to_as_chunks`,
that hits old code.)

## Linux version

Released as a preview. Still open:

- Try it on real desktops: GNOME, KDE and Xfce trays, Wayland (through
  XWayland), HiDPI, Chinese and Japanese input methods, real sound hardware.
- `.wma`, `.opus` and `.ac3` do not play (Windows decodes them itself).
- The search box has no right-click Cut / Copy / Paste menu.

## macOS version

Released as a preview. CI starts and drives it on GitHub's Mac machines
(`scripts/report-macos.sh`, `scripts/e2e-macos.sh`). Still needs a person at a
real Mac: sound, media keys and Control Center, notifications, the menu-bar
icon's menu, the buttons and the title beside it (a notch, macOS 26 and 27,
several screens, VoiceOver, dragging them with Command; how wide the system
makes the gaps between them), the first-open steps, Retina and mixed screens, input methods,
always on top over a full-screen app.

## Updates

Built: the reminder, and "Update" in the banner (`docs/ARCHITECTURE.md`,
"Updating in one click", which has the version file's format). The release builds get their address from the repository secret
`WP_UPDATE_URL`; a build without one has no update check.

- Requirement (kept): the app must not reveal the author's GitHub account.
  No GitHub URL or user name in the exe, the request, or the UI. The
  address is not in the source: it is read from the `WP_UPDATE_URL`
  environment variable when the exe is built
  (`WP_UPDATE_URL=https://… scripts/build-win.sh`). Without it there is no
  update check at all: no request, no menu item, and the exe does not even
  load `winhttp.dll`.
- The owner's own site answers at that address. It passes on `version.txt`
  of the release marked "Latest" (CI writes it from `Cargo.toml`), so the
  version and the downloads always match. To tell users about a release,
  raise the version in `Cargo.toml`.
- The address stays out of the repository.
- The file at that address is plain text, at most 4 KB:

      version=2.1.0
      url=https://…          (optional: the download page)
      notes=One line.        (optional)

  and for the packages the app can install by itself (`KIND` is `windows`,
  `linux`, `appimage`), as the release job writes them:

      KIND.file=WinPlayer.exe
      KIND.sha256=…          (64 hexadecimal digits)
      KIND.size=…            (bytes)

- **The site has to add `KIND.url=https://…`** for every `KIND.file`, on its own
  host (a redirect from there to the release is fine). Without it the banner
  offers "Download" as before. A kind that has no lines of its own because it
  was not built is left out. The file must not be cached longer than the
  packages: hash and package have to belong to the same release.
- What a build with an address does: a few seconds after every
  start, and once a day while it stays open, off the UI thread, it fetches the file over HTTPS
  (5 s timeouts, user agent `WinPlayer/<version>`, no cookies, nothing
  else sent) and fails silently. A newer version shows a one-line banner
  at the top of the main window, under the title bar: "Version X is
  available", an Update link (downloads it, exchanges the program and
  restarts; "Download", which opens `url` in the browser, where that cannot
  work) and a × that hides that version for good. The banner is all: no system
  notification (the owner's choice). Mini mode shows no banner. Settings ▾ → Options →
  "Check for updates" turns it off. Nothing is downloaded without a click.
- Settings keys: `update.check`, `update.last`, `update.seen`,
  `update.url`, `update.notes`, `update.packages`, `update.dismissed`.
- Code: `crates/winplayer/src/update/`, `app/updating.rs` (the update itself)
  and `app/notices.rs` (when to check, what to show).
- This is the app's only network use; the README says so.
- Still to check, on real Windows 10 and 11 (all of it was tested under Wine):
  whether SmartScreen, Smart App Control or a virus scanner minds an unsigned
  exe that the app itself downloaded (it has no "mark of the web"); that the
  new window comes to the front; the tray icon and a taskbar pin afterwards;
  Program Files and OneDrive folders; a proxy.
- Still to check on real Linux desktops: AppImages managed by
  AppImageLauncher, and the tray after the restart.
- Known gaps: the packages are not signed (who controls the site controls the
  update); a new version that crashes later than two seconds after its start
  is not taken back; the scripts beside a program that was only unpacked stay
  those of the old version.
- The README may keep its GitHub links and info as they are (it lives on
  the GitHub repo anyway); only the app itself must stay neutral.

## Always on top, the × question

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
`window.over_borderless`; `general.close_to_tray`
missing = never chosen.

## Hide at the screen edge

Built (`crates/winplayer/src/shell/edge.rs`, `ui/edge.rs`;
`docs/ARCHITECTURE.md`, "Hiding at the screen edge"). Setting:
`window.edge_hide`. Driven with a real pointer on a virtual display (Openbox,
and no window manager) and under Wine. Still to check:

- Windows 10 and 11: the taskbar button of a hidden window, a taskbar that
  hides itself (`ABM_GETAUTOHIDEBAREX`), monitors of different scales, a game,
  the window's shadow beside the strip, and a change of resolution while it
  is hidden (Wine tells windows nothing of that; the message was sent by hand);
  how smooth the slide is at 150 % and
  200 % (under Wine, which paints what comes into view in software, it has few
  steps there and takes 0.13 s); that Snap leaves the window alone when
  the pointer is dragged into the edge with it (it has no maximise box, which
  Snap is said to need; a snapped window would hide at its snapped height);
- a Mac: nothing but the type check has seen it there. Above all whether
  AppKit leaves the window off the screen (its documentation says that only
  titled windows are kept on it), whether the strip is noticed while
  another app is active, the edges with a hidden Dock or menu bar, and what
  the system's own tiling (macOS 15, drag to an edge) and Stage Manager's
  strip at the left do to it;
- GNOME, KDE and Xfce, also on Wayland (through XWayland): that they cut the
  window's frame as well, and keep the strip on top.

Known gaps:

- Files dragged from Explorer onto the hidden strip do not bring the window
  (Windows tells a window nothing until they are dropped; it would take an
  OLE drop target). On Linux they do. Dropped on the strip they play.
- Linux: a panel that hides itself tells nobody, so a window can hide at its
  edge. The taskbar button of the hidden window, if that is still the active
  one, minimises it first; the second click brings it.

## Show only in the tray

Built (`docs/ARCHITECTURE.md`, "Only in the tray"). Setting:
`window.tray_only`. Tried on a virtual display with Openbox and a pretend tray
that came and went, and under Wine 9. Still to check:

- Windows 10 and 11: that the button goes and comes at once and stays away
  after a theme change, on a second monitor's taskbar and after Explorer was
  restarted; that the window stays in Alt+Tab and Task View (Windows
  may list it only once it was activated: right after switching the option on,
  and for a strip that came because the user clicked away); what "Show
  desktop" (Win+D) and Win+M do with it, and whether the second press brings
  it back or leaves it in the tray. If the button does not go at once: for a
  change of style Microsoft's documentation has the window hidden and shown
  again, which would blink; `ITaskbarList` stands in for that here;
- a Mac: only the type check has seen it. The Dock icon going and coming
  while the app runs, whether the window keeps the keyboard then, the
  shortcuts without the menus, and full-screen Spaces;
- GNOME, KDE and Xfce: their taskbars, and whether Alt+Tab still shows the
  window (GNOME's and Openbox's leave out windows without a button).

Known gaps:

- Nothing says that Explorer is gone (there is no taskbar then either). The
  minimise button asks when it is clicked, and minimises.
- macOS: an icon behind the notch, or taken from the menu bar in the system
  settings while the app runs, is not noticed at once. Opening WinPlayer again
  always shows the window.
- Linux: a window minimised by the window manager's own key stays minimised;
  the tray icon brings it back.

## Jumping bars

Built (`docs/design/notes.md`, "Jumping bars"; `docs/ARCHITECTURE.md`, "The
jumping bars"). Tested on a virtual display and under Wine. Still to check:

- on real hardware: that they keep time with what is heard (Bluetooth
  headphones above all), and at 125 % to 200 %;
- on a Mac: nothing but the type check has seen them there;
- KDE and other desktops without GNOME's `enable-animations` setting are not
  asked whether they want less motion.

## Same close behaviour on every system

Built for Windows and Linux. Closing the window asks once "Keep playing …, or
exit?" and remembers the answer (`general.close_to_tray`; 1 = keep playing, on
every system). What "keep playing" does is `Background` in
`crates/winplayer/src/app/host.rs`; `Host::background` says which one works
here and now, and the wording follows it (`ui::text::closing`):

| System | `Background` | Way back |
|---|---|---|
| Windows, Linux with a tray | `Tray`: hides | tray icon |
| Linux without a tray (GNOME without the extension) | `Minimise` | dock or window list, starting WinPlayer again, the desktop's media controls |
| Windows while Explorer is gone (it crashed, another shell) | `Minimise` | starting WinPlayer again, Alt+Tab |
| Linux with neither (no window manager, a tiling one) | none: closing exits, nothing is asked | — |
| macOS | `Dock`: hides | Dock icon, menu-bar icon |

- Asked: ×, Alt+F4, the taskbar, the window manager (`CloseBy::User`).
  Never asked: Exit in the menus, `taskkill`, shutdown, SIGTERM.
- A window hidden in a tray that goes comes back: on Linux at once; on Windows
  nothing says that Explorer is gone, so when it is back and does not take the
  icon again.
- macOS: built (Cmd+W closes as × does, Cmd+Q always quits), not yet tried on
  a Mac.
- Still to check on real desktops: which window managers can minimise is
  read from what they announce (`_NET_WM_ACTION_MINIMIZE`; driven only with
  Openbox so far); the taskbar's Close on Windows 10 and 11.

## Clean uninstall

Built (`crates/winplayer/src/uninstall/`; `docs/ARCHITECTURE.md`, "Clean
uninstall"). Tested on a virtual display, under Wine and in throw-away
folders. Still to check:

- Windows: whether the shell moves the *running* exe to the Recycle Bin.
  Under Wine it does. If Windows refuses, the app opens the folder and says
  which file to delete after it closed; that path is tested.
- Windows: a junction where `playlists` or `covers` is (Wine cannot make one,
  so `junctions_are_not_followed` skips itself there).
- a Mac: moving the app to the Trash while it runs, the preferences, a
  translocated app (started from Downloads). Only type-checked.
- real Linux desktops: whether the file manager offers to restore the program
  from the trash, and showing it in its folder.

## Ideas, only if asked for

- Portable mode: a `WinPlayerData` folder next to the exe is used instead of
  `%APPDATA%\WinPlayer` when it exists.

Decided against: a Windows installer. The app stays a single exe.
