WinPlayer for macOS
===================

A small music player with lyrics. macOS @MINIMUM@ or newer, Apple silicon and
Intel.

Install:    drag WinPlayer.app into your Applications folder.

The first start
---------------
The app is not signed with an Apple developer certificate, so macOS refuses
to open it once:

1. Double-click WinPlayer. macOS says it cannot check the app. Click Done
   (not Move to Trash).
2. Open System Settings > Privacy & Security, scroll down to the message
   about WinPlayer and click Open Anyway. Confirm with your password.

On macOS 14 and older a shorter way works too: hold Control, click
WinPlayer.app, choose Open, then Open again.

From then on it starts normally. The steps are needed again after an update.

If macOS says the app is damaged, it means the same thing. In Terminal:
    xattr -dr com.apple.quarantine /Applications/WinPlayer.app

Good to know
------------
* Closing the window can leave WinPlayer playing in the menu bar (the note
  at the top right). Its menu and the Dock icon bring the window back.
* The media keys and Control Center control it.
* Cmd takes the place of Ctrl: Cmd+F searches, Cmd+A selects everything.
* macOS asks for permission when your music is in the Music, Desktop,
  Documents or Downloads folder or on another disk.

Settings, playlists and history are in
~/Library/Application Support/WinPlayer. To remove WinPlayer, choose Options >
"Uninstall WinPlayer..." in its settings menu: it deletes them, moves the app
to the Trash and never touches your music. By hand: delete the app and that
folder.
.wma, .ac3 and .opus files are listed but cannot be played on a Mac.
