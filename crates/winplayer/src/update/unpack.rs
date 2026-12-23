//! Takes the program, the menu entry and the icons out of the `.tar.gz` that
//! `scripts/build-linux.sh` makes. No name in the archive becomes the name
//! of a file: what is wanted is looked for, the rest is passed over.

use std::io::{self, ErrorKind, Read, Write};

/// More than a release unpacks to (bytes).
const MAX_UNPACKED: u64 = 256 << 20;
/// The largest menu entry or icon.
const MAX_SMALL: u64 = 1 << 20;
const BLOCK: usize = 512;

/// What is in the package besides the program.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extras {
    /// `winplayer.desktop`.
    pub desktop: Option<Vec<u8>>,
    /// `icons/<size>.png`, with the size.
    pub icons: Vec<(u32, Vec<u8>)>,
}

/// Writes the program in `package` to `program` and returns the rest.
/// `InvalidData` if there is no program in it or it is no such archive.
pub fn unpack(package: impl Read, program: &mut dyn Write) -> io::Result<Extras> {
    let bad = || io::Error::from(ErrorKind::InvalidData);
    let mut tar = flate2::read::GzDecoder::new(package).take(MAX_UNPACKED);
    let mut extras = Extras::default();
    let mut found = false;
    loop {
        let mut head = [0; BLOCK];
        tar.read_exact(&mut head).map_err(damaged)?;
        if head.iter().all(|&b| b == 0) {
            // The end. (What follows has the sum of the whole.)
            io::copy(&mut tar, &mut io::sink()).map_err(damaged)?;
            break;
        }
        if !sum_is_right(&head) {
            return Err(bad());
        }
        let size = octal(&head[124..136]).ok_or_else(bad)?;
        let padded = size.next_multiple_of(BLOCK as u64);
        let plain = matches!(head[156], b'0' | 0);
        // Everything is in one folder, which carries the version.
        let name = text(&head[..100]).and_then(|n| n.split_once('/'));
        let name = name.map(|(_, n)| n).filter(|_| plain && head[345] == 0);
        let mut data = (&mut tar).take(size);
        let icon = |n: &str| {
            let size = n.strip_prefix("icons/")?.strip_suffix(".png")?;
            size.parse::<u32>().ok().filter(|p| p.to_string() == size)
        };
        match name {
            Some("winplayer") if !found => {
                copy(&mut data, program)?;
                found = true;
            }
            Some("winplayer.desktop") if size <= MAX_SMALL => {
                extras.desktop = Some(bytes(&mut data)?);
            }
            Some(n) if size <= MAX_SMALL => {
                if let Some(px) = icon(n) {
                    extras.icons.push((px, bytes(&mut data)?));
                }
            }
            _ => {}
        }
        let rest = data.limit() + (padded - size);
        let skipped = io::copy(&mut (&mut tar).take(rest), &mut io::sink()).map_err(damaged)?;
        if skipped != rest {
            return Err(bad());
        }
    }
    if found {
        Ok(extras)
    } else {
        Err(bad())
    }
}

/// An archive that ends early or does not unpack is a bad one, not a
/// problem of the disk.
fn damaged(_: io::Error) -> io::Error {
    ErrorKind::InvalidData.into()
}

/// All of `from`, with its errors told from those of `to`.
fn copy(from: &mut dyn Read, to: &mut dyn Write) -> io::Result<()> {
    let mut buffer = vec![0; 64 << 10];
    loop {
        match from.read(&mut buffer).map_err(damaged)? {
            0 => return Ok(()),
            n => to.write_all(&buffer[..n])?,
        }
    }
}

fn bytes(from: &mut dyn Read) -> io::Result<Vec<u8>> {
    let mut v = Vec::new();
    from.read_to_end(&mut v).map_err(damaged)?;
    Ok(v)
}

/// A field that ends at a NUL or is full.
fn text(field: &[u8]) -> Option<&str> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end]).ok()
}

fn octal(field: &[u8]) -> Option<u64> {
    let t = text(field)?.trim();
    // (No sign, which the parser would take.)
    let digits = !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    u64::from_str_radix(t, 8).ok().filter(|_| digits)
}

/// The sum of the header's bytes, its own field taken as spaces.
fn sum_is_right(head: &[u8; BLOCK]) -> bool {
    let all: u64 = head.iter().map(|&b| u64::from(b)).sum();
    let own: u64 = head[148..156].iter().map(|&b| u64::from(b)).sum();
    octal(&head[148..156]) == Some(all - own + 8 * 32)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One entry of an archive.
    pub fn entry(name: &str, kind: u8, data: &[u8]) -> Vec<u8> {
        let mut h = vec![0u8; BLOCK];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000755");
        h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        h[156] = kind;
        h[257..265].copy_from_slice(b"ustar\x0000");
        h[148..156].fill(b' ');
        let sum: u64 = h.iter().map(|&b| u64::from(b)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        h.extend_from_slice(data);
        h.resize(h.len().next_multiple_of(BLOCK), 0);
        h
    }

    pub fn gz(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        for part in entries {
            e.write_all(part).unwrap();
        }
        e.write_all(&[0; 2 * BLOCK]).unwrap();
        e.finish().unwrap()
    }

    fn read(package: &[u8]) -> Result<(Vec<u8>, Extras), ErrorKind> {
        let mut out = Vec::new();
        let r = unpack(package, &mut out).map_err(|e| e.kind())?;
        Ok((out, r))
    }

    #[test]
    fn what_is_wanted_is_found() {
        let program: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let g = gz(&[
            entry("winplayer-2.2/", b'5', b""),
            entry("winplayer-2.2/README.txt", b'0', b"Hello"),
            entry("winplayer-2.2/icons/", b'5', b""),
            entry("winplayer-2.2/icons/48.png", b'0', b"small"),
            entry("winplayer-2.2/icons/256.png", b'0', b"large"),
            entry("winplayer-2.2/icons/../../x.png", b'0', b"no"),
            entry("winplayer-2.2/icons/+7.png", b'0', b"no"),
            entry("winplayer-2.2/install.sh", b'0', &[b'#'; 600]),
            entry("winplayer-2.2/winplayer", b'0', &program),
            entry("winplayer-2.2/winplayer.desktop", b'0', b"[Desktop Entry]"),
        ]);
        let (out, extras) = read(&g).unwrap();
        assert!(out == program);
        assert_eq!(extras.desktop.as_deref(), Some(&b"[Desktop Entry]"[..]));
        let icons = [(48, b"small".to_vec()), (256, b"large".to_vec())];
        assert_eq!(extras.icons, icons);
    }

    #[test]
    fn anything_else_is_damaged() {
        let bad = Err(ErrorKind::InvalidData);
        let good = entry("w/winplayer", b'0', &[7; 3000]);
        assert!(read(&gz(std::slice::from_ref(&good))).is_ok());
        let read = |package: &[u8]| read(package).map(|_| ());
        assert_eq!(read(b""), bad);
        assert_eq!(read(b"<html>not found</html>"), bad);
        assert_eq!(read(&gz(&[])), bad, "no program");
        assert_eq!(read(&gz(&[entry("winplayer", b'0', b"x")])), bad);
        // A link of that name is not the program.
        assert_eq!(read(&gz(&[entry("w/winplayer", b'2', b"")])), bad);
        let whole = gz(std::slice::from_ref(&good));
        for n in [1, 20, whole.len() / 2, whole.len() - 12] {
            assert_eq!(read(&whole[..n]), bad, "cut at {n}");
        }
        let mut twisted = good.clone();
        twisted[3] ^= 1;
        assert_eq!(read(&gz(&[twisted])), bad, "the header's sum");
        // It says it is longer than it is.
        let mut long = good;
        long.truncate(BLOCK + 100);
        assert_eq!(read(&gz(&[long])), bad);
    }

    #[test]
    fn a_full_disk_is_not_a_bad_archive() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(ErrorKind::StorageFull.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let g = gz(&[entry("w/winplayer", b'0', b"x")]);
        let e = unpack(&g[..], &mut Full).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::StorageFull);
    }
}
