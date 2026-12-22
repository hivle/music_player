/* Draws the pictures for choosing where the bars go:  node bars-shots.js <out dir> [A B C D]
   bars-options.png (every option: dark and light, with and without lyrics, mini strip) and bars-<X>.gif (the loop at real speed).
   Needs playwright, ffmpeg and ImageMagick. */
const { chromium } = require('playwright'), fs = require('fs'), path = require('path'), os = require('os'), { execFileSync: run } = require('child_process');
const out = path.resolve(process.argv[2] || '.'), only = process.argv.slice(3), OPTS = ['A', 'B', 'C', 'D'];
const url = q => `file://${__dirname}/mock.html?${q}`, tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'bars-'));
const data = b => `data:image/png;base64,${b.toString('base64')}`;
(async () => {
  const b = await chromium.launch();
  if (!only.length) {
    const p = await (await b.newContext({ viewport: { width: 380, height: 660 }, deviceScaleFactor: 2 })).newPage();
    const shot = async q => { await p.goto(url(q)); return data(await (await p.$('.win,.mini')).screenshot()); };
    let html = '';
    for (const o of OPTS) {
      const w = [], m = [];
      for (const t of ['dark', 'light']) {
        for (const l of [1, 0]) w.push(await shot(`bars=${o}&theme=${t}&lyrics=${l}&step=${l ? 52 : 35}`));
        m.push(await shot(`bars=${o}&theme=${t}&screen=mini&step=52`));
      }
      html += `<section><h1>${o}</h1><div>${w.map(s => `<img width=340 height=640 src="${s}">`).join('')}<br>${m.map(s => `<span><img width=360 height=64 src="${s}"></span>`).join('')}</div></section>`;
    }
    const s = await (await b.newContext({ viewport: { width: 1536, height: 1000 }, deviceScaleFactor: 2 })).newPage();
    await s.setContent(`<style>*{margin:0;box-sizing:border-box}body{background:#8b9097;font-size:0}section{display:flex;padding:18px 0;border-bottom:3px solid #6d727a}section:last-child{border:0}
      h1{width:104px;text-align:center;font:700 104px/110px "Open Sans",sans-serif;color:#fff}img{margin-right:16px;vertical-align:top}span{display:inline-block;width:712px;padding-top:16px;text-align:center}</style>${html}`);
    await s.screenshot({ path: path.join(tmp, 's.png'), fullPage: true });
    run('convert', [path.join(tmp, 's.png'), '-strip', '-define', 'png:compression-level=9', path.join(out, 'bars-options.png')]);
  }
  /* the animation: the top of the window four times (dark | light, with lyrics over without) and the two mini strips */
  await Promise.all((only.length ? only : OPTS).map(async o => {
    const h = o === 'C' || o === 'D' ? 234 : 194, W = 744, H = 2 * h + 64 + 32, dir = path.join(tmp, o); fs.mkdirSync(dir);
    const p = await (await b.newContext({ viewport: { width: W, height: H } })).newPage();
    const f = (q, x, y, w, hh) => `<iframe src="${url(`bars=${o}&${q}`)}" style="position:absolute;border:0;left:${x}px;top:${y}px;width:${w}px;height:${hh}px" scrolling=no></iframe>`;
    fs.writeFileSync(path.join(tmp, o + '.html'), `<body style="margin:0;background:#7d8187">${['dark', 'light'].map((t, i) =>
      f(`theme=${t}`, 18 + i * 368, 8, 340, h) + f(`theme=${t}&lyrics=0`, 18 + i * 368, 16 + h, 340, h) + f(`theme=${t}&screen=mini`, 8 + i * 368, 24 + 2 * h, 360, 64)).join('')}`);
    await p.goto(`file://${tmp}/${o}.html`);
    const fr = p.frames().slice(1);
    for (let n = 0; n < 132; n++) {
      await Promise.all(fr.map(x => x.evaluate(n => window.setStep(n), n)));
      await p.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
      await p.screenshot({ path: path.join(dir, String(n).padStart(3, '0') + '.png') });
    }
    run('ffmpeg', ['-v', 'error', '-y', '-framerate', '100/3', '-i', path.join(dir, '%03d.png'), '-vf',
      'split[a][b];[a]palettegen=stats_mode=full:max_colors=256[p];[b][p]paletteuse=dither=none:diff_mode=rectangle', '-loop', '0', path.join(out, `bars-${o}.gif`)]);
  }));
  await b.close(); fs.rmSync(tmp, { recursive: true });
})();
