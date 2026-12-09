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

**History** — the last 200 played tracks, most recent first (a track played
again moves to the top). Sidebar entry under Library; read-only apart from
"Clear history". Saved as `history.m3u8` in app data.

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

Look: **"dark 2010, matte, rectangular"** — a fusion of the old dark skins
and the current single-window layout. Square corners everywhere (the main
window too: `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND`, the DWM
shadow stays). Matte: no gloss overlays, chrome, glows, reflections or drop
shadows on content. Depth comes only from 1-px bevels like classic 2010
Windows skins: light top/left edge (white 7-9 %), dark bottom/right edge
(black 40-50 %); sunken wells invert it. Edges are snapped to device pixels.

| role | colour |
|---|---|
| title bar | `#1C2025` flat, 1 px bottom border `#0C0E10` |
| sidebar | `#1E2227`, right edge `#0C0E10` |
| content | `#17191C`, rows alternate white 2 % |
| play bar | `#2A3037` flat, 1 px top border `#0C0E10` + white 6 % highlight |
| accent | `#35C2FF` (cyan), deep `#1E7FD8` |
| text | `#E3E8ED` / secondary `#97A3AF` / disabled `#59636D` |
| selection | flat `#1F5FA8` fill, white text; hover = white 5 % |
| dividers | `#0C0E10` + white 4 % hairline (`skin::draw_separator`) |
| playing row | accent text, semibold, small play glyph |

Components (all in `skin.*`; `skin::palette()` carries the surface colours
`title_bg`, `sidebar_bg`, `content_bg`, `bar_bg`, `divider`, `face_top/bottom`,
`sel`, `scroll_thumb`):

* Buttons (`draw_button`, legacy `draw_round_button` forwards to it):
  rectangular, 1 px border `#0C0E10`, face `#343B43` → `#2D333A`, thin
  bevel; hover = lighter face + 1 px accent border; pressed and latched
  (checked) = sunken bevel, content pushed 1 px right/down. Play/pause is the
  same button, 46×30, with an accent glyph; prev/next 34×26.
* Flat buttons: transparent; hover = white 5 % + raised bevel, pressed =
  sunken. Caption buttons: flat rectangles, hover white 8 %, close `#C42B1C`.
* LCD time box (play bar, 102×22): `#07131C` well with scanlines and a sunken
  bevel; state glyph (▶ ‖ ■), elapsed in cyan 7-segment digits with unlit
  "ghost" segments, total small beside it.
* Seek bar / sliders: 6 / 5 px sunken track, flat accent fill, small
  rectangular thumb (8 px wide) with a thin bevel and an etched grip line;
  accent border when hot.
* Scrollbars: thin, flat rectangular thumb `#3A424B` (lighter on hover).
* Album art: square, 1 px border black 45 %, no rounding, shadow or gloss.
* Search box: rectangular sunken well, accent frame while focused.
* Section labels: small uppercase secondary text + an etched rule.
* LEDs: small flat squares. Tabs: raised square face with an accent top line.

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
│ [art] Title             [⏮][ ▶ ][⏭]                 🔊━━▮━ ⟲ │ ♪ ▣│ 76  play bar
│       Artist      [▶ 1:23 4:56] ━━━━━━━▮━━━━━━━━                 │
└─────────────────────────────────────────────────────────────────┘
 sidebar 200
```

* Album tile: 168 wide, cover 168×168 (square, 1 px dark border), title +
  artist below; hover → rectangular play button over the cover.
* Album header row in lists: 64 tall, cover 52, album title semibold, "artist
  · year · N songs" secondary. Track rows 30 tall: number, title, artist (if it
  differs from the album artist), duration.
* Play bar: cover 56 (click → Now Playing), title + artist; rectangular
  transport (play 46×30, prev/next 34×26); LCD time box + seek bar below;
  volume slider 90 + mute; play-mode button; Now Playing toggle; mini mode.
* Now Playing: square cover up to 360 (1 px border, no reflection), lyrics column right.
* Mini mode: 360×64, styled like the play bar (flat `#2A3037`, bevel,
  border); rectangular transport 28×24 / 38×28 / 28×24.
