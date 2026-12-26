//! Tests for `text`, ported from `winplayer/tests/test_text.cpp` plus cases
//! for the Rust API. Legacy-encoded samples are raw bytes produced with
//! Python's gbk / cp950 / cp932 / cp1252 codecs. All names, titles and lines
//! are invented.
//!
//! Most tests use `detect_with(.., Prefs::default())` so they do not depend
//! on the process-wide preferences; the tests that change those (or call the
//! public functions that read them) hold `prefs_lock()`.

use super::*;
use std::sync::{Mutex, MutexGuard};

/// Serialises tests that touch the process-wide preferences and restores the
/// defaults when dropped.
struct PrefsGuard(#[allow(dead_code)] MutexGuard<'static, ()>);

impl Drop for PrefsGuard {
    fn drop(&mut self) {
        set_legacy_preference(None);
        set_system_codepage(0);
    }
}

fn prefs_lock() -> PrefsGuard {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_legacy_preference(None);
    set_system_codepage(0);
    PrefsGuard(guard)
}

fn detect_default(bytes: &[u8]) -> Encoding {
    detect_with(bytes, Prefs::default())
}

/// Detection (with default preferences) + decoding must give the expected
/// encoding and text.
#[track_caller]
fn expect_decode(bytes: &[u8], want: Encoding, text: &str) {
    let got = detect_default(bytes);
    assert_eq!(got, want, "detect({bytes:02X?})");
    assert_eq!(decode(bytes, got), text);
}

fn repair(text: &str) -> Cow<'_, str> {
    repair_with(text, Prefs::default())
}

// ---------------------------------------------------------------------------
// UTF-8 validation / conversion
// ---------------------------------------------------------------------------

#[test]
fn ascii_and_utf8_validation() {
    assert_eq!(detect_default(b""), Encoding::Ascii);
    assert_eq!(
        detect_default(b"hello world, a long ASCII line that spans several words"),
        Encoding::Ascii
    );
    assert_eq!(detect_default("caf\u{E9}".as_bytes()), Encoding::Utf8);
    // A high byte at every position of a long buffer.
    for pos in 0..40 {
        let mut s = vec![b'a'; 40];
        s[pos] = 0x80;
        let e = detect_default(&s);
        assert!(
            e != Encoding::Ascii && e != Encoding::Utf8,
            "pos {pos}: {e}"
        );
    }
    for valid in [
        "plain",
        "李小明 - 晴天",
        "\u{1F600}",
        "\u{FFFD}", // a literal U+FFFD is valid
        "\u{10FFFF}",
    ] {
        assert!(
            matches!(
                detect_default(valid.as_bytes()),
                Encoding::Utf8 | Encoding::Ascii
            ),
            "{valid}"
        );
    }
    for invalid in [
        &b"\xC0\xAF"[..],    // overlong
        b"\xE0\x80\xAF",     // overlong
        b"\xED\xA0\x80",     // surrogate
        b"\xF4\x90\x80\x80", // > U+10FFFF
        b"\xE5\x91",         // truncated
        b"\x80",             // lone continuation
        b"\xFF",
    ] {
        assert_ne!(detect_default(invalid), Encoding::Utf8, "{invalid:02X?}");
        assert_ne!(detect_default(invalid), Encoding::Ascii, "{invalid:02X?}");
    }
}

#[test]
fn utf8_maximal_subpart_replacement() {
    // One U+FFFD per maximal ill-formed subpart (the C++ `to_u32` cases).
    assert_eq!(decode(b"\xE2\x82A", Encoding::Utf8), "\u{FFFD}A");
    assert_eq!(decode(b"\xF0\x9F\x98", Encoding::Utf8), "\u{FFFD}");
    assert_eq!(decode(b"\xC0\xAF", Encoding::Utf8), "\u{FFFD}\u{FFFD}");
    assert_eq!(
        decode(b"\xED\xA0\x80", Encoding::Utf8),
        "\u{FFFD}\u{FFFD}\u{FFFD}"
    );
    assert_eq!(
        decode("a\u{E9}周\u{1F600}\u{20000}".as_bytes(), Encoding::Utf8),
        "a\u{E9}周\u{1F600}\u{20000}"
    );
}

#[test]
fn widen_narrow() {
    let s = "A\u{E9}周\u{1F600}";
    let w = to_wide(s);
    assert_eq!(w, [0x41, 0xE9, 0x5468, 0xD83D, 0xDE00, 0]);
    assert_eq!(from_wide(&w), s);
    assert_eq!(from_wide(&w[..w.len() - 1]), s); // without the terminator
    assert_eq!(to_wide(""), [0]);
    assert_eq!(from_wide(&to_wide("")), "");
    assert_eq!(from_wide(&[]), "");

    // Lone surrogates become U+FFFD.
    assert_eq!(from_wide(&[0x78, 0xD800, 0x79]), "x\u{FFFD}y");
    assert_eq!(from_wide(&[0xDC00]), "\u{FFFD}");
    assert_eq!(from_wide(&[0xD800]), "\u{FFFD}");
    assert_eq!(from_wide(&[0xDE00, 0xD83D]), "\u{FFFD}\u{FFFD}");
}

#[test]
fn from_wide_stops_at_first_nul() {
    // A fixed-size Win32 buffer: text, NUL, then garbage.
    let mut buf = [0xFFFFu16; 16];
    let text = to_wide("夜空");
    buf[..text.len()].copy_from_slice(&text);
    assert_eq!(from_wide(&buf), "夜空");
    assert_eq!(from_wide(&[0, 0x41]), "");
    // to_wide keeps an interior NUL (Win32 then sees the string end there).
    assert_eq!(to_wide("a\0b"), [0x61, 0, 0x62, 0]);
    assert_eq!(from_wide(&to_wide("a\0b")), "a");
}

// ---------------------------------------------------------------------------
// detect / decode
// ---------------------------------------------------------------------------

#[test]
fn detect_bom_ascii_utf8() {
    assert_eq!(detect_default(b""), Encoding::Ascii);
    assert_eq!(detect_default(b"[00:12.34]hello"), Encoding::Ascii);
    assert_eq!(detect_default("林雨".as_bytes()), Encoding::Utf8);
    assert_eq!(detect_default(b"\xEF\xBB\xBFabc"), Encoding::Utf8);
    assert_eq!(detect_default(b"\xFF\xFEa\0"), Encoding::Utf16Le);
    assert_eq!(detect_default(b"\xFE\xFF\0a"), Encoding::Utf16Be);
    // BOM-less UTF-16 of mostly ASCII text.
    assert_eq!(detect_default(b"[\0t\0i\0:\0x\0]\0"), Encoding::Utf16Le);
    assert_eq!(detect_default(b"\0[\0t\0i\0]"), Encoding::Utf16Be);
}

#[test]
fn bomless_utf16_needs_consistent_nuls() {
    // Too short, NULs on both sides, or ill-formed: not UTF-16.
    assert_eq!(detect_default(b"a\0"), Encoding::Ascii);
    assert_eq!(detect_default(b"a\0\0b"), Encoding::Ascii);
    assert_eq!(detect_default(b"a\0b\0c"), Encoding::Ascii); // odd length
    assert_ne!(detect_default(b"a\0\x00\xDCb\0"), Encoding::Utf16Le); // lone low surrogate
                                                                      // CJK text in UTF-16LE with enough ASCII.
    let mut le = Vec::new();
    for u in "[00:01]夜空 x".encode_utf16() {
        le.extend_from_slice(&u.to_le_bytes());
    }
    assert_eq!(detect_default(&le), Encoding::Utf16Le);
    assert_eq!(decode(&le, Encoding::Utf16Le), "[00:01]夜空 x");
}

#[test]
fn utf8_and_utf16_decoding() {
    assert_eq!(decode(b"\xEF\xBB\xBFabc", Encoding::Utf8), "abc");
    assert_eq!(decode(b"a\xFFb", Encoding::Utf8), "a\u{FFFD}b");
    assert_eq!(decode(b"ok", Encoding::Ascii), "ok");

    // "周😀" in UTF-16LE with BOM; BE without.
    let le = b"\xFF\xFE\x68\x54\x3D\xD8\x00\xDE";
    assert_eq!(decode(le, Encoding::Utf16Le), "周\u{1F600}");
    let be = b"\x54\x68\xD8\x3D\xDE\x00";
    assert_eq!(decode(be, Encoding::Utf16Be), "周\u{1F600}");
    assert_eq!(decode(b"\xFE\xFF\x54\x68", Encoding::Utf16Be), "周");
    assert_eq!(decode_auto(le), "周\u{1F600}");
    // Unpaired surrogates and a dangling byte become U+FFFD.
    assert_eq!(decode(b"\x00\xD8a\0", Encoding::Utf16Le), "\u{FFFD}a");
    assert_eq!(decode(b"a\0b", Encoding::Utf16Le), "a\u{FFFD}");
    assert_eq!(decode(b"\x00\xDC", Encoding::Utf16Le), "\u{FFFD}");
    assert_eq!(decode(b"", Encoding::Utf16Le), "");
}

#[test]
fn detect_simplified_chinese_gbk() {
    expect_decode(
        b"\xC0\xEE\xD0\xA1\xC3\xF7 - \xC7\xE7\xCC\xEC",
        Encoding::Gbk,
        "李小明 - 晴天",
    );
    expect_decode(
        b"\xC1\xD6\xD3\xEA - \xBA\xEC\xB6\xB9",
        Encoding::Gbk,
        "林雨 - 红豆",
    );
    expect_decode(
        b"\xD4\xC2\xB9\xE2\xD5\xD5\xD4\xDA\xCE\xD2\xB5\xC4\xD0\xC4\xC9\xCF",
        Encoding::Gbk,
        "月光照在我的心上",
    );
    expect_decode(b"\xD2\xD4\xBA\xF3", Encoding::Gbk, "以后");
    expect_decode(b"\xCA\xAE\xC4\xEA", Encoding::Gbk, "十年");
    expect_decode(b"\xCE\xD2\xB0\xAE\xC4\xE3", Encoding::Gbk, "我爱你");
    expect_decode(
        b"\xD5\xC5\xD0\xA1\xD3\xEA - \xB4\xBA\xCC\xEC\xB5\xC4\xB8\xE8",
        Encoding::Gbk,
        "张小雨 - 春天的歌",
    );
    // Japanese written by Chinese-locale software (kana in GBK rows A4/A5).
    expect_decode(b"\xA4\xB5\xA4\xAF\xA4\xE9", Encoding::Gbk, "さくら");
    // A multi-line GBK .lrc.
    expect_decode(
        b"[ti:\xB4\xBA\xCC\xEC]\r\n[00:01.00]\xD0\xA1\xBA\xD3\xB1\xDF\xB5\xC4\xBB\xC6\xBB\xA8\r\n",
        Encoding::Gbk,
        "[ti:春天]\r\n[00:01.00]小河边的黄花\r\n",
    );
}

#[test]
fn detect_traditional_chinese_big5() {
    expect_decode(
        b"\xAAL\xBE\xE5\xABB - \xB4\xB8\xA4\xD1",
        Encoding::Big5,
        "林曉雨 - 晴天",
    );
    expect_decode(
        b"\xB3\xAF\xC4R\xB5\xD8 - \xA4\xEB\xABG\xB7\xD3\xB5\xDB\xA7\xDA\xAA\xBA\xA4\xDF",
        Encoding::Big5,
        "陳麗華 - 月亮照著我的心",
    );
    expect_decode(
        b"\xA4\xBB\xA4\xEB\xA4\xD1 - \xB7\xC5\xACX",
        Encoding::Big5,
        "六月天 - 溫柔",
    );
    expect_decode(b"\xB7R\xA7A", Encoding::Big5, "愛你");
    expect_decode(b"\xA4Q\xA6~", Encoding::Big5, "十年");
    expect_decode(b"\xA4p\xA4p\xAA\xBA\xBAq", Encoding::Big5, "小小的歌");
    expect_decode(
        b"\xB6\xC0\xAEa\xA9\xFA - \xA9]\xAA\xC5",
        Encoding::Big5,
        "黃家明 - 夜空",
    );
}

#[test]
fn detect_japanese_shift_jis() {
    expect_decode(
        b"\x90X\x82\xC6\x8F\xAC\x90\xEC\x82\xCC\x95\xA8\x8C\xEA",
        Encoding::ShiftJis,
        "森と小川の物語",
    );
    expect_decode(b"\x82\xB3\x82\xAD\x82\xE7", Encoding::ShiftJis, "さくら");
    expect_decode(b"\x83T\x83N\x83\x89", Encoding::ShiftJis, "サクラ");
    expect_decode(
        b"\x8ER\x93c\x83q\x83J\x83\x8A - First Snow",
        Encoding::ShiftJis,
        "山田ヒカリ - First Snow",
    );
    // "ソ" is 83 5C: a backslash trail byte.
    expect_decode(
        b"\x83T\x83C\x83g\x83E - \x83\x5C\x83\x89\x82\xCC\x83\x5C\x83\x93\x83O",
        Encoding::ShiftJis,
        "サイトウ - ソラのソング",
    );
}

/// Kanji-only Japanese is ambiguous in principle. JIS level-1 kanji have lead
/// bytes 0x88-0x98, which in GBK are the rarely used extension area and are
/// invalid in Big5, so typical titles still come out as Shift-JIS.
#[test]
fn detect_japanese_kanji_only() {
    expect_decode(b"\x90\xE7\x96{\x8F\xBC", Encoding::ShiftJis, "千本松");
    expect_decode(b"\x93\x8C\x8B\x9E", Encoding::ShiftJis, "東京");
    expect_decode(
        b"\x8D\x82\x8B\xB4\x8C\x92\x8Ei - Orange",
        Encoding::ShiftJis,
        "高橋健司 - Orange",
    );
    // A single kanji whose trail byte is an ASCII letter ("海" = 8A 43, "ŠC"
    // in Windows-1252) cannot be told apart from Western text; whatever is
    // chosen, decoding must give something non-empty.
    let e = detect_default(b"\x8AC");
    assert!(!decode(b"\x8AC", e).is_empty());
}

#[test]
fn detect_western_windows_1252() {
    expect_decode(b"Ren\xE9e", Encoding::Latin1, "Renée");
    expect_decode(b"Mon c\x9Cur", Encoding::Latin1, "Mon cœur");
    expect_decode(b"Don\x92t Stop", Encoding::Latin1, "Don’t Stop");
    expect_decode(b"M\xF6ller", Encoding::Latin1, "Möller");
    expect_decode(b"F\xFCr Anna", Encoding::Latin1, "Für Anna");
    expect_decode(b"Caf\xE9 del R\xEDo", Encoding::Latin1, "Café del Río");
    expect_decode(b"\xC6r\xF8sk\xF8bing", Encoding::Latin1, "Ærøskøbing");
    expect_decode(b"Rock\xB4n\xB4Roll", Encoding::Latin1, "Rock´n´Roll");
}

/// D8C0 D8C0 is "乩乩" in GBK and "媕媕" in Big5: no evidence either way.
const TIE: &[u8] = b"\xD8\xC0\xD8\xC0";

#[test]
fn legacy_preference_breaks_ties() {
    let _guard = prefs_lock();
    assert_eq!(legacy_preference(), None);
    assert_eq!(detect(TIE), Encoding::Gbk);
    set_legacy_preference(Some(Encoding::Big5));
    assert_eq!(legacy_preference(), Some(Encoding::Big5));
    assert_eq!(detect(TIE), Encoding::Big5);
    // Clear evidence still wins over the preference.
    assert_eq!(
        detect(b"\xC0\xEE\xD0\xA1\xC3\xF7 - \xC7\xE7\xCC\xEC"),
        Encoding::Gbk
    );
    assert_eq!(detect(b"\x82\xB3\x82\xAD\x82\xE7"), Encoding::ShiftJis);
    set_legacy_preference(None);
    assert_eq!(detect(TIE), Encoding::Gbk);
}

#[test]
fn legacy_preference_is_thread_safe() {
    let _guard = prefs_lock();
    let writer = std::thread::spawn(|| {
        for i in 0..2000 {
            set_legacy_preference(Some(if i & 1 == 1 {
                Encoding::Big5
            } else {
                Encoding::ShiftJis
            }));
        }
    });
    let mut seen_other = 0;
    for _ in 0..2000 {
        match legacy_preference() {
            None | Some(Encoding::Big5) | Some(Encoding::ShiftJis) => {}
            Some(_) => seen_other += 1,
        }
    }
    writer.join().unwrap();
    assert_eq!(seen_other, 0);
}

#[test]
fn legacy_preference_round_trips_every_value() {
    let _guard = prefs_lock();
    for e in Encoding::ALL {
        set_legacy_preference(Some(e));
        assert_eq!(legacy_preference(), Some(e));
    }
    set_legacy_preference(None);
    assert_eq!(legacy_preference(), None);
}

#[test]
fn system_codepage_ranks_after_the_preference() {
    let with = |legacy, system_codepage| Prefs {
        legacy,
        system_codepage,
    };
    assert_eq!(detect_with(TIE, with(None, 0)), Encoding::Gbk);
    assert_eq!(detect_with(TIE, with(None, 950)), Encoding::Big5);
    assert_eq!(detect_with(TIE, with(None, 936)), Encoding::Gbk);
    assert_eq!(detect_with(TIE, with(None, 1252)), Encoding::Gbk); // no effect
    assert_eq!(
        detect_with(TIE, with(Some(Encoding::Gbk), 950)),
        Encoding::Gbk
    );
    assert_eq!(
        detect_with(TIE, with(Some(Encoding::Latin1), 950)),
        Encoding::Big5
    );
    assert_eq!(
        with(Some(Encoding::ShiftJis), 950).tie_order(),
        [Cand::Sjis, Cand::Big5, Cand::Gbk]
    );
    assert_eq!(
        with(Some(Encoding::Utf8), 932).tie_order(),
        [Cand::Sjis, Cand::Gbk, Cand::Big5]
    );

    // Through the public setters.
    let _guard = prefs_lock();
    assert_eq!(system_codepage(), 0);
    set_system_codepage(950);
    assert_eq!(system_codepage(), 950);
    assert_eq!(detect(TIE), Encoding::Big5);
    set_legacy_preference(Some(Encoding::Gbk));
    assert_eq!(detect(TIE), Encoding::Gbk);
}

#[test]
fn latin1_preference_keeps_plausible_western_text() {
    let latin = Prefs {
        legacy: Some(Encoding::Latin1),
        system_codepage: 0,
    };
    assert_eq!(detect_with(b"Ren\xE9e", latin), Encoding::Latin1);
    // Not plausible as Western text: the CJK reading still wins.
    assert_eq!(
        detect_with(b"\xC0\xEE\xD0\xA1\xC3\xF7 - \xC7\xE7\xCC\xEC", latin),
        Encoding::Gbk
    );
    // Valid UTF-8 is never affected.
    assert_eq!(detect_with("Renée".as_bytes(), latin), Encoding::Utf8);
}

#[test]
fn legacy_decoding_errors() {
    // Structurally invalid bytes become U+FFFD; ASCII after them survives.
    assert_eq!(decode(b"\x81 x", Encoding::Gbk), "\u{FFFD} x");
    assert_eq!(decode(b"ab\xD6", Encoding::Gbk), "ab\u{FFFD}"); // truncated
    assert_eq!(decode(b"\xFFa", Encoding::Gbk), "\u{FFFD}a");
    assert_eq!(decode(b"\x80", Encoding::Gbk), "€"); // CP936 euro
    assert_eq!(decode(b"\x80a", Encoding::Big5), "\u{FFFD}a");
    assert_eq!(decode(b"\xA0\xFD", Encoding::ShiftJis), "\u{FFFD}\u{FFFD}");
    // User-defined / vendor areas (Private Use mappings) are rejected; an
    // ASCII trail byte is then decoded as ASCII so "[00:12]" survives.
    assert_eq!(decode(b"\xA1@[00:12]", Encoding::Gbk), "\u{FFFD}@[00:12]");
    assert_eq!(decode(b"\xAA\xA1", Encoding::Gbk), "\u{FFFD}");
    assert_eq!(decode(b"\x81@x", Encoding::Big5), "\u{FFFD}@x");
    assert_eq!(decode(b"\xC6\xA1", Encoding::Big5), "\u{FFFD}");
    assert_eq!(decode(b"\xF0@", Encoding::ShiftJis), "\u{FFFD}@");
    // Halfwidth katakana are single bytes in Shift-JIS.
    assert_eq!(decode(b"\xB1\xB2", Encoding::ShiftJis), "ｱｲ");
    // Valid text around an error is unaffected; long inputs cross run limits.
    let (mut big, mut want) = (Vec::new(), String::new());
    for i in 0..500 {
        big.extend_from_slice(b"\xD6\xD0\xCE\xC4");
        want.push_str("中文");
        if i % 37 == 0 {
            big.push(0xFF);
            want.push('\u{FFFD}');
        }
    }
    assert_eq!(decode(&big, Encoding::Gbk), want);
    // A UTF-8 BOM in front of forced legacy text is dropped.
    assert_eq!(decode(b"\xEF\xBB\xBF\xD6\xD0", Encoding::Gbk), "中");
}

#[test]
fn windows_code_page_differences_from_whatwg() {
    // encoding_rs follows WHATWG; these follow the Windows code pages.
    assert_eq!(decode(b"\xF9\xFE", Encoding::Big5), "\u{2593}");
    // GB18030 additions that CP936 leaves user-defined.
    assert_eq!(decode(b"\xA6\xD9", Encoding::Gbk), "\u{FFFD}");
    assert_eq!(decode(b"\xFE\x50", Encoding::Gbk), "\u{FFFD}P");
    // HKSCS areas that CP950 leaves user-defined.
    assert_eq!(decode(b"\x88\x62", Encoding::Big5), "\u{FFFD}b");
    assert_eq!(decode(b"\xFA\x40", Encoding::Big5), "\u{FFFD}@");
}

/// Every unit maps to exactly one character, so a long run decoded in one
/// call lines up with the units decoded one by one (the walker relies on it).
#[test]
fn every_unit_decodes_alone_and_in_runs() {
    for cand in [Cand::Gbk, Cand::Big5, Cand::Sjis] {
        let mut all = Vec::new();
        let mut want = String::new();
        let mut units = 0usize;
        for lead in 0x80u8..=0xFF {
            let mut push = |unit: &[u8]| {
                let alone = decode_legacy(unit, cand);
                let n = alone.chars().count();
                let ascii_trail = unit.len() == 2 && unit[1] < 0x80;
                assert!(
                    n == 1 || (n == 2 && ascii_trail && alone.starts_with('\u{FFFD}')),
                    "{cand:?} {unit:02X?} -> {alone:?}"
                );
                for c in alone.chars() {
                    let cp = u32::from(c);
                    assert!(!(0x80..=0x9F).contains(&cp) && !(0xE000..=0xF8FF).contains(&cp));
                }
                all.extend_from_slice(unit);
                want.push_str(&alone);
                units += 1;
            };
            if unit_len(cand, &[lead], 0) == 1 {
                push(&[lead]);
                continue;
            }
            for trail in 0x40u8..=0xFE {
                if unit_len(cand, &[lead, trail], 0) == 2 {
                    push(&[lead, trail]);
                }
            }
        }
        assert!(units > 10_000, "{cand:?}: {units}");
        assert_eq!(decode_legacy(&all, cand), want, "{cand:?}");
    }
}

#[test]
fn windows_1252_table() {
    assert_eq!(decode(b"\x80\x92\x9C\xE9\xFF", Encoding::Latin1), "€’œéÿ");
    // Undefined → C1, as Windows does.
    assert_eq!(decode(b"\x81", Encoding::Latin1), "\u{81}");
    assert_eq!(decode(b"plain", Encoding::Latin1), "plain");
}

#[test]
fn decode_auto_never_panics_and_rejects_c1_and_pua() {
    // Deterministic pseudo-random garbage of various lengths.
    let mut x: u32 = 12345;
    for n in 0..300 {
        let mut s = Vec::new();
        for _ in 0..n % 37 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            s.push((x >> 24) as u8);
        }
        let e = detect_default(&s);
        let _ = decode(&s, e);
        for f in Encoding::ALL {
            let out = decode(&s, f);
            if f.is_cjk() {
                assert!(
                    !out.chars()
                        .any(|c| matches!(c, '\u{80}'..='\u{9F}' | '\u{E000}'..='\u{F8FF}')),
                    "{f}: {s:02X?} -> {out:?}"
                );
            }
        }
    }
}

#[test]
fn decode_borrows_when_nothing_changes() {
    assert!(matches!(
        decode(b"plain", Encoding::Utf8),
        Cow::Borrowed("plain")
    ));
    assert!(matches!(
        decode("夜空".as_bytes(), Encoding::Utf8),
        Cow::Borrowed(_)
    ));
    assert!(matches!(
        decode(b"[00:01]", Encoding::Gbk),
        Cow::Borrowed(_)
    ));
    assert!(matches!(
        decode(b"plain", Encoding::Latin1),
        Cow::Borrowed(_)
    ));
    assert!(matches!(
        decode(b"\xEF\xBB\xBFabc", Encoding::Utf8),
        Cow::Borrowed("abc")
    ));
}

// ---------------------------------------------------------------------------
// Mojibake repair
// ---------------------------------------------------------------------------

#[test]
fn repair_gbk_mojibake() {
    assert_eq!(repair("ÀîÐ¡Ã÷"), "李小明");
    assert_eq!(repair("ÀîÐ¡Ã÷ - ÇçÌì"), "李小明 - 晴天");
    assert_eq!(repair("ÁÖÓê - ºì¶¹"), "林雨 - 红豆");
    assert_eq!(repair("Jay ÀîÐ¡Ã÷"), "Jay 李小明");
}

#[test]
fn repair_big5_and_sjis_mojibake() {
    assert_eq!(repair("ªL¾å«B - ´¸¤Ñ"), "林曉雨 - 晴天");
    // Shift-JIS lead bytes are C1 controls in Latin-1.
    assert_eq!(
        repair("\u{90}X\u{82}Æ\u{8F}¬\u{90}ì\u{82}Ì\u{95}¨\u{8C}ê"),
        "森と小川の物語"
    );
    assert_eq!(
        repair("\u{8E}R\u{93}c\u{83}q\u{83}J\u{83}\u{8A}"),
        "山田ヒカリ"
    );
}

#[test]
fn repair_utf8_stored_as_latin1() {
    // UTF-8 bytes of "李小明" read as Latin-1.
    assert_eq!(repair("æ\u{9D}\u{8E}å°\u{8F}æ\u{98}\u{8E}"), "李小明");
    assert_eq!(repair("CafÃ©"), "Café");
}

#[test]
fn repair_leaves_real_text_alone() {
    let western = [
        "Renée",
        "Möller",
        "Café del Río",
        "Sigrún Ósk",
        "naïve",
        "Ærøskøbing",
        "Für Anna",
        "Björn",
        "Mötley Flöte",
        "Grüße",
        "Größe",
        "Rock´n´Roll",
        "Don´t Stop",
        "Summer 40°C",
        "¡Hola!",
        "¿Qué pasa?",
        "col·lecció",
        "Ça va",
        "«Ça va»",
        "À bientôt",
        "½ Price",
        "© 2003",
        "Señorita",
        "Zoë",
        "Ágætis dagur",
        "",
        "plain ascii",
        "Ü",
    ];
    for s in western {
        assert_eq!(repair(s), s);
        assert!(matches!(repair(s), Cow::Borrowed(_)), "{s}");
    }
    // Not Latin-1 at all: unchanged.
    assert_eq!(repair("李小明"), "李小明");
    assert_eq!(repair("Ö周"), "Ö周");
}

#[test]
fn repair_public_api_uses_preferences() {
    let _guard = prefs_lock();
    assert_eq!(repair_latin1_mojibake("ÀîÐ¡Ã÷"), "李小明");
    assert_eq!(repair_latin1_mojibake("Renée"), "Renée");
}

// ---------------------------------------------------------------------------
// Case folding, search, trim
// ---------------------------------------------------------------------------

#[test]
fn fold_case_scripts() {
    assert_eq!(fold_case("Hello WORLD 123"), "hello world 123");
    assert_eq!(fold_case("ÀÉÎÕÜÞ×ß"), "àéîõüþ×ß");
    assert_eq!(fold_case("ĀĞŁŽŸİ"), "āğłžÿi");
    assert_eq!(fold_case("ΑΒΓ ΣΟΦΊΑ σοφός"), "αβγ σοφία σοφόσ");
    assert_eq!(fold_case("ДОБРО ЁЖ Ѣ"), "добро ёж ѣ");
    assert_eq!(fold_case("ＡＢＣ１２３！"), "abc123!");
    assert_eq!(fold_case("サクラ ヴ"), "さくら ゔ");
    assert_eq!(fold_case("ｻｸﾗ"), "さくら");
    assert_eq!(fold_case("ｶﾞｷﾞﾊﾟﾋﾟｳﾞ"), "がぎぱぴゔ");
    assert_eq!(fold_case("か\u{3099}は\u{309A}"), "がぱ"); // decomposed (NFD) kana
    assert_eq!(fold_case("A\u{3000}B"), "a b");
    assert_eq!(fold_case("李小明"), "李小明");
    assert_eq!(fold_case(""), "");
}

#[test]
fn fold_case_edge_cases() {
    // A voicing mark with nothing to attach to stays as it is.
    assert_eq!(fold_case("ﾞa"), "ﾞa");
    assert_eq!(fold_case("aﾞ"), "aﾞ");
    assert_eq!(fold_case("ん\u{3099}"), "ん\u{3099}");
    // Semi-voiced only on the ha row.
    assert_eq!(fold_case("ｶﾟ"), "かﾟ");
    // Micro sign, long s, final sigma, Korean and emoji.
    assert_eq!(fold_case("µſς"), "μsσ");
    assert_eq!(fold_case("사랑 \u{1F600}"), "사랑 \u{1F600}");
    // Fullwidth punctuation beyond U+FF5E is left alone.
    assert_eq!(fold_case("\u{FF5F}\u{FF61}"), "\u{FF5F}\u{FF61}");
}

#[test]
fn contains_folded_search() {
    let hay = fold_case("Lin Yu - サクラ (ＬＩＶＥ)");
    assert!(contains_folded(&hay, &fold_case("lin")));
    assert!(contains_folded(&hay, &fold_case("さくら")));
    assert!(contains_folded(&hay, &fold_case("live")));
    assert!(contains_folded(&hay, ""));
    assert!(!contains_folded(&hay, &fold_case("zhang")));
    assert!(!contains_folded("", "a"));
}

#[test]
fn trim_whitespace() {
    assert_eq!(trim("  a b \t\r\n"), "a b");
    assert_eq!(trim("\u{3000}标题\u{3000}"), "标题");
    assert_eq!(trim("\u{A0}x\u{A0}"), "x");
    assert_eq!(trim("\u{FEFF}x"), "x");
    assert_eq!(trim("x\0\0"), "x");
    assert_eq!(trim("\u{B}\u{C}x"), "x");
    assert_eq!(trim("   "), "");
    assert_eq!(trim(""), "");
    // Other Unicode spaces are not trimmed (as in the C++ version).
    assert_eq!(trim("\u{2003}x"), "\u{2003}x");
}

// ---------------------------------------------------------------------------
// Natural sort, time format
// ---------------------------------------------------------------------------

#[test]
fn natural_compare_basics() {
    use Ordering::*;
    assert_eq!(natural_compare("Track 2", "Track 10"), Less);
    assert_eq!(natural_compare("Track 10", "Track 2"), Greater);
    assert_eq!(natural_compare("track 2", "TRACK 2"), Equal);
    assert_eq!(natural_compare("01", "1"), Equal);
    assert_eq!(natural_compare("a01b", "a1c"), Less);
    assert_eq!(natural_compare("file9", "file10"), Less);
    assert_eq!(natural_compare("abc", "abd"), Less);
    assert_eq!(natural_compare("abc", "abcd"), Less);
    assert_eq!(natural_compare("", ""), Equal);
    assert_eq!(natural_compare("", "a"), Less);
    assert_eq!(
        natural_compare(
            "123456789012345678901234567890",
            "123456789012345678901234567891"
        ),
        Less
    );
    assert_eq!(
        natural_compare("99999999999999999999", "100000000000000000000"),
        Less
    );
    assert_eq!(natural_compare("第１０首", "第9首"), Greater); // fullwidth digits
    assert_eq!(natural_compare("Ärger", "ärger"), Equal);
    assert_eq!(natural_compare("é", "f"), Greater); // beyond ASCII: by code point
    assert_eq!(natural_compare("周", "王"), Greater); // zhou, wang
    assert_eq!(natural_compare("a.mp3", "a1.mp3"), Less);
}

#[test]
fn chinese_sorts_by_pinyin() {
    use std::cmp::Ordering::{Greater, Less};
    let sorted = [
        "Abc", "爱", "安静", "长城", "陈", "Hello", "李", "李白", "Lily", "林", "Lion", "绿",
        "女孩", "晴天", "王", "西安", "先生", "夜曲", "Yes", "重庆2", "重庆10", "周", "Zz",
    ];
    // (重 alone is read "zhong", also in 重庆.)
    for (i, a) in sorted.iter().enumerate() {
        for (j, b) in sorted.iter().enumerate() {
            assert_eq!(natural_compare(a, b), i.cmp(&j), "{a} {b}");
            assert_eq!(natural_key(a).cmp(&natural_key(b)), i.cmp(&j), "{a} {b}");
        }
    }
    // Traditional characters are read alike; tones count within a syllable.
    assert_eq!(natural_compare("愛", "安"), Less);
    assert_eq!(natural_compare("妈", "马"), Less);
    // Kana and what has no reading come after the letters, as before.
    assert_eq!(natural_compare("さくら", "周"), Greater);
}

#[test]
fn natural_compare_zero_runs() {
    use Ordering::*;
    assert_eq!(natural_compare("000", "0"), Equal);
    assert_eq!(natural_compare("0", "1"), Less);
    assert_eq!(natural_compare("a000b", "a0c"), Less);
    assert_eq!(natural_compare("x007", "x7y"), Less);
    assert_eq!(natural_compare("１2", "12"), Equal); // mixed widths
}

#[test]
fn natural_sort_order() {
    let mut v = vec![
        "Track 10.mp3",
        "track 1.mp3",
        "Track 2.mp3",
        "Track 02b.mp3",
        "Track 1a.mp3",
        "10 - x.mp3",
        "9 - x.mp3",
        "B.mp3",
        "a.mp3",
        "李小明.mp3",
    ];
    v.sort_by(|a, b| natural_compare(a, b));
    let want = [
        "9 - x.mp3",
        "10 - x.mp3",
        "a.mp3",
        "B.mp3",
        "李小明.mp3",
        "track 1.mp3",
        "Track 1a.mp3",
        "Track 2.mp3",
        "Track 02b.mp3",
        "Track 10.mp3",
    ];
    assert_eq!(v, want);
    // Antisymmetry over all pairs.
    for a in want {
        for b in want {
            assert_eq!(natural_compare(a, b), natural_compare(b, a).reverse());
        }
    }
}

#[test]
fn format_time_cases() {
    assert_eq!(format_time(75.4), "1:15");
    assert_eq!(format_time(3725.0), "1:02:05");
    assert_eq!(format_time(0.0), "0:00");
    assert_eq!(format_time(59.999), "0:59");
    assert_eq!(format_time(600.0), "10:00");
    assert_eq!(format_time(3600.0), "1:00:00");
    assert_eq!(format_time(-1.0), "0:00");
    assert_eq!(format_time(-0.0), "0:00");
    assert_eq!(format_time(f64::NAN), "0:00");
    assert_eq!(format_time(f64::INFINITY), "0:00");
    assert_eq!(format_time(1e300), "833333:20:00");
    assert_eq!(format_time(f64::MAX), "833333:20:00");
}

#[test]
fn encoding_names() {
    for e in Encoding::ALL {
        assert!(!e.name().is_empty());
        assert_eq!(e.to_string(), e.name());
    }
    assert_eq!(Encoding::Gbk.name(), "GBK");
    assert_eq!(Encoding::Latin1.name(), "Windows-1252");
    assert_eq!(Encoding::from_codepage(936), Some(Encoding::Gbk));
    assert_eq!(Encoding::from_codepage(950), Some(Encoding::Big5));
    assert_eq!(Encoding::from_codepage(932), Some(Encoding::ShiftJis));
    assert_eq!(Encoding::from_codepage(65001), Some(Encoding::Utf8));
    assert_eq!(Encoding::from_codepage(437), None);
    assert!(Encoding::Big5.is_cjk() && !Encoding::Latin1.is_cjk());
}
