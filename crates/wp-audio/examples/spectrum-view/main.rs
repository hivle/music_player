//! spectrum-view: what the bars show for a file, to judge the mapping.
//!
//! ```text
//! spectrum-view [--bands N] [--fps N] [--from S] [--seconds S] [--png FILE] <file | synthetic>
//! ```
//!
//! Prints, per band, the average level, how much it moves and how often it
//! hits the top. `--png` also writes the frames, one small picture each, left
//! to right and top to bottom. Instead of a file: `pop`, `acoustic`, `bass`,
//! `speech`, `wall`, `pink`, `white`, `sweep` (invented sound made here).

mod synth;

use std::path::Path;

use wp_audio::spectrum::Spectrum;

const USAGE: &str = "usage: spectrum-view [--bands N] [--fps N] [--from S] [--seconds S] \
                     [--png FILE] <file | pop | acoustic | bass | speech | wall | pink | white | sweep>";
const SYNTH_RATE: f32 = 48_000.0;
/// Frames beside each other, and a frame's height and margin in pixels.
const COLUMNS: usize = 10;
const HEIGHT: usize = 48;
const MARGIN: usize = 6;
/// A bar and the gap after it.
const BAR: usize = 5;

struct Args {
    bands: usize,
    fps: f32,
    from: f32,
    seconds: f32,
    png: Option<String>,
    input: String,
}

fn parse() -> Option<Args> {
    let mut a = Args {
        bands: 20,
        fps: 30.0,
        from: 0.0,
        seconds: 8.0,
        png: None,
        input: String::new(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--bands" => a.bands = it.next()?.parse().ok()?,
            "--fps" => a.fps = it.next()?.parse().ok().filter(|f| *f > 0.0)?,
            "--from" => a.from = it.next()?.parse().ok()?,
            "--seconds" => a.seconds = it.next()?.parse().ok()?,
            "--png" => a.png = Some(it.next()?),
            _ if arg.starts_with('-') || !a.input.is_empty() => return None,
            _ => a.input = arg,
        }
    }
    (!a.input.is_empty()).then_some(a)
}

/// Mono samples and their rate.
fn load(a: &Args) -> Result<(Vec<f32>, f32), String> {
    let r = SYNTH_RATE;
    let s = a.from + a.seconds;
    let all = match a.input.as_str() {
        "pop" => synth::pop(r, s),
        "acoustic" => synth::acoustic(r, s),
        "bass" => synth::bass(r, s),
        "speech" => synth::speech(r, s),
        "wall" => synth::wall(r, s),
        "pink" => synth::pink(r, 0.5, s),
        "white" => synth::white(r, 0.3, s),
        "sweep" => synth::sweep(r, 30.0, 20_000.0, 0.5, s),
        file => return decode(Path::new(file), a.from, a.seconds),
    };
    Ok((all[(a.from * r) as usize..].to_vec(), r))
}

fn decode(path: &Path, from: f32, seconds: f32) -> Result<(Vec<f32>, f32), String> {
    let mut dec = wp_audio::decoder::open(path).map_err(|e| e.to_string())?;
    let (rate, channels) = (
        dec.info().sample_rate as f32,
        dec.info().channels.max(1) as usize,
    );
    if from > 0.0 && !dec.seek((from * rate) as u64) {
        return Err("cannot seek in this file".to_owned());
    }
    let mut buf = vec![0f32; 4096 * channels];
    let mut mono = Vec::new();
    while (mono.len() as f32) < seconds * rate {
        let n = dec.read(&mut buf);
        if n == 0 {
            break;
        }
        for f in buf[..n * channels].chunks_exact(channels) {
            mono.push(f.iter().sum::<f32>() / channels as f32);
        }
    }
    Ok((mono, rate))
}

fn main() {
    let Some(args) = parse() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    if let Err(e) = run(&args) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn run(args: &Args) -> Result<(), String> {
    let (samples, rate) = load(args)?;
    let mut bars = Spectrum::new(args.bands);
    let n = bars.levels().len();
    let dt = 1.0 / args.fps;
    let mut frames: Vec<(Vec<f32>, Vec<f32>)> = Vec::new();
    for i in 1..=(samples.len() as f32 / rate * args.fps) as usize {
        let now = ((i as f32 * dt * rate) as usize).min(samples.len());
        bars.update(&samples[..now], rate, dt);
        frames.push((bars.levels().to_vec(), bars.peaks().to_vec()));
    }
    // The first second is left out: the range settles.
    let settled = &frames[(args.fps as usize).min(frames.len())..];
    let edges = bars.band_edges(rate);
    let count = settled.len().max(1) as f32;
    println!("   band from Hz   average      low 10%  high 10%   at the top");
    for b in 0..n {
        let mut v: Vec<f32> = settled.iter().map(|(l, _)| l[b]).collect();
        v.sort_by(f32::total_cmp);
        let at = |q: f32| v.get((q * (count - 1.0)) as usize).copied().unwrap_or(0.0);
        let average = v.iter().sum::<f32>() / count;
        let top = v.iter().filter(|x| **x >= 0.99).count() as f32 / count;
        let bar = "#".repeat((average * 30.0).round() as usize);
        println!(
            "{b:7} {:7.0} {average:9.2} {:12.2} {:9.2} {:11.1} %  {bar}",
            edges[b],
            at(0.1),
            at(0.9),
            top * 100.0
        );
    }
    if let Some(png) = &args.png {
        let (width, height, pixels) = draw(&frames, n);
        std::fs::write(png, encode_png(width, height, &pixels)).map_err(|e| e.to_string())?;
        println!("{} frames in {png}", frames.len());
    }
    Ok(())
}

/// Grey pixels: every frame as a small picture.
fn draw(frames: &[(Vec<f32>, Vec<f32>)], bands: usize) -> (usize, usize, Vec<u8>) {
    let (cell_w, cell_h) = (bands * BAR + MARGIN, HEIGHT + MARGIN);
    let width = COLUMNS * cell_w + MARGIN;
    let height = frames.len().div_ceil(COLUMNS) * cell_h + MARGIN;
    let mut px = vec![40u8; width * height];
    for (i, (levels, peaks)) in frames.iter().enumerate() {
        let left = MARGIN + i % COLUMNS * cell_w;
        let bottom = (i / COLUMNS + 1) * cell_h - 1;
        for b in 0..bands {
            let tall = (levels[b] * (HEIGHT - 1) as f32).round() as usize;
            let cap = (peaks[b] * (HEIGHT - 1) as f32).round() as usize;
            for x in left + b * BAR..left + b * BAR + BAR - 1 {
                for y in 0..HEIGHT {
                    px[(bottom - y) * width + x] = match y {
                        y if y == cap => 255,
                        y if y < tall => 170,
                        _ => 15,
                    };
                }
            }
        }
    }
    (width, height, px)
}

/// An 8-bit grey PNG, stored without compression.
fn encode_png(width: usize, height: usize, pixels: &[u8]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let mut crc = !0u32;
        for &b in &out[start..] {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        out.extend((!crc).to_be_bytes());
    }
    let mut raw = Vec::with_capacity((width + 1) * height);
    for row in pixels.chunks_exact(width) {
        raw.push(0); // no filter
        raw.extend(row);
    }
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65_535).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        zlib.extend((block.len() as u16).to_le_bytes());
        zlib.extend((!(block.len() as u16)).to_le_bytes());
        zlib.extend(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &v in &raw {
        a = (a + u32::from(v)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend(((b << 16) | a).to_be_bytes());

    let mut header = Vec::new();
    header.extend((width as u32).to_be_bytes());
    header.extend((height as u32).to_be_bytes());
    header.extend([8, 0, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    png
}
