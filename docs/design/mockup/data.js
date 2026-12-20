// Shared sample content for every WinPlayer look mockup, so all looks show
// the same albums, songs and lyrics. Every name and lyric line is invented.
(function () {
  const albums = [
    { title: '星河漫步', artist: '林晓雨', year: 2019, c: ['#2b2f77', '#f2c6dd'], m: 'moon',
      tracks: [['银色的风', '4:12'], ['纸飞机与灯塔', '3:47'], ['慢慢走回家', '5:03']] },
    { title: 'Paper Lanterns', artist: 'The Quiet Harbor', year: 2021, c: ['#c98a7a', '#e9c39a'], m: 'square',
      tracks: [['Lantern Song', '3:58'], ['Harbor Lights', '4:26'], ['Slow Tide', '3:31'], ['Letters Home', '4:44']] },
    { title: '夏の終わりに', artist: '青木ユウ', year: 2018, c: ['#ff9a6b', '#ff5f6d'], m: 'tri',
      tracks: [['夕立のあとで', '4:05'], ['線香花火', '3:39'], ['帰り道', '4:51']] },
    { title: 'Northern Lines', artist: 'Mira Vale', year: 2016, c: ['#14606b', '#7fc8a9'], m: 'moon',
      tracks: [['Cold Platform', '3:24'], ['Ticket Home', '4:31'], ['Signal Lamp', '3:57']] },
    { title: '푸른 밤', artist: '하늘빛', year: 2020, c: ['#0f2233', '#2c5a73'], m: 'dot',
      tracks: [['별빛 정원', '3:48'], ['새벽 버스', '4:10']] },
    { title: 'Morning Tea', artist: 'Sunny Field', year: 2023, c: ['#ff9f1a', '#ffd21a'], m: 'sun',
      tracks: [['Kettle Blues', '2:58'], ['Window Seat', '3:36']] },
    { title: '雨夜电台', artist: '陈默', year: 2015, c: ['#3d1d6e', '#d0587e'], m: 'moon',
      tracks: [['午夜频率', '4:20'], ['雨停之前', '3:52'], ['旧收音机', '4:37']] },
    { title: 'Live at the Lighthouse', artist: 'Coastal Echo', year: 2012, c: ['#2a2c30', '#6a6e76'], m: 'square',
      tracks: [['Opening Waves', '5:25'], ["Keeper's Stair", '4:02'], ['Foghorn Lullaby', '6:11']] },
    { title: '城市之光 City Lights', artist: 'Various Artists', year: 2017, c: ['#7a1df0', '#4a00e0'], m: 'tri',
      tracks: [['霓虹路口', '3:33', '周一然'], ['Last Train', '4:08', 'Glass Pilots'], ['天台', '3:59', '林晓雨']] },
    { title: 'Untitled Sketches', artist: 'Dust Atlas', year: 2022, c: ['#6b4423', '#a0703a'], m: 'U',
      tracks: [['Sketch No. 1', '2:22'], ['Sketch No. 2', '2:45']] },
    { title: 'Glass Garden', artist: 'Ivory Lane', year: 2014, c: ['#1d976c', '#93f9b9'], m: 'stripes',
      tracks: [['Greenhouse', '3:15'], ['Dew Point', '4:01'], ['Fern Song', '3:28']] },
    { title: '風の手紙', artist: '水野あかり', year: 2011, c: ['#36d1dc', '#5b86e5'], m: 'wave',
      tracks: [['春一番', '4:14'], ['手紙', '3:50'], ['遠い町', '4:33']] },
  ];
  albums.forEach((a, i) => { a.id = i; a.count = a.tracks.length; });

  function motif(m) {
    const w = 'rgba(255,255,255,0.38)';
    switch (m) {
      case 'moon': return `<circle cx="50" cy="52" r="24" fill="${w}"/>`;
      case 'square': return `<rect x="28" y="30" width="44" height="44" fill="${w}"/>`;
      case 'tri': return `<path d="M50 24 L78 74 L22 74 Z" fill="${w}"/>`;
      case 'dot': return `<circle cx="50" cy="56" r="12" fill="${w}"/>`;
      case 'sun': return `<circle cx="50" cy="50" r="13" fill="rgba(255,255,255,0.6)"/>`;
      case 'stripes': return `<g fill="${w}"><rect x="20" y="30" width="60" height="7"/><rect x="20" y="46" width="60" height="7"/><rect x="20" y="62" width="60" height="7"/></g>`;
      case 'wave': return `<path d="M10 58 Q30 38 50 58 T90 58 V100 H10 Z" fill="${w}"/>`;
      default: return `<text x="50" y="66" font-size="44" font-weight="700" text-anchor="middle" fill="${w}" font-family="Open Sans, sans-serif">${m}</text>`;
    }
  }
  // Square cover art as an SVG string (viewBox 0 0 100 100).
  function coverSVG(a) {
    return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" preserveAspectRatio="none">` +
      `<defs><linearGradient id="g" x1="0" y1="0" x2="0.35" y2="1"><stop offset="0" stop-color="${a.c[0]}"/><stop offset="1" stop-color="${a.c[1]}"/></linearGradient></defs>` +
      `<rect width="100" height="100" fill="url(#g)"/>${motif(a.m)}</svg>`;
  }
  function coverURL(a) { return 'data:image/svg+xml;utf8,' + encodeURIComponent(coverSVG(a)); }

  window.WP = {
    albums,
    coverSVG, coverURL,
    // Songs view content: tracks grouped by album (use the first four albums on screen).
    songGroups: albums.slice(0, 4),
    playlists: ['Chill 放松', 'Gym', 'Late night drive', 'J-Pop ベスト'],
    libraryStats: { albums: 128, songs: 1204 },
    nowPlaying: { album: albums[0], trackIndex: 1, title: '纸飞机与灯塔', artist: '林晓雨', position: '1:23', duration: '3:47', progress: 0.366, volume: 0.7 },
    // Synced lyrics with a translation under each line; `current` marks the line being sung
    // and `sung` is how much of it has been sung (karaoke sweep), 0..1.
    lyrics: [
      { t: '纸飞机越过旧屋顶', tr: 'A paper plane crosses the old rooftops' },
      { t: '把晚风折成一封信', tr: 'Folding the evening wind into a letter' },
      { t: '灯塔在远方眨眼睛', tr: 'The lighthouse blinks far away', current: true, sung: 0.45 },
      { t: '我数着浪花等天明', tr: 'I count the waves until dawn' },
      { t: '如果你也看见那束光', tr: 'If you can see that beam too' },
      { t: '请替我说一声晚安', tr: 'Say good night for me' },
      { t: '星星落进了口袋里', tr: 'Stars have fallen into my pocket' },
    ],
  };
})();
