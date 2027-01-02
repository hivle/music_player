//! Tests for `tags`. Ported from the C++ `tests/test_tags.cpp`, plus cases for
//! what the Rust version does differently (lofty instead of TagLib, the
//! RIFF INFO reader, the new cache format, the loader's thread-init hook).
//!
//! Media fixtures are committed under `tests/data/tags/` (made by `gen.py`
//! there). Folder layouts for the cover tests are built at run time in a
//! temporary directory. Every title, name and lyric line is invented.

use super::*;

use std::collections::BTreeSet;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn fixture_dir() -> String {
    paths::join(env!("CARGO_MANIFEST_DIR"), "tests/data/tags")
}

/// Path of a committed fixture.
fn fx(name: &str) -> String {
    paths::join(&fixture_dir(), name)
}

fn fx_bytes(name: &str) -> Vec<u8> {
    fs::read(fx(name)).expect("fixture")
}

/// A fresh directory under the system temp dir, removed on drop.
struct TempDir(String);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let base = std::env::temp_dir();
        let dir = base.join(format!("wp_test_tags_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        TempDir(dir.to_str().expect("UTF-8 temp dir").to_owned())
    }

    fn path(&self, name: &str) -> String {
        paths::join(&self.0, name)
    }

    fn write(&self, name: &str, data: &[u8]) -> String {
        let p = self.path(name);
        if let Some(parent) = Path::new(&p).parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(&p, data).expect("write");
        p
    }

    fn copy_fx(&self, fixture: &str, name: &str) -> String {
        self.write(name, &fx_bytes(fixture))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(20);
    while !cond() {
        if Instant::now() > end {
            return false;
        }
        thread::sleep(Duration::from_millis(1));
    }
    true
}

fn must_read(name: &str) -> TagFields {
    read(&fx(name)).unwrap_or_else(|| panic!("{name} should be readable"))
}

fn check_props(r: &TagFields, duration: f64, sample_rate: i32, channels: i32) {
    assert!(
        (r.duration - duration).abs() < 0.1,
        "duration {} != {duration}",
        r.duration
    );
    assert_eq!(r.sample_rate, sample_rate);
    assert_eq!(r.channels, channels);
    assert!(r.bitrate > 0);
}

// ---------------------------------------------------------------------------
// read(): tags, CJK repair, audio properties
// ---------------------------------------------------------------------------

#[test]
fn read_utf8_id3v24() {
    let r = must_read("utf8_v24.mp3");
    assert_eq!(r.title, "星河夜行");
    assert_eq!(r.artist, "林小舟");
    assert_eq!(r.album, "하늘빛 노래 ひかりの歌");
    assert_eq!(r.track_no, 3);
    check_props(&r, 1.0, 22050, 2);
    assert!((28..=36).contains(&r.bitrate), "bitrate {}", r.bitrate);
}

#[test]
fn read_legacy_cjk_in_latin1_id3v2_frames() {
    let r = must_read("gbk_v23.mp3");
    assert_eq!(r.title, "东风笛");
    assert_eq!(r.artist, "陈墨言");
    assert_eq!(r.album, "叶影集");
    assert_eq!(r.track_no, 11);
    let r = must_read("big5_v23.mp3");
    assert_eq!(r.title, "東風笛");
    assert_eq!(r.artist, "陳墨言");
    assert_eq!(r.album, "葉影集");
    let r = must_read("sjis_v23.mp3");
    assert_eq!(r.title, "さくらみち");
    assert_eq!(r.artist, "森川ユキ");
    assert_eq!(r.album, "夏のかけら");
}

#[test]
fn read_western_latin1_untouched() {
    let r = must_read("latin_v23.mp3");
    assert_eq!(r.title, "Don’t Wait – Café Noir"); // CP1252 0x92 / 0x96
    assert_eq!(r.artist, "Renée & Zoë Müller");
    assert_eq!(r.album, "Sólveig: Ágætis morgunn");
    let r = must_read("v1_latin.mp3");
    assert_eq!(r.title, "Jóga Blá");
    assert_eq!(r.artist, "Björn Ås");
    assert_eq!(r.album, "Homeland");
    assert_eq!(r.track_no, 2);
    assert_eq!(must_read("tagged.ogg").artist, "Sólrún Ås");
}

#[test]
fn read_id3v1_gbk() {
    let r = must_read("v1_gbk.mp3");
    assert_eq!(r.title, "东风笛");
    assert_eq!(r.artist, "陈墨言");
    // The 30-byte field cut the 15th character in half: the fragment is dropped.
    assert_eq!(r.album, "Q山水间山水间山水间山水间山水");
    assert_eq!(r.track_no, 7);
    let r = must_read("v1_gbk_spaces.mp3"); // space-padded fields
    assert_eq!(r.title, "青石桥");
    assert_eq!(r.artist, "陈墨言");
    assert_eq!(r.album, "");
}

#[test]
fn read_prefers_id3v2_and_fills_gaps_from_id3v1() {
    let r = must_read("v2_v1_merge.mp3");
    assert_eq!(r.title, "晴川");
    assert_eq!(r.artist, "陈墨言");
}

#[test]
fn read_repairs_mojibake_in_unicode_fields() {
    assert_eq!(must_read("utf16_mojibake.mp3").title, "稻田风"); // ID3v2 UTF-16 frame
    assert_eq!(must_read("tagged.ogg").album, "稻田风"); // Vorbis comment
    let ape = must_read("ape_tag.mp3"); // APEv2 in an MP3
    assert_eq!(ape.title, "稻田风");
    assert_eq!(ape.artist, "陈墨言");
    assert_eq!(ape.track_no, 6);
    let wav = must_read("info_gbk.wav"); // RIFF INFO in GBK
    assert_eq!(wav.title, "青石桥");
    assert_eq!(wav.artist, "陈墨言");
    assert_eq!(wav.album, "雨后的城");
}

#[test]
fn read_other_formats() {
    let r = must_read("tagged.flac");
    assert_eq!(r.title, "夜航船");
    assert_eq!(r.artist, "陈墨言");
    assert_eq!(r.album, "十一月的河");
    assert_eq!(r.track_no, 5);
    check_props(&r, 1.0, 8000, 2);
    let r = must_read("tagged.ogg");
    assert_eq!(r.title, "Ogg Title");
    check_props(&r, 1.0, 22050, 2);
    let r = must_read("tagged.m4a");
    assert_eq!(r.title, "M4A 标题");
    assert_eq!(r.artist, "歌手");
    assert_eq!(r.album, "专辑");
    assert_eq!(r.track_no, 2);
    check_props(&r, 1.0, 22050, 2);
    let r = must_read("base.wav");
    check_props(&r, 0.5, 8000, 1);
    assert_eq!(r.bitrate, 128);
    assert!(r.title.is_empty() && r.artist.is_empty() && r.album.is_empty());
}

#[test]
fn read_opus_wav_id3_and_aiff() {
    let r = must_read("tagged.opus");
    assert_eq!(r.title, "Opus 标题");
    assert_eq!(r.artist, "歌手乙");
    assert_eq!(r.album, "海边");
    assert_eq!(r.track_no, 4);
    assert!((r.duration - 1.0).abs() < 0.1, "duration {}", r.duration);
    assert_eq!(r.channels, 2);
    assert!(r.sample_rate > 0);
    let r = must_read("id3.wav");
    assert_eq!(r.title, "WAV 标题");
    assert_eq!(r.artist, "WAV 歌手");
    assert_eq!(r.track_no, 12);
    check_props(&r, 0.5, 8000, 1);
    let r = must_read("tagged.aiff");
    assert_eq!(r.title, "AIFF 标题");
    assert_eq!(r.artist, "AIFF 歌手");
    assert_eq!(r.album, "AIFF 专辑");
    check_props(&r, 0.5, 8000, 1);
}

#[test]
fn read_salvages_tags_lofty_rejects() {
    // lofty refuses the whole ID3v2 tag for one malformed frame; the
    // salvage reader recovers every frame and the ID3v1 album.
    let r = must_read("broken_frames.mp3");
    assert_eq!(r.title, "东风笛"); // declared UTF-8, really GBK
    assert_eq!(r.artist, "林小舟"); // UTF-16 without a BOM
    assert_eq!(r.album, "雨后的城"); // from ID3v1
    assert_eq!(r.album_artist, "陈墨言");
    assert_eq!(r.disc_no, 2);
    assert_eq!(r.track_no, 9);
    assert_eq!(r.year, 2002);
    check_props(&r, 1.0, 22050, 2);
}

#[test]
fn salvage_reader_corners() {
    assert_eq!(
        unsynchronise(b"\xFF\x00\xE0\xFF\x00\x00a"),
        b"\xFF\xE0\xFF\x00a"
    );
    assert_eq!(synchsafe(&[0, 0, 2, 1]), 257);
    // Several UTF-16 values, BOM on the first only, then a BE one.
    let mut d = vec![
        0xFF, 0xFE, b'a', 0, 0, 0, b'b', 0, 0, 0, 0xFE, 0xFF, 0, b'c',
    ];
    assert_eq!(decode_utf16_values(&d, false), "a b c");
    d.push(0); // odd trailing byte is ignored
    assert_eq!(decode_utf16_values(&d, false), "a b c");
    assert_eq!(decode_id3_text(b""), "");
    assert_eq!(decode_id3_text(b"\x02\x00x"), "x");
    assert_eq!(decode_id3_text(b"\x03a\0b"), "a b");
    // ID3v2.2 tag with unsynchronisation and a bad size: no panic, frames
    // read as far as they go.
    let mut tag = b"ID3\x02\x00\x80\x00\x00\x00\x20".to_vec();
    tag.extend_from_slice(b"TT2\x00\x00\x05\x00Song");
    tag.extend_from_slice(b"TP1\x00\xFF\x00\x00\x00Who"); // size runs past the end
    let mut c = io::Cursor::new(tag);
    let s = salvage_id3(&mut c);
    assert_eq!(s.text(b"TIT2"), "Song");
    assert_eq!(s.text(b"TPE1"), "Who");
    assert!(s.id3v1.is_none());
    // Not ID3, too short, unknown version.
    assert!(salvage_id3v2(&mut io::Cursor::new(b"ID3")).is_none());
    assert!(salvage_id3v2(&mut io::Cursor::new(b"ID3\x05\0\0\0\0\0\0")).is_none());
    assert!(salvage_id3v2(&mut io::Cursor::new(b"RIFF....WAVE")).is_none());
}

#[test]
fn read_wma_is_not_supported() {
    // lofty has no ASF reader: the caller shows the file name.
    assert_eq!(read(&fx("tagged.wma")), None);
    assert_eq!(read_embedded_lyrics(&fx("tagged.wma")), None);
}

#[test]
fn read_album_fields() {
    let r = must_read("utf8_v24.mp3"); // ID3v2.4 TPE2 / TPOS "2/3" / TDRC date
    assert_eq!(r.album_artist, "群星合唱团");
    assert_eq!(r.disc_no, 2);
    assert_eq!(r.year, 2004);
    let r = must_read("gbk_v23.mp3"); // ID3v2.3 Latin-1 TPE2 holding GBK, TYER
    assert_eq!(r.album_artist, "陈墨言");
    assert_eq!(r.disc_no, 1);
    assert_eq!(r.year, 2003);
    assert_eq!(must_read("big5_v23.mp3").album_artist, "陳墨言");
    assert_eq!(must_read("sjis_v23.mp3").album_artist, "森川ユキ");
    let r = must_read("tagged.flac"); // Xiph ALBUMARTIST / DISCNUMBER / DATE
    assert_eq!(r.album_artist, "陈墨言");
    assert_eq!(r.disc_no, 2);
    assert_eq!(r.year, 2005);
    let r = must_read("tagged.ogg"); // "ALBUM ARTIST" with mojibake, "3/4"
    assert_eq!(r.album_artist, "陈墨言");
    assert_eq!(r.disc_no, 3);
    assert_eq!(r.year, 0);
    let r = must_read("tagged.opus"); // ALBUMARTIST / "1/1" / DATE
    assert_eq!(r.album_artist, "合唱团");
    assert_eq!(r.disc_no, 1);
    assert_eq!(r.year, 2009);
    let r = must_read("tagged.m4a"); // aART / disk / ©day
    assert_eq!(r.album_artist, "专辑歌手");
    assert_eq!(r.disc_no, 1);
    assert_eq!(r.year, 2006);
    let r = must_read("ape_tag.mp3"); // APE Album Artist / Disc / Year
    assert_eq!(r.album_artist, "陈墨言");
    assert_eq!(r.disc_no, 4);
    assert_eq!(r.year, 2007);
    let r = must_read("id3.wav"); // ID3v2 chunk in a WAV
    assert_eq!(r.album_artist, "WAV 专辑歌手");
    assert_eq!(r.disc_no, 1);
    assert_eq!(r.year, 2010);
    let r = must_read("tagged.aiff"); // ID3v2 chunk in an AIFF
    assert_eq!(r.album_artist, "AIFF 专辑歌手");
    assert_eq!(r.disc_no, 3);
    assert_eq!(r.year, 2011);
    let r = must_read("info_gbk.wav"); // RIFF INFO ICRD / IPRT
    assert!(r.album_artist.is_empty());
    assert_eq!(r.disc_no, 0);
    assert_eq!(r.year, 2001);
    assert_eq!(r.track_no, 8);
    let r = must_read("base.wav");
    assert!(r.album_artist.is_empty());
    assert_eq!(r.disc_no, 0);
    assert_eq!(r.year, 0);
    let r = must_read("v1_latin.mp3"); // ID3v1 year
    assert_eq!(r.year, 2004);
    assert!(r.album_artist.is_empty());
}

#[test]
fn read_unicode_file_name() {
    let d = TempDir::new("名字");
    let p = d.copy_fx("utf8_v24.mp3", "林小舟 - 星河夜行 ★.mp3");
    assert_eq!(read(&p).expect("readable").title, "星河夜行");
    let c = d.copy_fx("tagged.flac", "封面 ☆/歌.flac");
    assert_eq!(read_cover(&c).expect("cover").mime, "image/png");
    assert!(read_embedded_lyrics(&c).unwrap().starts_with("[00:01.00]"));
}

#[test]
fn read_missing_and_invalid_files() {
    let d = TempDir::new("invalid");
    assert_eq!(read(&d.path("does-not-exist.mp3")), None);
    assert_eq!(read(""), None);
    assert_eq!(read(&d.0), None); // a directory
    let txt = d.write("notes.txt", b"hello");
    assert_eq!(read(&txt), None); // unknown type
    assert_eq!(read_cover(&txt), None);
    assert_eq!(read_embedded_lyrics(&txt), None);
    assert_eq!(read_embedded_lyrics(&d.path("nope.flac")), None);
    assert_eq!(read_cover(""), None);
    assert_eq!(read_embedded_lyrics(""), None);
    let empty = d.write("empty.mp3", b"");
    assert_eq!(read(&empty), None);
}

#[test]
fn read_garbage_with_audio_extension() {
    let d = TempDir::new("garbage");
    let g = d.write("garbage.mp3", &b"this is not an mp3 file at all".repeat(10));
    assert_eq!(read(&g), None);
    assert_eq!(read_cover(&g), None);
    assert_eq!(read_embedded_lyrics(&g), None);
}

/// Truncated and bit-flipped copies of every fixture: nothing may panic out
/// of the public functions or hang.
#[test]
fn read_survives_damaged_files() {
    let d = TempDir::new("damaged");
    let names: Vec<String> = fs::read_dir(fixture_dir())
        .expect("fixtures")
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.ends_with(".py"))
        .collect();
    assert!(names.len() > 20);
    let mut seed: u32 = 0x1234_5678;
    for name in &names {
        let data = fx_bytes(name);
        let ext = paths::extension_lower(name);
        for cut in [
            1usize,
            10,
            64,
            200,
            data.len() / 3,
            data.len() / 2,
            data.len() - 1,
        ] {
            let p = d.write(&format!("cut{cut}{ext}"), &data[..cut.min(data.len())]);
            let _ = read(&p);
            let _ = read_cover(&p);
            let _ = read_embedded_lyrics(&p);
        }
        for round in 0..4 {
            let mut bad = data.clone();
            for _ in 0..8 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                // Damage the tag area at the start most of the time.
                let span = if round < 3 {
                    bad.len().min(400)
                } else {
                    bad.len()
                };
                let i = (seed as usize >> 8) % span;
                bad[i] ^= (seed >> 3) as u8 | 1;
            }
            let p = d.write(&format!("flip{round}{ext}"), &bad);
            let _ = read(&p);
            let _ = read_cover(&p);
            let _ = read_embedded_lyrics(&p);
        }
    }
}

#[test]
fn fenced_turns_panics_into_none() {
    // (The panic message is printed; the test passes.)
    let r: Option<i32> = fenced(|| panic!("parser bug (expected by this test)"));
    assert_eq!(r, None);
    assert_eq!(fenced(|| 7), Some(7));
}

// ---------------------------------------------------------------------------
// read_cover()
// ---------------------------------------------------------------------------

#[test]
fn cover_embedded_formats() {
    let jpg = fx_bytes("img.jpg");
    let png = fx_bytes("img.png");
    assert!(jpg.len() > 3 && png.len() > 8);
    // FLAC: back cover (JPEG) comes first, the front cover (PNG) wins.
    let c = read_cover(&fx("tagged.flac")).expect("flac cover");
    assert_eq!(c.bytes, png);
    assert_eq!(c.mime, "image/png");
    let c = read_cover(&fx("tagged.ogg")).expect("ogg cover"); // METADATA_BLOCK_PICTURE
    assert_eq!(c.bytes, jpg);
    assert_eq!(c.mime, "image/jpeg");
    let c = read_cover(&fx("tagged.m4a")).expect("m4a cover"); // covr
    assert_eq!(c.bytes, png);
    assert_eq!(c.mime, "image/png");
    let c = read_cover(&fx("ape_tag.mp3")).expect("ape cover"); // APE "Cover Art (Front)"
    assert_eq!(c.bytes, jpg);
    assert_eq!(c.mime, "image/jpeg");
    let c = read_cover(&fx("apic.mp3")).expect("apic cover"); // ID3v2 APIC, front preferred
    assert_eq!(c.bytes, png);
    assert_eq!(c.mime, "image/png");
}

#[test]
fn cover_folder_fallback() {
    let jpg = fx_bytes("img.jpg");
    let png = fx_bytes("img.png");
    let d = TempDir::new("covers");
    let song = |dir: &str| d.copy_fx("base.mp3", &format!("{dir}/song.mp3"));

    // Folder.JPG beats AlbumArtSmall.jpg and other.png (case-insensitive).
    let s = song("dir_named");
    d.write("dir_named/Folder.JPG", &jpg);
    d.write("dir_named/AlbumArtSmall.jpg", &png);
    d.write("dir_named/other.png", &png);
    d.write("dir_named/notes.txt", b"x");
    let c = read_cover(&s).expect("named");
    assert_eq!(c.bytes, jpg);
    assert_eq!(c.mime, "image/jpeg");

    // AlbumArt_{GUID}_Large beats AlbumArtSmall.
    let s = song("dir_albumart");
    d.write("dir_albumart/AlbumArtSmall.jpg", &png);
    d.write("dir_albumart/AlbumArt_{X}_Large.jpg", &jpg);
    d.write("dir_albumart/zz.png", &png);
    assert_eq!(read_cover(&s).expect("albumart").bytes, jpg);

    // The only image of a folder is used whatever its name.
    let s = song("dir_single");
    d.write("dir_single/scan01.png", &png);
    let c = read_cover(&s).expect("single");
    assert_eq!(c.bytes, png);
    assert_eq!(c.mime, "image/png");

    // Several unrelated images: none is guessed.
    let s = song("dir_none");
    d.write("dir_none/x.png", &png);
    d.write("dir_none/y.jpg", &jpg);
    assert_eq!(read_cover(&s), None);

    // cover.jpg over 16 MB is skipped, folder.png used instead.
    let s = song("dir_big");
    let mut big = b"\xFF\xD8\xFF".to_vec();
    big.resize(17 << 20, 0);
    d.write("dir_big/cover.jpg", &big);
    d.write("dir_big/folder.png", &png);
    assert_eq!(read_cover(&s).expect("big").bytes, png);

    // COVER.png is not an image: next candidate front.jpeg.
    let s = song("dir_junk");
    d.write("dir_junk/COVER.png", b"not an image at all");
    d.write("dir_junk/front.jpeg", &jpg);
    let c = read_cover(&s).expect("junk");
    assert_eq!(c.bytes, jpg);
    assert_eq!(c.mime, "image/jpeg");

    // Embedded art wins over a folder image...
    let s = song("dir_embedded");
    d.write("dir_embedded/cover.jpg", &jpg);
    let flac = d.copy_fx("tagged.flac", "dir_embedded/song.flac");
    assert_eq!(read_cover(&flac).expect("embedded").bytes, png);
    // ...and a file without embedded art in that folder gets the folder image.
    assert_eq!(read_cover(&s).expect("folder").bytes, jpg);

    // No art anywhere.
    assert_eq!(read_cover(&fx("utf8_v24.mp3")), None);
}

#[test]
fn cover_pick_ranks_and_mime() {
    let jpg = fx_bytes("img.jpg");
    let png = fx_bytes("img.png");
    let mut pick = CoverPick::default();
    pick.offer(&[], PictureType::CoverFront, Some("image/png")); // empty: ignored
    pick.offer(b"<-- http://x", PictureType::CoverFront, Some("-->")); // a link
    pick.offer(b"????", PictureType::CoverFront, Some("image/")); // bare type
    pick.offer(&jpg, PictureType::CoverBack, None);
    pick.offer(&png, PictureType::Other, None);
    pick.offer(&jpg, PictureType::Artist, None); // worse rank: ignored
    let c = pick.take().expect("picked");
    assert_eq!(c.bytes, png);
    let mut pick = CoverPick::default();
    pick.offer(b"\0\0\0\x0cjP  ", PictureType::Other, Some("Image/JP2"));
    assert_eq!(pick.take().expect("declared").mime, "image/jp2");
    assert_eq!(CoverPick::default().take(), None);
}

#[test]
fn sniff_image_magic() {
    assert_eq!(sniff_image(b"\xFF\xD8\xFF\xE0"), Some("image/jpeg"));
    assert_eq!(sniff_image(b"\x89PNG\r\n\x1A\n...."), Some("image/png"));
    assert_eq!(sniff_image(b"GIF89a.."), Some("image/gif"));
    assert_eq!(sniff_image(b"GIF87a.."), Some("image/gif"));
    let mut bmp = b"BM".to_vec();
    bmp.resize(26, 0);
    assert_eq!(sniff_image(&bmp), Some("image/bmp"));
    assert_eq!(sniff_image(b"BM short"), None);
    assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
    assert_eq!(sniff_image(b"RIFF\0\0\0\0WAVE"), None);
    assert_eq!(sniff_image(b""), None);
}

#[test]
fn cover_name_and_extension_ranks() {
    assert_eq!(cover_name_rank("cover"), Some(0));
    assert_eq!(cover_name_rank("folder"), Some(1));
    assert_eq!(cover_name_rank("front"), Some(2));
    assert_eq!(cover_name_rank("album"), Some(3));
    assert_eq!(cover_name_rank("albumart_{x}_large"), Some(4));
    assert_eq!(cover_name_rank("albumart"), Some(5));
    assert_eq!(cover_name_rank("albumartsmall"), Some(6));
    assert_eq!(cover_name_rank("covers"), None);
    assert_eq!(image_ext_rank(".jpg"), Some(0));
    assert_eq!(image_ext_rank(".bmp"), Some(3));
    assert_eq!(image_ext_rank(".gif"), None);
}

// ---------------------------------------------------------------------------
// read_embedded_lyrics()
// ---------------------------------------------------------------------------

#[test]
fn lyrics_id3v2() {
    // Timed SYLT beats a plain USLT.
    assert_eq!(
        read_embedded_lyrics(&fx("lyrics_sylt.mp3")).as_deref(),
        Some("[00:01.00]第一行\n[01:05.43]第二行")
    );
    // Latin-1 USLT holding GBK, CRLF normalised.
    assert_eq!(
        read_embedded_lyrics(&fx("lyrics_uslt.mp3")).as_deref(),
        Some("第一行歌词\n第二行歌词")
    );
    // SYLT with syllables ("\n" marks a new line) → enhanced LRC word tags.
    assert_eq!(
        read_embedded_lyrics(&fx("lyrics_syllables.mp3")).as_deref(),
        Some("[00:01.00]<00:01.00>Hel<00:01.50>lo \n[00:03.00]<00:03.00>Wor<00:03.50>ld")
    );
    // A USLT that already is LRC wins over SYLT; MPEG-frame SYLT is ignored.
    assert_eq!(
        read_embedded_lyrics(&fx("lyrics_uslt_lrc.mp3")).as_deref(),
        Some("[00:00.50]a\n[00:01.00]b")
    );
    assert_eq!(read_embedded_lyrics(&fx("utf8_v24.mp3")), None);
}

#[test]
fn lyrics_other_formats() {
    assert_eq!(
        read_embedded_lyrics(&fx("tagged.flac")).as_deref(),
        Some("[00:01.00]灯火落在河面上\n[00:03.00]风把旧信吹远了")
    );
    assert_eq!(
        read_embedded_lyrics(&fx("tagged.ogg")).as_deref(),
        Some("plain line 1\nplain line 2")
    );
    assert_eq!(
        read_embedded_lyrics(&fx("tagged.opus")).as_deref(),
        Some("opus lyrics")
    );
    assert_eq!(
        read_embedded_lyrics(&fx("tagged.m4a")).as_deref(),
        Some("m4a lyrics\n歌词")
    );
    assert_eq!(
        read_embedded_lyrics(&fx("ape_tag.mp3")).as_deref(),
        Some("ape lyrics")
    );
    assert_eq!(read_embedded_lyrics(&fx("base.wav")), None);
}

#[test]
fn sylt_conversion_corners() {
    let e = |v: &[(u32, &str)]| -> Vec<(u32, String)> {
        v.iter().map(|&(t, s)| (t, s.to_owned())).collect()
    };
    assert_eq!(sylt_to_lrc(&[]), "");
    // Whole lines, some with a leading newline: every entry is a line.
    assert_eq!(
        sylt_to_lrc(&e(&[(0, "a "), (61_005, "\nb\r\nc")])),
        "[00:00.00]a\n[01:01.00]b  c"
    );
    // Hours of minutes do not wrap.
    assert_eq!(sylt_to_lrc(&e(&[(6_000_000, "x")])), "[100:00.00]x");
    assert!(looks_like_lrc("[00:01.00]x"));
    assert!(looks_like_lrc("text\n[1:23]x"));
    assert!(!looks_like_lrc("[ar:someone]"));
    assert!(!looks_like_lrc("[1:2"));
    assert!(!looks_like_lrc("plain"));
    assert_eq!(finish_lyrics("\r\n a\r\nb\rc\0d \n"), "a\nb\ncd");
}

// ---------------------------------------------------------------------------
// Field decoding helpers
// ---------------------------------------------------------------------------

#[test]
fn decode_8bit_fields() {
    let gbk = |s: &str| encoding_rs::GBK.encode(s).0.into_owned();
    assert_eq!(decode_8bit_field(b"plain", false), "plain");
    assert_eq!(decode_8bit_field("天空".as_bytes(), false), "天空"); // UTF-8 as is
    assert_eq!(decode_8bit_field(b"Caf\xE9 \x93x\x94", false), "Café “x”");
    assert_eq!(
        decode_8bit_field(&gbk("夜空中的灯塔"), false),
        "夜空中的灯塔"
    );
    assert_eq!(decode_8bit_field(b"ab\0cd", false), "ab"); // ends at NUL
    assert_eq!(decode_8bit_field(b"", true), "");
    // Fixed-width field cut in the middle of a character.
    let mut cut = gbk("Q山水间山水间山水间山水间山水间");
    cut.truncate(30);
    assert_eq!(
        decode_8bit_field(&cut, true),
        "Q山水间山水间山水间山水间山水"
    );
    // Several NUL-separated values (ID3v2.4) are joined with a space.
    let mut multi = gbk("甲乙");
    multi.push(0);
    multi.extend(gbk("丙丁"));
    let as_latin1: String = multi.iter().map(|&b| char::from(b)).collect();
    assert_eq!(decode_latin1_text(&as_latin1, false), "甲乙 丙丁");
    // Text above U+00FF did not come from Latin-1 bytes: left alone.
    assert_eq!(decode_latin1_text("天空", false), "天空");
}

#[test]
fn clean_fields() {
    assert_eq!(clean_field(""), "");
    assert_eq!(clean_field("  a\tb\0 "), "a b");
    assert_eq!(clean_field("\u{3000}標題\u{3000}"), "標題");
    assert_eq!(clean_field("x\u{1}y"), "x y");
    assert_eq!(clean_field("Renée"), "Renée");
    let mojibake: String = encoding_rs::GBK
        .encode("稻田风")
        .0
        .iter()
        .map(|&b| char::from(b))
        .collect();
    assert_eq!(clean_field(&mojibake), "稻田风");
}

#[test]
fn numbers_and_years() {
    assert_eq!(leading_number("3", 999), 3);
    assert_eq!(leading_number(" 3/12", 999), 3);
    assert_eq!(leading_number("03 of 12", 999), 3);
    assert_eq!(leading_number("1000", 999), 0);
    assert_eq!(leading_number("x3", 999), 0);
    assert_eq!(leading_number("", 999), 0);
    assert_eq!(leading_number("99999999999999999999999", 999), 0);
    assert_eq!(track_number("12345"), 9999);
    assert_eq!(track_number("7/9"), 7);
    assert_eq!(year_of("2004"), 2004);
    assert_eq!(year_of("2004-05-01"), 2004);
    assert_eq!(year_of("05/01/2004"), 2004);
    assert_eq!(year_of("12345 0000 1999"), 1999);
    assert_eq!(year_of("年份"), 0);
    assert_eq!(year_number("2005-11-01"), 2005);
    assert_eq!(year_number("12345"), 0);
}

#[test]
fn riff_info_reader() {
    let mut f = File::open(fx("info_gbk.wav")).expect("fixture");
    let items = read_riff_info(&mut f).expect("parse");
    let ids: Vec<&[u8]> = items.iter().map(|(id, _)| &id[..]).collect();
    assert_eq!(ids, [&b"INAM"[..], b"IART", b"IPRD", b"ICRD", b"IPRT"]);
    assert_eq!(riff_value(&items, b"ICRD"), Some(&b"2001\0\0"[..])); // gen.py pads to even
    assert_eq!(riff_value(&items, b"ICMT"), None);
    // Not RIFF, and a chunk size running past the end.
    assert!(read_riff_info(&mut io::Cursor::new(b"RIFX0000WAVE"))
        .unwrap()
        .is_empty());
    let mut v = b"RIFF\0\0\0\0WAVELIST\x20\0\0\0INFOINAM\xff\0\0\0ab".to_vec();
    assert!(read_riff_info(&mut io::Cursor::new(&v)).unwrap().is_empty());
    v.resize(8 + 4 + 8 + 0x20, 0);
    let items = read_riff_info(&mut io::Cursor::new(&v)).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0, *b"INAM");
}

// ---------------------------------------------------------------------------
// TagCache
// ---------------------------------------------------------------------------

fn st(size: u64, mtime: i64) -> FileStat {
    FileStat { size, mtime }
}

fn sample_result(title: &str, n: i32) -> TagFields {
    TagFields {
        title: title.to_owned(),
        artist: "林小舟".to_owned(),
        album: format!("Album {n}"),
        album_artist: format!("群星 {}", n % 7),
        year: 1990 + n % 30,
        disc_no: n % 3,
        track_no: n,
        duration: 123.456,
        bitrate: 320,
        sample_rate: 44100,
        channels: 2,
        bits: n % 2 * 16,
    }
}

fn same(a: &TagFields, b: &TagFields) -> bool {
    a.title == b.title
        && a.artist == b.artist
        && a.album == b.album
        && a.track_no == b.track_no
        && (a.duration - b.duration).abs() < 0.0015
        && a.bitrate == b.bitrate
        && a.bits == b.bits
        && a.sample_rate == b.sample_rate
        && a.channels == b.channels
        && a.album_artist == b.album_artist
        && a.year == b.year
        && a.disc_no == b.disc_no
}

#[test]
fn cache_store_lookup() {
    let c = TagCache::new();
    assert_eq!(c.len(), 0);
    assert!(c.is_empty());
    assert_eq!(c.lookup("/a.mp3", st(1, 2)), None);
    let r = sample_result("星河夜行", 1);
    c.store("/a.mp3", st(1000, 1_700_000_000), Some(&r));
    assert_eq!(c.len(), 1);
    let out = c.lookup("/a.mp3", st(1000, 1_700_000_000)).expect("hit");
    assert!(same(&out.expect("readable"), &r));
    assert_eq!(c.lookup("/a.mp3", st(1001, 1_700_000_000)), None); // size changed
    assert_eq!(c.lookup("/a.mp3", st(1000, 1_700_000_001)), None); // mtime changed
    assert_eq!(c.lookup("/b.mp3", st(1000, 1_700_000_000)), None);
    c.store(
        "/a.mp3",
        st(1001, 1_700_000_001),
        Some(&sample_result("new", 2)),
    ); // replaces
    assert_eq!(c.len(), 1);
    let out = c.lookup("/a.mp3", st(1001, 1_700_000_001)).expect("hit");
    assert_eq!(out.expect("readable").title, "new");
    c.store("", st(1, 1), Some(&r)); // ignored
    assert_eq!(c.len(), 1);
    c.store("/bad.mp3", st(1, 1), None); // known unreadable
    assert_eq!(c.lookup("/bad.mp3", st(1, 1)), Some(None));
}

#[test]
fn cache_save_load_round_trip() {
    let d = TempDir::new("cache_rt");
    let file = d.path("tagcache.rs.txt");
    let odd_path = "/music/tab\there/new\nline/back\\slash/cr\r.mp3";
    {
        let c = TagCache::new();
        assert!(c.save().is_err()); // no file set yet
        assert!(c.load(&file).is_err()); // missing file
        let mut weird = sample_result("t\\a\tb\nc\r\\n", 9);
        weird.artist.clear();
        weird.album_artist = "aa\tbb\\".to_owned();
        weird.duration = 0.0;
        c.store(odd_path, st(5, -3), Some(&weird));
        c.store("/music/broken.mp3", st(7, 8), None); // lofty could not read it
        for i in 0..500 {
            c.store(
                &format!("/music/{i} 歌.flac"),
                st(i as u64, i64::from(i) * 10),
                Some(&sample_result(&format!("曲{i}"), i)),
            );
        }
        c.save().expect("save");
    }
    let raw = fs::read(&file).expect("cache file");
    assert!(raw.starts_with(b"WPTAGCACHE-RS 2\n"));
    assert!(!paths::exists(&format!("{file}.tmp")));

    let c = TagCache::new();
    c.load(&file).expect("load");
    assert_eq!(c.len(), 502);
    let out = c
        .lookup(odd_path, st(5, -3))
        .expect("hit")
        .expect("readable");
    assert_eq!(out.title, "t\\a\tb\nc\r\\n");
    assert_eq!(out.artist, "");
    assert_eq!(out.album_artist, "aa\tbb\\");
    assert_eq!(out.duration, 0.0);
    assert_eq!(c.lookup("/music/broken.mp3", st(7, 8)), Some(None));
    let out = c.lookup("/music/499 歌.flac", st(499, 4990)).expect("hit");
    assert!(same(&out.expect("readable"), &sample_result("曲499", 499)));
    let out = c.lookup("/music/0 歌.flac", st(0, 0)).expect("hit");
    assert!(same(&out.expect("readable"), &sample_result("曲0", 0)));
}

#[test]
fn cache_save_only_when_dirty() {
    let d = TempDir::new("cache_dirty");
    let file = d.path("tagcache.rs.txt");
    let c = TagCache::new();
    assert!(c.load(&file).is_err());
    c.save().expect("no-op save"); // nothing stored: nothing to write
    assert!(!paths::exists(&file));
    c.store("/x.mp3", st(1, 2), Some(&sample_result("x", 1)));
    c.save().expect("save");
    assert!(paths::exists(&file));
    fs::remove_file(&file).expect("rm");
    c.save().expect("save"); // unchanged since the last save
    assert!(!paths::exists(&file));
    c.store("/x.mp3", st(1, 2), Some(&sample_result("x", 1))); // identical: still clean
    c.save().expect("save");
    assert!(!paths::exists(&file));
    c.store("/x.mp3", st(1, 3), Some(&sample_result("x", 1))); // mtime changed
    c.save().expect("save");
    assert!(paths::exists(&file));
    // A freshly loaded cache is clean.
    let c2 = TagCache::new();
    c2.load(&file).expect("load");
    fs::remove_file(&file).expect("rm");
    c2.save().expect("save");
    assert!(!paths::exists(&file));
    // Storing before load keeps the cache dirty, and the stored entry wins.
    c.store("/x.mp3", st(1, 4), Some(&sample_result("x", 1)));
    c.save().expect("save");
    let c3 = TagCache::new();
    c3.store("/x.mp3", st(1, 4), Some(&sample_result("newer", 1)));
    c3.load(&file).expect("load");
    assert_eq!(
        c3.lookup("/x.mp3", st(1, 4))
            .expect("hit")
            .expect("readable")
            .title,
        "newer"
    );
    fs::remove_file(&file).expect("rm");
    c3.save().expect("save");
    assert!(paths::exists(&file));
}

#[test]
fn cache_tolerates_corruption() {
    let d = TempDir::new("cache_bad");
    let file = d.path("tagcache.rs.txt");
    let mut s: Vec<u8> = b"WPTAGCACHE-RS 1\n".to_vec();
    let mut line = |l: &[u8]| s.extend_from_slice(l);
    line(
        "/good1.mp3\t100\t5\t1\tTitle\tArtist\tAlbum\t3\t2500\t128\t44100\t2\t群星\t2004\t2\n"
            .as_bytes(),
    );
    line(b"/few.mp3\t100\t5\t1\tTitle\n");
    line(b"/many.mp3\t1\t1\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\textra\n");
    line(b"/badnum.mp3\t1x0\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/emptynum.mp3\t\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/plus.mp3\t+1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/badesc.mp3\t1\t5\t1\tt\\q\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/trailing_backslash.mp3\t1\t5\t1\tt\\\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/badutf8.mp3\t1\t5\t1\tt\xFF\xFE\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/negsize.mp3\t-1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/okflag.mp3\t1\t5\t2\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/negtrack.mp3\t1\t5\t1\tt\ta\tal\t-1\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/overflow.mp3\t1\t5\t1\tt\ta\tal\t99999999999\t1\t1\t1\t1\tAA\t1\t1\n");
    line(b"/negyear.mp3\t1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t-1\t1\n");
    line(b"/baddisc.mp3\t1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\tx\n");
    line(b"/oldrecord.mp3\t1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\n"); // 12 fields
    line(b"\t1\t5\t1\tt\ta\tal\t1\t1\t1\t1\t1\tAA\t1\t1\n"); // empty path
    line(b"\n");
    line(b"\0\0\0garbage\0\n");
    line("/good2.mp3\t200\t6\t1\t\\\\x\\ty\\nz\t周\t\t0\t0\t0\t0\t0\t\t0\t0\r\n".as_bytes()); // CRLF
    line(b"/truncated.mp3\t1\t5\t1\tt\ta\tal\t1\t1\t1"); // no newline
    fs::write(&file, &s).expect("write");

    let c = TagCache::new();
    c.load(&file).expect("load");
    assert_eq!(c.len(), 2);
    let out = c
        .lookup("/good1.mp3", st(100, 5))
        .expect("hit")
        .expect("readable");
    assert_eq!(out.title, "Title");
    assert_eq!(out.track_no, 3);
    assert!((out.duration - 2.5).abs() < 1e-9);
    assert_eq!(out.bitrate, 128);
    assert_eq!(out.album_artist, "群星");
    assert_eq!(out.year, 2004);
    assert_eq!(out.disc_no, 2);
    let out = c
        .lookup("/good2.mp3", st(200, 6))
        .expect("hit")
        .expect("readable");
    assert_eq!(out.title, "\\x\ty\nz");
    assert_eq!(out.artist, "周");
    assert_eq!(c.lookup("/truncated.mp3", st(1, 5)), None);
    assert_eq!(c.lookup("/badesc.mp3", st(1, 5)), None);
}

#[test]
fn bits_of_lossless_files_only() {
    for (name, bits) in [
        ("tagged.flac", 16),
        ("base.wav", 16),
        ("tagged.aiff", 16),
        ("base.mp3", 0),
        ("tagged.m4a", 0), // AAC
        ("tagged.ogg", 0),
        ("tagged.opus", 0),
    ] {
        assert_eq!(must_read(name).bits, bits, "{name}");
    }
}

#[test]
fn cache_of_the_version_before() {
    // Its records lack the bits per sample: the files that may have some
    // are read again, the others are kept.
    let d = TempDir::new("cache_v1");
    let file = d.path("tagcache.rs.txt");
    let rest = "\t1\t2\t1\tt\ta\tal\t1\t1000\t320\t44100\t2\taa\t2000\t1\n";
    fs::write(
        &file,
        format!(
            "WPTAGCACHE-RS 1\n/a.mp3{rest}/b.flac{rest}/c.M4A{rest}/d.opus{rest}\
             /e.flac\t1\t2\t0\t\t\t\t0\t0\t0\t0\t0\t\t0\t0\n"
        ),
    )
    .unwrap();
    let c = TagCache::new();
    c.load(&file).expect("load");
    let hit = |p: &str| c.lookup(p, st(1, 2));
    assert_eq!(hit("/a.mp3").expect("hit").expect("tags").bitrate, 320);
    assert!(hit("/d.opus").is_some());
    assert_eq!(hit("/e.flac"), Some(None)); // not audio: still so
    assert!(hit("/b.flac").is_none() && hit("/c.M4A").is_none());
    // Written in the new format, with them.
    c.store("/b.flac", st(1, 2), Some(&sample_result("b", 1)));
    c.save().expect("save");
    let c = TagCache::new();
    c.load(&file).expect("load");
    assert_eq!(c.len(), 4);
    assert_eq!(c.lookup("/b.flac", st(1, 2)).unwrap().unwrap().bits, 16);
}

#[test]
fn cache_ignores_foreign_files() {
    let d = TempDir::new("cache_foreign");
    let file = d.path("tagcache.rs.txt");
    let c = TagCache::new();
    fs::write(
        &file,
        "WPTAGCACHE 0\n/a.mp3\t1\t1\t1\tt\ta\tal\t1\t1\t1\t1\t1\n",
    )
    .unwrap();
    assert!(c.load(&file).is_err());
    assert_eq!(c.len(), 0);
    // The C++ app's caches (versions 1 and 2) are never read.
    fs::write(
        &file,
        "WPTAGCACHE 1\n/a.mp3\t1\t1\t1\tt\ta\tal\t1\t1\t1\t1\t1\n",
    )
    .unwrap();
    assert!(c.load(&file).is_err());
    let cpp2 = "WPTAGCACHE 2\n/a.mp3\t1\t1\t1\tt\ta\tal\t1\t1\t1\t1\t1\taa\t1\t1\n";
    fs::write(&file, cpp2).unwrap();
    assert_eq!(
        c.load(&file).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(c.len(), 0);
    fs::write(&file, "").unwrap();
    assert!(c.load(&file).is_err());
    fs::write(&file, b"\x89PNG\r\n\x1A\n\0\0binary").unwrap();
    assert!(c.load(&file).is_err());
    assert_eq!(c.len(), 0);
    // The next save replaces the foreign file with a valid cache.
    c.store("/a.mp3", st(1, 1), Some(&sample_result("a", 1)));
    c.save().expect("save");
    let c2 = TagCache::new();
    c2.load(&file).expect("load");
    assert_eq!(c2.len(), 1);
}

#[test]
fn cache_prunes_stale_entries_of_large_caches() {
    let d = TempDir::new("cache_prune");
    let file = d.path("tagcache.rs.txt");
    let mut s = String::from("WPTAGCACHE-RS 1\n");
    for i in 0..25000 {
        let _ = writeln!(
            s,
            "/m/{i}.mp3\t1\t2\t1\tt\ta\tal\t1\t1000\t128\t44100\t2\taa\t2000\t1"
        );
    }
    fs::write(&file, s).unwrap();
    let key = |i: i32| format!("/m/{i}.mp3");
    {
        // Most entries seen this session: nothing is dropped.
        let c = TagCache::new();
        c.load(&file).expect("load");
        assert_eq!(c.len(), 25000);
        for i in 0..13000 {
            assert!(c.lookup(&key(i), st(1, 2)).is_some());
        }
        c.store("/new.mp3", st(1, 2), Some(&sample_result("n", 1)));
        c.save().expect("save");
    }
    {
        // Few entries seen: the rest goes.
        let c = TagCache::new();
        c.load(&file).expect("load");
        assert_eq!(c.len(), 25001);
        for i in 0..100 {
            assert!(c.lookup(&key(i), st(1, 2)).is_some());
        }
        assert_eq!(c.lookup(&key(200), st(1, 3)), None); // a miss does not count as seen
        c.store("/new2.mp3", st(1, 2), Some(&sample_result("n", 2)));
        c.save().expect("save");
    }
    let c = TagCache::new();
    c.load(&file).expect("load");
    assert_eq!(c.len(), 101);
    assert!(c.lookup(&key(99), st(1, 2)).is_some());
    assert!(c.lookup("/new2.mp3", st(1, 2)).is_some());
    assert_eq!(c.lookup(&key(100), st(1, 2)), None);
}

#[test]
fn cache_concurrent_access() {
    let c = Arc::new(TagCache::new());
    let threads: Vec<_> = (0..4)
        .map(|t| {
            let c = Arc::clone(&c);
            thread::spawn(move || {
                for i in 0..2000 {
                    let p = format!("/p{}", i % 100);
                    let s = st((i % 100) as u64, t);
                    c.store(&p, s, Some(&sample_result("x", i)));
                    let _ = c.lookup(&p, s);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(c.len(), 100);
}

// ---------------------------------------------------------------------------
// TagLoader
// ---------------------------------------------------------------------------

const LOADER_FILES: [&str; 5] = [
    "utf8_v24.mp3",
    "gbk_v23.mp3",
    "tagged.flac",
    "tagged.ogg",
    "tagged.m4a",
];
const LOADER_TITLES: [&str; 5] = ["星河夜行", "东风笛", "夜航船", "Ogg Title", "M4A 标题"];

fn missing_path(i: u64) -> String {
    fx(&format!("missing_{i}.mp3"))
}

/// `n` jobs; every 7th file is missing.
fn make_jobs(n: u64) -> Vec<Job> {
    (0..n)
        .map(|i| Job {
            id: i,
            path: if i % 7 == 3 {
                missing_path(i)
            } else {
                fx(LOADER_FILES[(i % 5) as usize])
            },
        })
        .collect()
}

fn check_result(r: &LoadResult) {
    if r.id % 7 == 3 {
        assert!(r.missing);
        assert!(r.tags.is_none());
        assert_eq!(r.path, missing_path(r.id));
    } else {
        assert!(!r.missing);
        let t = r.tags.as_ref().expect("readable");
        assert_eq!(t.title, LOADER_TITLES[(r.id % 5) as usize]);
        assert!((t.duration - 1.0).abs() < 0.1);
        assert_eq!(r.path, fx(LOADER_FILES[(r.id % 5) as usize]));
    }
}

fn counter_notify(n: &Arc<AtomicUsize>) -> Option<Box<dyn Fn() + Send + Sync>> {
    let n = Arc::clone(n);
    Some(Box::new(move || {
        n.fetch_add(1, Ordering::SeqCst);
    }))
}

#[test]
fn loader_processes_all_jobs() {
    let cache = Arc::new(TagCache::new());
    let notes = Arc::new(AtomicUsize::new(0));
    let loader = TagLoader::new(Some(Arc::clone(&cache)));
    loader.set_notify(counter_notify(&notes));
    assert_eq!(loader.pending(), 0);
    loader.enqueue(make_jobs(200));
    assert!(wait_until(|| loader.pending() == 0));
    assert!(wait_until(|| notes.load(Ordering::SeqCst) >= 1));
    let res = loader.take_results();
    assert_eq!(res.len(), 200);
    let ids: BTreeSet<u64> = res.iter().map(|r| r.id).collect();
    res.iter().for_each(check_result);
    assert_eq!(ids.len(), 200);
    assert_eq!(ids.last(), Some(&199));
    // FIFO without prioritize().
    for (i, r) in res.iter().enumerate() {
        assert_eq!(r.id, i as u64);
    }
    assert_eq!(cache.len(), 5); // missing files are not cached
    assert!(loader.take_results().is_empty());
}

#[test]
fn loader_uses_cache() {
    let path = fx("gbk_v23.mp3");
    let stat = paths::file_stat(&path).expect("stat");
    let cache = Arc::new(TagCache::new());
    let fake = sample_result("from cache", 4);
    cache.store(&path, stat, Some(&fake));
    cache.store(&fx("utf8_v24.mp3"), st(1, 1), Some(&fake)); // stale: size/mtime differ
    let d = TempDir::new("loader_cache");
    let unreadable = d.write("unreadable.mp3", b"no audio here");
    let loader = TagLoader::new(Some(Arc::clone(&cache)));
    loader.enqueue([
        Job {
            id: 1,
            path: path.clone(),
        },
        Job {
            id: 2,
            path: fx("utf8_v24.mp3"),
        },
        Job {
            id: 3,
            path: unreadable.clone(),
        },
    ]);
    assert!(wait_until(|| loader.pending() == 0));
    let res = loader.take_results();
    assert_eq!(res.len(), 3);
    assert_eq!(res[0].tags.as_ref().unwrap().title, "from cache");
    assert_eq!(res[1].tags.as_ref().unwrap().title, "星河夜行");
    assert_eq!(res[2].tags, None);
    assert!(!res[2].missing);
    let s2 = paths::file_stat(&fx("utf8_v24.mp3")).unwrap();
    let out = cache.lookup(&fx("utf8_v24.mp3"), s2).expect("refreshed");
    assert_eq!(out.unwrap().title, "星河夜行");
    // Unreadable files are remembered as such.
    let s3 = paths::file_stat(&unreadable).unwrap();
    assert_eq!(cache.lookup(&unreadable, s3), Some(None));
}

#[test]
fn loader_prioritize_and_cancel() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let notes = Arc::new(AtomicUsize::new(0));
    let loader = TagLoader::new(None);
    // The first notification blocks the worker until the test has rearranged
    // the queue, which makes the processing order deterministic.
    {
        let gate = Arc::clone(&gate);
        let notes = Arc::clone(&notes);
        loader.set_notify(Some(Box::new(move || {
            notes.fetch_add(1, Ordering::SeqCst);
            let (m, cv) = &*gate;
            let mut open = m.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
        })));
    }
    loader.enqueue(make_jobs(200));
    assert!(wait_until(|| notes.load(Ordering::SeqCst) == 1));
    assert_eq!(loader.pending(), 199);
    loader.prioritize(&[150, 20, 151, 999 /* unknown */, 0 /* done */]);
    loader.cancel(&[5, 6, 151, 0 /* result already produced */, 12345]);
    assert_eq!(loader.pending(), 196);
    {
        let (m, cv) = &*gate;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }
    assert!(wait_until(|| loader.pending() == 0));
    let res = loader.take_results();
    let mut want = vec![150u64, 20];
    want.extend((1..200).filter(|i| ![5, 6, 20, 150, 151].contains(i)));
    let got: Vec<u64> = res.iter().map(|r| r.id).collect();
    res.iter().for_each(check_result);
    assert_eq!(got, want);
    assert_eq!(notes.load(Ordering::SeqCst), 1); // coalesced: nothing taken in between
}

#[test]
fn loader_notify_coalescing() {
    let notes = Arc::new(AtomicUsize::new(0));
    let loader = TagLoader::new(None);
    loader.set_notify(counter_notify(&notes));
    loader.enqueue((0..20).map(|i| Job {
        id: i,
        path: fx("utf8_v24.mp3"),
    }));
    assert!(wait_until(
        || loader.pending() == 0 && notes.load(Ordering::SeqCst) == 1
    ));
    thread::sleep(Duration::from_millis(20));
    assert_eq!(notes.load(Ordering::SeqCst), 1);
    assert_eq!(loader.take_results().len(), 20);
    assert!(loader.take_results().is_empty());
    loader.enqueue([
        Job {
            id: 100,
            path: fx("tagged.flac"),
        },
        Job {
            id: 101,
            path: fx("nope.mp3"),
        },
    ]);
    assert!(wait_until(
        || loader.pending() == 0 && notes.load(Ordering::SeqCst) == 2
    ));
    assert_eq!(loader.take_results().len(), 2);
    // Duplicate ids while pending: one job, the latest path.
    loader.set_notify(None);
    loader.enqueue([
        Job {
            id: 200,
            path: fx("nope.mp3"),
        },
        Job {
            id: 200,
            path: fx("tagged.ogg"),
        },
    ]);
    assert!(wait_until(|| loader.pending() == 0));
    let dup = loader.take_results();
    assert_eq!(dup.len(), 1);
    assert_eq!(dup[0].tags.as_ref().unwrap().title, "Ogg Title");
    assert_eq!(notes.load(Ordering::SeqCst), 2);
}

#[test]
fn loader_cancel_all() {
    let loader = TagLoader::new(None);
    loader.enqueue(make_jobs(200));
    thread::sleep(Duration::from_millis(5));
    loader.cancel_all();
    assert_eq!(loader.pending(), 0);
    // The single worker is FIFO: once the sentinel is done, whatever was in
    // flight during cancel_all() has finished too and must have been dropped.
    loader.enqueue([Job {
        id: 1000,
        path: fx("tagged.flac"),
    }]);
    assert!(wait_until(|| loader.pending() == 0));
    let mut res = Vec::new();
    assert!(wait_until(|| {
        res.extend(loader.take_results());
        !res.is_empty()
    }));
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].id, 1000);
}

#[test]
fn loader_destroys_promptly() {
    let jobs: Vec<Job> = (0..20000)
        .map(|i| Job {
            id: i,
            path: fx(LOADER_FILES[(i % 5) as usize]),
        })
        .collect();
    let loader = TagLoader::new(None);
    loader.enqueue(jobs);
    thread::sleep(Duration::from_millis(20));
    assert!(loader.pending() > 10000);
    let t0 = Instant::now();
    drop(loader);
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "took {:?}",
        t0.elapsed()
    );
    // Never started / empty loaders.
    drop(TagLoader::new(None));
    let l = TagLoader::new(None);
    l.enqueue([]);
    l.prioritize(&[1]);
    l.cancel(&[1]);
    l.cancel_all();
    assert!(l.take_results().is_empty());
    assert_eq!(l.pending(), 0);
}

#[test]
fn loader_concurrent_api_use() {
    let cache = Arc::new(TagCache::new());
    let loader = Arc::new(TagLoader::new(Some(cache)));
    let notes = Arc::new(AtomicUsize::new(0));
    loader.set_notify(counter_notify(&notes));
    let done = Arc::new(AtomicBool::new(false));
    let consumer = {
        let loader = Arc::clone(&loader);
        let done = Arc::clone(&done);
        thread::spawn(move || {
            let mut got = Vec::new();
            while !done.load(Ordering::SeqCst) {
                got.extend(loader.take_results());
                thread::sleep(Duration::from_micros(200));
            }
            got
        })
    };
    let producers: Vec<_> = (0..3u64)
        .map(|t| {
            let loader = Arc::clone(&loader);
            thread::spawn(move || {
                for i in 0..100u64 {
                    let id = t * 1000 + i;
                    loader.enqueue([Job {
                        id,
                        path: fx(LOADER_FILES[(i % 5) as usize]),
                    }]);
                    if i % 10 == 0 {
                        loader.prioritize(&[id, id.wrapping_sub(1)]);
                    }
                    if i % 25 == 24 {
                        loader.cancel(&[id]);
                    }
                }
            })
        })
        .collect();
    for p in producers {
        p.join().unwrap();
    }
    assert!(wait_until(|| loader.pending() == 0));
    thread::sleep(Duration::from_millis(5));
    done.store(true, Ordering::SeqCst);
    let mut got = consumer.join().unwrap();
    got.extend(loader.take_results());
    let mut ids = BTreeSet::new();
    for r in &got {
        assert!(ids.insert(r.id), "duplicate result {}", r.id);
        let t = r.tags.as_ref().expect("readable");
        assert_eq!(t.title, LOADER_TITLES[(r.id % 1000 % 5) as usize]);
    }
    // A cancelled job may already have been delivered; the rest all were.
    assert!(ids.len() >= 3 * 96 && ids.len() <= 300, "{}", ids.len());
    assert!(notes.load(Ordering::SeqCst) >= 1);
}

#[test]
fn loader_runs_thread_init_on_the_worker() {
    let (tx, rx) = std::sync::mpsc::channel();
    let loader = TagLoader::with_thread_init(None, move || {
        let _ = tx.send(thread::current().name().map(str::to_owned));
    });
    // Lazily started: nothing runs before the first job.
    assert!(rx.try_recv().is_err());
    loader.enqueue([Job {
        id: 1,
        path: fx("tagged.ogg"),
    }]);
    let name = rx.recv_timeout(Duration::from_secs(20)).expect("init ran");
    assert_eq!(name.as_deref(), Some("wp-tag-loader"));
    assert!(wait_until(|| loader.pending() == 0));
    assert_eq!(loader.take_results().len(), 1);
}

#[test]
fn loader_dropped_from_its_own_notify() {
    // The UI may drop the loader from inside the callback (on the worker
    // thread): it must neither deadlock nor join itself.
    let slot: Arc<Mutex<Option<TagLoader>>> = Arc::new(Mutex::new(None));
    let (tx, rx) = std::sync::mpsc::channel();
    let loader = TagLoader::new(None);
    {
        let slot = Arc::clone(&slot);
        loader.set_notify(Some(Box::new(move || {
            let taken = slot.lock().unwrap().take();
            drop(taken);
            let _ = tx.send(());
        })));
    }
    loader.enqueue(make_jobs(50));
    *slot.lock().unwrap() = Some(loader);
    rx.recv_timeout(Duration::from_secs(20)).expect("notified");
    assert!(slot.lock().unwrap().is_none());
}

#[test]
fn loader_survives_a_panicking_notify() {
    let loader = TagLoader::new(None);
    loader.set_notify(Some(Box::new(|| panic!("UI bug (expected by this test)"))));
    loader.enqueue(make_jobs(3));
    assert!(wait_until(|| loader.pending() == 0));
    assert_eq!(loader.take_results().len(), 3);
    // Still alive afterwards.
    loader.enqueue([Job {
        id: 9,
        path: fx("tagged.m4a"),
    }]);
    assert!(wait_until(|| loader.pending() == 0));
    assert_eq!(loader.take_results().len(), 1);
}

#[test]
fn cache_records_fuzz() {
    // Mutated cache records never panic; whatever parses writes back to the
    // same record.
    let entry = CacheEntry {
        size: 4321,
        mtime: -5,
        tags: Some(TagFields {
            title: "夜\\曲\t".into(),
            artist: "林 雨".into(),
            album: "季节\n".into(),
            album_artist: "VA".into(),
            year: 1999,
            disc_no: 2,
            track_no: 7,
            duration: 245.5,
            bitrate: 320,
            sample_rate: 48000,
            channels: 2,
            bits: 16,
        }),
        used: false,
    };
    let mut line = String::new();
    push_record(&mut line, "C:\\Music\\a.mp3", &entry);
    let line = line.trim_end_matches('\n').to_owned();
    assert!(parse_record(&line, false).is_some());
    let pieces: &[&[u8]] = &[
        b"\t",
        b"\\",
        b"\\t",
        b"\\q",
        b"-",
        b"0",
        b"9",
        b"\xE6\x9B",
        b" ",
    ];
    let mut seed = 0xFEDC_BA98_7654_3210_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..5000 {
        let mut b = line.as_bytes().to_vec();
        for _ in 0..1 + next() % 4 {
            let at = (next() % (b.len() as u64 + 1)) as usize;
            match next() % 3 {
                0 if at < b.len() => {
                    b.remove(at);
                }
                1 => {
                    let p = pieces[(next() % pieces.len() as u64) as usize];
                    b.splice(at..at, p.iter().copied());
                }
                _ if at < b.len() => b[at] = next() as u8,
                _ => {}
            }
        }
        let Ok(s) = std::str::from_utf8(&b) else {
            continue;
        };
        if let Some((path, e)) = parse_record(s, false) {
            let mut again = String::new();
            push_record(&mut again, &path, &e);
            let (p2, e2) = parse_record(again.trim_end_matches('\n'), false).unwrap();
            assert_eq!(p2, path);
            assert!(e2.size == e.size && e2.mtime == e.mtime && same_tags(&e2.tags, &e.tags));
        }
    }
}

#[test]
fn an_ogg_file_without_tags_is_read_again_at_the_next_start() {
    let dir = std::env::temp_dir().join(format!("wp-ogg-cache-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cache.txt").to_str().unwrap().to_owned();
    let stat = FileStat { size: 5, mtime: 7 };
    let some = TagFields {
        title: "T".into(),
        ..TagFields::default()
    };
    let c = TagCache::new();
    let _ = c.load(&file);
    c.store("/m/none.ogg", stat, None);
    c.store("/m/empty.OGG", stat, Some(&TagFields::default()));
    c.store("/m/tagged.ogg", stat, Some(&some));
    c.store("/m/empty.mp3", stat, Some(&TagFields::default()));
    c.save().unwrap();
    let c = TagCache::new();
    c.load(&file).unwrap();
    let known = |p| c.lookup(p, stat).is_some();
    assert!(!known("/m/none.ogg") && !known("/m/empty.OGG"));
    assert!(known("/m/tagged.ogg") && known("/m/empty.mp3"));
    std::fs::remove_dir_all(&dir).unwrap();
}
