# WinPlayer: light & dark (Silver + Midnight fusion)

This is one 340×640 layout in the shape of the 2010 QQ Music window. Light mode comes from Silver and dark mode from Midnight.
`theme.js` is the only colour source: every role is `[light, dark]`, and the mock and `tokens.json` are both built from it.
Both themes share the layout, metrics, radii, fonts, icon shapes and states; only the values change. Top to bottom: title bar 28 · header 104 · play bar 62 · tabs 24 · list toolbar 28 · list 368 · bottom strip 24. (An update banner, 24, can sit under the title bar: see below.)
Every edge sits on x=8 and x=330. That now includes the lyric line, which has a frame at rest.

## Taken from Midnight
- **7-segment LCD** with elapsed time · `NEXT <song> ▾` · `/ 3:47`. It is the only place time appears and the only way into Up next (click NEXT; the right-click menu only offers Play next).
  The total is plain 11px tabular text in the same m:ss format as the list durations. Only the elapsed time uses 7-segment digits.
- **Slim karaoke lyric line** under the cover and info (current line + translation), drawn as a faint inset display with a 2px accent bar on the left. Click it, the cover, or Lyrics to open full lyrics.
- **Compact caption group** hanging from the top edge: pin (added later, see below) | skin | settings ▾ | mini | minimise | close. There is no maximise.
- **Blue gel Play button** in both themes. Prev and Next stay neutral, so the main action is always the one coloured button.
- Seek knob with a blue centre dot, the "Click a line to jump there" hint, and "▶ 0:55" on a hovered lyric line.

## Taken from Silver
- **Labelled Shuffle / Repeat** toggles. Checked = pressed, with accent text. Repeat one adds an accent "1" badge.
- **Row 1 = seek, row 2 = transport | Shuffle Repeat … volume.** With the time labels gone, the seek bar gets the whole width. (Until 2.1.25 the volume was beside it, and a Lyrics toggle in its place below.)
- **List rows**: 32px one-line album header (22px cover, **title** artist · year) and 22px rows. The cover centre lines up with the track numbers, and titles line up at x=38. This shows 4 album groups and 13 rows.
- **Albums as a list with 36px covers**: 9 albums with full names; hovering shows a play button.
- **Lyrics view** replaces the tabs and list with "Back to <tab>" | Lyrics. Lines are centred and the current line is boxed. While it is open, the lyric line reads "Playing from Chill 放松 · 2 of 13".
- **Bottom strip**: Add music folder… on the left, the count on the right (or `<file>.lrc · synced` in the Lyrics view), and a size grip.
- **Mini mode**: Silver's LCD panel with a 3px progress line, the same 7-segment elapsed time as the main LCD, and Silver's two caption glyphs.

## Update banner (only when a newer version is known)
- A 24px info bar directly under the title bar, above the header: info icon · "Version 2.1.0 is available" (有新版本 2.1.0) · a link-style **Update** (更新), or **Download** (下载) where the program cannot replace itself · × on the right gutter.
  It is the classic 2010 info bar: pale cream #fffce6→#f7ecba with a #c3b26a line above and below in light, a muted amber-brown #4b4429→#3b351e in dark, so it reads as a notice and not as part of the navy header. Tokens: `gradients.notice`, `colors.notice*`, `metrics.updateBanner`.
- While it shows, the header, play bar, tabs and toolbar sit 24px lower and the list (or the Lyrics view) is 24px shorter. The window keeps its size and its 340×480 minimum; the bottom strip and its status text do not change.
- Update turns the bar into its own progress: "Downloading… 60%" (正在下载… 60%) with only the ×, which cancels, then "Restarting…" (正在重启…) with nothing to click. If it does not work, one plain line says why ("The download did not finish") and Download is there instead. Each line has to fit beside Download at 340. For half a second after such a change the bar takes no click, so a double click does not hit what came after the first one.
- Download opens the release's https page (it is absent when the version file names none). × hides that version for good and the layout goes back. The text's tooltip is the release's one-line note. The text ellipsizes first; the link and × keep their place on the right at any width.
- It is not a Tab stop and a click on it leaves the list's keyboard focus alone. Mini mode has no banner. A build without an update address never shows it, and then nothing of it is laid out or drawn.

## Pin, click-away and the × question (added after the mockups)
- **Pin** (always on top): a 26px button at the left end of the caption group, so every button of the mockup keeps its place. Off: a charcoal (white in dark) pushpin lying at 45°. On: the segment looks pressed, as the gear does while its menu is open, and the pin stands upright in the blue of the other two-colour glyphs. Tooltip "Always on top: off (click: on)" / "总在最前：关（点击：开）".
- The mini strip has no room for a pin; its right-click menu has the same Options. **"Always on top" in Options is the switch of the window the menu belongs to.** The strip was always on top before there was a pin, and stays so by default. The main window's pin holds for the strip as well; taking the pin out leaves the strip as it was. Switching it off in the strip's menu lets both go.
- **Full screen**: an on-top window goes under an exclusive full-screen game on any monitor, and under a borderless full-screen window (a borderless game, a video, a browser after F11) on its own monitor (or stretched across several, its own among them), and returns when that window is left. With "Stay over borderless full screen" it goes under exclusive ones only. No tray notification appears over an exclusive game.
  A window up to 2 px short of the monitor counts as full screen, and so does a maximised one that covers a taskbar. A window that comes to the front is looked at again for 40 seconds: games often fill the screen only once they have loaded.
  Windows' "full-screen optimizations" run many games that ask for exclusive mode as a borderless window. Windows then reports them as borderless, and WinPlayer cannot tell: with that option on, the window stays above such a game.
- **Mini mode when I click away** was here once and is gone: hiding at the screen edge does the same job without turning one window into another.
- **The × question**: a 262px popup in the name prompt's style under the caption group: band "Close WinPlayer", "Keep playing in the tray, or exit?", a ticked "Remember my choice", **Keep in tray** (default button) and **Exit**. Tab, ←/→, Space and Enter work; Esc or a click elsewhere leaves the window open. The strip's × asks the same. Alt+F4, the taskbar's Close and `taskkill` never ask: without a choice they exit, as before. Without a tray icon × exits.
- **Options** has three groups now (window; closing, notifications, start; import), then Language: 284px wide, 329px high with the update item, "Hide at the screen edge" and "Jumping bars", inside the smallest window's 480px.

## Hiding at the screen edge (added later)
- Options → **Hide at the screen edge** (贴边自动隐藏), off by default. It holds for the window and the strip.
- Pushed against the top, left or right edge (within 8 DIPs), the window sits flush there. 0.4 s after the pointer left (at once after a click elsewhere: another application, the desktop, the taskbar, and also the application that was in front all along while the pointer only visited the window; after a click the slide does not start gently) it slides out and leaves a **strip of 4 DIPs**, which is simply what is there of the window: nothing is drawn for it. On Windows and macOS that is its far edge, on Linux the edge it stands on (it is uncovered like a blind instead of moving).
- The slide takes 0.1 s. Coming it is fast at first: the first step shows two fifths of the window and comes with the first mouse event. Going it starts and ends gently. With less motion asked for it jumps.
- In a corner the edge it was pushed over further counts, else the top one. At the side it never goes higher than a bar at the top, and keeps 48 DIPs above the bottom.
- At the top edge the window's upper border does not resize it: a pointer thrown against the edge of the screen is on the title bar and its buttons at once, down to the outermost pixel.

## Jumping bars (added later: option A of four)
Drawn in the mockup: `mock.html?bars=A&theme=dark&step=52`. Tokens: `colors.barsOn`, `barsOff`, `barsCap`, `layout … lcd.bars`.
- **In the LCD**, between NEXT and the total: 11 bars of 7 blocks (43 × 20), each 3 wide with a gap of 1, blocks 2 high with a gap of 1. The lit blocks and the lighter (in light: darker) cap are the LCD's own colours; unlit blocks are always there, faint like the ghost segments.
- Their place is kept while the option is on: paused, stopped and with no song it shows unlit blocks. It does not move from song to song either, because a total up to 9:59 takes the room of "/ 0:00". At 340 NEXT's title has about 52px left and ellipsizes; Up next and its tooltip show it in full.
- A song of an hour or more has longer times on both sides. In a narrow window bars are then left out (at 340 seven stay, five at least), so that NEXT's title keeps about 36px. The number holds for all of the song.
- A wider window gives them a quarter of what it adds, up to 20 bars; NEXT gets the rest.
- **In the mini strip** they stand in the artist's place while the song plays: 14 bars of 4 blocks (55 × 12), on the line the digits stand on. When the song is paused and they have fallen, the artist returns. Meanwhile the tooltip over the strip's LCD reads "title – artist"; the strip can still be dragged there. Beside a time of ten hours or more there are 12 or 13 bars, so the gap of 6 before the digits stays.
- **Whole device pixels**: the pitch (4 and 3) is rounded, halves up, the gap is at least 1px and the bar or block gets the rest. At 125 % and 150 % six rows fit instead of seven.
- A block goes out only when the level is a fifth of a block below its edge. Without that a level that trembles at the edge makes single blocks flicker, most of all in dense music.
- They follow the music, not the volume: muted, they still move. After pause or stop the bars fall, the caps after them.
- Options → **Jumping bars** (跳动频谱); a right click on the bars offers **Hide the bars** (隐藏跳动频谱). Off gives back the LCD and the strip as they were, to the pixel. With High Contrast the unlit blocks are left out, as the ghost segments are.

## Song list of the mini strip (added later)
- A **list button** beside Next, 34 × 34 as Play (playlist icon and ▾, the look of Shuffle / Repeat, pressed while the list is open), tooltip "Choose a song" / "选择歌曲". A ▾ at the end of the title was tried first and was too small to hit. The strip is 40px wider for it (400; the mockup shows 360). The Down key opens the list as well, and the button is a Tab stop.
- The list hangs flush under the strip and is as wide (400): up to 9 rows of 22px, 204 high. It goes above when it does not fit below and there is more room above, with fewer rows where neither side has room for 9, and stays on the strip's screen.
- A row is one of the main list: place in the list (from 1), title, artist (96px; without an artist the title takes it), length. The current song has the speaker, the accent colour and the bold title, and is in the middle when the list opens. Pointer and keys share one cursor, the hover wash with ▶.
- **What is in it**: the whole queue in play order. In Shuffle that is the order of this round: what was played, the current song, what will come. "Play next" songs follow the current one. With an empty queue: all songs, as the Songs tab sorts them, without its search. With no songs: "No music yet".
- A click or Enter plays the song and **closes the list**, as Up next does; a drop-down that stays would cover what is under the strip. The queue stays as it is.
- It scrolls by whole rows. A letter goes to the next title that starts with it, several typed quickly to a title that starts with all of them. Chinese and Japanese titles cannot be reached by typing. Space is Play / Pause, except within a title being typed.
- While songs change under it the rows in view stay where they are; if the current song was in view, the next one is brought into view.

## How the themes map (same role, two values)
| role | light (Silver) | dark (Midnight) |
|---|---|---|
| title bar + header (one skin) | blue-silver #f2f6fb→#cbd6e5 | navy #343a56→#171c31 |
| play bar | neutral brushed metal #e4e6e9→#c0c5cb | charcoal gloss |
| LCD | pale green-grey, dark digits, faint ghost segments | black-blue, cyan digits, faint ghost segments |
| list / alt row | #fff / #f1f3f6 | #151b23 / #1a2029 |
| playing · sung · checked text | blue #1a5fc2 · #1763cf | cyan #5fd6ff · #4fd3ff |
| selection | blue bar #5f9de2→#2d6cc6 | blue bar #4f9ae4→#2b6cbe |
| hover row | pale wash #f4f8fe→#e9f1fc, border #cfe0f4 | #26364a→#1f2c3d |

Both themes now have the same two bands. The header is tinted (blue-silver in light, navy in dark) and the play bar is neutral metal (grey in light, charcoal in dark).
The text drop flips: a white emboss in light, a black etch in dark. Colour icons (folder, note, disc, T-shirt) stay the same in both themes, as in a 2010 icon set.
Contrast was checked: body and meta text are at least 4.2:1 in both themes. Only the deliberately faded lyric lines go below 4:1.

## Switching
- **Skin button (换肤)**: a T-shirt is left of the gear (the pin, added later, is left of it). QQ Music 2010 and 千千静听 had a skin button in the same place.
  It is a plain shirt in the skin's own colour, and opens the list of skins (in mini mode too; the settings menu has the same list under "Skin").
- **The skins** (`tokens.json`, `skins`): for light mode Chrome (`light`), Evergreen (`forest`) and Cherry Blossom (`sakura`); for dark mode Midnight (`dark`), Obsidian (`black`) and Old Radio (`walnut`).
  A skin is the light or the dark column below with its blues recoloured by a rule for the frame, the accent and the display (`crates/wp-ui/src/recolor.rs`), and a few values of its own. What it draws besides (hills, petals, stars, wood, slider knobs, its logo) is in `skin_art.rs`.
  Chrome and Midnight are the two columns with the blue tint taken out of the frame, so the tinted values below are not what is on screen.
  Old Radio has nothing digital: the clock is printed on a lit dial, a needle meter stands in place of the bars, the seek bar is a tuning scale.
- **Follow Windows** (the default) is the first row. Ticked, the list has two ticks: one skin for light mode and one for dark mode. Not ticked, one skin stays whatever Windows does.
- Follow Windows reads `AppsUseLightTheme` (missing = light, e.g. Windows 7) and switches live on `WM_SETTINGCHANGE "ImmersiveColorSet"`.
- A switch swaps the brush table and repaints. Nothing moves.

## Review changes applied
1. Mini glyphs are now two different icons from Silver. To go mini: a window with a small solid blue window at its bottom-right. To go back to full (in mini mode): a window with a blue title bar and an arrow pointing out.
2. Skin button added to the caption group, and Theme moved to the top of the settings menu. Deviation: the button flips Light ↔ Dark instead of cycling Light → Dark → Follow Windows.
   From Follow Windows (now Light), a cycle would go to Light, and nothing on screen would change; the button would look broken. Flipping always changes what you see. Follow Windows is one click away in the menu.
3. Repeat one has an 8×9 accent badge with a bold white "1" on the icon's bottom-right, ringed in the pressed-button colour. It reads at 1× in both themes. The icon box overhangs 2px into the gap, so the label does not move.
4. The LCD total is plain 11px tabular text ("/ 3:47"), so the 4 can no longer read as H. Dark ghost segments were lowered from #0e2a40 to #0b1f2f, about the light theme's contrast.
   The seek-hover tooltip is required (parts: "Seek, hover").
5. The light title bar and header are tinted blue-silver, and the play bar stays neutral, so the top of the window shows two bands as in dark.
6. In the empty state, Play is disabled and neutral like Prev and Next. The "Add more later from Settings…" line is gone.
7. The lyric line has a permanent faint inset frame (LCD family) with a 2px accent bar, and hover brightens it.
   To keep the frame on the x=8/330 gutter, the text now starts at x=18 instead of x=8. The bar turns grey for "Playing from…" and "No lyrics", which are status text.
8. Light hover is a pale wash with a subtler border, so the selection is the only strong blue row.
9. The playlist picker and its drop-down use an accent note mark (♪) for "playing from here". The playing row in the list keeps the speaker, the usual 2010 convention, because it is far from the volume control and sits in a list column.
10. Lyrics "Back to <tab>" names the tab it came from and returns there. The no-lyrics screen shows "Back to Albums".
11. History: the clock times are grey (`playedAt`), and each day header has a right-aligned "played at" label over the column. The playing row says "now". A song played more than once that day says so in small grey type right after its title ("3 plays"); a long title is cut to leave it its room. While songs play *from* the history, its rows stand still and the marker goes down the list; what was played meanwhile appears once something is played from elsewhere (`History::hold`), with its real time. Before that, each song jumped to the top and the marker with it, which looked as if it played at random.
    Deviation: I used a column label instead of prefixing "at" on the first row only, because a prefix on one row breaks the column alignment.
12. The fit rule for the control row is decided (tokens: `playBar.controlRow.fit`). If transport + Shuffle + Repeat + Lyrics do not fit in 322px, Shuffle and Repeat become 28×24 icon-only buttons and the label moves to the tooltip. Lyrics keeps its label. This is drawn in parts.
    Slack at 12px: Open Sans (the stand-in here) gives 0px, the worst case. Segoe UI gives about 9px, estimated from its advance widths, since Segoe UI is not installed here; recheck on Windows.
    Microsoft YaHei UI labels (随机 / 循环 / 歌词) give about 38px. DPI scaling does not change the slack, because the layout is in DIPs.
13. NEXT is a 9px label with 0.2 tracking and the total is shorter, which gives the title about 102px, up from about 79px. A long title is drawn ("Lanterns over th…"), together with the Up next popup that shows it in full. In that popup the title wins and the artist is dropped when it would not fit.
14. Mini mode has a volume control (speaker + 40px slider) under the caption pair, on the transport's centre line. It fills the empty corner with a real control. The 7-segment time uses the same colours as the main LCD.
15. Copy: the no-lyrics screen says "WinPlayer looks for / 纸飞机与灯塔.lrc next to the song." "WinPlayer only reads files on this PC." stays, in the empty state only.

16. Quality badges (2.1.27) follow QQ Music: a 12px outlined tag right after the title, and its colours: Hi-Res gold (colors.hiRes), SQ orange (colors.sq), HQ green (colors.hq), the same in every skin; nothing for ordinary files. The title is cut, never the badge. On the selection and on the mini LCD they take the text's colour.

## Weak spots
- The control row still has 0px slack with Open Sans. The icon-only fallback covers it, but the Segoe UI figure is an estimate until it is measured on Windows.
- Time appears only in the LCD, so the seek-hover tooltip is required, not optional.
- The Repeat-one badge covers the lower-right arrow of the icon. That is deliberate (the badge is the signal), but at 1× the arrow shape is less complete.
- The skin button is the 5th caption button. The group is now 152px wide (x 178–330), leaving 82px between it and the brand.
- Light LCD ghost segments are subtle and may vanish on poor panels. Faded lyric lines are low-contrast on purpose.
- The lyric line (with an arrow at its end) opens the Lyrics view, Back to <tab> and Esc close it.
- Files: `sheet.png` = the brief's 3+3+minis; `sheet-all.png` adds Songs, History, picker, Up next, empty, no-lyrics and a states strip (`*-parts.png`). Not drawn: tooltips over popups, drag-reorder.
