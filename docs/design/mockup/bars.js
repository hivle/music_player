/* The jumping bars (spectrum analyser) for the mock: levels and drawing. Loaded before mock.js.
   Levels are not invented numbers: a two-bar loop (kick, snare, hats, bass, chords, a tune) is synthesised here, cut into
   30 ms steps and measured with an FFT, then given the fall and the caps of an old player. The loop is seamless.
   Drawing happens on whole device pixels, as the app must do it: see px(). */
(function () {
  const SR = 44100, STEP = 0.03, STEPS = 132, BEAT = STEP * STEPS / 8, FFT = 2048;
  const LO = 50, HI = 14000;               // first and last band edge, Hz
  const TILT = 4.2, TOP = -14, RANGE = 36;  // dB per octave lifted, dB of a full bar, dB from empty to full

  let audio;
  function synth() {
    const n = Math.round(SR * STEP * STEPS), o = new Float32Array(n);
    let seed = 7; const rnd = () => (seed = (seed * 16807) % 2147483647) / 1073741823.5 - 1;
    const add = (t0, len, f) => { const s = Math.round(t0 * SR); for (let i = 0; i < len * SR; i++) o[(s + i) % n] += f(i / SR); };
    const saw = (f, t, k) => { let v = 0; for (let h = 1; h <= k && h * f < 16000; h++) v += Math.sin(6.2832 * f * h * t + h) / h; return v; };
    for (let b = 0; b < 8; b++) {
      add(b * BEAT, .3, t => .85 * Math.exp(-t * 13) * Math.sin(6.2832 * (52 * t + 5 * (1 - Math.exp(-t * 34)))));
      if (b % 2) { let p = 0; add(b * BEAT, .24, t => { const w = rnd(), v = w - .55 * p; p = w; return Math.exp(-t * 17) * (.2 * v + .3 * Math.sin(6.2832 * 188 * t)); }); }
      for (let e = 0; e < 2; e++) { let p = 0; add((b + e / 2) * BEAT, .1, t => { const w = rnd(), v = w - p; p = w; return .06 * (e ? 1.3 : .7) * Math.exp(-t * (e ? 34 : 60)) * v; }); }
    }
    const root = [55, 55, 82.4, 82.4, 65.4, 65.4, 73.4, 73.4];
    for (let e = 0; e < 16; e++) if (e % 8 !== 3) add(e * BEAT / 2, .24, t => .2 * Math.exp(-t * 6) * saw(root[e >> 1] * (e % 4 === 3 ? 2 : 1), t, 7));
    [[220, 261.6, 329.6], [246.9, 329.6, 415.3], [261.6, 329.6, 392], [293.7, 370, 440]].forEach((ch, i) =>
      ch.forEach(f => add(i * 2 * BEAT, 2 * BEAT, t => .035 * Math.min(1, t * 20, (2 * BEAT - t) * 20) * saw(f, t, 14))));
    [[0, 659, 1], [1, 784, .5], [1.5, 880, 1.5], [3.5, 784, .5], [4, 1047, 1], [5, 988, .5], [5.5, 784, 1], [6.5, 880, 1.5]].forEach(([at, f, d]) =>
      add(at * BEAT, d * BEAT, t => .075 * Math.min(1, t * 60) * Math.exp(-t * 2.2) * saw(f * (1 + .004 * Math.sin(35 * t)), t, 9)));
    return o;
  }
  function power(at) {
    const re = new Float64Array(FFT), im = new Float64Array(FFT), n = audio.length;
    for (let i = 0; i < FFT; i++) {
      let r = 0; for (let b = 1, k = i; b < FFT; b <<= 1, k >>= 1) r = (r << 1) | (k & 1);
      re[r] = audio[(at - FFT / 2 + i + n) % n] * (.5 - .5 * Math.cos(6.283185 * i / FFT));
    }
    for (let len = 2; len <= FFT; len <<= 1) for (let i = 0; i < FFT; i += len) for (let k = 0; k < len / 2; k++) {
      const a = -6.283185 * k / len, c = Math.cos(a), s = Math.sin(a), p = i + k, q = p + len / 2;
      const x = re[q] * c - im[q] * s, y = re[q] * s + im[q] * c;
      re[q] = re[p] - x; im[q] = im[p] - y; re[p] += x; im[p] += y;
    }
    const m = new Float64Array(FFT / 2); for (let i = 0; i < FFT / 2; i++) m[i] = (re[i] * re[i] + im[i] * im[i]) / (FFT * FFT / 16);
    return m;
  }
  let spectra; const cache = {};
  /* → per step: { v: [level 0..1 per band], c: [cap 0..1 per band] } */
  function levels(N) {
    if (cache[N]) return cache[N];
    if (!spectra) { audio = synth(); spectra = []; for (let s = 0; s < STEPS; s++) spectra.push(power(Math.round(s * STEP * SR))); }
    const edge = i => LO * Math.pow(HI / LO, i / N);
    const raw = spectra.map(m => Array.from({ length: N }, (_, i) => {
      const a = edge(i) * FFT / SR, b = edge(i + 1) * FFT / SR, at = x => { const k = Math.floor(x); return m[k] + (m[k + 1] - m[k]) * (x - k); };
      let p = Math.max(at(a), at((a + b) / 2)); for (let k = Math.ceil(a); k < b; k++) p = Math.max(p, m[k]);
      const db = 10 * Math.log10(p + 1e-12) + TILT * Math.log2(Math.sqrt(edge(i) * edge(i + 1)) / 1000);
      return Math.max(0, Math.min(1, (db - TOP) / RANGE + 1));
    }));
    const v = new Array(N).fill(0), cap = new Array(N).fill(0), hold = new Array(N).fill(0), sp = new Array(N).fill(0), out = [];
    for (let s = 0; s < STEPS * 2; s++) {      // the first round only settles the fall
      raw[s % STEPS].forEach((x, i) => {
        v[i] = Math.max(x, v[i] - STEP / .55);                       // up at once, down: a full bar in 0.55 s
        if (v[i] >= cap[i]) { cap[i] = v[i]; hold[i] = .3; sp[i] = 0; }   // the cap waits 0.3 s, then falls faster and faster
        else if ((hold[i] -= STEP) <= 0) { sp[i] += 2.2 * STEP; cap[i] = Math.max(v[i], cap[i] - sp[i] * STEP); }
      });
      if (s >= STEPS) out.push({ v: v.slice(), c: cap.slice() });
    }
    return (cache[N] = out);
  }

  /* DIP → device pixels: never 0, halves go up */
  const S = () => window.devicePixelRatio || 1;
  const px = d => Math.max(1, Math.floor(d * S() + .5));
  /* o: { bw, bg: band width and gap; rows; ch: block height 2, cg: block gap 1; on, off (ghost, may be null), cap; grade: [[from row share, colour]…] }
     Bars are centred in the box and stand on its last whole row. */
  function draw(cv, step, o) {
    const s = S(), box = cv.parentNode.getBoundingClientRect();
    const W = Math.round(box.width * s), H = Math.round(box.height * s);
    const L = Math.round(box.left * s), T = Math.round(box.top * s);
    cv.width = W; cv.height = H; cv.style.cssText = `position:absolute;left:${L / s - box.left}px;top:${T / s - box.top}px;width:${W / s}px;height:${H / s}px`;
    /* the pitch is rounded, the gap too, and the bar or block gets the rest: at 150 % both would round up and the bars would not fit */
    const g = cv.getContext('2d'), DH = o.ch || 2, DG = o.cg || 1, bg = px(o.bg), bw = px(o.bw + o.bg) - bg, cg = px(DG), ch = px(DH + DG) - cg;
    const N = o.n || Math.floor((W + bg) / (bw + bg)), rows = Math.min(o.rows || 99, Math.floor((H + cg) / (ch + cg)));
    const x0 = Math.floor((W - (N * (bw + bg) - bg)) * .5), y1 = H - Math.floor((H - (rows * (ch + cg) - cg)) / 2);
    const f = levels(N)[((step % STEPS) + STEPS) % STEPS];
    const hue = r => { let k = o.on; (o.grade || []).forEach(([from, col]) => { if ((r + .5) / rows >= from) k = col; }); return k; };
    for (let i = 0; i < N; i++) {
      const lit = o.still ? 0 : Math.round(f.v[i] * rows), cap = o.still ? 0 : Math.round(f.c[i] * rows);
      for (let r = 0; r < rows; r++) {
        const isCap = r === cap - 1 && cap >= lit;
        const col = isCap ? (o.cap || hue(r)) : r < lit ? hue(r) : o.off;
        if (col) { g.fillStyle = col; g.fillRect(x0 + i * (bw + bg), y1 - (r + 1) * (ch + cg) + cg, bw, ch); }
      }
    }
  }
  window.BARS = { STEP, STEPS, draw, list: [],
    /* placeholder for a drawing; mock.js puts it where the bars go */
    slot(cls, o) { this.list.push(o); return `<span class="bars ${cls}"><canvas data-i="${this.list.length - 1}"></canvas></span>`; },
    paint(step) { document.querySelectorAll('.bars canvas').forEach(c => draw(c, step, this.list[c.dataset.i])); } };
})();
