# Music Player

Two desktop music players live in this repo:

- **WinPlayer** (`winplayer/`): a small, native Windows 10/11 player with a dark, matte 2010-style look, an album-art library, synced lyrics and a mini mode.
- **Classic player** (`src/`): the original cross-platform player with a Windows XP style, built on Dear ImGui.

## WinPlayer

![Albums](docs/screenshots/albums.png)

| Album page | Songs grouped by album |
|---|---|
| ![Album page](docs/screenshots/album-page.png) | ![Songs](docs/screenshots/songs.png) |

| Now Playing with synced lyrics | Mini mode |
|---|---|
| ![Now Playing](docs/screenshots/now-playing.png) | ![Mini mode](docs/screenshots/mini-mode.png) |

*Screenshots were taken with a generated test library, running under Wine.*

### Features

- **Library:** scans your music folders and shows albums with cover art, plus a Songs list grouped by album. Search filters as you type.
- **Playlists:** create, rename, reorder by dragging, and import or export `.m3u` / `.m3u8`.
- **Now Playing:** large cover and synced `.lrc` lyrics with a karaoke-style highlight. Bilingual lyrics show the translation under each line. Click a line to seek.
- **Playback:** MP3, FLAC, WAV and OGG built in; M4A/AAC, ALAC and WMA through Windows. Gapless playback, CUE sheets, and one button that cycles sequential, repeat all, repeat one and shuffle.
- **Chinese, Japanese and Korean:** file names, tags and lyrics display correctly, including old GBK, Big5 and Shift-JIS encoded tags and files. The interface is in English or Simplified Chinese.
- **Windows integration:** media keys and the Windows media flyout, tray icon, single instance (opening a file plays it in the running window), and drag and drop from Explorer.
- **Mini mode:** a small strip with cover, title and play controls that can stay on top.
- **Resume:** reopens with your library, queue and position where you left off.

### Download

Get `WinPlayer.exe` from the [Releases page](../../releases). It is a single file with nothing to install. Windows may show a "Windows protected your PC" warning because the file is not signed; choose **More info**, then **Run anyway**.

### Build from source

Cross-compile on Linux with MinGW-w64:

```bash
sudo apt install g++-mingw-w64-x86-64-posix cmake curl
winplayer/scripts/build-mingw.sh        # creates winplayer/build-win/WinPlayer.exe
```

Run the unit tests for the portable core on Linux:

```bash
sudo apt install g++ cmake libtag1-dev pkg-config
winplayer/scripts/test-linux.sh
```

The design and code layout are described in [winplayer/DESIGN.md](winplayer/DESIGN.md).

## Classic player

![Classic player](docs/screenshots/classic-player.png)

A simple folder-based player for Windows, Linux and macOS. It plays MP3, FLAC and WAV, reads tags and cover art, loads `.m3u` playlists, and supports drag-to-reorder and saving the queue as a playlist.

Build on Linux:

```bash
sudo apt install build-essential cmake libglfw3-dev libtag1-dev
cmake -S . -B build && cmake --build build -j
./build/music_player
```

Build on Windows with [vcpkg](https://github.com/microsoft/vcpkg):

```bash
vcpkg install glfw3 taglib
cmake -S . -B build -DCMAKE_TOOLCHAIN_FILE=<vcpkg>/scripts/buildsystems/vcpkg.cmake
cmake --build build --config Release
```

## Third-party code

WinPlayer uses [miniaudio](https://miniaud.io), [stb_vorbis](https://github.com/nothings/stb) and [TagLib](https://taglib.org). The classic player also uses [Dear ImGui](https://github.com/ocornut/imgui), [GLFW](https://www.glfw.org) and [stb_image](https://github.com/nothings/stb).
