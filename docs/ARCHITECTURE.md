# WinPlayer in Rust — architecture and porting rules

WinPlayer is being rewritten from C++ to Rust. The C++ app in `winplayer/` is
the working reference: its headers are the contracts, its `.cpp` files hold the
details, and its tests list the cases that matter. The Rust version must do
the same things for the user and keep their data.

* **Scope**: the feature list in `winplayer/DESIGN.md` ("Features (complete
  list)") plus play history. Nothing else: no new features.
* **Look**: chosen separately from mockups (`docs/design/`, not decided yet).
  Nothing in `wp-core` or `wp-audio` depends on it.

## Workspace

| crate | what it holds | builds on |
|---|---|---|
| `crates/wp-core` | text and encodings, paths, settings, tracks, lyrics, playlist files, playlist model, tags, library, history | Linux and Windows; `#![forbid(unsafe_code)]` |
| `crates/wp-audio` | decoders, resampling, gapless playback engine; WASAPI output and Media Foundation fallback decoder on Windows | Linux (offline output, tests) and Windows; does not depend on `wp-core` |
| `crates/winplayer` | the Windows app: UI, views, shell integration (`WinPlayer.exe`) | placeholder until the look is chosen |

`wp-core` has cargo features (`lrc`, `playlist`, `tags`, `library`; all on by
default) so one module group can be built and tested while another is still
being written: `cargo test -p wp-core --no-default-features --features lrc`.
`text`, `paths`, `settings`, `track` and `formats` are always built.

## What each Rust module is ported from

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

All C++ paths are relative to `winplayer/`.

New with the Rust app (no C++ counterpart), all in `crates/winplayer`:

| Rust module | what it does | tests |
|---|---|---|
| `app::notices` | tray notifications (a track started while no window is on screen; the one-time "still playing" hint) and the update reminder's schedule and state | `app/tests_notices.rs` (Linux) |
| `shell::tray` (notifications), `shell::wheel` | `Shell_NotifyIcon` `NIF_INFO` on the tray icon; a `WH_MOUSE_LL` hook that exists only while the pointer is over the icon and turns the wheel into volume steps | in `shell/wheel.rs`, `app/win.rs` (Wine) |
| `shell::front` | which window is in front and whether it is full screen: pure decisions (`classify`, `must_yield`, `AutoMini`) and, on Windows, `Watch` (`SetWinEventHook`, out of context; hooked only while "Always on top" or "Mini mode when I click away" needs it; no polling). On X11 `Watch` hears of `_NET_ACTIVE_WINDOW` and `_NET_WM_STATE_FULLSCREEN` through `wp_ui::window::watch_front` (a thread asleep on the display connection); every full-screen window counts as borderless. `on_top_support` says which on-top options the window manager can carry out: the menu hides the others | `shell/front_tests.rs` (Linux) |
| `app::unix` | the Linux host (`Sink`), the counterpart of `app::win`: wake-ups through `wp_ui::window::post`, timers on a thread that sleeps until one is due, D-Bus events, forwarded files, signals. File dialogs are asynchronous; questions go to the UI as a `Confirm` (`Sink::set_ui`) | `app/unix_tests.rs` (Linux); `examples/controller-smoke.rs` |
| `app::host::Background` (`Host::background`), `ui::text::closing` | what "keep playing in the background" does with the window: hide to the tray, minimise, hide with the Dock (macOS), or nothing (closing exits). Asked whenever it matters, because a tray may come and go; nothing else looks for a tray. On X11 `wp_ui::window::can_minimize` asks the window manager. A window is told who closes it (`CloseBy`): its user may be asked back, a program (`taskkill`) not | `app/tests.rs`, `bridge.rs`, `app/unix_tests.rs` |
| `ui::input` | the search box and the name prompt: the native EDIT on Windows, `wp_ui::textfield::TextField` elsewhere, with the same events | `wp-ui/src/textfield_tests.rs` |
| `ui::popup` (`Message`, tray menu) | questions, messages and the tray menu drawn in the app's style, where there is no native one (`Screens::message`, `Screens::tray_menu`; Linux). A menu with no active window of ours under it (the tray's) takes the keyboard while it is open (`watch_keys` in `window_x11.rs`) | — |
| `shell::instance_unix`, `shell::signals` | single instance through a locked file and a Unix socket in `$XDG_RUNTIME_DIR`; SIGTERM / SIGINT / SIGHUP save and quit; when the display server goes away Xlib ends the process, and `Sink::save_on_exit` saves then | in `shell/instance_unix.rs`, `app/unix_tests.rs` |
| `app::unix` again, `shell::macos` | the same host on macOS, over AppKit: menu-bar item, menu bar, notifications, media keys, file panels. What it shares with Linux (events, dialog requests, what is told about the player) is `shell::desktop`. Files opened from the Finder, the Dock icon and logging out arrive through `wp_ui::window::mac` | type-checked on Linux (`scripts/test.sh --mac`); `scripts/e2e-macos.sh` on a Mac |
| `shell::diag` | what the app says about itself in the file `WP_LOG` names, off Windows: the steps of the start with their times, the App's events, what the desktop asked for, panics, every Objective-C exception as it is thrown, and `wp_ui::window::describe` after 0, 1, 5 and 15 s. Nothing is set up without it | — |
| `update` | the update reminder's portable part (version file, numeric version compare, once-a-day rule, `Fetcher` trait) and the WinHTTP download (Windows). Inert unless `WP_UPDATE_URL` is set at build time | in `update.rs` (Linux) |

The app makes no network request except that optional update check, and
names no host anywhere in its source.

**Dropped on purpose** (the lean UI never used them): the equalizer and the
rest of `core/dsp.*`, the spectrum tap (`visual_samples`), balance, and the
output-device picker (`list_devices` / `set_device`). The engine keeps volume,
mute and following the system default device.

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
  `lofty`, `symphonia`, `rubato`, `rtrb`; on Windows also `windows` (and its
  own `windows-core`). Approved off Windows only:

  | crate | why |
  |---|---|
  | `cpal` | audio output (ALSA, CoreAudio) in place of WASAPI |
  | `zeno` | anti-aliased rasteriser for shapes and glyphs, in place of Direct2D |
  | `harfrust` | text shaping (ligatures, marks, complex scripts), in place of DirectWrite |
  | `skrifa` | glyph outlines, metrics and hinting from font files |
  | `fontdb` | finds the installed fonts and picks a family and weight |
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
| playlists | `playlists/<id>.m3u8` (+ settings keys `playlists.order`, `playlists.name.<id>`): M3U8 with `#EXTINF`, `#EXTALB`, `#WP-CUE` |
| history | `history.m3u8`, most recent first, absolute paths |
| session | `queue.m3u8` + `session.*` settings keys |
| caches | **new file names** (`library.rs.idx`, `tagcache.rs.txt`); they are rebuilt automatically, so never read or write the C++ files `library.idx` / `tagcache.txt` |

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
