//! The bits per sample of ALAC in an MP4 file, for the files lofty does not
//! find them in: those with something more in the sample entry, as ffmpeg
//! writes into an .mp4. Read-only; anything odd ends the search.

use std::io::{Read, Seek, SeekFrom};

/// Most boxes looked at.
const MAX_BOXES: usize = 10_000;

/// `None` if there is no ALAC track.
pub(crate) fn bits<R: Read + Seek>(r: &mut R) -> Option<u8> {
    let end = r.seek(SeekFrom::End(0)).ok()?;
    let path = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"];
    let mut left = MAX_BOXES;
    find(r, 0, end, &path, &mut left)
}

/// The first answer of the boxes of this path between `at` and `end`.
fn find<R: Read + Seek>(
    r: &mut R,
    mut at: u64,
    end: u64,
    path: &[&[u8; 4]],
    left: &mut usize,
) -> Option<u8> {
    let (name, rest) = path.split_first()?;
    while at + 8 <= end && *left > 0 {
        *left -= 1;
        r.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0; 8];
        r.read_exact(&mut head).ok()?;
        let (mut body, size) = (
            at + 8,
            u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]])),
        );
        let next = match size {
            0 => end,
            1 => {
                let mut long = [0; 8];
                r.read_exact(&mut long).ok()?;
                body += 8;
                at.checked_add(u64::from_be_bytes(long))?
            }
            n => at + n,
        };
        if next < body || next > end {
            return None;
        }
        if head[4..] == name[..] {
            let found = if rest.is_empty() {
                entry(r, body, next)
            } else {
                find(r, body, next, rest, left)
            };
            if found.is_some() {
                return found;
            }
        }
        at = next;
    }
    None
}

/// Of the first sample entry of an `stsd` box.
fn entry<R: Read + Seek>(r: &mut R, at: u64, end: u64) -> Option<u8> {
    // Version and count (8), the entry (36), its decoder's box: size, name,
    // version (12), frame length (4), compatible version (1), the bits.
    let mut b = [0; 62];
    if end - at < b.len() as u64 {
        return None;
    }
    r.seek(SeekFrom::Start(at)).ok()?;
    r.read_exact(&mut b).ok()?;
    (&b[12..16] == b"alac" && &b[48..52] == b"alac" && matches!(b[61], 8..=32)).then_some(b[61])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn boxed(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32 + 8).to_be_bytes().to_vec();
        v.extend(name);
        v.extend(body);
        v
    }

    fn track(codec: &[u8; 4], bits: u8) -> Vec<u8> {
        let mut config = vec![0; 28];
        config[9] = bits;
        let mut e = vec![0; 28];
        e.extend(boxed(codec, &config));
        e.extend(boxed(b"btrt", &[0; 12]));
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend(boxed(codec, &e));
        let mut v = boxed(b"stsd", &stsd);
        for name in [b"stbl", b"minf", b"mdia", b"trak"] {
            v = boxed(name, &v);
        }
        v
    }

    fn file(tracks: &[Vec<u8>]) -> Vec<u8> {
        let moov = boxed(b"moov", &tracks.concat());
        // A box with a long size before it.
        let long = [
            &1u32.to_be_bytes()[..],
            b"mdat",
            &20u64.to_be_bytes(),
            b"song",
        ]
        .concat();
        [boxed(b"ftyp", b"isom"), long, moov].concat()
    }

    #[test]
    fn finds_the_bits_of_alac() {
        let of = |f: &[Vec<u8>]| bits(&mut Cursor::new(file(f)));
        assert_eq!(of(&[track(b"alac", 16)]), Some(16));
        assert_eq!(of(&[track(b"jpeg", 8), track(b"alac", 24)]), Some(24));
        assert_eq!(of(&[track(b"mp4a", 16)]), None);
        assert_eq!(of(&[track(b"alac", 0)]), None);
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn nonsense_is_no_harm() {
        let good = file(&[track(b"alac", 16)]);
        for n in 0..good.len() {
            assert_eq!(bits(&mut Cursor::new(&good[..n])), None, "{n}");
            for b in [0, 1, 7, 255] {
                let mut bad = good.clone();
                bad[n] = b;
                let _ = bits(&mut Cursor::new(bad));
            }
        }
        // Boxes of no size do not go on for ever.
        let _ = bits(&mut Cursor::new(vec![0; 1 << 16]));
        let _ = bits(&mut Cursor::new([0, 0, 0, 8, 0, 0, 0, 0].repeat(50_000)));
    }
}
