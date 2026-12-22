/* WinPlayer fusion: the ONE source of colours and gradients for both themes.
   Every role is [light, dark]. mock.js turns these into CSS custom properties (--name / --g-name);
   build-tokens.js writes them into tokens.json for the app. Light descends from Silver, dark from Midnight.
   Gradient spec: array of [offset, colour] (vertical, top→bottom) or { dir: 'h', stops: [...] } (left→right). */
(function (root) {
  const C = {
    /* window + text */
    windowBorder:      ['#555b62', '#020305'],
    windowInnerLine:   ['rgba(255,255,255,0)', 'rgba(255,255,255,0.08)'],
    text:              ['#1e242b', '#e6ecf2'],
    text2:             ['#56606b', '#9aa8b7'],
    text3:             ['#6b7580', '#7f8d9c'],
    chromeText:        ['#2a3138', '#eef2f6'],
    textDrop:          ['rgba(255,255,255,0.85)', 'rgba(0,0,0,0.70)'],
    selDrop:           ['rgba(0,25,60,0.30)', 'rgba(0,25,60,0.70)'],
    accentText:        ['#1a5fc2', '#5fd6ff'],
    karaokeSung:       ['#1763cf', '#4fd3ff'],
    highlight:         ['#ffffff', 'rgba(255,255,255,0.16)'],
    etchDark:          ['#b4b9c0', '#07090c'],
    etchLight:         ['#ffffff', 'rgba(255,255,255,0.09)'],

    /* title bar + header (one continuous skin) */
    brandText:         ['#2a3138', '#f2f6fa'],
    headerTitle:       ['#1e242b', '#ffffff'],
    headerMeta:        ['#4f5862', '#a9b9cc'],
    headerMetaStrong:  ['#2a3138', '#d5e0ec'],
    capBorder:         ['#70777f', '#04060a'],
    capDivider:        ['#8a9199', '#04060a'],
    capGlyph:          ['#2f363d', '#ffffff'],
    capGlyphDrop:      ['rgba(255,255,255,0.8)', 'rgba(0,0,0,0.5)'],
    skinStroke:        ['#1f2538', '#b9c6d4'],

    /* covers */
    coverBorder:       ['rgba(30,36,43,0.60)', '#030507'],
    coverInner:        ['rgba(255,255,255,0.22)', 'rgba(255,255,255,0.16)'],
    coverShadow:       ['rgba(0,0,0,0.28)', 'rgba(0,0,0,0.60)'],

    /* LCD */
    lcdBorder:         ['#6a7178', '#010203'],
    lcdInset:          ['rgba(0,0,0,0.24)', 'rgba(0,0,0,0.85)'],
    lcdBelow:          ['rgba(255,255,255,0.85)', 'rgba(255,255,255,0.14)'],
    lcdSegOn:          ['#26302a', '#6be0ff'],
    lcdSegOff:         ['#dae0d3', '#0b1f2f'],
    lcdLabel:          ['#5f6e60', '#2f8bb0'],
    lcdText:           ['#20262c', '#8fdcf7'],
    lcdText2:          ['#49524a', '#5fa9c8'],
    lcdTotal:          ['#3a443c', '#6cc3e6'],
    lcdProgressTrack:  ['#b7bfb0', '#0e2a3b'],
    lcdProgress:       ['#2f73cf', '#46c4f8'],
    lcdHoverHi:        ['rgba(255,255,255,0.95)', 'rgba(120,200,255,0.30)'],
    lcdHoverLo:        ['rgba(60,80,60,0.45)', 'rgba(0,0,0,0.90)'],
    lcdHoverBg:        ['rgba(255,255,255,0.45)', 'rgba(70,170,250,0.10)'],
    lcdPressedBg:      ['rgba(60,80,60,0.12)', 'rgba(0,0,0,0.35)'],

    /* the jumping bars: in an LCD (A, B, C), in the lyric line (B), or as coloured lamps on dark glass (D) */
    barsOn:            ['#2f3b33', '#3fc3ee'],
    barsOff:           ['#d6ddcf', '#0c2333'],
    barsCap:           ['#1b231e', '#c9f4ff'],
    barsLineOn:        ['#3f80d2', '#3fb4e6'],
    barsLineOff:       ['rgba(60,90,130,0.10)', 'rgba(120,190,250,0.07)'],
    barsLineCap:       ['#1a5fc2', '#c9f4ff'],
    barsLow:           ['#39c24a', '#39c24a'],
    barsMid:           ['#f0c92c', '#f0c92c'],
    barsHigh:          ['#ee4a34', '#ee4a34'],
    barsGlass:         ['#1a2320', '#141d1b'],

    /* slim lyric line: a faint inset "display" at rest (same family as the LCD bezel) with a 2px accent bar on the left */
    llineBorder:       ['rgba(60,80,110,0.30)', 'rgba(0,0,0,0.60)'],
    llineBg:           ['rgba(255,255,255,0.38)', 'rgba(0,0,0,0.18)'],
    llineInset:        ['rgba(40,60,90,0.10)', 'rgba(0,0,0,0.40)'],
    llineBelow:        ['rgba(255,255,255,0.75)', 'rgba(255,255,255,0.07)'],
    llineBar:          ['#2d6cc6', '#46c4f8'],
    llineBarOff:       ['#9aa3ad', '#4b5868'],
    llineHoverBorder:  ['rgba(45,108,198,0.55)', 'rgba(120,190,250,0.45)'],
    llineHoverBg:      ['rgba(255,255,255,0.80)', 'rgba(120,190,250,0.12)'],
    lyricLineText:     ['#1e242b', '#ffffff'],
    lyricLineTr:       ['#56606b', '#9fb1c6'],

    /* play bar */
    playBarTop:        ['#8a9199', '#05070a'],
    playBarBottom:     ['#70777f', '#05070a'],
    playBarHighlight:  ['#f9fafb', 'rgba(255,255,255,0.16)'],
    grooveBorder:      ['#6a7179', '#010203'],
    fillBorder:        ['#1f55a4', '#0b4f86'],
    knobBorder:        ['#555c64', '#020406'],
    transportGlyph:    ['#2f363d', '#eef3f8'],
    transportGlyphDrop:['rgba(255,255,255,0.9)', 'rgba(0,0,0,0.60)'],
    roundBorder:       ['#5d646c', '#030507'],
    playGelBorder:     ['#174d94', 'rgba(0,24,48,0.75)'],
    speaker:           ['#3f4851', '#dfe6ed'],
    mutedMark:         ['#c4321f', '#ff6b57'],
    fillMutedBorder:   ['#7d848c', '#05070a'],
    transportGlyphOff: ['#9aa1a9', '#68727e'],

    /* buttons */
    btnBorder:         ['#8b9199', '#06080b'],
    btnBorderBottom:   ['#747b83', '#06080b'],
    btnText:           ['#1e242b', '#eef2f6'],
    btnGlyph:          ['#3f4851', '#dfe6ed'],
    btnHoverBorder:    ['#4f8ad0', '#0b3555'],
    btnCheckedBorder:  ['#4a78b4', '#2c8fd6'],
    btnCheckedText:    ['#123f86', '#7fe2ff'],
    btnCheckedInset:   ['rgba(20,50,100,0.38)', 'rgba(0,0,0,0.85)'],
    repeatBadge:       ['#2563c4', '#2aa5ea'],
    repeatBadgeRing:   ['#c5d8ef', '#11283d'],
    focusRing:         ['#1e242b', '#e6ecf2'],
    focusRingOnSel:    ['#ffffff', '#ffffff'],

    /* tabs + list toolbar */
    tabBorder:         ['#a3a9b1', '#05070a'],
    tabSelBorder:      ['#8b9199', '#05070a'],
    tabText:           ['#3a434d', '#a9b5c2'],
    tabInnerTop:       ['rgba(255,255,255,0)', 'rgba(255,255,255,0.10)'],
    tabSelText:        ['#1e242b', '#ffffff'],
    tabStripBottom:    ['#8b9199', '#05070a'],
    toolbarBottom:     ['#aeb5bd', '#05070a'],
    fieldBorder:       ['#8a9199', '#04060a'],
    fieldInset:        ['rgba(0,0,0,0.16)', 'rgba(0,0,0,0.70)'],
    placeholder:       ['#6b747e', '#7f8c9a'],

    /* list */
    listBg:            ['#ffffff', '#151b23'],
    rowAlt:            ['#f1f3f6', '#1a2029'],
    rowText:           ['#1e242b', '#dde4eb'],
    rowNum:            ['#626c77', '#7f8d9c'],
    rowTime:           ['#414a54', '#9aa8b7'],
    groupLine:         ['#c5cbd3', '#05070a'],
    groupHighlight:    ['#ffffff', 'rgba(255,255,255,0.07)'],
    groupTitle:        ['#1e242b', '#f0f4f8'],
    groupMeta:         ['#56606b', '#94a2b1'],
    rowSelTop:         ['#4a86d2', '#5a9be0'],
    rowSelBottom:      ['#1f55a4', '#153f72'],
    rowSelText:        ['#ffffff', '#ffffff'],
    rowSelText2:       ['#eaf2fc', '#e2effc'],
    rowHoverBorder:    ['#cfe0f4', '#3b5d84'],
    playingText:       ['#1a5fc2', '#5fd6ff'],

    /* scrollbar */
    sbBorder:          ['#c3c8cf', '#05070a'],
    sbPartBorder:      ['#98a0a8', '#05070a'],
    sbArrow:           ['#454d56', '#cfd8e1'],

    /* bottom strip */
    statusTop:         ['#b4b9c0', '#05070a'],
    statusText:        ['#3a434d', '#a7b3c0'],
    statusStrong:      ['#1e242b', '#dfe6ed'],

    /* lyrics view */
    lyric:             ['#333c45', '#c3cedb'],
    lyricTr:           ['#646e79', '#7f8ea0'],
    lyricFar:          ['#737c86', '#7b8898'],
    lyricFarTr:        ['#8e97a0', '#616e7e'],
    lyricFar2:         ['#959ea7', '#667386'],
    lyricFar2Tr:       ['#a7aeb6', '#525d6d'],
    lyricCurBorder:    ['#b9d0ea', '#3f5f94'],
    lyricCurText:      ['#1e242b', '#ffffff'],
    lyricCurTr:        ['#3f4852', '#b5c5d6'],
    lyricHoverText:    ['#1e242b', '#ffffff'],
    lyricHoverTr:      ['#3f4852', '#b5c5d6'],
    lyricStamp:        ['#1a5fc2', '#8fd0f2'],

    /* menu */
    menuBorder:        ['#868d95', '#05070a'],
    menuBg:            ['#f6f7f8', '#262d36'],
    menuGutterDark:    ['#e1e4e8', '#1b2027'],
    menuGutterLight:   ['#ffffff', 'rgba(255,255,255,0.06)'],
    menuText:          ['#1e242b', '#e6ecf2'],
    menuText2:         ['#6b7580', '#8d9bab'],
    menuHoverBorder:   ['#8fb9e8', '#3b5d84'],
    menuHeadText:      ['#3a434d', '#b3bfcb'],
    menuShadow:        ['rgba(0,0,0,0.30)', 'rgba(0,0,0,0.60)'],
    radioDot:          ['#1a5fc2', '#5fd6ff'],

    /* tooltip (Win7 style) */
    tipBorder:         ['#767676', '#05070a'],
    tipText:           ['#3c3c3c', '#e6ecf2'],
    tipShadow:         ['rgba(0,0,0,0.25)', 'rgba(0,0,0,0.60)'],

    /* empty / no-lyrics states */
    emptyTitle:        ['#2a3138', '#eef2f6'],
    emptyText:         ['#56606b', '#9aa8b7'],
    defaultBtnBorder:  ['#3c7fb1', '#2c8fd6'],
    dayHeadText:       ['#2a3138', '#dfe6ed'],
    playedAt:          ['#6b7580', '#7f8d9c'],

    /* update banner (info bar under the title bar) */
    noticeBorder:      ['#c3b26a', '#0b0d14'],
    noticeHighlight:   ['rgba(255,255,255,0.75)', 'rgba(255,255,255,0.09)'],
    noticeText:        ['#3d3616', '#f0e6c2'],
    noticeLink:        ['#1a5fc2', '#7fdcff'],
    noticeClose:       ['#6f6534', '#c9bd92'],
    noticeCloseHoverBg:['rgba(120,96,0,0.16)', 'rgba(255,240,180,0.14)'],
  };

  const G = {
    titleBar:   [[[0, '#f2f6fb'], [1, '#e2e9f3']], [[0, '#343a56'], [1, '#2a2f4e']]],
    header:     [[[0, '#e2e9f3'], [0.4, '#dbe3ee'], [1, '#cbd6e5']], [[0, '#2a2f4e'], [0.6, '#1e2344'], [1, '#171c31']]],
    capBtn:     [[[0, '#fbfbfc'], [0.49, '#e4e6e9'], [0.5, '#d0d3d8'], [1, '#dfe2e5']],
                 [[0, '#5b6778'], [0.48, '#444f5d'], [0.52, '#353e4a'], [1, '#2c343e']]],
    capClose:   [[[0, '#e9a399'], [0.49, '#d5604f'], [0.5, '#c13b27'], [1, '#d4634d']],
                 [[0, '#e08878'], [0.48, '#c8503f'], [0.52, '#b23423'], [1, '#9a2a1c']]],
    capPressed: [[[0, '#c9ced4'], [1, '#e2e5e8']], [[0, '#1b2027'], [1, '#2d3540']]],
    lcd:        [[[0, '#e3e9dc'], [0.3, '#e9eee2'], [1, '#dfe6d6']], [[0, '#03080d'], [0.55, '#071521'], [1, '#0b1f2e']]],
    playBar:    [[[0, '#e4e6e9'], [0.5, '#d3d7db'], [1, '#c0c5cb']], [[0, '#414c5a'], [0.38, '#303945'], [0.64, '#262d36'], [1, '#1d2229']]],
    groove:     [[[0, '#9da4ac'], [1, '#bcc1c7']], [[0, '#070a0e'], [1, '#1a2029']]],
    fill:       [[[0, '#7db4ee'], [1, '#3378d2']], [[0, '#a5ecff'], [0.45, '#46bff5'], [1, '#1c8bdc']]],
    knob:       [[[0, '#ffffff'], [0.45, '#eef1f4'], [0.55, '#d3d8dd'], [1, '#c2c8ce']], [[0, '#ffffff'], [0.45, '#d5dde5'], [0.55, '#a9b5c1'], [1, '#8b98a6']]],
    fillMuted:  [[[0, '#c3c8ce'], [1, '#9ba2aa']], [[0, '#7d8896'], [1, '#4d5764']]],
    knobDot:    [[[0, '#2d6cc6'], [1, '#7db4ee']], [[0, '#1b86d8'], [1, '#62d2ff']]],
    roundBezel: [[[0, '#fdfdfd'], [1, '#aeb4bb']], [[0, '#a9b5c3'], [0.45, '#66727f'], [1, '#303843']]],
    roundFace:  [[[0, '#ffffff'], [0.46, '#eceef0'], [0.54, '#d3d7db'], [1, '#c1c6cc']], [[0, '#5f6c7d'], [0.46, '#465160'], [0.54, '#353e49'], [1, '#272d35']]],
    playGel:    [[[0, '#9fd6ff'], [0.44, '#4ea3ec'], [0.56, '#2a7fd8'], [1, '#1c5fb6']], [[0, '#8fe2ff'], [0.44, '#45b6f2'], [0.56, '#1f8fe0'], [1, '#1467b6']]],
    btn:        [[[0, '#fefefe'], [0.48, '#eef0f2'], [0.52, '#e0e3e7'], [1, '#d6dade']], [[0, '#566273'], [0.48, '#434e5c'], [0.52, '#38414d'], [1, '#303842']]],
    btnHover:   [[[0, '#f9fcff'], [0.48, '#e3effc'], [0.52, '#cfe2f8'], [1, '#c3daf5']], [[0, '#6a7a8f'], [0.48, '#536173'], [0.52, '#465261'], [1, '#3c4653']]],
    btnChecked: [[[0, '#b3cbe8'], [1, '#d3e2f4']], [[0, '#08121c'], [0.55, '#0f2132'], [1, '#14304a']]],
    tabStrip:   [[[0, '#d9dde2'], [1, '#cbd0d6']], [[0, '#0c1015'], [1, '#151a21']]],
    tab:        [[[0, '#e2e5e9'], [1, '#d6dadf']], [[0, '#2e3641'], [1, '#232a33']]],
    tabSel:     [[[0, '#ffffff'], [1, '#ffffff']], [[0, '#4a5768'], [1, '#3d4755']]],
    tabRule:    [[[0, '#6aa9ee'], [1, '#2d6cc6']], [[0, '#9ae9ff'], [1, '#2aa5ea']]],
    toolbar:    [[[0, '#ffffff'], [1, '#eceff2']], [[0, '#3d4755'], [0.6, '#2e3641'], [1, '#29303a']]],
    field:      [[[0, '#ffffff'], [1, '#ffffff']], [[0, '#0a0e13'], [1, '#151b23']]],
    groupHead:  [[[0, '#f3f5f8'], [1, '#e4e8ee']], [[0, '#232b35'], [1, '#191f27']]],
    rowSel:     [[[0, '#5f9de2'], [1, '#2d6cc6']], [[0, '#4f9ae4'], [0.5, '#3a82d2'], [1, '#2b6cbe']]],
    rowHover:   [[[0, '#f4f8fe'], [1, '#e9f1fc']], [[0, '#26364a'], [1, '#1f2c3d']]],
    sbTrack:    [{ dir: 'h', stops: [[0, '#e3e6ea'], [0.4, '#f4f5f7'], [1, '#f8f9fa']] }, { dir: 'h', stops: [[0, '#0b0e13'], [1, '#171c23']] }],
    sbPart:     [{ dir: 'h', stops: [[0, '#fcfcfd'], [0.45, '#eceef1'], [0.55, '#d9dde1'], [1, '#cdd2d7']] }, { dir: 'h', stops: [[0, '#56616f'], [0.6, '#3a434f'], [1, '#303842']] }],
    status:     [[[0, '#eef0f2'], [1, '#d9dce0']], [[0, '#333c48'], [1, '#252c35']]],
    viewBar:    [[[0, '#fafbfc'], [1, '#e3e6ea']], [[0, '#3d4755'], [0.6, '#2e3641'], [1, '#29303a']]],
    lyricsBg:   [[[0, '#fbfcfd'], [0.55, '#eef1f5'], [1, '#dfe4ea']], [[0, '#232850'], [0.5, '#191d38'], [1, '#12161f']]],
    lyricsFadeTop: [[[0, '#fbfcfd'], [1, 'rgba(251,252,253,0)']], [[0, '#232850'], [1, 'rgba(35,40,80,0)']]],
    lyricsFadeBottom: [[[0, 'rgba(223,228,234,0)'], [0.85, '#dfe4ea'], [1, '#dfe4ea']], [[0, 'rgba(18,22,31,0)'], [0.85, '#12161f'], [1, '#12161f']]],
    lyricCur:   [[[0, '#fafcff'], [1, '#e6effa']], [[0, '#2a3866'], [1, '#202a52']]],
    menuHover:  [[[0, '#eef6fe'], [1, '#d2e5fa']], [[0, '#2f4560'], [1, '#26394f']]],
    menuHead:   [[[0, '#eceef1'], [1, '#e1e4e8']], [[0, '#2f3742'], [1, '#262d36']]],
    tip:        [[[0, '#ffffff'], [1, '#e4e5f0']], [[0, '#353d48'], [1, '#272e37']]],
    mini:       [[[0, '#eceef0'], [0.5, '#d3d7db'], [1, '#bfc4ca']], [[0, '#434e5d'], [0.42, '#303945'], [0.6, '#252c35'], [1, '#1b2027']]],
    notice:     [[[0, '#fffce6'], [1, '#f7ecba']], [[0, '#4b4429'], [1, '#3b351e']]],
  };

  /* icon gradients (colour icons stay the same in both themes, like a 2010 icon set; glyph icons follow C) */
  const ICON = {
    gBlue:   [['#7ab6f2', '#1f62c4'], ['#8ad4ff', '#1a72cc']],
    gSteel:  [['#8a939d', '#4a525b'], ['#ffffff', '#a3b0be']],
    gGreen:  [['#9bdc66', '#3a961c'], ['#c3f58d', '#3f9f1f']],
    gFolder: [['#ffe796', '#e8a923'], ['#ffe994', '#e0a01c']],
    gPaper:  [['#ffffff', '#dfe5ec'], ['#ffffff', '#c3ced9']],
    gDisc:   [['#ffffff', '#c3cbd4'], ['#ffffff', '#a3b0be']],
  };

  /* split icon fills, left half | right half, identical in both themes (the skin button's T-shirt: light half | dark half) */
  const ICON_SPLIT = {
    gSkin: ['#f7f9fc', '#2b3252'],
  };

  function css(spec) {
    const s = Array.isArray(spec) ? { dir: 'v', stops: spec } : spec;
    return `linear-gradient(${s.dir === 'h' ? '90deg' : '180deg'}, ${s.stops.map(([o, c]) => `${c} ${+(o * 100).toFixed(1)}%`).join(', ')})`;
  }
  root.FT = { C, G, ICON, ICON_SPLIT, css };
  if (typeof module !== 'undefined') module.exports = root.FT;
})(typeof window !== 'undefined' ? window : globalThis);
