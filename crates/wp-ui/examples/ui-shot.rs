//! The scenes of `ui-demo`, drawn into PNG files with no window and no
//! display: the Playlist screen, the mini window and the sheet of every
//! skin part, in light and dark, at 100 % and 150 %.
//!
//!     ui-shot [--out DIR] [--scale 1,1.5] [--theme light,dark] [--bench]
//!
//! Files are `DIR/<scene>-<theme>-<percent>.png` (`DIR` defaults to
//! `ui-shot`). `--bench` also prints how long the paints take. Windows
//! draws with Direct2D on a window: use `ui-demo` there.

#[cfg(windows)]
fn main() {
    eprintln!("ui-shot is for the software renderer (off Windows); use ui-demo here");
}

#[cfg(not(windows))]
#[path = "shared/scene.rs"]
mod scene;

#[cfg(not(windows))]
fn main() {
    shot::main();
}

#[cfg(not(windows))]
mod shot {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    /// Counts heap allocations, for `--bench`: a repaint with warm caches
    /// should make none.
    struct Counting;

    static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

    // SAFETY: forwards every call unchanged to the system allocator.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            // SAFETY: the caller's contract is the system allocator's.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: `ptr` came from `System.alloc` with this layout.
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
            // SAFETY: as for `alloc` and `dealloc`.
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    use wp_ui::geom::Rect;
    use wp_ui::gfx::{self, TextStyle};
    use wp_ui::paint::{Canvas, Painter, Surface};
    use wp_ui::theme::{self, Mode, Theme, C};
    use wp_ui::widget::Widget;

    use crate::scene::{self, MainWidgets, MiniWidgets};

    /// One frame as a window paints it: background, the handler's part,
    /// the widgets, the handler's top layer. `clip` = the part to repaint.
    fn frame(
        surf: &mut Surface,
        canvas: &mut Canvas,
        theme: Theme,
        clip: Rect,
        under: &dyn Fn(&mut Painter),
        widgets: &[&dyn Widget],
        over: &dyn Fn(&mut Painter),
    ) {
        canvas.begin_frame();
        let mut p = Painter::new(surf, canvas, theme, clip);
        p.fill_rect(clip, theme.c(C::ListBg));
        under(&mut p);
        for w in widgets {
            if w.base().visible && w.paint_bounds().intersects(&clip) {
                w.paint(&mut p);
            }
        }
        over(&mut p);
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Scene {
        Main,
        Mini,
        Parts,
    }

    impl Scene {
        fn name(self) -> &'static str {
            match self {
                Scene::Main => "main",
                Scene::Mini => "mini",
                Scene::Parts => "parts",
            }
        }

        fn size(self) -> (f32, f32) {
            match self {
                Scene::Main => (340.0, 640.0),
                Scene::Mini => (360.0, 64.0),
                Scene::Parts => scene::PARTS_SIZE,
            }
        }
    }

    struct Shot {
        main: MainWidgets,
        mini: MiniWidgets,
    }

    impl Shot {
        fn paint(
            &self,
            which: Scene,
            surf: &mut Surface,
            canvas: &mut Canvas,
            t: Theme,
            clip: Rect,
        ) {
            let (w, h) = which.size();
            let border = |p: &mut Painter| wp_ui::skin::window_border(p, w, h);
            match which {
                Scene::Main => frame(
                    surf,
                    canvas,
                    t,
                    clip,
                    &|p| scene::paint_main(p, h),
                    &self.main.all(),
                    &border,
                ),
                Scene::Mini => frame(
                    surf,
                    canvas,
                    t,
                    clip,
                    &|p| scene::paint_mini(p, w, h),
                    &self.mini.all(),
                    &border,
                ),
                Scene::Parts => frame(surf, canvas, t, clip, &scene::paint_parts, &[], &|_| {}),
            }
        }
    }

    // ---- PNG (stored deflate blocks: no compression, no dependency) ----

    fn crc32(data: &[u8], mut crc: u32) -> u32 {
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        crc
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(data);
        let crc = crc32(data, crc32(kind, 0xFFFF_FFFF)) ^ 0xFFFF_FFFF;
        out.extend(crc.to_be_bytes());
    }

    /// An opaque RGB PNG of premultiplied BGRA pixels (over black).
    fn png(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity((w * h * 3 + h) as usize);
        for row in bgra.chunks_exact(w as usize * 4) {
            raw.push(0);
            for p in row.chunks_exact(4) {
                raw.extend([p[2], p[1], p[0]]);
            }
        }
        let mut z = vec![0x78, 0x01];
        let mut blocks = raw.chunks(65535).peekable();
        while let Some(b) = blocks.next() {
            z.push(blocks.peek().is_none() as u8);
            z.extend((b.len() as u16).to_le_bytes());
            z.extend((!(b.len() as u16)).to_le_bytes());
            z.extend(b);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &v in &raw {
            a = (a + v as u32) % 65521;
            b = (b + a) % 65521;
        }
        z.extend((b << 16 | a).to_be_bytes());
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::new();
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    fn arg_value(args: &[String], name: &str) -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    }

    fn ms(t: Instant) -> f64 {
        t.elapsed().as_secs_f64() * 1e3
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        let out = arg_value(&args, "--out").unwrap_or_else(|| "ui-shot".into());
        let scales: Vec<f32> = arg_value(&args, "--scale")
            .unwrap_or_else(|| "1,1.5".into())
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        let themes = arg_value(&args, "--theme").unwrap_or_else(|| "light,dark".into());
        let bench = args.iter().any(|a| a == "--bench");
        if let Err(e) = std::fs::create_dir_all(&out) {
            eprintln!("ui-shot: cannot create {out}: {e}");
            std::process::exit(1);
        }

        // The first text measured lists the system fonts and opens the UI
        // font: the start-up cost of text.
        let t0 = Instant::now();
        let font = gfx::ui_font();
        let listed = ms(t0);
        let t1 = Instant::now();
        gfx::measure("WinPlayer 放松", &TextStyle::new(12.0));
        if bench {
            println!(
                "fonts: listed in {listed:.1} ms, first measure {:.1} ms, UI font {font:?}",
                ms(t1)
            );
        }
        let t2 = Instant::now();
        let shot = Shot {
            main: MainWidgets::new(0.45, 0.7),
            mini: MiniWidgets::new(),
        };
        if bench {
            println!("widgets built in {:.1} ms", ms(t2));
        }

        for theme_name in themes.split(',') {
            let (mode, theme) = match theme_name.trim() {
                "dark" => (Mode::Dark, Theme::DARK),
                _ => (Mode::Light, Theme::LIGHT),
            };
            // What `ui-demo --theme` does: texts that name the skin follow.
            theme::set_mode(mode);
            for &scale in &scales {
                for which in [Scene::Main, Scene::Mini, Scene::Parts] {
                    let (w, h) = which.size();
                    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
                    let mut surf = Surface::new(pw, ph, scale);
                    let mut canvas = Canvas::default();
                    let full = Rect::new(0.0, 0.0, w, h);
                    let t = Instant::now();
                    shot.paint(which, &mut surf, &mut canvas, theme, full);
                    let first = ms(t);
                    if bench {
                        // Steady state: every cache warm.
                        let n = 50;
                        let before = ALLOCATIONS.load(Ordering::Relaxed);
                        let t = Instant::now();
                        for _ in 0..n {
                            shot.paint(which, &mut surf, &mut canvas, theme, full);
                        }
                        let again = ms(t) / n as f64;
                        let allocs = (ALLOCATIONS.load(Ordering::Relaxed) - before) / n;
                        // A karaoke step: a sliver of the lyric line.
                        let sliver = Rect::xywh(120.0, 105.0, 4.0, 22.0);
                        let t = Instant::now();
                        for _ in 0..n {
                            shot.paint(which, &mut surf, &mut canvas, theme, sliver);
                        }
                        println!(
                            "{:5} {:5} {:>3.0}%  {pw}x{ph}: first {first:6.2} ms, repaint {again:6.2} ms ({allocs} allocations), 4x22 sliver {:6.3} ms",
                            which.name(),
                            theme_name,
                            scale * 100.0,
                            ms(t) / n as f64
                        );
                    }
                    let name = format!(
                        "{}-{}-{:.0}.png",
                        which.name(),
                        theme_name.trim(),
                        scale * 100.0
                    );
                    let path = Path::new(&out).join(name);
                    if let Err(e) = std::fs::write(&path, png(pw, ph, surf.data())) {
                        eprintln!("ui-shot: cannot write {}: {e}", path.display());
                        std::process::exit(1);
                    }
                }
            }
        }
        gfx::shutdown();
    }
}
