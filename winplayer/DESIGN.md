# WinPlayer — design

A native Windows 11 music player in the spirit of the classic 2010-era Chinese
desktop players (compact skinned main window, magnetic playlist / lyrics / EQ
windows, karaoke lyrics, desktop lyrics), built to be tiny, fast and
power-efficient. Original look and name: no logos, artwork or branding from any
existing product.

## Goals

* **Win11-native**: Direct2D + DirectWrite rendering, per-monitor-v2 DPI,
  DWM shadow + rounded corners, Snap-friendly, Win11 media flyout (SMTC),
  taskbar thumbnail buttons + progress, tray icon, Unicode everywhere.
* **Hyper efficient**:
  * Event-driven UI (`GetMessage` loop); nothing redraws unless something changed.
  * The only periodic work is a ~30 Hz animation timer that runs **only while
    playing and a visible window needs it** (time display, spectrum, lyrics,
    marquee). Minimised to tray with no desktop lyrics = zero UI wakeups.
  * Use `SetCoalescableTimer` (tolerance) for UI timers.
  * Audio device opened with miniaudio's *conservative* performance profile
    (larger periods, fewer wakeups). The device is **stopped while paused/stopped**.
  * Decoding happens on one decode thread into a ring buffer; the device
    callback does no I/O, no allocation, no locks.
  * Tag reading on one background thread at background priority, results
    cached on disk (path + size + mtime) so restarts don't re-read files.
  * No glyph atlases, no image assets: all icons are vector geometry.
  * Targets: idle CPU ≈ 0 %, playing+minimised < 0.5 %, startup < 300 ms,
    RAM < 40 MB with 10 000 tracks, single static .exe of a few MB.
* **Chinese / Japanese / Korean first-class**: UTF-8 internally, UTF-16 at the
  Win32 boundary; legacy GBK / Big5 / Shift-JIS auto-detection for `.lrc`,
  `.cue`, `.m3u`, and mojibake repair of ID3v1 / Latin-1 ID3v2 tags; IME works in
  the search box (native EDIT control).

## Feature list

Playback: MP3, FLAC, WAV, OGG (built in); M4A/AAC, ALAC, WMA (+ OGG/Opus/FLAC
fallback) via Media Foundation on Windows. Gapless. Seek. Volume (cubic taper),
mute, balance. 10-band EQ + preamp with presets. Play modes: sequential, repeat
all, repeat one, shuffle (no repeats until every track played). Resume last
track + position on start (option). Output device selection.

Playlists: multiple named lists (persisted as `.m3u8` in app data). Add files,
add folder (recursive), drag & drop from Explorer (files, folders, playlists),
command line / "Open with" / second instance forwards files (single instance).
**M3U / M3U8 import + export** (UTF-8, `#EXTINF`, relative paths), PLS import,
**CUE sheets** (virtual tracks inside one big FLAC/APE/WAV; a folder scan
hides audio files that a `.cue` covers). Search-as-you-type filter, sort
(title / artist / album / path / duration / track no / random / reverse),
multi-select, drag reorder, remove / remove missing / remove duplicates,
"locate playing track", open containing folder, total duration.

Lyrics: `.lrc` next to the song, in a `Lyrics` sub-folder or user folders;
embedded lyrics (USLT/SYLT/LYRICS/©lyr). Enhanced LRC word timing for
karaoke. Bilingual lines (two lines with the same timestamp → original +
translation). Smooth scrolling lyrics window with karaoke colour sweep; drag
or wheel to browse and click a line to seek; per-song offset adjust (±0.5 s)
remembered. **Desktop lyrics**: always-on-top transparent two-line karaoke
overlay, lockable (click-through), hover toolbar.

Windows: main (compact player), playlist, lyrics, equalizer — separate
borderless skinned windows that **snap magnetically** to each other and to the
screen edges and move as a group when docked to the main window. Mini mode.
Always on top. Tray icon with menu, close-to-tray (asked once). Taskbar
thumbnail toolbar (prev / play-pause / next) and taskbar progress. Global
media keys (SMTC + `RegisterHotKey` fallback + `WM_APPCOMMAND`).

Not in scope: online music / streaming, online lyric download, media library
database view, video.

## Layout of the code

```
winplayer/
  core/      portable C++17, no Win32 UI. Unit-tested on Linux (tests/).
  win/       Win32 + Direct2D UI, Windows-only.
  tests/     one executable per test_*.cpp, using tests/test.h.
  scripts/   build-mingw.sh (cross-build .exe on Linux), test-linux.sh, wine-run.sh
```

Shared third-party code lives in `../third_party/` (miniaudio, stb_vorbis).
TagLib 1.13+ is an external dependency (static on Windows).

### core module ownership (headers are the contract — don't change signatures
without updating every user)

| header | purpose |
|---|---|
| `text.h` | UTF-8/UTF-16, legacy encoding detect/decode, case folding, natural sort, time format |
| `paths.h` | UTF-8 path helpers, app data dir, atomic file write, dir scan |
| `settings.h` | `key=value` UTF-8 settings store |
| `track.h` | `TrackInfo` |
| `dsp.h` | 10-band EQ (RT-safe), spectrum analyzer |
| `decoder.h` | decoder interface + registry (miniaudio, stb_vorbis, Media Foundation) |
| `engine.h` | audio engine: device, decode thread, ring buffer, gapless, seek, EQ, volume |
| `tags.h` | TagLib reading with CJK repair, cover art, embedded lyrics, tag cache, background loader |
| `lrc.h` | LRC parsing, karaoke timing, lyrics file lookup |
| `playlist_io.h` | M3U/M3U8/PLS/CUE read, M3U8 write, path expansion |
| `playlist.h` | playlist model: items, ids, sort, filter, navigation per play mode |

### Threading rules

* **UI thread** owns `App`, all windows, all `Playlist` objects and `Settings`.
* **Decode thread** (engine) only touches decoders, the ring buffer and the
  `next_track` callback (which reads a mutex-protected "upcoming" slot the UI
  keeps current).
* **Audio callback** (miniaudio device thread): ring buffer read, EQ, volume
  ramp, visual tap. No locks, no allocation, no I/O, no logging.
* **Tag thread**: TagLib + cache lookups; results handed to the UI via
  `take_results()` after a `PostMessage` notification.
* Engine → UI events arrive through `Callbacks::on_event` on engine threads; the
  app posts them to the UI thread (`WM_APP_ENGINE`).

### Conventions

* C++17. Must compile warning-free with `x86_64-w64-mingw32-g++ -Wall -Wextra`
  and with GCC on Linux (core) — and should with MSVC.
* Namespace `wp` (sub-namespaces `wp::text`, `wp::paths`, `wp::dsp`, `wp::tags`).
* Strings are UTF-8 `std::string` everywhere in core; convert with
  `text::widen` / `text::narrow` at Win32 boundaries. Never pass a UTF-8
  `std::string` to `fs::path(std::string)`, `fopen`, `std::ifstream(std::string)`
  or any `*A` API — use `paths::to_path`.
* No exceptions escape module boundaries; return `bool` / empty values.
* Win32: always the `W` APIs; COM objects held in `Microsoft::WRL::ComPtr`
  (available in MinGW via `<wrl/client.h>`).
* DPI: every pixel constant in the UI is in DIPs (96-DPI units) and scaled.

## Visual design ("2010 glossy dark")

Palette (sRGB):

| role | colour |
|---|---|
| window body gradient | `#2B3139` → `#161A1F` |
| top gloss | white 16 % → 0 % over the top 45 % |
| outer border / inner highlight | `#0A0C0F` / white 9 % |
| accent | `#35C2FF` (cyan), deep `#1E7FD8` |
| LCD panel | bg `#07131C` with 3 % scanlines, lit `#7FE3FF`, unlit segments `#12303F` |
| text primary / secondary / disabled | `#E8EEF4` / `#9AA7B4` / `#5A6672` |
| list selection | gradient `#2E7BD6` → `#1A5DB0`, white text |
| list hover | white 6 % |
| playing row text | accent, semibold |
| lyrics: base / sung / inactive | `#FFFFFF` / gradient `#7FE3FF`→`#35C2FF` / `#8C99A6` |

* Fonts: `Microsoft YaHei UI` (falls back via DirectWrite to Segoe UI etc.),
  9 pt UI, 10 pt lists, lyrics 13 pt (current line 15 pt semibold), desktop
  lyrics 30 pt bold with dark outline. Time display: drawn 7-segment digits.
* Buttons: round glossy "chrome" play/pause (radial gradient + elliptical gloss
  + accent glow when hovered), smaller round prev/next/stop, flat icon toggles
  with a small LED that lights in accent when active.
* Every icon is a D2D path geometry, so everything is crisp at any DPI.

### Windows (sizes in DIPs at 100 %)

* **Main** 380×136: title row (icon, marquee "Artist – Title", menu ▾, mini,
  minimise, close); LCD panel (7-seg time, state icon, format text
  `MP3 · 320 kbps · 44.1 kHz · Stereo`, play-mode icon, 20-bar spectrum with
  peak caps); right block: volume slider + mute, toggles PL / LRC / EQ / desktop
  lyrics; seek bar (shows hover time tooltip); transport row: open, prev,
  play/pause, next, stop, play-mode.
* **Playlist** 380×340, resizable: list tabs row (playlists, `+`), toolbar
  (Add ▾, Remove ▾, Sort ▾, List ▾ (new/rename/delete/import/export m3u8),
  search box), virtual list (row 22: index, "Artist – Title", duration;
  unplayable rows dimmed/red), footer (count, total time, filter count).
* **Lyrics** 300×476, resizable: scrolling lyrics, current line karaoke sweep,
  neighbours fade with distance; context menu (offset ±0.5 s, reset offset,
  load .lrc…, open lyrics folder, show translation, font size, desktop lyrics).
* **Equalizer** 380×150: on/off LED toggle, presets ▾, reset, preamp + 10
  vertical sliders with dB labels and frequency labels, balance slider.
* **Desktop lyrics**: layered, top-most, two lines alternating (current +
  next), karaoke sweep, outline; when unlocked a hover toolbar (prev, play,
  next, font −/+, colour, lock, close); locked = click-through.
* **Mini mode**: 320×34 strip: marquee + prev/play/next + restore.

Snapping: any window within 10 DIPs of another player window's edge or the
work-area edge snaps. Windows touching the main window (directly or via a chain)
are "docked" and move with it. Positions, sizes, visibility and docking are
saved.
