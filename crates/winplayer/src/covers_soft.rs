//! The portable cover codec (`covers::soft_codec`): what [`wic_codec`] does
//! on Windows, done with the `image` crate where there is no WIC.
//!
//! Same contract as the WIC codec:
//!
//! * the format is recognised from the bytes, never from a name. Only JPEG
//!   and PNG are built in (WIC also reads BMP, GIF and WebP; those covers
//!   show the placeholder here);
//! * the middle square of the picture is scaled down to the box, and never
//!   enlarged;
//! * the result is premultiplied BGRA, rows tightly packed;
//! * EXIF orientation is **not** applied (WIC hands out the stored pixels
//!   too), and no colour profile is applied;
//! * thumbnails are baseline JPEG at quality 90 (WIC's default, 0.9).
//!
//! Downscaling uses a Catmull-Rom (cubic) filter whose support grows with the
//! scale factor, the counterpart of WIC's "high quality cubic" (reductions
//! of four times or more first average blocks of pixels down to twice the
//! target size, which is much faster and looks the same). Pictures with
//! an alpha channel are premultiplied before they are scaled, so transparent
//! pixels do not bleed their colour into the edges.
//!
//! A cover is arbitrary user data: anything that is not a decodable picture,
//! and any picture whose decoded pixels would need more than
//! [`MAX_DECODED_BYTES`], gives `None`. Decoder panics are caught here.
//!
//! [`wic_codec`]: super#wic-codec-windows

use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageReader, Limits};

use super::{middle_square, Bitmap, CodecFactory, CoverCodec};

/// The most memory the decoded picture (before scaling) may take: 256 MiB,
/// which is 64 megapixels with alpha or 85 without. Larger pictures are not
/// decoded.
pub const MAX_DECODED_BYTES: u64 = 256 << 20;

/// JPEG quality of disk thumbnails, 1..=100 (WIC's default is 0.9).
pub const THUMBNAIL_QUALITY: u8 = 90;

struct Soft;

/// A factory for [`super::CoverCache::new`]. On Linux it also lowers the
/// worker thread's priority (the WIC factory puts its thread in background
/// mode), so decoding never competes with the UI or the audio threads.
pub fn factory() -> CodecFactory {
    Box::new(|| {
        lower_thread_priority();
        Some(Box::new(Soft) as Box<dyn CoverCodec>)
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn lower_thread_priority() {
    // SAFETY: a plain system call. On Linux the nice value belongs to the
    // thread, and `who` 0 means the calling thread; failure is harmless.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
}

// Elsewhere `setpriority` would change the whole process.
#[cfg(not(target_os = "linux"))]
pub(crate) fn lower_thread_priority() {}

/// `c * a / 255`, rounded.
fn mul_alpha(c: u8, a: u8) -> u8 {
    ((u32::from(c) * u32::from(a) + 127) / 255) as u8
}

fn decode_inner(bytes: &[u8], box_px: u32) -> Option<Bitmap> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    // The decoder's own working memory, on top of the picture.
    limits.max_alloc = Some(2 * MAX_DECODED_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (sw, sh) = decoder.dimensions();
    if sw == 0 || sh == 0 || decoder.total_bytes() > MAX_DECODED_BYTES {
        return None;
    }
    let img = DynamicImage::from_decoder(decoder).ok()?;
    // (The stored pixels as they are: no EXIF rotation, like WIC.)
    let (x, y, side) = middle_square(sw, sh);
    let to = side.min(box_px).max(1);
    let img = if (sw, sh) == (side, side) {
        img
    } else {
        img.crop_imm(x, y, side, side)
    };
    let scale = |img: DynamicImage| {
        if to == side {
            return img;
        }
        // A large reduction in two steps: average blocks of pixels down to
        // twice the size (fast, and every source pixel counts), then the
        // cubic filter. Filtering a 3000 px cover directly takes ten times
        // as long for the same picture.
        let mid = to.saturating_mul(2);
        let img = if mid <= side / 2 {
            img.thumbnail_exact(mid, mid)
        } else {
            img
        };
        img.resize_exact(to, to, FilterType::CatmullRom)
    };
    let mut bgra = Vec::with_capacity(to as usize * to as usize * 4);
    if img.color().has_alpha() {
        let mut rgba = img.into_rgba8();
        for p in rgba.pixels_mut() {
            let a = p.0[3];
            p.0 = [
                mul_alpha(p.0[0], a),
                mul_alpha(p.0[1], a),
                mul_alpha(p.0[2], a),
                a,
            ];
        }
        let small = scale(DynamicImage::ImageRgba8(rgba)).into_rgba8();
        for p in small.pixels() {
            let [r, g, b, a] = p.0;
            // The cubic filter can overshoot: keep colour <= alpha.
            bgra.extend_from_slice(&[b.min(a), g.min(a), r.min(a), a]);
        }
    } else {
        // Scaled in its own format (8 or 16 bit, grey or RGB): no full-size
        // copy of a large picture.
        let small = scale(img).into_rgb8();
        for p in small.pixels() {
            let [r, g, b] = p.0;
            bgra.extend_from_slice(&[b, g, r, 255]);
        }
    }
    if bgra.len() != to as usize * to as usize * 4 {
        return None;
    }
    Some(Bitmap { w: to, h: to, bgra })
}

fn write_inner(bmp: &Bitmap, file: &str) -> Option<()> {
    let n = (bmp.w as usize)
        .checked_mul(bmp.h as usize)?
        .checked_mul(4)?;
    if n == 0 || bmp.bgra.len() < n {
        return None;
    }
    // JPEG has no alpha: the premultiplied colour is written as it is, which
    // is the cover over black (covers are opaque).
    let mut rgb = Vec::with_capacity(n / 4 * 3);
    for q in bmp.bgra[..n].chunks_exact(4) {
        rgb.extend_from_slice(&[q[2], q[1], q[0]]);
    }
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, THUMBNAIL_QUALITY)
        .encode(&rgb, bmp.w, bmp.h, ExtendedColorType::Rgb8)
        .ok()?;
    std::fs::write(file, out).ok()
}

impl CoverCodec for Soft {
    fn decode(&mut self, bytes: &[u8], box_px: u32) -> Option<Bitmap> {
        catch_unwind(AssertUnwindSafe(|| decode_inner(bytes, box_px)))
            .ok()
            .flatten()
    }

    fn write_thumbnail(&mut self, bmp: &Bitmap, file: &str) -> bool {
        catch_unwind(AssertUnwindSafe(|| write_inner(bmp, file)))
            .ok()
            .flatten()
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{jpeg_size, thumb_name, Cover, CoverCache, CoverState};
    use super::*;
    use crate::app::testutil::TempDir;
    use image::codecs::png::PngEncoder;
    use image::{ImageBuffer, ImageEncoder, Luma, Rgb, Rgba};
    use std::sync::mpsc;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use wp_core::paths;

    // ---- fixtures, made here -------------------------------------------

    /// A picture whose colour depends on the position: red grows to the
    /// right, green downwards, blue is constant.
    fn gradient(w: u32, h: u32) -> ImageBuffer<Rgb<u8>, Vec<u8>> {
        ImageBuffer::from_fn(w, h, |x, y| {
            Rgb([
                (x * 255 / w.max(2).saturating_sub(1).max(1)) as u8,
                (y * 255 / h.max(2).saturating_sub(1).max(1)) as u8,
                0x40,
            ])
        })
    }

    fn solid(w: u32, h: u32, rgb: [u8; 3]) -> ImageBuffer<Rgb<u8>, Vec<u8>> {
        ImageBuffer::from_pixel(w, h, Rgb(rgb))
    }

    fn jpeg(img: &ImageBuffer<Rgb<u8>, Vec<u8>>) -> Vec<u8> {
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 95)
            .encode(
                img.as_raw(),
                img.width(),
                img.height(),
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        out
    }

    fn png(raw: &[u8], w: u32, h: u32, color: ExtendedColorType) -> Vec<u8> {
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(raw, w, h, color)
            .unwrap();
        out
    }

    fn png_rgb(img: &ImageBuffer<Rgb<u8>, Vec<u8>>) -> Vec<u8> {
        png(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgb8,
        )
    }

    fn decode(bytes: &[u8], box_px: u32) -> Option<Bitmap> {
        Soft.decode(bytes, box_px)
    }

    fn pixel(b: &Bitmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * b.w + x) * 4) as usize;
        [b.bgra[i], b.bgra[i + 1], b.bgra[i + 2], b.bgra[i + 3]]
    }

    fn channels(rgb: u32) -> [i32; 3] {
        [
            (rgb >> 16) as i32,
            (rgb >> 8 & 0xff) as i32,
            (rgb & 0xff) as i32,
        ]
    }

    /// Average colours differ by at most `tol` per channel.
    fn assert_colour_near(got: Option<u32>, want: u32, tol: i32, what: &str) {
        let got = got.unwrap_or_else(|| panic!("{what}: no colour"));
        for (g, w) in channels(got).iter().zip(channels(want)) {
            assert!(
                (g - w).abs() <= tol,
                "{what}: {got:06x} is not near {want:06x}"
            );
        }
    }

    /// The exact average of an RGB picture, as `0xRRGGBB`.
    fn true_average(img: &ImageBuffer<Rgb<u8>, Vec<u8>>) -> u32 {
        let mut sum = [0u64; 3];
        for p in img.pixels() {
            for (s, c) in sum.iter_mut().zip(p.0) {
                *s += u64::from(c);
            }
        }
        let n = u64::from(img.width()) * u64::from(img.height());
        let c = |v: u64| ((v + n / 2) / n) as u32;
        c(sum[0]) << 16 | c(sum[1]) << 8 | c(sum[2])
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    /// Rewrites the size a JPEG declares (its first SOF0 marker).
    fn jpeg_with_declared_size(mut bytes: Vec<u8>, w: u16, h: u16) -> Vec<u8> {
        let i = bytes
            .windows(2)
            .position(|m| m == [0xFF, 0xC0])
            .expect("baseline JPEG");
        // FF C0, length (2), precision (1), height (2), width (2).
        bytes[i + 5..i + 7].copy_from_slice(&h.to_be_bytes());
        bytes[i + 7..i + 9].copy_from_slice(&w.to_be_bytes());
        bytes
    }

    /// Rewrites the size a PNG declares (IHDR, with a correct checksum).
    fn png_with_declared_size(mut bytes: Vec<u8>, w: u32, h: u32) -> Vec<u8> {
        assert_eq!(&bytes[12..16], b"IHDR");
        bytes[16..20].copy_from_slice(&w.to_be_bytes());
        bytes[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = crc32(&bytes[12..29]);
        bytes[29..33].copy_from_slice(&crc.to_be_bytes());
        bytes
    }

    /// A minimal EXIF block (TIFF, little endian) with one tag: Orientation.
    fn exif_orientation(value: u16) -> Vec<u8> {
        let mut t = b"II*\0".to_vec();
        t.extend_from_slice(&8u32.to_le_bytes()); // offset of the first IFD
        t.extend_from_slice(&1u16.to_le_bytes()); // one entry
        t.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation
        t.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        t.extend_from_slice(&1u32.to_le_bytes()); // count
        t.extend_from_slice(&value.to_le_bytes());
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
        t
    }

    // ---- decoding ------------------------------------------------------

    #[test]
    fn the_middle_square_is_scaled_down_to_the_box() {
        for ((sw, sh), box_px, want) in [
            ((600, 600), 128, 128),
            ((600, 400), 128, 128),
            ((400, 600), 128, 128),
            ((300, 200), 256, 200), // never enlarged
            ((20, 10), 64, 10),
            ((1, 1), 512, 1),
            ((40, 30), 0, 1), // a degenerate box
        ] {
            let img = gradient(sw, sh);
            for (kind, bytes) in [("jpeg", jpeg(&img)), ("png", png_rgb(&img))] {
                let b = decode(&bytes, box_px).unwrap_or_else(|| panic!("{kind} {sw}x{sh}"));
                assert_eq!((b.w, b.h), (want, want), "{kind} {sw}x{sh} in {box_px}");
                assert_eq!(b.bgra.len(), (b.w * b.h * 4) as usize);
            }
        }
        assert_eq!(middle_square(1280, 720), (280, 0, 720));
        assert_eq!(middle_square(3, 6), (0, 1, 3));
    }

    /// A wide picture is not squeezed: a disc in its middle stays one, and
    /// what is at the sides is not there.
    #[test]
    fn a_wide_cover_is_cut_not_squeezed() {
        for turned in [false, true] {
            let (w, h) = if turned { (720, 1280) } else { (1280, 720) };
            let img = ImageBuffer::from_fn(w, h, |x, y| {
                let (dx, dy) = (x as i32 - w as i32 / 2, y as i32 - h as i32 / 2);
                if dx.abs().max(dy.abs()) > 380 {
                    Rgb([255u8, 0, 0])
                } else if dx * dx + dy * dy < 300 * 300 {
                    Rgb([255, 255, 255])
                } else {
                    Rgb([0, 0, 0])
                }
            });
            let b = decode(&png_rgb(&img), 128).unwrap();
            let white = |x, y| pixel(&b, x, y)[1] > 128;
            let across = (0..128).filter(|&x| white(x, 64)).count() as i32;
            let down = (0..128).filter(|&y| white(64, y)).count() as i32;
            assert!((across - down).abs() <= 1 && (105..=108).contains(&across));
            let red = |q: &[u8]| q[2] > 128 && q[1] < 100;
            assert!(!b.bgra.chunks_exact(4).any(red));
        }
    }

    #[test]
    fn output_is_opaque_bgra() {
        // Lossless, not scaled: the bytes are exactly B, G, R, 255.
        let img = solid(20, 20, [0x33, 0x66, 0x99]);
        let b = decode(&png_rgb(&img), 64).unwrap();
        assert_eq!((b.w, b.h), (20, 20));
        for q in b.bgra.chunks_exact(4) {
            assert_eq!(q, [0x99, 0x66, 0x33, 255]);
        }
        assert_eq!(b.average_color(), Some(0x336699));
        // The picture is not mirrored or turned: the corners stay put.
        let g = gradient(16, 16);
        let b = decode(&png_rgb(&g), 64).unwrap();
        assert_eq!(pixel(&b, 0, 0), [0x40, 0, 0, 255]);
        assert_eq!(pixel(&b, 15, 0), [0x40, 0, 255, 255]);
        assert_eq!(pixel(&b, 0, 15), [0x40, 255, 0, 255]);
        assert_eq!(pixel(&b, 15, 15), [0x40, 255, 255, 255]);
    }

    #[test]
    fn downscaling_keeps_the_average_colour() {
        let img = gradient(600, 600);
        let want = true_average(&img);
        for (kind, bytes) in [("jpeg", jpeg(&img)), ("png", png_rgb(&img))] {
            for box_px in super::super::BUCKETS {
                let b = decode(&bytes, box_px).unwrap();
                assert_eq!((b.w, b.h), (box_px, box_px));
                assert_colour_near(b.average_color(), want, 3, &format!("{kind} {box_px}"));
                assert!(b.bgra.chunks_exact(4).all(|q| q[3] == 255));
            }
            // The gradient survives: left is dark red, right is bright red;
            // top has little green, bottom a lot.
            let b = decode(&bytes, 64).unwrap();
            let (l, r) = (pixel(&b, 1, b.h / 2), pixel(&b, b.w - 2, b.h / 2));
            assert!(l[2] < 20 && r[2] > 235, "{kind}: {l:?} {r:?}");
            let (t, bot) = (pixel(&b, b.w / 2, 1), pixel(&b, b.w / 2, b.h - 2));
            assert!(t[1] < 20 && bot[1] > 235, "{kind}: {t:?} {bot:?}");
        }
        // A fine checkerboard averages to grey (a proper filter, not point
        // sampling, which would give black or white).
        let checker = ImageBuffer::from_fn(512, 512, |x, y| {
            if (x + y) % 2 == 0 {
                Rgb([255u8, 255, 255])
            } else {
                Rgb([0, 0, 0])
            }
        });
        let b = decode(&png_rgb(&checker), 64).unwrap();
        for q in b.bgra.chunks_exact(4) {
            assert!(q[..3].iter().all(|&c| (120..=136).contains(&c)), "{q:?}");
        }
    }

    #[test]
    fn alpha_is_premultiplied() {
        // Half-transparent red, lossless and not scaled.
        let half = ImageBuffer::from_pixel(8, 8, Rgba([255u8, 0, 0, 128]));
        let b = decode(&png(half.as_raw(), 8, 8, ExtendedColorType::Rgba8), 32).unwrap();
        assert!(b.bgra.chunks_exact(4).all(|q| q == [0, 0, 128, 128]));
        assert_eq!(b.average_color(), Some(0xff0000));
        // Fully transparent: nothing left, and no average colour.
        let clear = ImageBuffer::from_pixel(8, 8, Rgba([200u8, 100, 50, 0]));
        let b = decode(&png(clear.as_raw(), 8, 8, ExtendedColorType::Rgba8), 32).unwrap();
        assert!(b.bgra.iter().all(|&c| c == 0));
        assert_eq!(b.average_color(), None);
        // Scaled: an opaque blue disc on transparent green. The transparent
        // green must not tint the edge, and colour never exceeds alpha.
        let disc = ImageBuffer::from_fn(400, 400, |x, y| {
            let (dx, dy) = (x as i32 - 200, y as i32 - 200);
            if dx * dx + dy * dy < 150 * 150 {
                Rgba([0u8, 0, 255, 255])
            } else {
                Rgba([0, 255, 0, 0])
            }
        });
        let b = decode(&png(disc.as_raw(), 400, 400, ExtendedColorType::Rgba8), 64).unwrap();
        assert_eq!((b.w, b.h), (64, 64));
        assert_eq!(pixel(&b, 32, 32), [255, 0, 0, 255]);
        assert_eq!(pixel(&b, 0, 0), [0, 0, 0, 0]);
        let mut edge = 0;
        for q in b.bgra.chunks_exact(4) {
            assert!(q[0] <= q[3] && q[1] <= q[3] && q[2] <= q[3], "{q:?}");
            assert!(q[1] <= 2, "green bled in: {q:?}");
            edge += usize::from(q[3] > 0 && q[3] < 255);
        }
        assert!(edge > 0, "the edge is anti-aliased");
        assert_colour_near(b.average_color(), 0x0000ff, 2, "disc");
        // Grey with alpha.
        let la = ImageBuffer::from_pixel(4, 4, image::LumaA([200u8, 51]));
        let b = decode(&png(la.as_raw(), 4, 4, ExtendedColorType::La8), 32).unwrap();
        assert!(b.bgra.chunks_exact(4).all(|q| q == [40, 40, 40, 51]));
    }

    #[test]
    fn other_pixel_formats_become_bgra() {
        // 8-bit grey.
        let grey = ImageBuffer::from_fn(100, 100, |x, _| Luma([if x < 50 { 40u8 } else { 200 }]));
        let b = decode(&png(grey.as_raw(), 100, 100, ExtendedColorType::L8), 32).unwrap();
        assert_eq!((b.w, b.h), (32, 32));
        assert_eq!(pixel(&b, 2, 8), [40, 40, 40, 255]);
        assert_eq!(pixel(&b, 29, 8), [200, 200, 200, 255]);
        // A grey JPEG.
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 95)
            .encode(grey.as_raw(), 100, 100, ExtendedColorType::L8)
            .unwrap();
        let b = decode(&out, 512).unwrap();
        assert_eq!((b.w, b.h), (100, 100));
        let q = pixel(&b, 10, 10);
        assert!(q[0] == q[1] && q[1] == q[2] && (38..=42).contains(&q[0]) && q[3] == 255);
        // 16-bit RGB, written big endian as PNG wants it.
        let deep: Vec<u8> = (0..30 * 20)
            .flat_map(|_| [0x33u8, 0x33, 0x66, 0x66, 0x99, 0x99])
            .collect();
        let b = decode(&png(&deep, 30, 20, ExtendedColorType::Rgb16), 512).unwrap();
        assert!(b.bgra.chunks_exact(4).all(|q| q == [0x99, 0x66, 0x33, 255]));
        let b = decode(&png(&deep, 30, 20, ExtendedColorType::Rgb16), 10).unwrap();
        assert_eq!((b.w, b.h), (10, 10));
        assert!(b.bgra.chunks_exact(4).all(|q| q == [0x99, 0x66, 0x33, 255]));
        // 16-bit RGBA.
        let deep_a: Vec<u8> = (0..6 * 6)
            .flat_map(|_| [0xFFu8, 0xFF, 0, 0, 0, 0, 0x80, 0x80])
            .collect();
        let b = decode(&png(&deep_a, 6, 6, ExtendedColorType::Rgba16), 512).unwrap();
        assert!(b.bgra.chunks_exact(4).all(|q| q == [0, 0, 128, 128]));
    }

    #[test]
    fn exif_orientation_is_not_applied() {
        // WIC returns the stored pixels whatever the Orientation tag says;
        // so does this codec ("rotate 90" would turn the gradient).
        let img = gradient(40, 40);
        let mut out = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut out, 95);
        enc.set_exif_metadata(exif_orientation(6)).unwrap();
        enc.encode(img.as_raw(), 40, 40, ExtendedColorType::Rgb8)
            .unwrap();
        assert!(out.windows(4).any(|w| w == b"Exif"));
        let b = decode(&out, 512).unwrap();
        assert_eq!((b.w, b.h), (40, 40));
        let (l, r) = (pixel(&b, 1, 20), pixel(&b, 38, 20));
        assert!(l[2] < 30 && r[2] > 225, "{l:?} {r:?}");
    }

    #[test]
    fn what_is_not_a_picture_is_refused() {
        let good_jpeg = jpeg(&gradient(64, 48));
        let good_png = png_rgb(&gradient(64, 48));
        for (what, bytes) in [
            ("empty", Vec::new()),
            ("one byte", vec![0xFF]),
            ("text", b"not an image at all, just words".to_vec()),
            ("zeros", vec![0u8; 4096]),
            ("jpeg magic only", vec![0xFF, 0xD8, 0xFF]),
            ("png magic only", good_png[..8].to_vec()),
            ("png header only", good_png[..33].to_vec()),
            // Formats WIC reads and this codec does not.
            ("bmp", b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec()),
            (
                "gif",
                b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff;".to_vec(),
            ),
            ("webp", b"RIFF\x1a\0\0\0WEBPVP8 \x0e\0\0\0".to_vec()),
            (
                "the fake codec's",
                super::super::fake::image(4, 4, 0x123456),
            ),
        ] {
            for box_px in [32, 512] {
                assert_eq!(decode(&bytes, box_px), None, "{what}");
            }
        }
        // Cut short anywhere, or with bytes damaged: never a panic, and
        // whatever comes out is a well-formed bitmap inside the box.
        let check = |bytes: &[u8], what: &str| {
            if let Some(b) = decode(bytes, 32) {
                assert!(b.w >= 1 && b.h >= 1 && b.w <= 32 && b.h <= 32, "{what}");
                assert_eq!(b.bgra.len(), (b.w * b.h * 4) as usize, "{what}");
            }
        };
        for (kind, good) in [("jpeg", &good_jpeg), ("png", &good_png)] {
            for cut in (0..good.len()).step_by(good.len() / 60 + 1) {
                check(&good[..cut], &format!("{kind} cut at {cut}"));
            }
            let mut seed = 0x2545_F491u32;
            for round in 0..300 {
                let mut bad = good.clone();
                for _ in 0..=round % 4 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let at = (seed >> 8) as usize % bad.len();
                    bad[at] = (seed >> 24) as u8;
                }
                check(&bad, &format!("{kind} damaged, round {round}"));
            }
        }
    }

    #[test]
    fn huge_pictures_are_refused_quickly() {
        let start = Instant::now();
        let small_jpeg = jpeg(&gradient(64, 64));
        let small_png = png_rgb(&gradient(64, 64));
        // 65535 x 65535 would be 12 GiB of pixels.
        let huge = jpeg_with_declared_size(small_jpeg.clone(), 65_535, 65_535);
        assert_eq!(decode(&huge, 512), None);
        // Just over the cap: 9500 x 9500 RGB = 258 MiB.
        let over = jpeg_with_declared_size(small_jpeg.clone(), 9_500, 9_500);
        assert_eq!(decode(&over, 32), None);
        // Zero-sized.
        assert_eq!(
            decode(&jpeg_with_declared_size(small_jpeg.clone(), 0, 64), 32),
            None
        );
        assert_eq!(
            decode(&jpeg_with_declared_size(small_jpeg, 64, 0), 32),
            None
        );
        for (w, h) in [
            (u32::MAX, u32::MAX),
            (0x7FFF_FFFF, 0x7FFF_FFFF),
            (100_000, 100_000),
            (1, 0x7FFF_FFFF),
            (9_500, 9_500),
            (0, 64),
            (64, 0),
        ] {
            let bytes = png_with_declared_size(small_png.clone(), w, h);
            assert_eq!(decode(&bytes, 512), None, "png {w}x{h}");
        }
        // The helper itself is sound: the same size back decodes.
        assert!(decode(&png_with_declared_size(small_png, 64, 64), 512).is_some());
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "refused only after trying: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_large_cover_is_decoded() {
        // 3000 x 3000, the size of a "high resolution" store cover.
        let img = ImageBuffer::from_fn(3000, 3000, |x, y| {
            Rgb([(x / 12) as u8, (y / 12) as u8, ((x + y) / 24) as u8])
        });
        let want = true_average(&img);
        let bytes = jpeg(&img);
        drop(img);
        for box_px in [64, 512] {
            let b = decode(&bytes, box_px).unwrap();
            assert_eq!((b.w, b.h), (box_px, box_px));
            assert_colour_near(b.average_color(), want, 3, "large");
        }
    }

    // ---- thumbnails ----------------------------------------------------

    #[test]
    fn thumbnails_are_jpeg_and_read_back() {
        let tmp = TempDir::new("soft_thumbs");
        let img = gradient(900, 900);
        let want = true_average(&img);
        let b = decode(&jpeg(&img), 256).unwrap();
        assert_eq!((b.w, b.h), (256, 256));
        let file = tmp.path("t.jpg");
        assert!(Soft.write_thumbnail(&b, &file));
        let bytes = std::fs::read(&file).unwrap();
        assert_eq!(&bytes[..3], [0xFF, 0xD8, 0xFF], "a JPEG file");
        assert_eq!(&bytes[bytes.len() - 2..], [0xFF, 0xD9]);
        // Quality 90: much smaller than the pixels, still far from blocky.
        assert!(bytes.len() < b.bgra.len() / 8, "{} bytes", bytes.len());
        // Read back at its own bucket: the same size, the same picture.
        let again = decode(&bytes, 256).unwrap();
        assert_eq!((again.w, again.h), (b.w, b.h));
        assert_colour_near(again.average_color(), want, 3, "thumbnail");
        let worst = b
            .bgra
            .iter()
            .zip(&again.bgra)
            .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
            .max()
            .unwrap();
        assert!(worst <= 24, "worst channel error {worst}");
        // Red and blue are not swapped on the way.
        let red = decode(&png_rgb(&solid(40, 40, [230, 20, 10])), 64).unwrap();
        assert!(Soft.write_thumbnail(&red, &file));
        let back = decode(&std::fs::read(&file).unwrap(), 64).unwrap();
        assert_colour_near(back.average_color(), 0xe6140a, 4, "red");
        // A 1x1 picture.
        let dot = Bitmap {
            w: 1,
            h: 1,
            bgra: vec![10, 20, 30, 255],
        };
        assert!(Soft.write_thumbnail(&dot, &file));
        let back = decode(&std::fs::read(&file).unwrap(), 32).unwrap();
        assert_eq!((back.w, back.h), (1, 1));
        // A premultiplied half-transparent picture is written as it looks
        // over black.
        let half = Bitmap {
            w: 16,
            h: 16,
            bgra: [0u8, 0, 128, 128].repeat(256),
        };
        assert!(Soft.write_thumbnail(&half, &file));
        let back = decode(&std::fs::read(&file).unwrap(), 32).unwrap();
        assert_colour_near(back.average_color(), 0x800000, 4, "over black");
    }

    #[test]
    fn thumbnail_failures_are_reported() {
        let tmp = TempDir::new("soft_thumbs_bad");
        let good = Bitmap {
            w: 2,
            h: 2,
            bgra: vec![255; 16],
        };
        // No such directory.
        assert!(!Soft.write_thumbnail(&good, &tmp.path("missing/dir/t.jpg")));
        // The target is a directory.
        assert!(!Soft.write_thumbnail(&good, &tmp.0));
        // Bitmaps that do not hold what they claim.
        let file = tmp.path("t.jpg");
        for (w, h, len) in [
            (0, 0, 0),
            (0, 4, 0),
            (4, 0, 0),
            (2, 2, 15),
            (100, 100, 16),
            (u32::MAX, u32::MAX, 16),
            (70_000, 1, 280_000), // wider than a JPEG can be
        ] {
            let bad = Bitmap {
                w,
                h,
                bgra: vec![0; len],
            };
            assert!(!Soft.write_thumbnail(&bad, &file), "{w}x{h}, {len} bytes");
            assert!(!paths::exists(&file), "{w}x{h}: a file was left behind");
        }
        assert!(Soft.write_thumbnail(&good, &file));
    }

    // ---- the cover cache with this codec -------------------------------

    fn cache(thumbs: Option<String>) -> (CoverCache, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let c = CoverCache::new(
            factory(),
            thumbs,
            Box::new(move || {
                let _ = tx.lock().unwrap().send(());
            }),
        );
        (c, rx)
    }

    fn wait(c: &CoverCache, rx: &mpsc::Receiver<()>) {
        rx.recv_timeout(Duration::from_secs(30)).expect("notify");
        assert!(c.on_decoded());
    }

    /// `covers::tests::decodes_folder_cover_and_writes_thumbnail`, with real
    /// pictures and this codec.
    #[test]
    fn cache_decodes_folder_cover_and_writes_thumbnail() {
        let tmp = TempDir::new("soft_cache");
        let album = tmp.path("album");
        paths::create_dirs(&album).unwrap();
        let song = paths::join(&album, "01.mp3");
        std::fs::write(&song, b"no tags").unwrap();
        let cover = paths::join(&album, "cover.jpg");
        std::fs::write(&cover, jpeg(&solid(600, 600, [0x33, 0x66, 0x99]))).unwrap();
        let thumbs = tmp.path("covers");

        let (c, rx) = cache(Some(thumbs.clone()));
        assert_eq!(c.get(&song, 100), Cover::Pending);
        assert_eq!(c.state(&song, 100), CoverState::Pending);
        wait(&c, &rx);
        let Cover::Ready {
            bitmap,
            exact: true,
        } = c.get(&song, 100)
        else {
            panic!("not ready");
        };
        assert_eq!((bitmap.w, bitmap.h), (128, 128));
        assert_colour_near(bitmap.average_color(), 0x336699, 2, "bitmap");
        assert_colour_near(c.average_color(&song), 0x336699, 2, "cache");
        assert_eq!(c.memory(), 128 * 128 * 4);

        // A real JPEG thumbnail was written under the C++ app's name, and no
        // temporary file is left.
        let st = paths::file_stat(&song).unwrap();
        let t = paths::join(&thumbs, &thumb_name(&song, st.size, st.mtime, 128));
        let bytes = std::fs::read(&t).unwrap();
        assert_eq!(&bytes[..3], [0xFF, 0xD8, 0xFF]);
        assert_eq!(std::fs::read_dir(&thumbs).unwrap().count(), 1);

        // The 512 px bucket is decoded from the cover and never written.
        assert!(matches!(
            c.get(&song, 512),
            Cover::Ready { exact: false, .. }
        ));
        wait(&c, &rx);
        match c.get(&song, 512) {
            Cover::Ready {
                bitmap,
                exact: true,
            } => assert_eq!((bitmap.w, bitmap.h), (512, 512)),
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read_dir(&thumbs).unwrap().count(), 1);
        drop(c);

        // With the cover gone a new cache still has the 128 px thumbnail...
        std::fs::remove_file(&cover).unwrap();
        let (c2, rx2) = cache(Some(thumbs.clone()));
        assert_eq!(c2.get(&song, 128), Cover::Pending);
        wait(&c2, &rx2);
        match c2.get(&song, 128) {
            Cover::Ready {
                bitmap,
                exact: true,
            } => {
                assert_eq!((bitmap.w, bitmap.h), (128, 128));
                assert_colour_near(bitmap.average_color(), 0x336699, 3, "thumbnail");
            }
            other => panic!("{other:?}"),
        }
        // ...and nothing for a size that has none.
        let _ = c2.get(&song, 512);
        wait(&c2, &rx2);
        assert_eq!(c2.state(&song, 512), CoverState::None);
        drop(c2);

        // A corrupt thumbnail is removed and rebuilt from the cover.
        std::fs::write(&cover, png_rgb(&solid(300, 200, [200, 30, 30]))).unwrap();
        std::fs::write(&t, b"\xFF\xD8\xFF garbage").unwrap();
        let (c3, rx3) = cache(Some(thumbs));
        assert_eq!(c3.get(&song, 128), Cover::Pending);
        wait(&c3, &rx3);
        match c3.get(&song, 128) {
            Cover::Ready { bitmap, .. } => {
                assert_eq!((bitmap.w, bitmap.h), (128, 128));
                assert_colour_near(bitmap.average_color(), 0xc81e1e, 2, "rebuilt");
            }
            other => panic!("{other:?}"),
        }
        let size = |t: &str| jpeg_size(&std::fs::read(t).unwrap());
        assert_eq!(size(&t), Some((128, 128)));
        drop(c3);

        // So is a wide one, as versions up to 2.1.12 made them.
        std::fs::write(&t, jpeg(&solid(128, 85, [1, 2, 3]))).unwrap();
        assert_eq!(size(&t), Some((128, 85)));
        let (c4, rx4) = cache(Some(paths::parent(&t).to_owned()));
        let _ = c4.get(&song, 128);
        wait(&c4, &rx4);
        assert_colour_near(c4.average_color(&song), 0xc81e1e, 2, "square again");
        assert_eq!(size(&t), Some((128, 128)));
        assert_eq!(jpeg_size(b""), None);
        assert_eq!(jpeg_size(b"\xFF\xD8\xFF\xE0\xFF\xFF"), None);
    }

    /// A cover this codec cannot read (or a broken one) is "no cover", and
    /// the worker carries on with the next file.
    #[test]
    fn cache_survives_bad_covers() {
        let tmp = TempDir::new("soft_cache_bad");
        let (c, rx) = cache(Some(tmp.path("covers")));
        let mut songs = Vec::new();
        let good = jpeg(&solid(80, 80, [10, 200, 10]));
        let covers: [(&str, Vec<u8>); 4] = [
            ("cover.jpg", good[..good.len() / 3].to_vec()),
            ("cover.png", b"\x89PNG\r\n\x1a\n and then nothing".to_vec()),
            (
                "folder.jpg",
                jpeg_with_declared_size(good.clone(), 65_535, 65_535),
            ),
            ("cover.jpg", good),
        ];
        for (i, (name, bytes)) in covers.iter().enumerate() {
            let dir = tmp.path(&format!("a{i}"));
            paths::create_dirs(&dir).unwrap();
            std::fs::write(paths::join(&dir, name), bytes).unwrap();
            let song = paths::join(&dir, "s.mp3");
            std::fs::write(&song, b"x").unwrap();
            let _ = c.get(&song, 64);
            wait(&c, &rx);
            songs.push(song);
        }
        // The truncated JPEG may decode in part (as it may with WIC); the
        // other two bad ones are no cover.
        assert_ne!(c.state(&songs[0], 64), CoverState::Pending);
        assert_eq!(c.state(&songs[1], 64), CoverState::None);
        assert_eq!(c.state(&songs[2], 64), CoverState::None);
        assert_eq!(c.state(&songs[3], 64), CoverState::Ready);
        assert_colour_near(c.average_color(&songs[3]), 0x0ac80a, 3, "good one");
    }
}
