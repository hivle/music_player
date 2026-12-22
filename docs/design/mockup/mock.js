/* WinPlayer fusion mock.
   ?screen=playlist|albums|songs|history|lyrics|menu|picker|upnext|empty|nolyrics|parts|mini  &theme=light|dark
   &bars=A|B|C|D draws the jumping bars in one of the proposed places, &lyrics=0 a song without a .lrc file, &step=n a moment of the loop (bars.js).
   One layout; theme.js supplies every colour. Icons are inline SVG from simple shapes, coloured from the same roles. */
(function () {
  const WP = window.WP, FT = window.FT;
  const q = new URLSearchParams(location.search);
  const screen = (q.get('screen') || 'playlist').toLowerCase();
  const theme = (q.get('theme') || 'light').toLowerCase() === 'dark' ? 'dark' : 'light';
  const T = theme === 'dark' ? 1 : 0;
  const c = k => FT.C[k][T];
  const np = WP.nowPlaying;
  const esc = s => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;');

  /* the jumping bars: where, and at which moment (one step = 30 ms) */
  const BAR = (q.get('bars') || '').toUpperCase(), STEP0 = +(q.get('step') || 0), LRC = q.get('lyrics') !== '0';
  const lcdBars = o => Object.assign({ on: c('barsOn'), off: c('barsOff'), cap: c('barsCap') }, o);
  /* D is C in the classic lamp colours */
  const bandBars = o => BAR !== 'D' ? lcdBars(o) : Object.assign({ on: c('barsLow'), off: c('barsGlass'), grade: [[.5, c('barsMid')], [.8, c('barsHigh')]] }, o);

  /* theme → CSS custom properties */
  const rs = document.documentElement.style;
  for (const k in FT.C) rs.setProperty('--' + k, FT.C[k][T]);
  for (const k in FT.G) rs.setProperty('--g-' + k, FT.css(FT.G[k][T]));
  document.documentElement.dataset.theme = theme;

  let defs = '';
  for (const k in FT.ICON) { const [a, b] = FT.ICON[k][T];
    defs += `<linearGradient id="${k}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${a}"/><stop offset="1" stop-color="${b}"/></linearGradient>`; }
  for (const k in FT.ICON_SPLIT) { const [a, b] = FT.ICON_SPLIT[k];
    defs += `<linearGradient id="${k}" x1="0" y1="0" x2="1" y2="0"><stop offset=".5" stop-color="${a}"/><stop offset=".5" stop-color="${b}"/></linearGradient>`; }
  defs = `<svg width="0" height="0" style="position:absolute"><defs>${defs}</defs></svg>`;

  const svg = (w, h, body, vb) => `<svg width="${w}" height="${h}" viewBox="${vb || `0 0 ${w} ${h}`}">${body}</svg>`;
  const steelStroke = T ? '#1a2028' : '#3c444c';
  const blueStroke = T ? '#0a3767' : '#1b4f9c';
  const lyricsBody = (s, a) => `<path d="M2.5 1.5 H10.5 L13.5 4.5 V14.5 H2.5 Z" fill="url(#gPaper)" stroke="${s}" stroke-linejoin="round"/>
      <path d="M10.5 1.5 V4.5 H13.5" fill="#fff" stroke="${s}" stroke-linejoin="round"/>
      <rect x="4.5" y="6" width="7" height="1.5" fill="${a}"/><rect x="4.5" y="9" width="4" height="1.5" fill="${a}"/><rect x="8.5" y="9" width="3" height="1.5" fill="#8a939d"/><rect x="4.5" y="12" width="7" height="1.5" fill="#8a939d"/>`;
  const folderAddBody = `<path d="M1.5 3.5 H6 L7.5 5 H14.5 V13.5 H1.5 Z" fill="url(#gFolder)" stroke="#8d6410" stroke-linejoin="round"/>
      <path d="M2.5 6.5 H13.5" stroke="#fff" opacity=".7"/>
      <path d="M11.2 9.2 H13.2 V11.2 H15.2 V13.2 H13.2 V15.2 H11.2 V13.2 H9.2 V11.2 H11.2 Z" fill="url(#gGreen)" stroke="#2c7a14" stroke-width=".8" stroke-linejoin="round"/>`;
  const I = {
    logo: () => svg(18, 18, `<rect x=".5" y=".5" width="17" height="17" rx="3.5" fill="url(#gBlue)" stroke="${blueStroke}"/>
      <rect x="1.5" y="1.5" width="15" height="7" rx="2.5" fill="#fff" opacity=".25"/>
      <g fill="#fff"><ellipse cx="7.2" cy="12.6" rx="2.5" ry="1.9"/><rect x="8.4" y="4.2" width="1.4" height="8.4"/><path d="M8.4 3.9 L13.4 5.3 V8.2 L9.8 7.1 V5.8 Z"/></g>`, '0 0 18 18'),
    gear: () => { let t = ''; for (let i = 0; i < 8; i++) t += `<rect x="-1.6" y="-6.6" width="3.2" height="3.6" rx=".6" transform="rotate(${i * 45})"/>`;
      return svg(14, 14, `<g transform="translate(7 7)" fill="url(#gSteel)" stroke="${steelStroke}" stroke-width=".7">${t}<circle r="4.5"/></g><g transform="translate(7 7)"><circle r="3.9" fill="url(#gSteel)"/><circle r="1.8" fill="${T ? '#2b333e' : '#f1f3f5'}" stroke="${steelStroke}" stroke-width=".7"/></g>`); },
    dd: (col) => svg(7, 4, `<path d="M0 0 H7 L3.5 4 Z" fill="${col || c('capGlyph')}"/>`),
    /* two different caption glyphs (from Silver): go mini = a window with a small solid blue window at its bottom-right;
       back to full = a window with a blue title bar and an arrow pointing out of it (up-right). */
    toMini: () => { const f = `<path d="M0.5 1 H12 V10 H0.5 Z M1.5 3.5 V9 H11 V3.5 Z" fill-rule="evenodd"/>`;
      return svg(14, 14, `<g fill="${c('capGlyphDrop')}" transform="translate(0 1)">${f}</g><g fill="${c('capGlyph')}">${f}</g>
      <rect x="5.5" y="7.5" width="8" height="5" fill="url(#gBlue)" stroke="${blueStroke}"/>`); },
    toFull: () => { const f = `<path d="M1 1 H13 V13 H1 Z M2 4.5 V12 H12 V4.5 Z" fill-rule="evenodd"/><path d="M3.6 10.2 L7.4 6.4 L6 5 H10 V9 L8.6 7.6 L4.8 11.4 Z"/>`;
      return svg(14, 14, `<g fill="${c('capGlyphDrop')}" transform="translate(0 1)">${f}</g><g fill="${c('capGlyph')}">${f}</g>
      <rect x="2" y="2" width="10" height="2.5" fill="url(#gBlue)"/>`); },
    /* 换肤 skin button: a T-shirt, left half light | right half dark */
    skin: () => svg(16, 14, `<path d="M5.4 1 L1 3.3 L2.6 6.9 L4.2 6.1 V13 H11.8 V6.1 L13.4 6.9 L15 3.3 L10.6 1 C9.8 2.6 6.2 2.6 5.4 1 Z" fill="${c('capGlyphDrop')}" transform="translate(0 1)"/>
      <path d="M5.4 1 L1 3.3 L2.6 6.9 L4.2 6.1 V13 H11.8 V6.1 L13.4 6.9 L15 3.3 L10.6 1 C9.8 2.6 6.2 2.6 5.4 1 Z" fill="url(#gSkin)" stroke="${c('skinStroke')}" stroke-width=".9" stroke-linejoin="round"/>`),
    capMin: () => svg(10, 10, `<rect x="1" y="7" width="8" height="2" fill="${c('capGlyphDrop')}"/><rect x="1" y="6" width="8" height="2" fill="${c('capGlyph')}"/>`),
    capClose: () => svg(10, 10, `<path d="M1.6 1.6 L8.4 8.4 M8.4 1.6 L1.6 8.4" stroke="#7a1d10" stroke-width="2.1" opacity=".55" transform="translate(0 1)"/><path d="M1.6 1.6 L8.4 8.4 M8.4 1.6 L1.6 8.4" stroke="#fff" stroke-width="1.9"/>`),
    search: () => svg(14, 14, `<circle cx="5.8" cy="5.8" r="4" fill="none" stroke="${c('text2')}" stroke-width="1.5"/><path d="M9 9 L12.6 12.6" stroke="${c('text2')}" stroke-width="2.2" stroke-linecap="round"/>`),
    playlist: () => svg(14, 14, `<g fill="${T ? '#c9d3dd' : '#4d5660'}"><rect x="1" y="2.5" width="8" height="1.5"/><rect x="1" y="5.6" width="8" height="1.5"/><rect x="1" y="8.7" width="5" height="1.5"/></g>
      <g fill="url(#gBlue)" stroke="${blueStroke}" stroke-width=".6"><ellipse cx="9.6" cy="10.8" rx="2.1" ry="1.6"/><path d="M10.5 10.6 V4.8 L13.2 5.7 V7.5 L11.7 7 V10.6 Z"/></g>`),
    albums: () => svg(14, 14, `<circle cx="7" cy="7" r="6" fill="url(#gDisc)" stroke="${T ? '#3d4853' : '#5b6570'}" stroke-width=".8"/>
      <circle cx="7" cy="7" r="2.7" fill="url(#gBlue)" stroke="${blueStroke}" stroke-width=".6"/><circle cx="7" cy="7" r=".9" fill="#fff"/>`),
    disc: (s) => svg(s, s, `<circle cx="7" cy="7" r="6" fill="url(#gDisc)" stroke="${T ? '#3d4853' : '#8a939d'}" stroke-width=".5"/>
      <circle cx="7" cy="7" r="4" fill="none" stroke="#fff" stroke-width=".4" opacity=".7"/>
      <circle cx="7" cy="7" r="2.2" fill="url(#gSteel)" stroke="${T ? '#3d4853' : '#8a939d'}" stroke-width=".4"/><circle cx="7" cy="7" r=".8" fill="${T ? '#1f2630' : '#fff'}"/>`, '0 0 14 14'),
    songs: () => svg(14, 14, `<g fill="url(#gBlue)" stroke="${blueStroke}" stroke-width=".6" stroke-linejoin="round">
      <path d="M4.9 2.5 L11.8 1.2 V3.9 L4.9 5.2 Z"/><rect x="4.9" y="2.7" width="1.3" height="7.9"/><rect x="10.5" y="1.8" width="1.3" height="7.6"/>
      <ellipse cx="4" cy="10.7" rx="2.3" ry="1.8"/><ellipse cx="9.6" cy="9.5" rx="2.3" ry="1.8"/></g>`),
    history: () => svg(14, 14, `<circle cx="7" cy="7" r="5.6" fill="url(#gPaper)" stroke="${T ? '#2f8be0' : '#2563b8'}" stroke-width="1.4"/>
      <path d="M7 3.9 V7.2 L9.4 8.6" fill="none" stroke="#333b43" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>`),
    shuffle: col => svg(16, 16, `<g fill="none" stroke="${col}" stroke-width="1.6" stroke-linejoin="round"><path d="M1 4.5 H3.6 L9.4 11.5 H12.5"/><path d="M1 11.5 H3.6 L5.4 9.3 M7.6 6.7 L9.4 4.5 H12.5"/></g>
      <g fill="${col}"><path d="M12 1.8 L15.6 4.5 L12 7.2 Z"/><path d="M12 8.8 L15.6 11.5 L12 14.2 Z"/></g>`),
    /* repeat; one = an accent "1" badge (8×9, bold digit) on the bottom-right corner, ringed in the pressed-button colour.
       The svg is 18 wide with -2px right margin, so the label does not move when the state changes. */
    repeat: (col, one) => `<svg width="18" height="16" viewBox="0 0 18 16" style="margin-right:-2px"><g fill="none" stroke="${col}" stroke-width="1.6"><path d="M2 8 V6.8 A2.3 2.3 0 0 1 4.3 4.5 H11"/><path d="M14 8 V9.2 A2.3 2.3 0 0 1 11.7 11.5 H5"/></g>
      <g fill="${col}"><path d="M10.4 1.8 L14 4.5 L10.4 7.2 Z"/><path d="M5.6 8.8 L2 11.5 L5.6 14.2 Z"/></g>${one ? `<rect x="8" y="6" width="10" height="11" rx="2.5" fill="${c('repeatBadgeRing')}"/>
      <rect x="9" y="7" width="8" height="9" rx="1.8" fill="${c('repeatBadge')}"/><path d="M12.2 8.4 H14 V14.9 H12.4 V10.4 L11 11.1 V9.5 Z" fill="#fff"/>` : ''}</svg>`,
    lyrics: (on, size, dim) => { const s = on ? (T ? '#2aa5ea' : '#1b4f9c') : (T ? '#9fb0c0' : '#59626c'), a = dim ? '#8a939d' : (T ? '#2aa5ea' : '#2d6cc6');
      return svg(size || 16, size || 16, lyricsBody(s, a), '0 0 16 16'); },
    speaker: col => svg(16, 16, `<path d="M1.5 6 H4.2 L8 2.8 V13.2 L4.2 10 H1.5 Z" fill="${col}"/>
      <g fill="none" stroke="${col}" stroke-width="1.4" stroke-linecap="round"><path d="M10.2 5.8 A3 3 0 0 1 10.2 10.2"/><path d="M12.2 3.6 A6 6 0 0 1 12.2 12.4"/></g>`),
    speakerMuted: col => svg(16, 16, `<path d="M1.5 6 H4.2 L8 2.8 V13.2 L4.2 10 H1.5 Z" fill="${col}"/>
      <path d="M10 5.6 L14.6 10.4 M14.6 5.6 L10 10.4" stroke="${c('mutedMark')}" stroke-width="1.8" stroke-linecap="round"/>`),
    playingMark: col => svg(12, 12, `<path d="M1 4.2 H3.2 L6.2 1.6 V10.4 L3.2 7.8 H1 Z" fill="${col}"/><g fill="none" stroke="${col}" stroke-width="1.2" stroke-linecap="round"><path d="M8 4.2 A2.4 2.4 0 0 1 8 7.8"/><path d="M9.8 2.4 A5 5 0 0 1 9.8 9.6"/></g>`),
    /* "playing from here" mark for the playlist picker + its drop-down (a note, so it is not mistaken for the volume speaker) */
    noteMark: col => svg(10, 12, `<g fill="${col}"><ellipse cx="3.4" cy="9.5" rx="2.7" ry="2" transform="rotate(-20 3.4 9.5)"/><rect x="4.9" y="1" width="1.4" height="8.6"/><path d="M6.3 1 C6.8 3 9.8 3.4 9.3 6.8 C8.8 5 7.6 4.6 6.3 4.6 Z"/></g>`),
    rowPlay: col => svg(10, 10, `<path d="M2 1 L9 5 L2 9 Z" fill="${col}"/>`),
    folderAdd: (s) => svg(s || 16, s || 16, folderAddBody, '0 0 16 16'),
    folder: () => svg(16, 16, `<path d="M1.5 3.5 H6 L7.5 5 H14.5 V13.5 H1.5 Z" fill="url(#gFolder)" stroke="#8d6410" stroke-linejoin="round"/><path d="M2.5 6.5 H13.5" stroke="#fff" opacity=".7"/>`),
    plus: () => svg(16, 16, `<path d="M6.5 2.5 H9.5 V6.5 H13.5 V9.5 H9.5 V13.5 H6.5 V9.5 H2.5 V6.5 H6.5 Z" fill="url(#gGreen)" stroke="#2c7a14" stroke-linejoin="round"/>`),
    info: () => svg(16, 16, `<circle cx="8" cy="8" r="6.5" fill="url(#gBlue)" stroke="${blueStroke}"/><rect x="7.1" y="6.8" width="1.8" height="5" fill="#fff"/><circle cx="8" cy="4.7" r="1.1" fill="#fff"/>`),
    back: () => svg(14, 14, `<path d="M7.6 1.8 L1.8 7 L7.6 12.2 V9 H12.4 V5 H7.6 Z" fill="url(#gBlue)" stroke="${blueStroke}" stroke-linejoin="round"/>`),
    radio: () => svg(16, 16, `<circle cx="8" cy="8" r="3.4" fill="${c('radioDot')}"/><circle cx="7" cy="7" r="1.1" fill="#fff" opacity=".55"/>`),
    sub: () => svg(4, 7, `<path d="M0 0 L4 3.5 L0 7 Z" fill="${c('menuText')}"/>`),
    x: () => svg(8, 8, `<path d="M1.2 1.2 L6.8 6.8 M6.8 1.2 L1.2 6.8" stroke="${c('btnGlyph')}" stroke-width="1.5" stroke-linecap="round"/>`),
    sbUp: () => svg(7, 4, `<path d="M0 4 H7 L3.5 0 Z" fill="${c('sbArrow')}"/>`),
    sbDown: () => svg(7, 4, `<path d="M0 0 H7 L3.5 4 Z" fill="${c('sbArrow')}"/>`),
    grip: () => svg(12, 12, `<g fill="${T ? '#0a0d11' : '#8b9199'}"><rect x="8" y="2" width="2" height="2"/><rect x="5" y="5" width="2" height="2"/><rect x="8" y="5" width="2" height="2"/><rect x="2" y="8" width="2" height="2"/><rect x="5" y="8" width="2" height="2"/><rect x="8" y="8" width="2" height="2"/></g><g fill="${T ? 'rgba(255,255,255,.18)' : '#fff'}"><rect x="9" y="3" width="1" height="1"/><rect x="6" y="6" width="1" height="1"/><rect x="9" y="6" width="1" height="1"/><rect x="3" y="9" width="1" height="1"/><rect x="6" y="9" width="1" height="1"/><rect x="9" y="9" width="1" height="1"/></g>`),
  };
  /* transport glyphs: engraved (light: dark glyph + white drop below; dark: light glyph + black drop) */
  const glyph = (size, body, gel, off) => {
    const fg = gel ? '#ffffff' : off ? c('transportGlyphOff') : c('transportGlyph'), dr = gel ? 'rgba(0,30,70,.55)' : c('transportGlyphDrop');
    return svg(size, size, `<g fill="${dr}" transform="translate(0 1)">${body}</g><g fill="${fg}">${body}</g>`, '0 0 14 15');
  };
  const G = {
    prev: (s, off) => glyph(s, `<rect x="2" y="2.5" width="2.2" height="9"/><path d="M12 2.5 L5 7 L12 11.5 Z"/>`, false, off),
    next: (s, off) => glyph(s, `<rect x="9.8" y="2.5" width="2.2" height="9"/><path d="M2 2.5 L9 7 L2 11.5 Z"/>`, false, off),
    pause: s => glyph(s, `<rect x="2.8" y="2" width="3.2" height="10" rx=".4"/><rect x="8" y="2" width="3.2" height="10" rx=".4"/>`, true),
    play: (s, off) => glyph(s, `<path d="M3.8 1.8 L12.2 7 L3.8 12.2 Z"/>`, !off, off),
  };

  /* 7-segment digits (from Midnight); '-' lights only g (idle LCD) */
  const SEG = { 0: 'abcdef', 1: 'bc', 2: 'abged', 3: 'abgcd', 4: 'fgbc', 5: 'afgcd', 6: 'afgedc', 7: 'abc', 8: 'abcdefg', 9: 'abcdfg', '-': 'g' };
  const POLY = { a: '1.2,0 8.8,0 6.8,2.4 3.2,2.4', b: '10,1 10,7.8 8.9,8.7 7.6,7.4 7.6,3.4', c: '10,10.2 10,17 7.6,14.6 7.6,10.6 8.9,9.3',
    d: '3.2,15.6 6.8,15.6 8.8,18 1.2,18', e: '0,10.2 1.1,9.3 2.4,10.6 2.4,14.6 0,17', f: '0,1 2.4,3.4 2.4,7.4 1.1,8.7 0,7.8', g: '2.2,9 3.3,7.8 6.7,7.8 7.8,9 6.7,10.2 3.3,10.2' };
  function seg7(str, h, on, off) {
    let x = 2, out = '';
    for (const ch of str) {
      if (ch === ':') { out += `<rect x="${x + .2}" y="4.6" width="2" height="2.2" fill="${on}"/><rect x="${x + .2}" y="11.4" width="2" height="2.2" fill="${on}"/>`; x += 5; continue; }
      for (const k in POLY) out += `<polygon transform="translate(${x} 0)" points="${POLY[k]}" fill="${SEG[ch].includes(k) ? on : off}"/>`;
      x += 12.6;
    }
    const w = x - .6;
    return `<svg width="${(w * h / 18).toFixed(1)}" height="${h}" viewBox="0 0 ${w} 18"><g transform="skewX(-5) translate(1.2 0)">${out}</g></svg>`;
  }
  const pad = t => (t.length < 5 ? '0' + t : t);

  const cover = (a, size, cls) => `<span class="cover ${cls || ''}" style="width:${size}px;height:${size}px"><img src="${WP.coverURL(a)}" alt=""></span>`;
  const round = (size, g, cls, title) => `<span class="round ${cls || ''}" style="width:${size}px;height:${size}px" title="${title}">${g}</span>`;
  const kara = (t, sung) => `<span class="kara">${esc(t)}<span class="s" style="width:${sung * 100}%">${esc(t)}</span></span>`;
  const tip = (x, y, text) => `<div class="tip" style="left:${x}px;top:${y}px">${text}</div>`;
  /* Mock-local extra lyric lines (invented) so the Lyrics view is filled to the bottom. */
  const LYR = WP.lyrics.concat([{ t: '口袋里装着整个夏季', tr: 'My pocket holds the whole summer' }, { t: '纸飞机飞回了屋顶', tr: 'The paper plane flies back to the roof' }]);
  const cur = LYR.find(l => l.current);
  /* Mock-local invented track with a long title, only for the "long NEXT title" state */
  const LONG = { a: WP.albums[1], title: 'Lanterns over the Harbour', time: '5:12' };
  const PL = WP.playlists[0];
  const secs = t => { const [m, s] = t.split(':').map(Number); return m * 60 + s; };
  const fmt = n => Math.floor(n / 60) + ':' + String(n % 60).padStart(2, '0');
  const plTracks = []; WP.songGroups.forEach(a => a.tracks.forEach(t => plTracks.push({ a, t })));
  const plStats = { n: plTracks.length, t: plTracks.reduce((s, x) => s + secs(x.t[1]), 0) };
  const plCount = `${plStats.n} songs · ${fmt(plStats.t)}`;
  const playIdx = plTracks.findIndex(x => x.a === np.album && x.t[0] === np.title);
  const DUR = secs(np.duration), HOVERP = 0.62, HOVERT = fmt(Math.round(DUR * HOVERP));

  /* ───────── chrome ───────── */
  const D = { menuOpen: false, skinTip: false, idle: false, narrow: false, longNext: false, from: 'Playlist', lyOn: false, noLyrics: false, llineHover: false, nextHover: false, nextPressed: false,
    seek: null, muted: false, repeat: 'all', focus: null, statusBtn: null };

  /* skin button: one click flips Light <-> Dark (always a visible change); Follow Windows is chosen in Settings ▾ → Theme */
  const skinTipText = `Skin: ${T ? 'Dark' : 'Light'} (Follow Windows) · click: ${T ? 'Light' : 'Dark'}`;
  function titlebar(S) {
    return `<div class="titlebar">
      <div class="brand drop">${I.logo()}<span>WinPlayer</span></div>
      <div class="caption">
        <span class="skin ${S.skinHover ? 'hover' : ''}" title="${skinTipText}">${I.skin()}</span>
        <span class="set ${S.menuOpen ? 'pressed' : ''}" title="Settings">${I.gear()}${I.dd()}</span>
        <span title="Mini mode">${I.toMini()}</span>
        <span title="Minimise">${I.capMin()}</span>
        <span class="close" title="Close">${I.capClose()}</span>
      </div></div>${S.skinTip ? tip(64, 24, skinTipText) : ''}`;
  }

  function header(S) {
    if (S.idle) {
      return `<div class="header">
        <span class="art"><span class="ph" style="width:64px;height:64px">${I.disc(40)}</span></span>
        <div class="info"><h1 class="ell">Nothing playing</h1><div class="meta ell">Add a music folder to start</div>
          <div class="lcd">${seg7('--:--', 15, c('lcdSegOn'), c('lcdSegOff'))}
            <div class="next"><span class="lab">NEXT</span><b>—</b></div>
            <div class="tot num">/ -:--</div></div></div>
        <div class="lline none idle"></div></div>`;
    }
    const a = np.album, next = S.longNext ? [LONG.title] : a.tracks[np.trackIndex + 1];
    const elapsed = S.seek === 'drag' ? pad(HOVERT) : pad(np.position);
    let line;
    if (S.lyOn) line = `<span class="from ell">Playing from <b>${esc(PL)}</b> · ${playIdx + 1} of ${plStats.n}</span>`;
    else if (S.noLyrics && BAR === 'B') line = BARS.slot('strip', lcdBars({ bw: 6, bg: 2, rows: 6 }));
    else if (S.noLyrics) line = `${I.lyrics(false, 16, true)}<span class="ell">No lyrics (.lrc) next to this file</span>`;
    else line = `<span class="o">${kara(cur.t, cur.sung)}</span><span class="tr">${esc(cur.tr)}</span>${BAR === 'B' ? BARS.slot('end', { bw: 3, bg: 1, n: 10, rows: 6, on: c('barsLineOn'), off: c('barsLineOff'), cap: c('barsLineCap') }) : ''}`;
    const nx = S.nextHover ? 'hover' : S.nextPressed ? 'pressed' : '';
    return `<div class="header">
      <span class="art" title="Show full lyrics">${cover(a, 64)}</span>
      <div class="info">
        <h1 class="ell">${esc(np.title)}</h1>
        <div class="meta ell"><b>${esc(np.artist)}</b> · ${esc(a.title)} · ${a.year}</div>
        <div class="lcd">
          ${seg7(elapsed, 15, c('lcdSegOn'), c('lcdSegOff'))}
          <div class="next ${nx}" title="Up next · ${plStats.n - playIdx - 1} songs"><span class="lab">NEXT</span><b>${esc(next[0])}</b><span class="dd">${I.dd(c('lcdLabel'))}</span></div>
          ${BAR === 'A' ? BARS.slot('inlcd', lcdBars({ bw: 3, bg: 1, n: 11, rows: 7 })) : ''}
          <div class="tot num" title="Length">/ ${np.duration}</div>
        </div>
      </div>
      ${BAR === 'C' || BAR === 'D' ? `<div class="lcd band ${BAR === 'D' ? 'glass' : ''}">${BARS.slot('', bandBars({ bw: 6, bg: 2, rows: 10 }))}</div>` : ''}
      <div class="lline ${S.noLyrics && !S.lyOn ? (BAR === 'B' ? 'an' : 'none') : ''} ${S.lyOn ? 'from' : ''} ${S.llineHover ? 'hover' : ''}" title="${S.lyOn ? '' : 'Show full lyrics'}">${line}</div>
    </div>`;
  }

  function playbar(S) {
    const idle = S.idle, pos = S.seek === 'drag' ? HOVERP : np.progress;
    const p = (pos * 100).toFixed(1), v = np.volume * 100;
    const knob = S.seek === 'drag' ? 'drag' : S.seek === 'hover' ? 'hover' : '';
    const rp = S.repeat, rpTitle = { off: 'Repeat: off (click: all)', all: 'Repeat: all (click: one song)', one: 'Repeat: one song (click: off)' }[rp];
    return `<div class="playbar">
      <div class="seekrow">
        <span class="track ${idle ? 'off' : ''}" title="Seek"><span class="fill" style="width:${p}%"></span>${S.seek === 'hover' ? `<span class="hov" style="left:${(HOVERP * 100).toFixed(1)}%"></span>` : ''}<span class="knob ${knob}" style="left:${p}%"></span></span>
        <span class="vsep"></span>
        <span title="${S.muted ? 'Unmute' : 'Mute'}">${S.muted ? I.speakerMuted(c('speaker')) : I.speaker(c('speaker'))}</span>
        <span class="track vol" title="Volume 70%"><span class="fill ${S.muted ? 'muted' : ''}" style="width:${v}%"></span><span class="knob sm" style="left:${v}%"></span></span>
      </div>
      <div class="ctlrow">
        <div class="transport">${round(24, G.prev(10, idle), idle ? 'off' : '', 'Previous')}${idle ? round(32, G.play(14, true), 'off', 'Play (nothing to play yet)') : round(32, G.pause(14), 'play', 'Pause')}${round(24, G.next(10, idle), idle ? 'off' : '', 'Next')}</div>
        <span class="vsep"></span>
        <span class="btn ${S.narrow ? 'icon' : ''} ${S.focus === 'shuffle' ? 'focus' : ''}" title="Shuffle: off">${I.shuffle(c('btnGlyph'))}${S.narrow ? '' : '<span>Shuffle</span>'}</span>
        <span class="btn ${S.narrow ? 'icon' : ''} ${rp !== 'off' ? 'checked' : ''}" title="${rpTitle}">${I.repeat(rp !== 'off' ? c('btnCheckedText') : c('btnGlyph'), rp === 'one')}${S.narrow ? '' : '<span>Repeat</span>'}</span>
        <span class="grow"></span>
        <span class="btn ${S.lyOn ? 'checked' : ''}" title="Full lyrics">${I.lyrics(S.lyOn)}<span>Lyrics</span></span>
      </div>
      ${S.seek ? tip(Math.round(8 + HOVERP * 228) - 17, -21, HOVERT) : ''}
      ${S.repeatTip ? tip(128, 54, rpTitle) : ''}${S.narrowTip ? tip(88, 54, 'Repeat: all (click: one song)') : ''}</div>`;
  }

  function tabs(sel) {
    const t = (k, icon, label) => `<span class="tab ${sel === k ? 'sel' : ''}">${icon()}<span>${label}</span></span>`;
    return `<div class="tabs">${t('playlist', I.playlist, 'Playlist')}${t('albums', I.albums, 'Albums')}${t('songs', I.songs, 'Songs')}${t('history', I.history, 'History')}</div>`;
  }

  const scrollbar = (top, h) => `<div class="sbar"><span class="arrow up">${I.sbUp()}</span><span class="thumb" style="top:${top}px;height:${h}px"><i></i><i></i><i></i></span><span class="arrow down">${I.sbDown()}</span></div>`;

  const status = (right, st) => `<div class="status">
      <span class="btn flat ${st || ''}" title="Add music folder">${I.folderAdd()}<span>Add music folder…</span></span>
      <span class="cnt">${right}</span><span class="sizegrip">${I.grip()}</span></div>`;

  /* ───────── views ───────── */
  const picker = (name, playing, open, dis) => `<span class="combo ${open ? 'open' : ''} ${dis ? 'dis' : ''}" style="width:118px" title="Choose a playlist (or New playlist…)">${I.playlist()}<span class="v ell">${esc(name)}</span>${playing ? `<span class="pm" title="Playing from this playlist">${I.noteMark(c('playingText'))}</span>` : ''}<i>${I.dd(c('btnGlyph'))}</i></span>`;

  function playlistView(S) {
    let html = '';
    WP.songGroups.forEach((a, gi) => {
      html += `<div class="ghead">${cover(a, 22, 'flat')}<div class="meta"><span class="gt ell">${esc(a.title)}</span><span class="gs ell">${esc(a.artist)} · ${a.year}</span></div></div>`;
      a.tracks.forEach((t, ti) => {
        const playing = a === np.album && ti === np.trackIndex, sel = gi === 1 && ti === 1, hover = !S.noHover && gi === 1 && ti === 3;
        const num = playing ? I.playingMark(c('playingText')) : hover ? I.rowPlay(c('accentText')) : ti + 1;
        html += `<div class="row ${ti % 2 ? 'alt' : ''} ${playing ? 'playing' : ''} ${sel ? 'sel' : ''} ${hover ? 'hover' : ''}">
          <span class="c-num num">${num}</span><span class="c-title ell">${esc(t[0])}</span><span class="c-time num">${t[1]}</span></div>`;
      });
    });
    return `${tabs('playlist')}
      <div class="ltools">${picker(PL, true, S.pickerOpen)}
        <span class="search">${I.search()}<span class="ell">Search in ${esc(PL)}</span></span>
      </div>
      <div class="scroll">${html}</div>${scrollbar(16, 150)}${status(plCount, S.statusBtn)}`;
  }

  function albumsView(S) {
    const rows = WP.albums.slice(0, 9).map((a, i) => {
      const playing = a === np.album, hover = i === 2;
      return `<div class="arow ${i % 2 ? 'alt' : ''} ${hover ? 'hover' : ''} ${playing ? 'playing' : ''}">
        ${cover(a, 36, 'flat')}
        <div class="meta"><div class="t">${playing ? I.playingMark(c('playingText')) : ''}<span class="ell">${esc(a.title)}</span></div><div class="a ell">${esc(a.artist)} · ${a.year}</div></div>
        ${hover ? round(24, G.play(10), 'play', 'Play album') : `<span class="n">${a.count} songs</span>`}</div>`;
    }).join('');
    return `${tabs('albums')}
      <div class="ltools"><span class="search">${I.search()}<span class="ell">Search albums by title or artist</span></span></div>
      <div class="scroll">${rows}</div>${scrollbar(16, 40)}${status(`${WP.libraryStats.albums} albums · ${WP.libraryStats.songs.toLocaleString('en-US')} songs`, S.statusBtn)}`;
  }

  /* a 22px row with a 16px cover in the first column (Songs, History). The cover gives way to the state mark. */
  function artRow(x, i, st) {
    const when = st.when ? `<span class="c-time c-when num">${st.playing ? 'now' : x.time}</span>` : `<span class="c-time num">${x.time}</span>`;
    const mark = st.playing ? I.playingMark(st.sel ? c('rowSelText') : c('playingText')) : st.hover ? I.rowPlay(c('accentText')) : cover(x.a, 16, 'flat');
    return `<div class="row ${i % 2 ? 'alt' : ''} ${st.playing ? 'playing' : ''} ${st.sel ? 'sel' : ''} ${st.hover ? 'hover' : ''} ${st.focus ? 'focus' : ''}">
      <span class="c-art">${mark}</span><span class="c-title ell">${esc(x.title)}</span><span class="c-artist ell">${esc(x.artist)}</span>${when}</div>`;
  }

  function songsView(S) {
    const all = []; WP.albums.forEach(a => a.tracks.forEach(t => all.push({ a, title: t[0], time: t[1], artist: t[2] || a.artist })));
    const col = new Intl.Collator('zh-u-co-pinyin'), lat = s => /^[A-Za-z0-9]/.test(s) ? 0 : 1;
    all.sort((x, y) => lat(x.title) - lat(y.title) || col.compare(x.title, y.title));
    const pi = all.findIndex(x => x.title === np.title), start = Math.max(0, Math.min(pi - 9, all.length - 17)), sel = pi - start;
    const rows = all.slice(start, start + 17).map((x, i) => artRow(x, start + i, { playing: start + i === pi, sel: i === sel, focus: i === sel })).join('');
    const ry = 246 + sel * 22, my = sel <= 10 ? ry + 15 : ry + 8 - 110; /* opens upward when there is no room below */
    const ctx = `<div class="pop ctx" style="left:132px;top:${my}px;width:176px">
        <div class="mi bold"><span class="ic">${I.rowPlay(c('menuText'))}</span><span class="tx">Play</span></div>
        <div class="mi hover"><span class="ic"></span><span class="tx">Play next</span></div>
        <div class="mi"><span class="ic"></span><span class="tx">Add to playlist</span><span class="sub">${I.sub()}</span></div>
        <div class="msep"></div>
        <div class="mi"><span class="ic">${I.folder()}</span><span class="tx">Show in folder</span></div></div>`;
    return `${tabs('songs')}
      <div class="ltools"><span class="search">${I.search()}<span class="ell">Search all songs by title, artist or album</span></span></div>
      <div class="scroll">${rows}</div>${scrollbar(96, 30)}${status(`${WP.libraryStats.songs.toLocaleString('en-US')} songs · A–Z`)}${S.ctx ? ctx : ''}`;
  }

  function historyView() {
    const A = WP.albums, tr = (ai, ti, when) => ({ a: A[ai], title: A[ai].tracks[ti][0], artist: A[ai].tracks[ti][2] || A[ai].artist, time: when });
    const days = [
      ['Today', [tr(0, 1, '21:40'), tr(0, 0, '21:36'), tr(5, 0, '21:33'), tr(6, 0, '21:28')]],
      ['Yesterday', [tr(1, 1, '23:02'), tr(1, 0, '22:58'), tr(4, 0, '22:54'), tr(2, 0, '22:50'), tr(2, 2, '22:41')]],
      ['Thursday, 17 Dec', [tr(3, 0, '08:12'), tr(3, 1, '08:08'), tr(10, 0, '08:04'), tr(11, 1, '07:59'), tr(7, 2, '07:52')]],
    ];
    let html = '', k = 0;
    days.forEach(([d, list]) => {
      html += `<div class="dhead"><b>${d}</b><span>· ${list.length} songs</span><span class="at">played at</span></div>`;
      list.forEach((x, i) => { html += artRow(x, i, { playing: k === 0, hover: k === 0, when: true }); k++; });
    });
    return `${tabs('history')}
      <div class="ltools"><span class="search">${I.search()}<span class="ell">Search what you played</span></span></div>
      <div class="scroll">${html}</div>${scrollbar(16, 60)}${status('212 plays · last 30 days')}`;
  }

  function lyricsView(S) {
    /* Back names the tab the Lyrics view was opened from and returns there */
    const back = `<div class="viewbar"><span class="btn" title="Back to the ${S.from} tab">${I.back()}<span>Back to ${S.from}</span></span></div>`;
    if (S.noLyrics) {
      return `${back}<div class="lyrics"><div class="empty">${I.lyrics(false, 36, true)}<h3>No lyrics for this song</h3>
        <p>WinPlayer looks for<br><b>${esc(np.title)}.lrc</b> next to the song.</p>
        <span class="btn">${I.folder()}<span>Open song folder</span></span></div></div>${status('No .lrc file')}`;
    }
    const ci = LYR.findIndex(l => l.current), HOV = 3, stamps = ['0:31', '0:39', '0:47', '0:55', '1:03', '1:12', '1:20', '1:28', '1:36'];
    const lines = LYR.map((l, i) => {
      const d = Math.abs(i - ci);
      if (!d) return `<div class="ly cur"><div class="o">${kara(l.t, l.sung)}</div><div class="tr">${esc(l.tr)}</div></div>`;
      const hov = i === HOV;
      return `<div class="ly ${hov ? 'hover' : d >= 3 ? 'far2' : d >= 2 ? 'far' : ''}">${hov ? `<span class="ts">${I.rowPlay(c('lyricStamp'))}${stamps[i]}</span>` : ''}<div class="o">${esc(l.t)}</div><div class="tr">${esc(l.tr)}</div></div>`;
    }).join('');
    return `${back}<div class="lyrics">${lines}<i class="fade t"></i><i class="fade b"></i></div>${status(`${esc(np.title)}.lrc · synced`)}`;
  }

  function emptyView() {
    return `${tabs('playlist')}
      <div class="ltools">${picker('Default', false, false, true)}<span class="search dis">${I.search()}<span class="ell">Search in Default</span></span></div>
      <div class="empty">${I.folderAdd(40)}<h3>No music yet</h3>
        <p>Choose the folder where your music files are. WinPlayer only reads files on this PC.</p>
        <span class="btn default">${I.folderAdd()}<span>Add music folder…</span></span></div>${status('0 songs')}`;
  }

  /* popups */
  function settingsMenu() {
    const hov = 'follow'; /* pointer rests on the checked item, so the highlight and the dot agree */
    const item = (k, label, icon, extra) => `<div class="mi ${k === hov ? 'hover' : ''}"><span class="ic">${icon || ''}</span><span class="tx">${label}</span>${extra || ''}</div>`;
    return `<div class="menu">
      <div class="mhead first">Theme</div>
      ${item('light', 'Light')}
      ${item('dark', 'Dark')}
      ${item('follow', 'Follow Windows', I.radio(), `<span class="k">now ${T ? 'Dark' : 'Light'}</span>`)}
      <div class="msep"></div>
      ${item('folders', 'Music folders…', I.folder())}
      ${item('about', 'About WinPlayer', I.info())}
      ${item('exit', 'Exit')}
    </div>`;
  }
  function pickerMenu() {
    const counts = [13, 24, 18, 9];
    const items = WP.playlists.map((p, i) => `<div class="mi ${i === 0 ? 'bold' : ''} ${i === 2 ? 'hover' : ''}"><span class="ic">${i === 0 ? I.radio() : ''}</span><span class="tx">${esc(p)}</span>
      <span class="k">${i === 0 ? I.noteMark(c('playingText')) : ''}${counts[i]}</span></div>`).join('');
    return `<div class="pop pick" style="left:8px;top:243px;width:206px">${items}<div class="msep"></div>
      <div class="mi"><span class="ic">${I.plus()}</span><span class="tx">New playlist…</span></div></div>`;
  }
  function upNext(S) {
    const list = plTracks.slice(playIdx + 1, playIdx + 6).map(x => x);
    if (S.longNext) list[0] = { a: LONG.a, t: [LONG.title, LONG.time] };
    const hv = S.longNext ? -1 : 1;
    const rows = list.map((x, i) => `<div class="urow ${i === hv ? 'hover' : ''} ${S.longNext && !i ? 'long' : ''}"><span class="n num">${i + 1}</span>${cover(x.a, 16, 'flat')}
      <span class="tt ell">${esc(x.t[0])} <span class="ar">${esc(x.a.artist)}</span></span>${i === hv ? `<span class="x" title="Remove from Up next">${I.x()}</span>` : `<span class="tm num">${x.t[1]}</span>`}</div>`).join('');
    const more = plStats.n - playIdx - 1 - list.length;
    return `<div class="pop uq" style="left:80px;top:99px;width:250px"><div class="uhead">Up next<span>from ${esc(PL)} · Repeat all</span></div>${rows}
      <div class="ufoot">+ ${more} more · drag to reorder</div></div>`;
  }

  const win = (S, list) => `<div class="win ${BAR === 'C' || BAR === 'D' ? 'banded' : ''}">${titlebar(S)}${header(S)}${playbar(S)}${list}${S.menuOpen ? settingsMenu() : ''}${S.pickerOpen ? pickerMenu() : ''}${S.nextPressed ? upNext(S) : ''}${S.extra || ''}</div>`;
  const st = o => Object.assign({}, D, o);

  function parts() {
    const P = [
      ['Skin button (换肤): one click flips Light ↔ Dark', st({ skinTip: true, skinHover: true }), 0, 52],
      ['Seek, hover: the tooltip (required) = time under the pointer', st({ seek: 'hover' }), 98, 98],
      ['Seek, dragging: the LCD follows the knob', st({ seek: 'drag' }), 66, 130],
      ['Muted · Repeat one (badge) · keyboard focus on Shuffle', st({ muted: true, repeat: 'one', focus: 'shuffle', repeatTip: true }), 132, 87],
      ['Labels too wide (translation): Shuffle / Repeat go icon-only', st({ narrow: true, narrowTip: true }), 132, 87],
      ['NEXT always shows ▾; hover raises it', st({ nextHover: true, extra: tip(150, 99, 'Up next · 11 songs') }), 66, 58],
      ['Long NEXT title: cut in the LCD, whole in Up next', st({ longNext: true, nextPressed: true, noHover: true }), 66, 138],
      ['Lyric line: framed display; hover brightens, click opens Lyrics', st({ llineHover: true, extra: tip(120, 126, 'Show full lyrics') }), 100, 50],
      ['Song without a .lrc file', st({ noLyrics: true }), 100, 32],
      ['Add music folder…, hover', st({ statusBtn: 'hover' }), 606, 35],
    ];
    return `<div class="parts">${P.map(([lab, S, y, h]) => `<div class="plab">${lab}</div><div class="crop" style="height:${h}px"><div style="margin-top:-${y}px">${win(S, playlistView(S))}</div></div>`).join('')}</div>`;
  }

  function miniWindow() {
    const a = np.album;
    return `<div class="mini">${cover(a, 48)}
      <div class="lcd"><div class="txt"><div class="l1 ell">${esc(np.title)}</div><div class="l2">${BAR ? BARS.slot(`inmini ${BAR === 'D' ? 'glass' : ''}`, bandBars({ bw: 3, bg: 1, n: 14, rows: 4 })) : `<span class="ell">${esc(np.artist)}</span>`}${seg7(pad(np.position), 11, c('lcdSegOn'), c('lcdSegOff'))}</div></div>
        <div class="prog"><i style="width:${np.progress * 100}%"></i></div></div>
      <div class="transport">${round(26, G.prev(11), '', 'Previous')}${round(34, G.pause(15), 'play', 'Pause')}${round(26, G.next(11), '', 'Next')}</div>
      <div class="mvol"><span title="Mute">${I.speaker(c('speaker'))}</span><span class="track vol" title="Volume 70%"><span class="fill" style="width:${np.volume * 100}%"></span><span class="knob sm" style="left:${np.volume * 100}%"></span></span></div>
      <div class="caption"><span title="Back to full window">${I.toFull()}</span><span class="close" title="Close">${I.capClose()}</span></div></div>`;
  }

  function page() {
  BARS.list.length = 0;
  let html;
  switch (screen) {
    case 'albums': html = win(D, albumsView(D)); break;
    case 'songs': { const S = st({ ctx: true }); html = win(S, songsView(S)); break; }
    case 'history': html = win(D, historyView()); break;
    case 'lyrics': { const S = st({ lyOn: true }); html = win(S, lyricsView(S)); break; }
    case 'nolyrics': { const S = st({ lyOn: true, noLyrics: true, from: 'Albums' }); html = win(S, lyricsView(S)); break; }
    case 'menu': { const S = st({ menuOpen: true }); html = win(S, playlistView(S)); break; }
    case 'picker': { const S = st({ pickerOpen: true, noHover: true }); html = win(S, playlistView(S)); break; }
    case 'upnext': { const S = st({ nextPressed: true, noHover: true }); html = win(S, playlistView(S)); break; }
    case 'empty': { const S = st({ idle: true, repeat: 'off' }); html = win(S, emptyView()); break; }
    case 'parts': html = parts(); break;
    case 'mini': html = miniWindow(); break;
    default: { const S = st({ noLyrics: !LRC, noHover: !!BAR }); html = win(S, playlistView(S)); }
  }
  document.getElementById('root').innerHTML = defs + html;
  }
  /* the loop at a given step: the clock and the lyric sweep go along with the bars */
  const at0 = secs(np.position), sung0 = cur.sung;
  window.setStep = n => {
    const t = n * BARS.STEP;
    np.position = fmt(at0 + Math.floor(t)); np.progress = (at0 + t) / DUR; cur.sung = Math.min(1, sung0 + t * .13);
    page(); BARS.paint(n);
  };
  if (STEP0) window.setStep(STEP0); else { page(); BARS.paint(0); }
})();
