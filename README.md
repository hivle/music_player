# WinPlayer

A small, native music player for Windows, Linux and macOS, written in Rust, with a 2010-style look in six skins, an album-art library, synced lyrics and a mini mode.

| Chrome | Obsidian |
|---|---|
| ![Playlist in the skin Chrome](docs/screenshots/playlist-chrome.png) | ![Albums in the skin Obsidian](docs/screenshots/albums-obsidian.png) |

| Evergreen | Old Radio |
|---|---|
| ![Synced lyrics in the skin Evergreen](docs/screenshots/lyrics-evergreen.png) | ![All songs in the skin Old Radio](docs/screenshots/songs-old-radio.png) |

Mini mode, in Cherry Blossom and Midnight:

![Mini mode, Cherry Blossom](docs/screenshots/mini-cherry-blossom.png)

![Mini mode, Midnight](docs/screenshots/mini-midnight.png)

*Screenshots show a made-up demo library.*

## Features

- **Library:** scans your music folders and shows albums with cover art, plus a Songs list from A to Z. Chinese titles, artists and albums are sorted by pinyin, among the others (林 with L). Albums are sorted by artist, title, year or last added. Songs with a guest ("feat.", or "A, B" where A is known) stay in their artist's album. Search filters as you type.
- **Albums and artists of the song playing:** click its name or cover to open its album, or an artist's name to see all their songs. A song by "A, B" or "A vs. B" is listed under both.
- **History:** what you played on each day, most recent first, and how often. While you play songs from there, the list stands still. It keeps the last 2,000 lines (one per song and day).
- **Playlists:** create, rename, reorder by dragging, import `.m3u` / `.m3u8` files (several at once) and export them. Each playlist has its own view, chosen in the playlist drop-down: in your order, by title, artist, album or last added first, with or without album headings. Your own order stays as it is unless you choose "Keep as my order".
- **Sound quality:** a badge after a song's title says how good the file is, in every list. **Hi-Res** is lossless and finer than a CD (more than 16 bits or 48 kHz), **SQ** is lossless (FLAC, ALAC, WAV, AIFF), **HQ** is compressed at a high bit rate (MP3 from about 220 kbps, AAC and OGG from about 170, Opus from about 130). Others have none. Point at the badge of the song playing for the details.
- **Skins:** Chrome, Evergreen and Cherry Blossom for light mode; Midnight, Obsidian and Old Radio for dark mode. Pick one, or one of each to change with the system. Click the T-shirt.
- **Now Playing:** large cover and synced `.lrc` lyrics with a karaoke-style highlight. Bilingual lyrics show the translation under each line. Click a line to seek.
- **Playback:** MP3, FLAC, WAV and OGG built in; M4A/AAC, ALAC and WMA through Windows. Gapless playback, CUE sheets, and one button that cycles sequential, repeat all, repeat one and shuffle.
- **Same loudness for every song:** WinPlayer measures how loud each song really is (EBU R128, in the background) and turns quiet ones up and loud ones down, so you need not reach for the volume between them. The music itself is not squeezed: each song gets one steady gain, never so much that it clips. An album played in order gets one gain for all its songs, so nothing changes where one runs into the next. A song that was not measured yet starts a little quieter and glides to its level within seconds. Options → "Same loudness for every song" turns it off, and every sample is played as it is in the file.
- **Chinese, Japanese and Korean:** file names, tags and lyrics display correctly, including old GBK, Big5 and Shift-JIS encoded tags and files. The interface is in English or Simplified Chinese.
- **Sleep timer:** in the gear menu. It pauses the music after 15, 30, 60 or 90 minutes or at a time you pick, or stops it at the end of the song.
- **Keys:** Space plays and pauses, Left / Right jump 5 seconds, Ctrl+Left / Ctrl+Right go to the previous / next song (⌘ on a Mac), Up / Down change the volume, Ctrl+F searches, Ctrl+L (or the cross hairs at the bottom) shows the song playing now in its list. The keyboard's own media keys work from any application. On Windows, Options → "Alt+J/K/L in any app" (off by default) adds previous, play / pause and next under your typing hand; if another program has one of those keys, they become Ctrl+Alt+J/K/L.
- **Windows integration:** media keys and the Windows media flyout, tray icon, single instance (opening a file plays it in the running window), and drag and drop from Explorer.
- **Tray:** with Options → "Notify on track change" (off by default), a quiet notification names each song as it starts while the window is hidden or minimised. Scrolling the mouse wheel over the tray icon changes the volume, and a middle click on it plays and pauses.
- **Closing:** the first time you close the window (× or Alt+F4), WinPlayer asks whether to keep playing in the tray or exit, and remembers the answer. Settings ▾ → Options → "Close button minimises to tray" changes it later. On a Linux desktop without a tray, "keep playing" minimises the window instead.
- **Only in the tray:** with Options → "Show only in the tray" (off by default), the window and the mini strip have no taskbar button. The minimise button then hides the window in the tray, and a click on the tray icon brings it back. If the tray goes away, the taskbar button comes back until it returns. On a Mac the option is called "Show only in the menu bar" and takes WinPlayer out of the Dock.
- **Jumping bars:** a small spectrum in the clock display moves with the music, as on an old MP3 player, in the window and in mini mode. Options → "Jumping bars", or a right click on them, turns them off. They start off if your system asks for less motion.
- **Mini mode:** a small strip with cover, title and play controls that stays on top.
- **Choosing a song in mini mode:** the list button beside Next drops down the whole play queue, in the order it plays, with the current song marked (all your songs, if nothing is queued). Click one to play it; the wheel, the arrow keys and typing the start of a title work too.
- **Always on top:** the pin in the title bar, or Options → "Always on top". Pinned windows and the strip make way for full-screen games and videos and come back afterwards. "Stay over borderless full screen" keeps them above full-screen *windows* (not above exclusive full-screen games).
- **Hide at the screen edge:** with Options → "Hide at the screen edge" (off by default), drag the window or the strip against the top, left or right edge of the screen. It slides away when the pointer leaves it, at once when you click elsewhere, and comes back the moment you touch the edge. Drag it away from the edge to stop that. It never hides at an edge with a taskbar, panel or menu bar, nor between two monitors, and never comes out over a full-screen game or video.
- **Resume:** reopens with your library, queue and position where you left off.
- **Updates in one click:** when a newer version is out, a banner in the window offers "Update". It downloads the new version, checks it, puts it in place of the old one and restarts with the same song at the same position. If the new version does not start, the old one comes back. On a Mac, and where WinPlayer may not replace its own file, the banner has "Download" instead.
- **Offline:** WinPlayer makes one kind of network request: when it starts, and once a day while it stays open, it asks the download site whether a newer version exists, sending nothing but its own version, and shows a banner in the window if so. Only a click on "Update" there downloads anything. Settings ▾ → "Check for updates" asks at once and says what it found. Options → "Check for updates automatically" turns the automatic check off, and an app you build yourself has no update check unless you give it an address (`WP_UPDATE_URL`, see [docs/TODO.md](docs/TODO.md)).

## Download

Get `WinPlayer.exe` from the newest release on the [Releases page](../../releases) (the one marked "Latest"). It is a single file with nothing to install. Releases tagged `build-1` to `build-7` are the old C++ version, which is no longer developed; playlists, history and settings carry over from it.

Windows may show a "Windows protected your PC" warning because the file is not signed; choose **More info**, then **Run anyway**.

### Linux (preview)

The same releases carry `WinPlayer-linux-x86_64.tar.gz`, for 64-bit Ubuntu 22.04 or newer and similar systems. Unpack it, then run `./winplayer`, or `./install.sh` to add it to your menu (no root needed; `./uninstall.sh` removes it, `./uninstall.sh --data` with its settings and playlists). There is also an AppImage: make it executable and run it.

It looks and works like the Windows version. `.wma`, `.opus` and `.ac3` files do not play there, and a plain GNOME desktop needs the AppIndicator extension for the tray icon (without it, closing the window can minimise it and keep playing).

A tray icon on Linux is one icon and cannot hold play buttons. GNOME and KDE have their own for every player, beside the clock or calendar and on the lock screen, and WinPlayer works with them (through MPRIS): song, cover, Previous, Play / Pause and Next.

It has been tested on a virtual display, not yet on real desktops.

![WinPlayer on Linux](docs/screenshots/linux.png)

### macOS (preview)

`WinPlayer-macos.zip`, for macOS 11 or newer on Apple silicon and Intel. Unpack it and drag WinPlayer into Applications. It is not signed with a paid Apple certificate, so macOS refuses to open it the first time: open **System Settings > Privacy & Security** and click **Open Anyway**.

Closing the window can leave the music playing; the Dock icon or the note in the menu bar brings it back. `.wma`, `.opus` and `.ac3` files do not play.

The menu bar also shows the song's title and Previous, Play / Pause and Next, one click each. Options → "Song title in the menu bar" and "Play buttons in the menu bar" turn them off, which helps on a Mac with a notch: macOS hides what does not fit there.

It has been started and tested on GitHub's Mac machines, not yet by a person on their own Mac.

### Uninstall

Settings ▾ → Options → **Uninstall WinPlayer…** deletes WinPlayer's settings, playlists, play history and library list, and the program too if you leave that box ticked (it goes to the Recycle Bin or Trash; what `install.sh` installed is removed). It shows the folder first and asks. Your music files are never touched, and neither are other files in that folder (also playlist files you put there yourself) or playlists you exported elsewhere. Where WinPlayer cannot remove the program itself, it opens the folder so you can delete the file.

By hand: delete the program and the folder `%APPDATA%\WinPlayer` (Windows), `~/.config/winplayer` (Linux; `./uninstall.sh --data` does both) or `~/Library/Application Support/WinPlayer` (macOS).

## Build from source

WinPlayer is written in Rust, in `crates/`. The Windows exe is cross-compiled on Linux with MinGW-w64:

```bash
sudo apt install gcc-mingw-w64-x86-64 && rustup target add x86_64-pc-windows-gnu
scripts/build-win.sh        # creates target/x86_64-pc-windows-gnu/release/WinPlayer.exe
scripts/build-linux.sh      # the Linux package (needs libasound2-dev)
scripts/build-macos.sh      # the Mac app (on a Mac)
scripts/test.sh             # format check, lints and unit tests
scripts/e2e-wine.sh         # launches the real exe under Wine and checks the saved data
scripts/e2e-linux.sh        # the same end-to-end check for the Linux program
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the layout, [docs/design](docs/design) for the design, and [docs/TODO.md](docs/TODO.md) for planned work. The old C++ version was removed; it is in the git history up to commit `5e3db6a`.

## Third-party code

WinPlayer uses [Symphonia](https://github.com/pdeljanov/Symphonia) (decoding), [Rubato](https://github.com/HEnquist/rubato) (resampling) and [Lofty](https://github.com/Serial-ATA/lofty-rs) (tags); on Linux and macOS also [cpal](https://github.com/RustAudio/cpal) (sound) and [winit](https://github.com/rust-windowing/winit) (windows). The full list with reasons is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
