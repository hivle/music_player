WinPlayer for Linux
===================

A small music player with lyrics. 64-bit PC (x86_64).

Install:    ./install.sh      (only for you, into ~/.local; no root needed)
Remove:     ./uninstall.sh    (your settings and playlists stay;
                               ./uninstall.sh --data removes them too)
            or, in the app, Options > "Uninstall WinPlayer..."
Or run ./winplayer from this folder without installing it.

To update, click "Update" when WinPlayer says that there is a newer version.
Or unpack the new version, run its install.sh and restart WinPlayer.

What it needs
-------------
* glibc @GLIBC@ or newer.
* ALSA (libasound.so.2), and the bridge from ALSA to your sound server:
  pipewire-alsa with PipeWire, or libasound2-plugins (alsa-plugins-pulseaudio
  on some systems) with PulseAudio. Most desktops have it already.
* An X11 desktop, or a Wayland desktop with XWayland, and the usual X11
  libraries (libX11, libXcursor, libXi, libxkbcommon-x11).
* A sans-serif font; for Chinese, Japanese or Korean titles also a CJK font,
  such as Noto Sans CJK.

Optional
--------
* A tray that shows AppIndicator / StatusNotifierItem icons (KDE, Xfce,
  Ubuntu; GNOME needs the AppIndicator extension). Without one, closing the
  window can minimise it and keep playing.
* xdg-desktop-portal, for the file dialogs.

Settings, playlists and history are in ~/.config/winplayer.
.wma, .ac3 and .opus files are listed but cannot be played on Linux.
