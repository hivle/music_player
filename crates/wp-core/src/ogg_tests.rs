use std::io::Cursor;

use super::*;

const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0 not really a picture";

/// One stream's pages, each packet over as many as it needs.
fn pages(serial: u32, packets: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for (n, p) in packets.iter().enumerate() {
        let mut lacing: Vec<u8> = vec![255; p.len() / 255];
        lacing.push((p.len() % 255) as u8);
        let mut at = 0;
        for part in lacing.chunks(255) {
            let mut page = b"OggS\0".to_vec();
            page.push(if n == 0 { 2 } else { 0 });
            page.extend([0; 8]);
            page.extend(serial.to_le_bytes());
            page.extend([0; 8]);
            page.push(part.len() as u8);
            page.extend(part);
            let len: usize = part.iter().map(|&l| l as usize).sum();
            page.extend(&p[at..at + len]);
            at += len;
            out.push(page);
        }
    }
    out
}

fn comments(items: &[Vec<u8>]) -> Vec<u8> {
    let mut b = 4u32.to_le_bytes().to_vec();
    b.extend(b"test");
    b.extend((items.len() as u32).to_le_bytes());
    for i in items {
        b.extend((i.len() as u32).to_le_bytes());
        b.extend(i);
    }
    b
}

fn block(kind: u32, data: &[u8]) -> Vec<u8> {
    let mut b = kind.to_be_bytes().to_vec();
    b.extend(10u32.to_be_bytes());
    b.extend(b"image/jpeg");
    b.extend(5u32.to_be_bytes());
    b.extend(b"Cover");
    b.extend([0; 16]);
    b.extend((data.len() as u32).to_be_bytes());
    b.extend(data);
    b
}

fn encode(b: &[u8]) -> Vec<u8> {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    for c in b.chunks(3) {
        let n = c.iter().fold(0u32, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - c.len()));
        for i in 0..=c.len() {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize]);
        }
    }
    out
}

fn tag(key: &str, value: &[u8]) -> Vec<u8> {
    [key.as_bytes(), b"=", value].concat()
}

fn vorbis(items: &[Vec<u8>]) -> Vec<u8> {
    [b"\x03vorbis", &comments(items)[..]].concat()
}

#[test]
fn pictures_with_line_breaks_or_without_padding() {
    let plain = encode(&block(3, JPEG)); // (never padded here)
    let broken = plain.chunks(76).collect::<Vec<_>>().join(&b"\r\n"[..]);
    let padded = [&plain[..], b"=="].concat();
    for b64 in [plain, broken, padded] {
        let c = vorbis(&[
            tag("TITLE", "夜".as_bytes()),
            tag("metadata_block_picture", &b64),
        ]);
        let file = pages(1, &[b"\x01vorbis...", &c, b"\x05vorbis"]).concat();
        let t = read(&mut Cursor::new(file)).unwrap();
        assert_eq!(t.comments, [("TITLE".to_owned(), "夜".to_owned())]);
        assert_eq!(t.pictures, [(3, JPEG.to_vec())]);
    }
    // The old way, and an image file where a block should be.
    let c = vorbis(&[
        tag("COVERART", &encode(JPEG)),
        tag("METADATA_BLOCK_PICTURE", &encode(JPEG)),
    ]);
    let t = read(&mut Cursor::new(pages(1, &[b"\x01vorbis", &c]).concat())).unwrap();
    assert_eq!(t.pictures, [(3, JPEG.to_vec()), (3, JPEG.to_vec())]);
}

#[test]
fn the_audio_stream_is_read_whatever_comes_along() {
    let big = [JPEG, &[7; 200_000][..]].concat();
    let c = [
        b"OpusTags",
        &comments(&[
            tag("TITLE", b"Song"),
            tag("METADATA_BLOCK_PICTURE", &encode(&block(4, &big))),
        ])[..],
    ]
    .concat();
    let video = pages(9, &[b"\x80theora", b"\x81theora of the video", &[1; 3000]]);
    let audio = pages(5, &[b"OpusHead", &c, b"audio"]);
    // The video's first page first, then turn by turn.
    let mut file = Vec::new();
    for i in 0..video.len().max(audio.len()) {
        file.extend(video.get(i).into_iter().flatten());
        file.extend(audio.get(i).into_iter().flatten());
    }
    let t = read(&mut Cursor::new(&file)).unwrap();
    assert_eq!(t.comments, [("TITLE".to_owned(), "Song".to_owned())]);
    assert_eq!(t.pictures, [(4, big)]);
    // Only a video: nothing to say. Cut anywhere: no panic.
    assert!(read(&mut Cursor::new(video.concat())).is_none());
    for n in (0..file.len()).step_by(997) {
        let _ = read(&mut Cursor::new(&file[..n]));
    }
}

#[test]
fn flac_in_ogg() {
    let mut first = b"\x7FFLAC\x01\x00\x00\x02fLaC\x00\x00\x00\x22".to_vec();
    first.extend([0; 10]);
    // 44100 Hz, 2 channels, 16 bit, 441000 samples.
    let bits: u64 = 44_100 << 44 | 1 << 41 | 15 << 36 | 441_000;
    first.extend(bits.to_be_bytes());
    first.extend([0; 16]);
    let c = [&[4, 0, 0, 0][..], &comments(&[tag("TITLE", b"Deep")])].concat();
    let p = [&[0x86, 0, 0, 0][..], &block(3, JPEG)].concat();
    let file = pages(1, &[&first, &c, &p, b"\xFF\xF8audio"]).concat();
    let t = read(&mut Cursor::new(file)).unwrap();
    assert_eq!((t.sample_rate, t.channels, t.duration), (44_100, 2, 10.0));
    assert_eq!(t.bits, 16);
    assert_eq!(t.comments, [("TITLE".to_owned(), "Deep".to_owned())]);
    assert_eq!(t.pictures, [(3, JPEG.to_vec())]);
}

#[test]
fn nonsense_is_no_harm() {
    let huge = [b"\x03vorbis", &u32::MAX.to_le_bytes()[..], b"xx"].concat();
    let many = [
        &b"\x03vorbis"[..],
        &0u32.to_le_bytes(),
        &u32::MAX.to_le_bytes(),
        &3u32.to_le_bytes(),
        b"abc",
    ]
    .concat();
    for c in [&huge[..], &many, b"", b"\x03vorbis"] {
        let t = read(&mut Cursor::new(pages(1, &[b"\x01vorbis", c]).concat())).unwrap();
        assert!(t.comments.is_empty() && t.pictures.is_empty());
    }
    assert!(read(&mut Cursor::new(b"RIFF....WAVE")).is_none());
    assert!(!is_ogg(&mut Cursor::new(b"Og")));
    assert!(is_ogg(&mut Cursor::new(b"OggS...")));
    assert_eq!(base64(b"!!"), b"");
}
