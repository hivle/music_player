# WinPlayer — design (v2: lean hybrid)

A native Windows 11 music player that mixes the look of 2010-era Chinese
desktop players (glossy dark skin, chrome play button, compact play bar,
mini mode) with a few modern essentials (album-art library, album-grouped
lists, a big "Now Playing" view with synced lyrics). **Deliberately small**:
every feature below earns its place; anything not listed is out of scope.
Original look and name: no logos, artwork or branding from any existing product.

## Features (complete list)

**Playback** — MP3, FLAC, WAV, OGG built in; M4A/AAC/ALAC/WMA via Windows
Media Foundation. Gapless. Seek. Volume + mute. One play-mode button cycling
Sequential → Repeat all → Repeat one → Shuffle (顺序 / 列表循环 / 单曲循环 /
随机). Resume the last track and position on start.

**Library** — the user's music folders (default: the Windows Music folder) are
scanned in the background (incremental: tag cache keyed by path + size +
mtime, so restarts are instant). CUE sheets become virtual tracks. Rescan on
demand.
* **Albums**: grid of album covers (title + artist). Hover shows a play
  button on the cover; click opens the album.
* **Album page**: large cover header (title, artist, year, track count,
  total time, Play / Shuffle) + its tracks.
* **Songs**: every track, grouped by album with a cover header per album.
* Search box filters the current view as you type (IME works: native EDIT).

**Playlists** — create / rename / delete; "Add to playlist" from any track's
context menu; drag to reorder; remove. Stored as UTF-8 `.m3u8` in app data;
**import and export `.m3u` / `.m3u8`** (relative paths, `#EXTINF`, legacy GBK
`.m3u` files read correctly). Consecutive tracks from the same album are shown
under one album header (cover + title), like the library.

**Now Playing** — big album art with a glossy reflection on the left, synced
lyrics on the right (current line highlighted with a karaoke sweep;
bilingual LRC shows the translation under each line; click a line to seek).
Lyrics come from a `.lrc` next to the song, a `Lyrics` sub-folder, or tags.
Background tinted from the cover's colour.

**Mini mode** — a small strip: cover, scrolling title, prev / play / next,
pin (always on top), restore.

**Windows 11** — media flyout + hardware media keys (SMTC), tray icon (close
to tray optional), single instance ("Open with" / double-clicked files play in
the running window), per-monitor DPI, rounded corners + shadow, Snap layouts
on the maximise button, Explorer drag & drop.

**Settings** (one small menu, no dialog pages): Music folders…, Rescan,
Language (Auto / English / 中文), Close button minimises to tray, Resume on
start, Import playlist…, About.

**Not included**: equalizer UI, spectrum/LCD, desktop lyrics, multiple
windows, balance, output device picker, taskbar thumbnail buttons, file
association registration, online anything, tag editing, queue editing
beyond "play this album/list".

## Efficiency goals

* Event-driven UI; nothing repaints unless something changed. The only
  animation timer runs while playing **and** the window is visible (seek bar,
  lyrics, marquee) — minimised / tray = zero UI wakeups.
* Audio: decode thread + lock-free ring buffer; device stopped while paused.
* Library scan on one background-priority thread; tag cache on disk.
* Covers decoded off the UI thread, downscaled to display size, cached as
  small thumbnails on disk; only visible items are decoded; memory LRU.
* Virtualised lists/grid: work is O(visible items).
* Targets: idle ≈ 0 % CPU, playing + minimised < 0.5 %, startup < 300 ms with
  a cached 10k-track library, RAM < 60 MB, single static .exe.

## Code layout

```
core/   portable C++17 (unit-tested on Linux)
  text, paths, settings, track, decoder, engine, dsp (engine-internal EQ, no UI),
  tags, lrc, playlist_io, playlist, library
win/    Windows UI
  gfx, skin, widgets, skin_window   – reviewed UI framework
  i18n                              – T(L"English", L"中文")
  app            – controller (owns engine, library, playlists, queue, settings)
  main_window    – the single window: title bar + search, sidebar, content
                   host, play bar, mini mode
  view           – base class for content views
  albums_view    – album grid
  tracklist_view – Songs / Album page / Playlist (album-grouped rows)
  nowplaying_view– big cover + synced lyrics
  cover_cache    – async cover decode + thumbnails
  shell, smtc, app_icon – tray, single instance, dialogs, media flyout, icons
tests/  one executable per test_*.cpp (tests/test.h)
scripts/ build-mingw.sh, test-linux.sh, wine-run.sh
```

### Threading rules

* UI thread owns App, MainWindow and views, Library snapshot, playlists, queue,
  Settings.
* Engine decode thread / device callback: as documented in core/engine.h.
* Library scanner thread and tag loader: produce results; the UI thread
  applies them after a PostMessage.
* Cover decoder thread: produces WIC bitmaps; UI thread turns them into D2D
  bitmaps.

### Conventions

* C++17, warning-free with MinGW-w64 GCC `-Wall -Wextra` (and GCC on Linux for core).
* Namespace `wp`. UTF-8 `std::string` everywhere; UTF-16 only at Win32 calls
  (`text::widen/narrow`); paths via `paths::to_path`, never narrow APIs.
* No exceptions across module boundaries. COM via `Microsoft::WRL::ComPtr`.
* UI sizes are DIPs (96-DPI units).

## Visual design

Palette ("2010 glossy dark", cyan accent):

| role | colour |
|---|---|
| window body | `#2B3139` → `#161A1F` gradient, top gloss white 16 % → 0 |
| sidebar | `#1B2026`, selected item `#2E7BD6` → `#1A5DB0` gradient |
| content | `#14181C`, rows alternate white 2 % |
| play bar | glossy `#323A44` → `#1A1F25`, 1 px highlight top |
| accent | `#35C2FF`, deep `#1E7FD8` |
| text | `#E8EEF4` / secondary `#9AA7B4` / disabled `#5A6672` |
| playing row | accent text, semibold, small play glyph |

Fonts: Microsoft YaHei UI (DirectWrite fallback for other scripts), 9 pt UI,
10 pt lists, album titles 10.5 pt semibold, Now Playing lyrics 14 pt / current
17 pt semibold.

Layout (DIPs, default window 980×640, min 720×480, resizable + maximisable):

```
┌─────────────────────────────────────────────────────────────────┐
│ ♪ WinPlayer      [🔍 search…            ]        ⚙ ▭ — □ ✕   │ 36  title bar
├──────────────┬──────────────────────────────────────────────────┤
│ 音乐库        │ Albums · 128                    Sort ▾          │ 48  view header
│  ▣ Albums     │ ┌─────┐ ┌─────┐ ┌─────┐ ┌─────┐                 │
│  ♫ Songs      │ │cover│ │cover│ │cover│ │cover│   grid / list   │
│ 歌单 Playlists │ └─────┘ └─────┘ └─────┘ └─────┘                 │
│  · Chill      │ Title    Title   …                               │
│  · Gym        │ Artist   Artist                                  │
│  + New        │                                                  │
│ Scanning 1,204│                                                  │
├──────────────┴──────────────────────────────────────────────────┤
│ [art] Title          (⏮)(▶)(⏭)  1:23 ━━━━━●━━━━━ 4:56  🔊━━ ⟲ ♪ ▣│ 76  play bar
│       Artist                                                     │
└─────────────────────────────────────────────────────────────────┘
 sidebar 200
```

* Album tile: 168 wide, cover 168×168 (radius 6, glossy top highlight,
  soft shadow), title + artist below; hover → round glossy play button over
  the cover.
* Album header row in lists: 64 tall, cover 52, album title semibold, "artist
  · year · N songs" secondary. Track rows 30 tall: number, title, artist (if it
  differs from the album artist), duration.
* Play bar: cover 56 (click → Now Playing), title + artist; chrome play button
  40, prev/next 30; seek bar with times; volume slider 90 + mute; play-mode
  button; Now Playing toggle; mini mode.
* Now Playing: cover up to 360 with a faded reflection, lyrics column right.
* Mini mode: 360×64.
