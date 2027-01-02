//! A second, forgiving look at the tags of an Ogg file, for what lofty does
//! not read: FLAC in Ogg, files in which another stream comes along (a cover
//! as a "video", as ffmpeg makes it), and pictures whose base64 has line
//! breaks or no padding. Read-only; anything odd ends the reading, and what
//! was found until then counts.

use std::io::{Read, Seek, SeekFrom};

/// Most that is read of one file: the headers with a large picture.
const MAX_READ: u64 = 64 << 20;
/// Most comments looked at.
const MAX_COMMENTS: usize = 10_000;

/// What the headers of the first audio stream say.
#[derive(Debug, Default)]
pub(crate) struct OggTags {
    /// `KEY=value` comments, without the pictures.
    pub comments: Vec<(String, String)>,
    /// Pictures: the type as in ID3v2 (3 = front cover) and the image file.
    pub pictures: Vec<(u8, Vec<u8>)>,
    /// Of FLAC in Ogg (0 = unknown).
    pub sample_rate: u32,
    /// Of FLAC in Ogg (0 = unknown).
    pub channels: u8,
    /// Bits per sample, of FLAC in Ogg (0 = unknown).
    pub bits: u8,
    /// Seconds, of FLAC in Ogg (0 = unknown).
    pub duration: f64,
}

/// The codec of the stream being read.
#[derive(Clone, Copy, PartialEq)]
enum Codec {
    Vorbis,
    Opus,
    Speex,
    Flac,
}

fn codec_of(first_packet: &[u8]) -> Option<Codec> {
    [
        (&b"\x01vorbis"[..], Codec::Vorbis),
        (b"OpusHead", Codec::Opus),
        (b"Speex   ", Codec::Speex),
        (b"\x7FFLAC", Codec::Flac),
    ]
    .into_iter()
    .find(|(magic, _)| first_packet.starts_with(magic))
    .map(|(_, c)| c)
}

/// Whether this is an Ogg file (of any kind). Leaves the reader at the start.
pub(crate) fn is_ogg<R: Read + Seek>(r: &mut R) -> bool {
    let mut magic = [0; 4];
    let ogg = r.seek(SeekFrom::Start(0)).is_ok() && r.read_exact(&mut magic).is_ok();
    r.seek(SeekFrom::Start(0)).is_ok() && ogg && &magic == b"OggS"
}

/// Reads the headers. `None` if there is no audio stream this knows.
pub(crate) fn read<R: Read + Seek>(r: &mut R) -> Option<OggTags> {
    r.seek(SeekFrom::Start(0)).ok()?;
    let mut r = r.take(MAX_READ);
    let mut out = OggTags::default();
    // The stream that is read, and its packet that is not complete yet.
    let mut stream: Option<(u32, Codec)> = None;
    let mut packet = Vec::new();
    let mut packets = 0;
    loop {
        let mut head = [0; 27];
        if r.read_exact(&mut head).is_err() || &head[..4] != b"OggS" {
            break;
        }
        let serial = u32::from_le_bytes([head[14], head[15], head[16], head[17]]);
        let mut lacing = vec![0; head[26] as usize];
        if r.read_exact(&mut lacing).is_err() {
            break;
        }
        let mut body = vec![0; lacing.iter().map(|&l| l as usize).sum()];
        if r.read_exact(&mut body).is_err() {
            break;
        }
        if stream.is_none() && head[5] & 2 != 0 {
            stream = codec_of(&body).map(|c| (serial, c));
        }
        let Some((_, codec)) = stream.filter(|s| s.0 == serial) else {
            continue;
        };
        let mut at = 0;
        for l in lacing {
            packet.extend_from_slice(&body[at..at + l as usize]);
            at += l as usize;
            if l == 255 {
                continue; // it goes on
            }
            let more = out.packet(codec, packets, &packet);
            packet.clear();
            packets += 1;
            if !more {
                return Some(out);
            }
        }
    }
    stream.map(|_| out)
}

impl OggTags {
    /// A header packet, the `n`-th. False: that was the last of interest.
    fn packet(&mut self, codec: Codec, n: usize, p: &[u8]) -> bool {
        match (codec, n) {
            (Codec::Flac, 0) => {
                // 0x7F "FLAC" version(2) headers(2) "fLaC", a block header
                // and STREAMINFO.
                if let Some(i) = p.get(17..17 + 18) {
                    let bits = u64::from_be_bytes([
                        i[10], i[11], i[12], i[13], i[14], i[15], i[16], i[17],
                    ]);
                    self.sample_rate = (bits >> 44) as u32;
                    self.channels = ((bits >> 41) & 7) as u8 + 1;
                    self.bits = ((bits >> 36) & 31) as u8 + 1;
                    let samples = bits & 0xF_FFFF_FFFF;
                    if self.sample_rate > 0 {
                        self.duration = samples as f64 / f64::from(self.sample_rate);
                    }
                }
                true
            }
            (_, 0) => true,
            (Codec::Flac, _) => {
                // Each a metadata block, until the one marked as the last.
                // (0xFF starts the audio.)
                let (Some(&kind), Some(block)) = (p.first(), p.get(4..)) else {
                    return false;
                };
                match kind & 0x7F {
                    4 => self.comments(block),
                    6 => self.picture(block),
                    0x7F => return false,
                    _ => {}
                }
                kind & 0x80 == 0 && n < 256
            }
            _ => {
                let magic: &[u8] = match codec {
                    Codec::Vorbis => b"\x03vorbis",
                    Codec::Opus => b"OpusTags",
                    _ => b"",
                };
                if let Some(c) = p.strip_prefix(magic) {
                    self.comments(c);
                }
                false
            }
        }
    }

    fn comments(&mut self, mut b: &[u8]) {
        let _vendor = chunk(&mut b, u32::from_le_bytes);
        let Some(n) = number(&mut b, u32::from_le_bytes) else {
            return;
        };
        for _ in 0..(n as usize).min(MAX_COMMENTS) {
            let Some(c) = chunk(&mut b, u32::from_le_bytes) else {
                return;
            };
            let Some(eq) = c.iter().position(|&b| b == b'=') else {
                continue;
            };
            let (key, value) = (&c[..eq], &c[eq + 1..]);
            if key.eq_ignore_ascii_case(b"METADATA_BLOCK_PICTURE") {
                self.picture(&base64(value));
            } else if key.eq_ignore_ascii_case(b"COVERART") {
                self.image(3, &base64(value));
            } else {
                let text = |b| String::from_utf8_lossy(b).into_owned();
                self.comments.push((text(key), text(value)));
            }
        }
    }

    /// A FLAC picture block.
    fn picture(&mut self, b: &[u8]) {
        let fields = |mut b: &'_ [u8]| -> Option<(u32, usize, usize)> {
            let all = b.len();
            let kind = number(&mut b, u32::from_be_bytes)?;
            let _mime = chunk(&mut b, u32::from_be_bytes)?;
            let _description = chunk(&mut b, u32::from_be_bytes)?;
            let _size_and_colours = b.get(..16)?;
            b = &b[16..];
            let len = number(&mut b, u32::from_be_bytes)? as usize;
            // (Cut short, it may still be a picture.)
            Some((kind, all - b.len(), len.min(b.len())))
        };
        match fields(b) {
            Some((kind, at, len)) if len > 0 => {
                self.image(u8::try_from(kind).unwrap_or(0), &b[at..at + len]);
            }
            // No such block: some write the image file itself there.
            _ => self.image(3, b),
        }
    }

    fn image(&mut self, kind: u8, data: &[u8]) {
        if !data.is_empty() {
            self.pictures.push((kind, data.to_vec()));
        }
    }
}

fn number(b: &mut &[u8], from: fn([u8; 4]) -> u32) -> Option<u32> {
    let (n, rest) = b.split_first_chunk::<4>()?;
    *b = rest;
    Some(from(*n))
}

/// A length and so many bytes.
fn chunk<'a>(b: &mut &'a [u8], from: fn([u8; 4]) -> u32) -> Option<&'a [u8]> {
    let n = number(b, from)? as usize;
    let c = b.get(..n)?;
    *b = &b[n..];
    Some(c)
}

/// Decodes base64: either alphabet, with or without padding; what does not
/// belong there (line breaks) is passed over.
fn base64(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut bits, mut have) = (0u32, 0);
    for &c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        bits = bits << 6 | u32::from(v);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    out
}

#[cfg(test)]
#[path = "ogg_tests.rs"]
mod tests;
