# To do

Planned work, not started. Newest requests at the bottom.

## Linux version

On hold. Not scheduled; pick up only when asked.

- Replace the Windows-only layers behind the existing crate boundaries:
  audio output (WASAPI -> a cross-platform backend), window and drawing
  (Direct2D/DirectWrite -> a cross-platform 2D renderer), tray, media keys,
  file dialogs.
- `wp-core` and the decoders in `wp-audio` are already portable.
- macOS is a possible third target, best effort (cannot be tested here).

## Update reminder

Tell the user when a newer version is out.

- Requirement: the app must not reveal the author's GitHub account. No
  GitHub URL or user name in the exe, the request, or the UI.
- Needs a neutral place to host a small version file and the download
  (own domain or a neutral host). To be decided before building.
- Check quietly at most once a day, off the UI thread; never block
  start-up; fail silently when offline.
- Show a small, dismissible notice ("Version X is available") with a
  setting to turn the check off. No auto-install.
- This is the app's only network use; keep it that way and say so in the
  README.
- The README may keep its GitHub links and info as they are (it lives on
  the GitHub repo anyway); only the app itself must stay neutral.

## Scroll on the tray icon

Requested as "scroll to tray". Assumed meaning: scrolling the mouse wheel
over the tray icon changes the volume. To confirm before building.
