# WinPlayer — architecture and rules

WinPlayer is written in Rust. It began as a port of a C++ app, which has been
removed from the tree; `git show 5e3db6a:winplayer/...` still shows its files.
The table of what was ported from where, and the comments in the code that say
"as the C++ app", are kept because they explain why things are as they are:
users brought their data along from it.

The look is specified in `docs/design/`. Nothing in `wp-core` or `wp-audio`
depends on it.

## Workspace

| crate | what it holds | builds on |
|---|---|---|
| `crates/wp-core` | text and encodings, paths, settings, tracks, lyrics, playlist files, playlist model, tags, library, history | Linux and Windows; `#![forbid(unsafe_code)]` |
| `crates/wp-audio` | decoders, resampling, gapless playback engine; WASAPI output and Media Foundation fallback decoder on Windows | Linux (offline output, tests) and Windows; does not depend on `wp-core` |
| `crates/winplayer` | the app: UI, views, desktop integration | Windows, Linux and macOS |

`wp-core` has cargo features (`lrc`, `playlist`, `tags`, `library`; all on by
default) so one module group can be built and tested while another is still
being written: `cargo test -p wp-core --no-default-features --features lrc`.
`text`, `paths`, `settings`, `track` and `formats` are always built.

## What each Rust module was ported from

| Rust module | C++ contract + implementation | C++ tests |
|---|---|---|
| `wp_core::text` | `core/text.h`, `text.cpp`, `text_cjk_freq.inc` | `tests/test_text.cpp` |
| `wp_core::paths`, `wp_core::settings` | `core/paths.h/.cpp`, `core/settings.h/.cpp` | `tests/test_paths_settings.cpp` |
| `wp_core::track` | `core/track.h/.cpp` (done) | — |
| `wp_core::formats` | the extension lists in `core/decoder.cpp` / `core/mf_decoder.cpp` (done) | — |
| `wp_core::lrc` | `core/lrc.h/.cpp` | `tests/test_lrc.cpp` |
| `wp_core::playlist_io` | `core/playlist_io.h/.cpp` | `tests/test_playlist_io.cpp` |
| `wp_core::playlist` | `core/playlist.h/.cpp` | `tests/test_playlist.cpp` |
| `wp_core::tags` | `core/tags.h/.cpp` (TagLib → lofty) | `tests/test_tags.cpp` |
| `wp_core::library` | `core/library.h/.cpp` | `tests/test_library.cpp` |
| `wp_core::history` | the history logic in `win/app.cpp` (`record_history_`, `clear_history`, load/save) | — (write new tests) |
| `wp_audio::decoder` | `core/decoder.h/.cpp` (miniaudio → symphonia) | `tests/test_decoder.cpp` |
| `wp_audio::resample` | the `ma_data_converter` use in `core/engine.cpp` (→ rubato) | part of `test_engine.cpp` |
| `wp_audio::engine`, `wp_audio::output` | `core/engine.h/.cpp` | `tests/test_engine.cpp` |
| `wp_audio::wasapi` | the miniaudio device in `core/engine.cpp` (→ WASAPI via the `windows` crate) | — (verify under Wine) |
| `wp_audio::mf` | `core/mf_decoder.cpp` | — (verify under Wine) |

All C++ paths are relative to the removed `winplayer/` folder.

Tags are read by lofty. `wp_core::ogg` is a second look at Ogg files for what
lofty misses there: FLAC in Ogg, files with a video stream beside the audio,
pictures in base64 with line breaks or without padding. A cover that ffmpeg
stored as a Theora video cannot be shown. Covers are cut to their middle square
(`covers::middle_square`) when they are decoded; no picture is squeezed.

Sorting (`wp_core::text::natural_key`, `natural_compare`) knows numbers and
pinyin: `wp_core::pinyin` has a reading for each Chinese character (42 KB in
`pinyin.bin`), one per character, whatever word it is in.

New with the Rust app (no C++ counterpart), all in `crates/winplayer`:

| Rust module | what it does | tests |
|---|---|---|
| `app::notices` | tray notifications (a track started while no window is on screen; the one-time "still playing" hint) and the update reminder's schedule and state | `app/tests_notices.rs` (Linux) |
| `shell::tray` (notifications), `shell::wheel` | `Shell_NotifyIcon` `NIF_INFO` on the tray icon; a `WH_MOUSE_LL` hook that exists only while the pointer is over the icon and turns the wheel into volume steps | in `shell/wheel.rs`, `app/win.rs` (Wine) |
| `shell::front` | which window is in front and whether it is full screen: pure decisions (`classify`, `must_yield`) and, on Windows, `Watch` (`SetWinEventHook`, out of context; hooked only while "Always on top" or a window at the screen edge needs it; no polling). On X11 `Watch` hears of `_NET_ACTIVE_WINDOW` and `_NET_WM_STATE_FULLSCREEN` through `wp_ui::window::watch_front` (a thread asleep on the display connection); every full-screen window counts as borderless. `on_top_support` says which on-top options the window manager can carry out: the menu hides the others | `shell/front_tests.rs` (Linux) |
| `shell::edge`, `ui::edge` | "Hide at the screen edge" (below): where a window may hide (`dock`) and when it goes and comes (`EdgeHide`: events and facts in, acts out), both pure; `ui::edge` asks the facts and carries the acts out | `shell/edge_tests.rs` (every platform); `wp-ui`'s window tests |
| `app::unix` | the Linux host (`Sink`), the counterpart of `app::win`: wake-ups through `wp_ui::window::post`, timers on a thread that sleeps until one is due, D-Bus events, forwarded files, signals. File dialogs are asynchronous; questions go to the UI as a `Confirm` (`Sink::set_ui`) | `app/unix_tests.rs` (Linux); `examples/controller-smoke.rs` |
| `app::host::Background` (`Host::background`), `ui::text::closing` | what "keep playing in the background" does with the window: hide to the tray, minimise, hide with the Dock (macOS), or nothing (closing exits). Asked whenever it matters, because a tray may come and go; nothing else looks for a tray. On X11 `wp_ui::window::can_minimize` asks the window manager. A window is told who closes it (`CloseBy`): its user may be asked back, a program (`taskkill`) not | `app/tests.rs`, `bridge.rs`, `app/unix_tests.rs` |
| `ui::input` | the search box and the name prompt: the native EDIT on Windows, `wp_ui::textfield::TextField` elsewhere, with the same events | `wp-ui/src/textfield_tests.rs` |
| `ui::popup` (`Message`, tray menu) | questions, messages and the tray menu drawn in the app's style, where there is no native one (`Screens::message`, `Screens::tray_menu`; Linux). A menu with no active window of ours under it (the tray's) takes the keyboard while it is open (`watch_keys` in `window_x11.rs`) | — |
| `shell::instance_unix`, `shell::signals` | single instance through a locked file and a Unix socket in `$XDG_RUNTIME_DIR`; SIGTERM / SIGINT / SIGHUP save and quit; when the display server goes away Xlib ends the process, and `Sink::save_on_exit` saves then | in `shell/instance_unix.rs`, `app/unix_tests.rs` |
| `app::unix` again, `shell::macos` | the same host on macOS, over AppKit: menu-bar item, menu bar, notifications, media keys, file panels. What it shares with Linux (events, dialog requests, what is told about the player) is `shell::desktop`. Files opened from the Finder, the Dock icon and logging out arrive through `wp_ui::window::mac` | type-checked on Linux (`scripts/test.sh --mac`); `scripts/e2e-macos.sh` on a Mac |
| `shell::menubar`, `shell::macos::status` | the Mac's menu bar: which buttons are there, on or grey, and the title (`state`, pure; compared, so AppKit hears only of changes: no timer, no polling); and the status items that show it. Every button is an item of its own: subviews of one item worked until macOS 26, but macOS 27 reports a click anywhere in an item as one at its middle. Settings `desktop.menu_bar_buttons`, `desktop.menu_bar_title` (default on) | in `shell/menubar.rs` (Linux), `bridge.rs`, `ui/popup.rs`; `scripts/report-macos.sh menubar` on a Mac |
| `shell::diag` | what the app says about itself in the file `WP_LOG` names, off Windows: the steps of the start with their times, the App's events, what the desktop asked for, panics, every Objective-C exception as it is thrown, and `wp_ui::window::describe` after 0, 1, 5 and 15 s. Nothing is set up without it | — |
| `wp_audio::tap`, `wp_audio::spectrum` | the jumping bars, sound side: a copy of what is being heard, and the FFT that turns it into levels and caps (`AudioEngine::set_visual`, `update_spectrum`) | `tap_tests.rs`, `spectrum_tests.rs` |
| `wp_audio::loudness`, `app::loudness` | "Same loudness for every song" (below): the meter and the gain; the thread that measures, the order it does it in, and its file | `loudness_tests.rs`, in `engine_tests.rs`; `app/tests_loudness.rs` |
| `wp_ui::bars`, `ui::bars` | the jumping bars, on screen: the blocks on whole device pixels, used by the LCD and the mini strip; and what moves them (below) | in `bars.rs`, `widgets_tests.rs` |
| `update` | the version file, numeric version compare, once-a-day rule, `Fetcher` trait, and the WinHTTP download (Windows). Inert unless `WP_UPDATE_URL` is set at build time | in `update/mod.rs` |
| `update::{package, install, restart, unpack, sha256}`, `app::updating` | "Update" in the banner (below): which copies can be replaced and by what (pure), the download and the exchange of the files, the hand-over to the new version, the `.tar.gz`, the hash; the App's part | `package.rs`, `sha256.rs`, `unpack.rs`, `update/install_tests.rs`, `update/restart_tests.rs`, `app/tests_updating.rs` |
| `uninstall`, `ui::uninstall` | the clean uninstall: the plan, its execution, what the systems differ in; the question and the report (below) | `uninstall/tests.rs`, in `ui/uninstall.rs`, `bridge.rs` |

The app makes no network request except that optional update check and, on a
click, the download of the update, and names no host anywhere in its source.

**Dropped on purpose** (the lean UI never used them): the equalizer and the
rest of `core/dsp.*`, balance, and the output-device picker (`list_devices` / `set_device`). The engine keeps volume,
mute and following the system default device.

### The jumping bars

`ui::bars::Runner` moves the bars of a window from the tick that also moves
the karaoke sweep, so there is one frame for both, about 30 a second. It asks
`ViewModel::spectrum`, which the bridge answers with the App's engine; the
screens know levels, not the engine. A step repaints the box around the
blocks that changed, if any did.

They cost something only while they are seen to move. The window ticks for
them while a song plays and until the last cap has fallen, and never while it
is hidden, minimised or on another desktop; `Handler::animation` tells the
window that its ticks ended, and the engine stops copying samples
(`ViewModel::spectrum_off`; when the window goes inside a command, as on
closing to the tray, the model is busy and the pump tells it right after). The
setting is `window.bars`. Without it they are on, unless the system asks for
less motion: Windows' "Show animations", macOS' "Reduce motion", and GNOME's
`enable-animations` through the desktop portal, which is kept as
`desktop.less_motion` for the next start because the answer comes after the
window.

### Same loudness for every song

Setting `playback.same_loudness`, on by default. `wp_audio::loudness` measures
a file as ITU-R BS.1770-4 / EBU R128 says (integrated loudness, both gates)
and its largest sample. The gain of a song is one constant: up or down to
-16 LUFS, at most what leaves the peak at -1 dBFS, and never outside -24 to
+12 dB. There is no compressor or limiter. The meter hears what is played,
stereo after the downmix, so its values are those of ffmpeg's
`ebur128=dualmono=true` for mono files; `cargo run --release -p wp-audio
--example loudness -- FILE...` prints them.

* **Engine** (`Callbacks::with_gain`): the decode thread asks for the gain when
  it opens a track and applies it before the converter, so it changes exactly
  at a gapless boundary (spread over 10 ms between two songs of a CUE sheet,
  which are one recording); the real-time callback knows nothing of it. After
  `GainSignal::changed` the gain of the track being decoded glides to the new
  value in a second, heard once the 0.7 s in the ring have played. At a gain
  of 1 (the option is off) no sample is touched.
* **App** (`app::loudness`): one thread "wp-loudness", started when there is
  something to measure. First the current song and the next at full speed (0.2
  to 0.5 s for four minutes), then the others up next (eight in all) and
  the library, once, resting as long as it works. `App::update_upcoming` tells
  it what plays, a finished scan what the library has. More urgent songs
  interrupt the one being measured. A file that changed or went away meanwhile
  is not kept. Its answers are kept in `loudness.txt`, written every five minutes
  while there are new ones and at the exit, which never waits for the thread.
* **Not measured yet**: the song starts at -6 dB, about what a loud modern one
  gets, and glides. Starting a song never waits.
* **When it is measured again**: size or time of the file differ. Entries of
  deleted files go after a scan, unless the music folder is not there or empty
  (a disconnected drive).

* **Albums**: songs of one album (`Library::album_key`) that follow each other
  in the queue in the album's order (disc and track rising) share one gain, so
  that music running on over a boundary has no step and quiet songs stay quiet
  beside the loud ones. `loudness::albums` finds these runs around the songs up
  next; `Loudness::together` makes one value of them (mean power by length, the
  highest peak). There is no option for it. In Shuffle, and between picks that
  do not follow the album's order, every song has its own gain. Switching to
  Shuffle does not change the song that plays. While some of the album is not
  measured yet, the songs that are speak for it.

### Sleep timer

`app::sleep`, for once and not kept in the settings. Minutes: the one-shot
`Timer::Sleep` pauses. A time of day: the timer looks at the clock once a
minute, so sleep of the computer and changes of the clock do not matter
(`ui::clock` has the dials it is set with). End of the song: `App::update_upcoming` tells the engine
of no next song, so it plays out and stops, and the next song is made the
current one without playing it. If the engine had the next song already, that
one is paused when it starts.

### Mini mode's song list

`ui::songs::SongList` is the content of a popup (`PopupReq::Songs`); placing,
focus, keys and closing are those of every popup (`Shared::open` asks
`songs::room` which side of the strip it goes). A queue can hold tens of
thousands of songs, so the list is not in the snapshot: `SongSource`, a part
of the view model, gives the number of songs and the current one, and the rows
in view when they are needed. It is asked only while the list is open.

Behind it the bridge keeps the order as numbers (`SongCache`: rows of the
queue from `Queue::play_order`, or the Songs tab's own order, which it
shares) and builds it again when it is asked and the App's events said that
something changed. A song is named by a `SongKey` (the queue row's id, or a
hash of the library song's file), not by its place, so a click plays the song
that was seen, and the view stays put while songs come and go, also during a
scan. `cargo test --release -p winplayer long_queue -- --ignored
--nocapture` measures it with 10 000 songs.

### Updating in one click

The banner's "Update" (`Command::InstallUpdate`) is there on Windows and Linux,
if the version file has a package for the kind of program that runs and
`package::place` says that it can be replaced: a plain file in a folder the
user may write to, no development build. Everywhere else, and on a Mac, the
banner has "Download", which opens the page. Nothing of this runs without the
click.

**The version file** (`key=value` lines, at most 4 KB). Besides `version=`,
`url=` and `notes=` it has for each kind (`windows`, `linux` = the `.tar.gz`,
`appimage`)

    KIND.url=https://…       on the host the version file itself comes from
    KIND.sha256=…            64 hexadecimal digits
    KIND.size=…              bytes, at most 64 MB

A kind without all three, or on another host, counts as missing. Unknown keys
are ignored, so older versions read the file as well. The release job
writes it with `KIND.file=NAME` in place of `KIND.url`; the site adds the
addresses. Hash and address come from the same `https` answer, so the site is
what is trusted: this protects against a damaged or wrong file, not against
someone who controls the site.

**On the click** (`install::run`, a worker thread; the banner shows `Job::step`,
and × calls `Job::cancel`):

1. The version file is fetched again; nothing that is not newer is taken.
2. The package is written beside the program, hashed on the way and once more
   from the disk. Size and SHA-256 must be right before anything looks at it. Redirects may lead to
   another host, but only to `https`.
3. It must be a program for this computer (`is_program`), and it must run:
   `WinPlayer --version` has to answer with the version announced. That finds
   a system it is too new for before anything is touched.
4. `exchange` puts it in the place of the program and keeps the old one.
5. The App saves everything and quits, and `main`, as the last thing it does,
   runs `restart::Restart`.

Up to 4 whatever goes wrong only leaves a line in the banner (`Failure`), with
"Download" beside it.

**The files** (`package::Beside`), for `WinPlayer.exe` and `winplayer`:

| what | Windows | Linux |
|---|---|---|
| downloaded so far | `WinPlayer.exe.update-part` | `winplayer.update-part` |
| the new one, checked | `WinPlayer.update.exe` | `winplayer.update` |
| the one before | `WinPlayer.before-update.exe` | `winplayer.before-update` |

On Linux the old program gets its second name (a hard link) and the new one
then takes the first in one step: there is a whole program under the usual name
at every moment. Windows lets nothing take the place of a program that runs,
but that one can be renamed, so there are two renames, one right after the
other. If the power fails between them, `WinPlayer.exe` is missing and both
others are whole programs; whichever the user starts takes the name again
(`install::repair`). If the second rename fails, the old program gets its name
back, or a copy takes it if something keeps it from being renamed
(`put_back`). A process that is asked to end meanwhile waits for the
second rename (`Job::cancel`).

**The hand-over** (`update::restart`). The old process has no window any more
and has given up the mutex or the lock, so the new one does not meet it as "the
instance". It starts the new one, with how things were (playing, mini mode and
where, in the tray) in the variable `WP_AFTER_UPDATE`, and waits on a pipe. The
new one says that it runs two seconds after its start (`Timer::Settled`, so
its event loop turns). If it ends with an error before that, or says nothing
for a minute, the old process stops it, puts the old program back and starts
that, whose banner says that the new version does not start. Else the old
program is deleted: by the old process on Linux, by the new one on Windows,
where it is in use until the old process has gone. What a crash leaves is
deleted by the next start that has run for two seconds.

An AppImage is replaced as the file `$APPIMAGE` names. For an installed copy
(`install.sh`) the menu entry and the icons are written too, where they differ,
once the new version runs. A program unpacked anywhere else is replaced alone:
the README and scripts in its folder stay, since a file of that name there may
be the user's.

### Clean uninstall

Options → "Uninstall WinPlayer…". There is no installer, so the app removes
itself; the module docs of `uninstall` have the rules. In short:

1. `Plan::new` lists what goes and what stays, by name, and changes nothing.
   `ui::uninstall` shows it.
2. After the user confirms, `App::retire` seals the data folder
   (`paths::seal`: `write_file_atomic` and `create_dirs` fail in it from then
   on, whoever calls them), stops the engine, the scan, the workers and the
   timers, and leaves the windows. The plan is made again and `perform`
   deletes what it lists: files, then the program, then folders that are empty.
3. With nothing to tell the app quits; else a message says what is left and
   its OK quits.

A list is WinPlayer's if it is called by a number WinPlayer gives (up to 999,
or any the settings have a name for). The app also shows other lists it finds
in `playlists`; those are the user's files and stay. Right before each deletion
`perform` checks that the folder is still the one the plan looked in (its real
path, on Unix also device and inode), so a link put in its place is not
followed. For its first 0.9 s the question takes no click on "Uninstall": the
second click of a double click in the menu could land there.

What an update left beside the program goes with it (`Plan::leftovers`), by the
exact names above.

**A new file in the data folder has to be added to `OWN_FILES` (or
`is_own_file`) and to `packaging/linux/uninstall.sh`**, or it stays behind.

What is removed besides the data folder: on Linux the instance's lock file and
socket, and, if the program runs from where `install.sh` put it, the files
`uninstall.sh` lists; on macOS the preferences and the saved window state that
AppKit keeps for the app, and the instance's folder in `Library/Caches`. The
app registers nothing else: no registry keys, no file associations, no
autostart. The program itself goes to the Recycle Bin (`SHFileOperationW`,
fixed disks only), to the Trash (`NSFileManager`), or to the freedesktop.org
trash on the same disk; otherwise its folder is opened and the user deletes it.
It stays if it is a development build or the user may not delete it.

### Hiding at the screen edge

The setting is `window.edge_hide`, off by default; without it nothing is
hooked, asked or timed. With it the window on screen (main window or strip)
calls `Ui::watch_place`, and its handler hears `PlaceEvent`s: the pointer
came or left, the window was let go at another place, the monitors or the
bars on them changed. `ui::edge` queues them and runs the machine from the
event loop right after, so the first step of a reveal follows the first
mouse event without a timer.

- **At an edge** the window is on top whatever the pin says, through the same
  `sync_on_top` that makes room for full-screen windows, so those rules hold
  for it too. `Watch` runs only then.
- **Where it goes.** On Windows and macOS the window moves off the screen but
  for 4 DIPs. X11 window managers do not let a program do that (Openbox moves
  the window back at once), so there it stays at its place and all but the
  strip is cut off with the SHAPE extension; `Window::put` hides the
  difference. After each slide the machine looks once or twice whether the
  window really went. If not, it comes back, and the option is not tried or
  offered again until the next start.
- **The shown place is the truth**: `EdgeHide::shown` is what is saved, what
  the strip and the main window hand to each other, and what a popup, a
  change of monitors or switching the option off goes back to. Monitors may
  change while the window is minimised or in the tray: a docked one is put
  right then, any other is looked at when it is shown again and brought back
  if nothing of its top can be reached.
- **At the top of the screen** `Ui::set_flush_top` takes the resizing border
  from the window's upper edge, so that a click or a drag from the outermost
  pixel reaches the buttons or moves the window. The strip of a hidden window
  is no border to pull at either.
- **Hidden** counts as not on the screen: `Ui::set_concealed` stops the ticks
  and the sound tap as minimising does, no timer runs, and
  `Screens::is_on_screen` says no, so track notifications appear.
- **Asked for** (activated, `Screens::show`) it stays until the pointer has
  been on it and left, or another application comes to the front. An
  activation that Windows or the window manager passes on because the window
  before it closed is not asking.

### Only in the tray

The setting is `window.tray_only`, off by default. `SettingsState::no_button`
says whether it holds now: chosen, and `Host::tray_icon` says that the icon is
there. The entry of the Options menu is offered only then. Everything follows
from the re-read of the model that a change of the tray causes
(`AppEvent::SettingsChanged`), so the button comes back with it, for the
window that is there and for the next one (`WindowOptions::skip_taskbar`,
`Window::set_skip_taskbar`). The window is not hidden for it and keeps its
place and the keyboard.

- **Windows** (`wp_ui::window::no_button`): a hidden window owns ours. The
  taskbar has no button for an owned window, whoever asks and whenever: after
  hide and show, and for a new Explorer. `WS_EX_TOOLWINDOW` would do that too,
  but takes the window out of Alt+Tab. `ITaskbarList::DeleteTab` alone would
  not last: Explorer adds the button again when the window is shown, and after
  a restart. It is called in addition (and `AddTab` for the way back), because
  Explorer does not notice a change of owner by itself. Each window has an
  owner of its own (`GWLP_HWNDPARENT`: "sets a new owner for a top-level
  window"), since Alt+Tab shows one window per root owner. The owner
  ignores `WM_CLOSE`: destroyed, it would take our window along.
- **X11**: `_NET_WM_STATE_SKIP_TASKBAR`, in the property before the window is
  mapped, by message while it is. Not `SKIP_PAGER`: a pager shows where
  windows are. A dialog that closes gives the focus to its owner itself, which
  some window managers do not do for such windows.
- **macOS**: the app becomes an "accessory" (`NSApplicationActivationPolicy`),
  without a Dock icon and without menus in the menu bar, whose shortcuts go on
  working.
- **Minimising** hides the window in the tray (`Do::Minimise`,
  `Command::HideToTray`), also when it is asked for by the system menu, a key
  or "Show desktop" (`PlaceEvent::Minimize`, `Minimized`): a minimised window
  without a button would leave its title at the bottom of the screen. Whether
  there is a tray is asked again at that moment. A window hidden this way
  counts as closed to the tray, so it comes back if the tray goes. While a
  file dialog of Windows is open, a window can only be minimised, and the
  dialog with it: it hides afterwards, if it is still minimised then.
- **Closing** is not touched: it asks the first time, then keeps playing or
  exits, as chosen.
- **At the start** Windows and macOS know whether there will be an icon before
  the window appears. On Linux the panel answers a moment later, and nobody
  answers if there is none, so the window starts with its button.

## Porting rules

1. **Same behaviour.** Read the header comment (the contract), the
   implementation (the corner cases) and the tests. Port every test case and
   keep its name recognisable. Add tests where the Rust code works differently.
2. **Library swaps change corners, not behaviour.** lofty replaces TagLib,
   symphonia replaces miniaudio's decoders, `encoding_rs` replaces
   iconv / `MultiByteToWideChar`, rubato replaces miniaudio's resampler. Keep
   the documented behaviour, adapt the tests, and list every difference you
   could not avoid in your report.
3. **Check APIs against the source, not memory.** The pinned crate versions
   are recent (symphonia 0.6, lofty 0.26, rubato 5, windows 0.101). Their
   sources are in `~/.cargo/registry/src/*/<crate>-<version>/`; read them
   before using an API.
4. **Idiomatic Rust API.** `snake_case`, enums, `Option` / `Result`, slices
   and iterators, rustdoc on every public item carrying over the contract.
   Later crates (the app) are written against what you publish, so keep the
   public surface small and coherent.

## Conventions

* **Strings and paths.** Everything is UTF-8 `String` / `&str`. Paths in the
  data model and in data files are UTF-8 strings (`TrackInfo::path`); turn
  them into `&Path` only at the file-system call. A path that is not valid
  Unicode is skipped, never stored lossily.
* **Bad input never panics.** Return `Option` / `Result` with a small error
  enum that implements `Display` and `Error`. No `anyhow` / `thiserror`.
* **Third-party parsers are fenced.** lofty and symphonia run on arbitrary
  user files. Wrap those calls in `std::panic::catch_unwind` at the module
  boundary (`tags::read`, cover and lyrics reading, decoder open / read /
  seek) and turn a panic into an error. Release builds keep
  `panic = "unwind"` for this reason.
* **`unsafe`.** Forbidden in `wp-core`. In `wp-audio`, only for Windows FFI
  and, if truly unavoidable, the lock-free audio path (prefer `rtrb` and
  atomics). Every `unsafe` block has a `// SAFETY:` comment.
* **Threads.** `std::thread` and `std::sync` (mpsc, `Mutex`, `Condvar`,
  atomics). No async runtime. The audio callback never locks, allocates, logs
  or does I/O.
* **Dependencies.** Versions live in the root `Cargo.toml`
  (`[workspace.dependencies]`). Approved on every system: `encoding_rs`,
  `lofty`, `symphonia`, `rubato`, `rtrb`, `realfft` (in the tree through
  `rubato` already); on Windows also `windows` (and its
  own `windows-core`). Approved off Windows only:

  | crate | why |
  |---|---|
  | `cpal` | audio output (ALSA, CoreAudio) in place of WASAPI |
  | `zeno` | anti-aliased rasteriser for shapes and glyphs, in place of Direct2D |
  | `harfrust` | text shaping (ligatures, marks, complex scripts), in place of DirectWrite |
  | `skrifa` | glyph outlines, metrics and hinting from font files |
  | `fontdb` | finds the installed fonts and picks a family and weight |
  | `flate2` | unpacks the `.tar.gz` of an update (Linux only; in the tree through `lofty` and `image` already) |
  | `image` | JPEG and PNG covers in, JPEG thumbnails out, in place of WIC (features `jpeg`, `png` only) |
  | `libc` | local time (`localtime_r`), worker priority |
  | `winit` | windows, input and input methods (X11; Cocoa on macOS) |
  | `softbuffer` | puts the finished pixels into the window, without a GPU stack |
  | `objc2`, `block2`, `objc2-*` | macOS only: bindings to AppKit, Foundation and QuartzCore (in the tree already through `softbuffer`, `arboard` and `cpal`), MediaPlayer (media keys, Now Playing) and UserNotifications |

  **The cfg rule:** a crate from this table is declared only under
  `[target.'cfg(not(windows))'.dependencies]` (or narrower), and nothing
  under it may reach the Windows build: `cargo tree --target
  x86_64-pc-windows-gnu -p winplayer` must not change when one is added. D-Bus
  is spoken by our own code (`shell/linux`), so there is no D-Bus crate.
  No convenience crates (regex, serde, chrono, rand, walkdir, itertools,
  tempfile, …): std is enough. If you believe another crate is necessary, say
  why in your report before adding it.
* **Lints and format.** `cargo fmt` (default settings) and
  `cargo clippy --all-targets -- -D warnings` are clean on Linux and for
  `--target x86_64-pc-windows-gnu`.
* **Efficiency.** No needless allocation or copying in hot paths (decoding,
  the audio callback, per-track work over a 20 000-track library). No polling:
  block on a condition variable or channel.

## Data compatibility with the C++ app

The user already has data from the C++ app. Same data directory and the same
formats for everything the user created, so switching the exe keeps it all.

| data | location and format |
|---|---|
| data directory | `%APPDATA%\WinPlayer` on Windows; `$XDG_CONFIG_HOME/winplayer` or `~/.config/winplayer` on Linux; `~/Library/Application Support/WinPlayer` on macOS; the `WP_DATA_DIR` environment variable overrides all three |
| settings | `settings.ini`: UTF-8 `key=value` lines, keys sorted on save, `#` comments, values escape `\\`, `\n`, `\r`; same key names as the C++ app. Off Windows a `|` in a music folder's own name is doubled in `library.folders` |
| playlists | `playlists/<id>.m3u8` (+ settings keys `playlists.order`, `playlists.name.<id>`, `playlists.view.<id>`: how it is shown): M3U8 with `#EXTINF`, `#EXTALB`, `#WP-CUE` |
| history | `history.m3u8`, most recent first, absolute paths, up to 2000 lines: one per song and local calendar day, so a path may occur several times. Next to it `history.times.txt` (new with the Rust app): the time of each line and, if more than one, its plays that day; entries are in the order of the lines (format and matching: `app/history.rs`). While songs play from the history the rows on screen stand still, but the files have every play. A missing or damaged side file costs only times and counts. Versions up to 2.1.7 read both files, but show every line of a song with the time of its newest one, and cut the list to 200 lines at the next new song |
| session | `queue.m3u8` + `session.*` settings keys |
| caches | **new file names** (`library.rs.idx`, `tagcache.rs.txt`, `loudness.txt`); they are rebuilt automatically, so never read or write the C++ files `library.idx` / `tagcache.txt` |

## Testing

* Unit tests sit next to the code (`#[cfg(test)] mod tests`) or in
  `crates/<crate>/tests/`. Deterministic, no network, quick (a crate's tests
  finish in well under a minute in a debug build).
* Temporary files go under `std::env::temp_dir()` in a directory unique to the
  test, removed afterwards.
* Text fixtures (`.lrc`, `.m3u`, `.cue`) are written by the tests themselves.
  Binary audio fixtures are small files committed under
  `crates/<crate>/tests/data/` together with the script that made them
  (`gen.py`: ffmpeg + mutagen). Whole fixture set per crate under ~400 KB.
  Tests must not need ffmpeg or Python at run time.
* Only invented titles, names and lyrics in fixtures and tests.
* Commands:
  * `scripts/test.sh` — format check, clippy, all tests on Linux.
  * `scripts/test.sh --win` — also clippy for Windows and the portable tests
    under Wine (`cargo test --target x86_64-pc-windows-gnu` uses
    `scripts/wine-runner.sh`). Path handling differs on Windows; run this.
  * `scripts/test.sh --mac` — also clippy for both kinds of Mac; works on Linux.
  * `scripts/e2e-wine.sh`, `scripts/e2e-linux.sh`, `scripts/e2e-macos.sh` — the whole app: play a file
    from the command line, hand over to a running instance, close, resume.
  * `scripts/report-macos.sh` — not a test: finds out what goes wrong with the
    app on a Mac nobody sits at (the CI's).
  * `scripts/test-dbus.sh` — the Linux desktop integration on a private bus.
  * When several people build at once, use a private
    `CARGO_TARGET_DIR` to avoid waiting on the build lock.

## Building the app

`scripts/build-win.sh` cross-compiles
`target/x86_64-pc-windows-gnu/release/WinPlayer.exe`. It is statically linked
and needs only DLLs that ship with Windows 10/11. A native build on Windows
(`cargo build --release`, MSVC) must work too.

`scripts/build-linux.sh` builds the Linux package,
`target/dist/winplayer-<version>-linux-x86_64.tar.gz` (program, menu entry,
icons, per-user `install.sh` / `uninstall.sh`, README); `--appimage` also
makes an AppImage. The parts are in `packaging/linux/`; its icons are rendered
from `crates/winplayer/res/app.svg` by `icons/render.sh`. The program may link
only to glibc, libgcc and ALSA (the script checks), and it needs the glibc of
the system it was built on, so releases are built on Ubuntu 22.04 (glibc 2.35).

The scripts rewrite build paths (`scripts/release-lib.sh`) and fail if the
result still holds one, or the repository's address.

`scripts/build-macos.sh` builds the Mac app on a Mac:
`target/dist/winplayer-<version>-macos.zip`, a `WinPlayer.app` for Apple
silicon and Intel (macOS 11 or newer) with a README that explains the first
start, because the app is signed ad hoc only. The parts are in
`packaging/macos/`; its icon and the menu-bar picture are rendered by
`icons/render.sh`. The CI
jobs `macos-tests` and `macos-app` (off while a file
`packaging/macos/NOT-READY` exists) run the unit tests, build the app, run
`scripts/e2e-macos.sh`, and start the app in every way with
`scripts/report-macos.sh`, which keeps pictures, window lists, logs, samples
and crash reports as the artifact `macos-report`. They publish nothing and may
fail. A run started by hand on a branch publishes nothing at all.

The CI builds and publishes the Linux package too (a file
`packaging/linux/NOT-READY` would stop it). `scripts/e2e-linux.sh` expects the window to set `_NET_WM_PID` and accept `WM_DELETE_WINDOW` (winit
does both), and the menu entry expects the window class `winplayer`.

## Targets

Idle ≈ 0 % CPU; playing while minimised < 0.5 %; start in < 300 ms with a
cached 10 000-track library; < 60 MB RAM; one static exe of a few MB.
