//! The app icon as pixels for the tray item (`IconPixmap`) and for
//! notifications (`image-data`), read from the same `app.ico` the Windows
//! exe embeds. Only the 32-bit BMP entries are used (16 … 64 px); the
//! PNG-compressed 256 px entry is skipped (no inflate here, and no tray
//! wants it).

/// One square-or-not image, RGBA8 (straight alpha), rows top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl IconImage {
    /// An image, if `rgba` has the right length.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<IconImage> {
        let n = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        (n > 0 && rgba.len() == n).then_some(IconImage {
            width,
            height,
            rgba,
        })
    }

    /// The pixels as StatusNotifierItem wants them: ARGB32, big-endian.
    pub fn argb_be(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rgba.len());
        for p in self.rgba.chunks_exact(4) {
            out.extend_from_slice(&[p[3], p[0], p[1], p[2]]);
        }
        out
    }
}

/// The app's icon (`res/app.ico`), smallest first.
pub fn app_icons() -> Vec<IconImage> {
    from_ico(include_bytes!("../../../res/app.ico"))
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn entry(ico: &[u8], dir: usize) -> Option<IconImage> {
    let size = u32_at(ico, dir + 8)?;
    let data = ico.get(u32_at(ico, dir + 12)?..)?.get(..size)?;
    // BITMAPINFOHEADER, uncompressed 32-bit, height doubled for the mask.
    let header = u32_at(data, 0)?;
    let width = u32_at(data, 4)?;
    let height = u32_at(data, 8)? / 2;
    if header < 40
        || u16_at(data, 14)? != 32
        || u32_at(data, 16)? != 0
        || !(1..=256).contains(&width)
        || !(1..=256).contains(&height)
    {
        return None;
    }
    let pixels = data.get(header..)?.get(..width * height * 4)?;
    let mut rgba = Vec::with_capacity(pixels.len());
    for row in pixels.chunks_exact(width * 4).rev() {
        for p in row.chunks_exact(4) {
            rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    IconImage::new(width as u32, height as u32, rgba)
}

/// The 32-bit BMP images of an `.ico` file, smallest first. Anything else
/// in the file (PNG entries, palette images) is skipped; a broken file
/// gives an empty list.
pub fn from_ico(ico: &[u8]) -> Vec<IconImage> {
    let count = match (u16_at(ico, 0), u16_at(ico, 2), u16_at(ico, 4)) {
        (Some(0), Some(1), Some(n)) => n,
        _ => return Vec::new(),
    };
    let mut out: Vec<IconImage> = (0..count).filter_map(|i| entry(ico, 6 + 16 * i)).collect();
    out.sort_by_key(|i| i.width);
    out
}

/// The image closest to `px` wide (the larger one on a tie).
pub fn nearest(icons: &[IconImage], px: u32) -> Option<&IconImage> {
    icons
        .iter()
        .min_by_key(|i| (i.width.abs_diff(px), u32::MAX - i.width))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_icon_decodes() {
        let icons = app_icons();
        let sizes: Vec<u32> = icons.iter().map(|i| i.width).collect();
        assert_eq!(sizes, [16, 20, 24, 32, 40, 48, 64]);
        for i in &icons {
            assert_eq!(i.width, i.height);
            assert_eq!(i.rgba.len(), (i.width * i.height * 4) as usize);
            // Not blank, and it has transparent or opaque pixels that make
            // sense (some alpha is set).
            assert!(i.rgba.chunks_exact(4).any(|p| p[3] == 255));
        }
        assert_eq!(nearest(&icons, 22).map(|i| i.width), Some(24));
        assert_eq!(nearest(&icons, 500).map(|i| i.width), Some(64));
        assert_eq!(nearest(&[], 22), None);
    }

    #[test]
    fn pixel_order() {
        // A 1x2 icon: bottom row blue, top row red, half transparent.
        let mut ico = vec![0, 0, 1, 0, 1, 0];
        ico.extend_from_slice(&[1, 2, 0, 0, 1, 0, 32, 0]);
        ico.extend_from_slice(&52u32.to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        let mut bmp = vec![0u8; 40];
        bmp[0] = 40;
        bmp[4] = 1;
        bmp[8] = 4; // 2 rows + mask
        bmp[12] = 1;
        bmp[14] = 32;
        ico.extend_from_slice(&bmp);
        ico.extend_from_slice(&[255, 0, 0, 128]); // bottom: BGRA blue
        ico.extend_from_slice(&[0, 0, 255, 128]); // top: red
        ico.extend_from_slice(&[0; 4]);
        let got = from_ico(&ico);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].rgba, [255, 0, 0, 128, 0, 0, 255, 128]);
        assert_eq!(got[0].argb_be(), [128, 255, 0, 0, 128, 0, 0, 255]);
    }

    #[test]
    fn broken_files_give_nothing() {
        assert!(from_ico(&[]).is_empty());
        assert!(from_ico(b"\0\0\x01\0\xff\xff").is_empty());
        let ico = include_bytes!("../../../res/app.ico");
        for cut in [7, 30, 200, 2000] {
            let _ = from_ico(&ico[..cut]);
        }
        assert!(IconImage::new(2, 2, vec![0; 15]).is_none());
    }
}
