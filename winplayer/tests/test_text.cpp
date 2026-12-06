// Tests for core/text.{h,cpp}. Legacy-encoded samples are raw bytes (hex
// escapes) produced with Python's gbk / cp950 / cp932 / cp1252 codecs.
#include "text.h"

#include <algorithm>
#include <cmath>
#include <limits>
#include <string>
#include <thread>
#include <vector>

#include "test.h"

using namespace wp::text;

namespace {

std::string enc(Encoding e) { return encoding_name(e); }

// detect() + to_utf8() must agree with the expected encoding and text.
void expect_decode(const std::string& bytes, Encoding want, const std::string& text) {
    Encoding got = Encoding::Unknown;
    const std::string out = decode_auto(bytes, &got);
    CHECK_EQ(enc(got), enc(want));
    CHECK_EQ(out, text);
}

struct PrefGuard {
    ~PrefGuard() { set_legacy_preference(Encoding::Unknown); }
};

}  // namespace

// ---------------------------------------------------------------------------
// UTF-8 validation / conversion
// ---------------------------------------------------------------------------

TEST(ascii_and_utf8_validation) {
    CHECK(is_ascii(""));
    CHECK(is_ascii("hello world, a long ASCII line that spans several words"));
    CHECK(!is_ascii("caf\xC3\xA9"));
    // High byte at every position of a long buffer (exercises the 8-byte fast path).
    for (size_t pos = 0; pos < 40; ++pos) {
        std::string s(40, 'a');
        s[pos] = char(0x80);
        CHECK(!is_ascii(s));
        CHECK(!is_valid_utf8(s));
    }
    CHECK(is_valid_utf8(""));
    CHECK(is_valid_utf8("plain"));
    CHECK(is_valid_utf8("周杰伦 - 晴天"));
    CHECK(is_valid_utf8("\xF0\x9F\x98\x80"));       // U+1F600
    CHECK(is_valid_utf8("\xEF\xBF\xBD"));           // a literal U+FFFD is valid
    CHECK(is_valid_utf8("\xF4\x8F\xBF\xBF"));       // U+10FFFF
    CHECK(!is_valid_utf8("\xC0\xAF"));              // overlong
    CHECK(!is_valid_utf8("\xE0\x80\xAF"));          // overlong
    CHECK(!is_valid_utf8("\xED\xA0\x80"));          // surrogate
    CHECK(!is_valid_utf8("\xF4\x90\x80\x80"));      // > U+10FFFF
    CHECK(!is_valid_utf8("\xE5\x91"));              // truncated
    CHECK(!is_valid_utf8("\x80"));                  // lone continuation
    CHECK(!is_valid_utf8("\xFF"));
}

TEST(u32_roundtrip_and_replacement) {
    const std::string s = "aé周😀𠀀";
    const std::u32string u = to_u32(s);
    CHECK_EQ(u.size(), size_t(5));
    CHECK(u[0] == U'a' && u[1] == 0xE9 && u[2] == 0x5468 && u[3] == 0x1F600 && u[4] == 0x20000);
    CHECK_EQ(from_u32(u), s);

    // Maximal-subpart replacement: one U+FFFD per broken sequence.
    CHECK(to_u32("\xE2\x82" "A") == std::u32string(U"�A"));
    CHECK(to_u32("\xF0\x9F\x98") == std::u32string(U"�"));
    CHECK(to_u32("\xC0\xAF") == std::u32string(U"��"));
    CHECK(to_u32("\xED\xA0\x80") == std::u32string(U"���"));
    // from_u32 never emits ill-formed UTF-8.
    const char32_t bad[] = {0xD800, 0x110000, U'x'};
    CHECK_EQ(from_u32(std::u32string_view(bad, 3)), std::string("\xEF\xBF\xBD\xEF\xBF\xBD" "x"));
}

TEST(widen_narrow) {
    const std::string s = "Aé周😀";
    const std::wstring w = widen(s);
    if (sizeof(wchar_t) == 2) {
        CHECK_EQ(w.size(), size_t(5));
        CHECK(w[3] == wchar_t(0xD83D) && w[4] == wchar_t(0xDE00));
    } else {
        CHECK_EQ(w.size(), size_t(4));
        CHECK_EQ(narrow(std::wstring(1, w[3])), std::string("😀"));  // one UTF-32 unit
    }
    CHECK(w[0] == L'A' && w[1] == wchar_t(0xE9) && w[2] == wchar_t(0x5468));
    CHECK_EQ(narrow(w), s);
    CHECK_EQ(narrow(widen("")), std::string());

    // Invalid UTF-8 → U+FFFD.
    const std::wstring wbad = widen("a\xFF" "b");
    CHECK_EQ(wbad.size(), size_t(3));
    CHECK(wbad[1] == wchar_t(0xFFFD));

    // Lone surrogate (or out-of-range value on 32-bit wchar_t) → U+FFFD.
    std::wstring lone;
    lone.push_back(L'x');
    lone.push_back(wchar_t(0xD800));
    lone.push_back(L'y');
    CHECK_EQ(narrow(lone), std::string("x\xEF\xBF\xBDy"));
    std::wstring lone_low;
    lone_low.push_back(wchar_t(0xDC00));
    CHECK_EQ(narrow(lone_low), std::string("\xEF\xBF\xBD"));
}

// ---------------------------------------------------------------------------
// detect() / to_utf8()
// ---------------------------------------------------------------------------

TEST(detect_bom_ascii_utf8) {
    CHECK_EQ(enc(detect("")), enc(Encoding::Ascii));
    CHECK_EQ(enc(detect("[00:12.34]hello")), enc(Encoding::Ascii));
    CHECK_EQ(enc(detect("周杰伦")), enc(Encoding::Utf8));
    CHECK_EQ(enc(detect("\xEF\xBB\xBF" "abc")), enc(Encoding::Utf8));
    CHECK_EQ(enc(detect(std::string("\xFF\xFE" "a\0", 4))), enc(Encoding::Utf16LE));
    CHECK_EQ(enc(detect(std::string("\xFE\xFF\0a", 4))), enc(Encoding::Utf16BE));
    // BOM-less UTF-16 of mostly ASCII text.
    CHECK_EQ(enc(detect(std::string("[\0t\0i\0:\0x\0]\0", 12))), enc(Encoding::Utf16LE));
    CHECK_EQ(enc(detect(std::string("\0[\0t\0i\0]", 8))), enc(Encoding::Utf16BE));
}

TEST(utf8_and_utf16_decoding) {
    CHECK_EQ(to_utf8("\xEF\xBB\xBF" "abc", Encoding::Utf8), std::string("abc"));
    CHECK_EQ(to_utf8("a\xFF" "b", Encoding::Utf8), std::string("a\xEF\xBF\xBD" "b"));
    CHECK_EQ(to_utf8("ok", Encoding::Ascii), std::string("ok"));

    // "周😀" in UTF-16LE with BOM; BE without.
    const std::string le("\xFF\xFE\x68\x54\x3D\xD8\x00\xDE", 8);
    CHECK_EQ(to_utf8(le, Encoding::Utf16LE), std::string("周😀"));
    const std::string be("\x54\x68\xD8\x3D\xDE\x00", 6);
    CHECK_EQ(to_utf8(be, Encoding::Utf16BE), std::string("周😀"));
    CHECK_EQ(decode_auto(le), std::string("周😀"));
    // Unpaired surrogates and a dangling byte become U+FFFD.
    CHECK_EQ(to_utf8(std::string("\x00\xD8" "a\0", 4), Encoding::Utf16LE), std::string("\xEF\xBF\xBD" "a"));
    CHECK_EQ(to_utf8(std::string("a\0b", 3), Encoding::Utf16LE), std::string("a\xEF\xBF\xBD"));
    CHECK_EQ(to_utf8(std::string("\x00\xDC", 2), Encoding::Utf16LE), std::string("\xEF\xBF\xBD"));
}

TEST(detect_simplified_chinese_gbk) {
    expect_decode("\xD6\xDC\xBD\xDC\xC2\xD7 - \xC7\xE7\xCC\xEC", Encoding::Gbk, "周杰伦 - 晴天");
    expect_decode("\xCD\xF5\xB7\xC6 - \xBA\xEC\xB6\xB9", Encoding::Gbk, "王菲 - 红豆");
    expect_decode("\xD4\xC2\xC1\xC1\xB4\xFA\xB1\xED\xCE\xD2\xB5\xC4\xD0\xC4", Encoding::Gbk, "月亮代表我的心");
    expect_decode("\xBA\xF3\xC0\xB4", Encoding::Gbk, "后来");
    expect_decode("\xCA\xAE\xC4\xEA", Encoding::Gbk, "十年");
    expect_decode("\xCE\xD2\xB0\xAE\xC4\xE3", Encoding::Gbk, "我爱你");
    // Japanese written by Chinese-locale software (kana in GBK rows A4/A5).
    expect_decode("\xA4\xB5\xA4\xAF\xA4\xE9", Encoding::Gbk, "さくら");
    // A multi-line GBK .lrc.
    expect_decode("[ti:\xC7\xE7\xCC\xEC]\r\n[00:01.00]\xB9\xCA\xCA\xC2\xB5\xC4\xD0\xA1\xBB\xC6\xBB\xA8\r\n",
                  Encoding::Gbk, "[ti:晴天]\r\n[00:01.00]故事的小黄花\r\n");
}

TEST(detect_traditional_chinese_big5) {
    expect_decode("\xA9P\xAAN\xAD\xDB - \xB4\xB8\xA4\xD1", Encoding::Big5, "周杰倫 - 晴天");
    expect_decode("\xBEH\xC4R\xA7g - \xA4\xEB\xABG\xA5N\xAA\xED\xA7\xDA\xAA\xBA\xA4\xDF", Encoding::Big5,
                  "鄧麗君 - 月亮代表我的心");
    expect_decode("\xA4\xAD\xA4\xEB\xA4\xD1 - \xB7\xC5\xACX", Encoding::Big5, "五月天 - 溫柔");
    expect_decode("\xB7R\xA7" "A", Encoding::Big5, "愛你");
    expect_decode("\xA4Q\xA6~", Encoding::Big5, "十年");
    expect_decode("\xA4p\xB1\xA1\xBAq", Encoding::Big5, "小情歌");
}

TEST(detect_japanese_shift_jis) {
    expect_decode("\x90\xE7\x82\xC6\x90\xE7\x90q\x82\xCC\x90_\x89" "B\x82\xB5", Encoding::ShiftJis, "千と千尋の神隠し");
    expect_decode("\x82\xB3\x82\xAD\x82\xE7", Encoding::ShiftJis, "さくら");
    expect_decode("\x83T\x83N\x83\x89", Encoding::ShiftJis, "サクラ");
    expect_decode("\x89" "F\x91\xBD\x93" "c\x83q\x83J\x83\x8B - First Love", Encoding::ShiftJis,
                  "宇多田ヒカル - First Love");
    expect_decode("\x83X\x83s\x83" "b\x83" "c - \x83\x8D\x83r\x83\x93\x83\x5C\x83\x93", Encoding::ShiftJis,
                  "スピッツ - ロビンソン");
}

// Kanji-only Japanese is ambiguous in principle. JIS level-1 kanji have lead
// bytes 0x88-0x98, which in GBK are the rarely used extension area and are
// invalid in Big5, so typical titles still come out as Shift-JIS.
TEST(detect_japanese_kanji_only) {
    expect_decode("\x90\xE7\x96{\x8D\xF7", Encoding::ShiftJis, "千本桜");
    expect_decode("\x93\x8C\x8B\x9E", Encoding::ShiftJis, "東京");
    expect_decode("\x95\xC4\x92\xC3\x8C\xBA\x8Et - Lemon", Encoding::ShiftJis, "米津玄師 - Lemon");
    // A single kanji whose trail byte is an ASCII letter ("海" = 8A 43, "ŠC"
    // in Windows-1252) cannot be told apart from Western text; whatever is
    // chosen, decoding must yield well-formed UTF-8 of the same length class.
    Encoding e = Encoding::Unknown;
    const std::string out = decode_auto("\x8A" "C", &e);
    CHECK(is_valid_utf8(out));
    CHECK(!out.empty());
}

TEST(detect_western_windows_1252) {
    expect_decode("Beyonc\xE9", Encoding::Latin1, "Beyoncé");
    expect_decode("Mon c\x9Cur", Encoding::Latin1, "Mon cœur");
    expect_decode("Don\x92t Stop", Encoding::Latin1, "Don’t Stop");
    expect_decode("Mot\xF6rhead", Encoding::Latin1, "Motörhead");
    expect_decode("F\xFCr Elise", Encoding::Latin1, "Für Elise");
    expect_decode("Caf\xE9 del R\xEDo", Encoding::Latin1, "Café del Río");
    expect_decode("\xC6r\xF8sk\xF8" "bing", Encoding::Latin1, "Ærøskøbing");
    expect_decode("Rock\xB4n\xB4Roll", Encoding::Latin1, "Rock´n´Roll");
}

TEST(legacy_preference_breaks_ties) {
    PrefGuard guard;
    // D8C0 D8C0 is "乩乩" in GBK and "媕媕" in Big5: no evidence either way.
    const std::string tie = "\xD8\xC0\xD8\xC0";
    CHECK_EQ(enc(legacy_preference()), enc(Encoding::Unknown));
    CHECK_EQ(enc(detect(tie)), enc(Encoding::Gbk));
    set_legacy_preference(Encoding::Big5);
    CHECK_EQ(enc(legacy_preference()), enc(Encoding::Big5));
    CHECK_EQ(enc(detect(tie)), enc(Encoding::Big5));
    // Clear evidence still wins over the preference.
    CHECK_EQ(enc(detect("\xD6\xDC\xBD\xDC\xC2\xD7 - \xC7\xE7\xCC\xEC")), enc(Encoding::Gbk));
    CHECK_EQ(enc(detect("\x82\xB3\x82\xAD\x82\xE7")), enc(Encoding::ShiftJis));
    set_legacy_preference(Encoding::Unknown);
    CHECK_EQ(enc(detect(tie)), enc(Encoding::Gbk));
}

TEST(legacy_preference_is_thread_safe) {
    PrefGuard guard;
    std::thread writer([] {
        for (int i = 0; i < 2000; ++i) set_legacy_preference(i & 1 ? Encoding::Big5 : Encoding::ShiftJis);
    });
    int seen_other = 0;
    for (int i = 0; i < 2000; ++i) {
        const Encoding e = legacy_preference();
        if (e != Encoding::Big5 && e != Encoding::ShiftJis && e != Encoding::Unknown) ++seen_other;
    }
    writer.join();
    CHECK_EQ(seen_other, 0);
}

TEST(legacy_decoding_errors) {
    // Structurally invalid bytes become U+FFFD; ASCII after them survives.
    CHECK_EQ(to_utf8("\x81 x", Encoding::Gbk), std::string("\xEF\xBF\xBD x"));
    CHECK_EQ(to_utf8("ab\xD6", Encoding::Gbk), std::string("ab\xEF\xBF\xBD"));       // truncated
    CHECK_EQ(to_utf8("\xFF" "a", Encoding::Gbk), std::string("\xEF\xBF\xBD" "a"));
    CHECK_EQ(to_utf8("\x80", Encoding::Gbk), std::string("€"));                       // CP936 euro
    CHECK_EQ(to_utf8("\x80" "a", Encoding::Big5), std::string("\xEF\xBF\xBD" "a"));
    CHECK_EQ(to_utf8("\xA0\xFD", Encoding::ShiftJis), std::string("\xEF\xBF\xBD\xEF\xBF\xBD"));
    // User-defined / vendor areas (Private Use mappings) are rejected; an ASCII
    // trail byte is then decoded as ASCII so "[00:12]"-style text survives.
    CHECK_EQ(to_utf8("\xA1@[00:12]", Encoding::Gbk), std::string("\xEF\xBF\xBD@[00:12]"));
    CHECK_EQ(to_utf8("\xAA\xA1", Encoding::Gbk), std::string("\xEF\xBF\xBD"));
    CHECK_EQ(to_utf8("\x81@x", Encoding::Big5), std::string("\xEF\xBF\xBD@x"));
    CHECK_EQ(to_utf8("\xC6\xA1", Encoding::Big5), std::string("\xEF\xBF\xBD"));
    CHECK_EQ(to_utf8("\xF0@", Encoding::ShiftJis), std::string("\xEF\xBF\xBD@"));
    // Halfwidth katakana are single bytes in Shift-JIS.
    CHECK_EQ(to_utf8("\xB1\xB2", Encoding::ShiftJis), std::string("ｱｲ"));
    // Valid text around an error is unaffected; long inputs cross run limits.
    std::string big, want;
    for (int i = 0; i < 500; ++i) {
        big += "\xD6\xD0\xCE\xC4";
        want += "中文";
        if (i % 37 == 0) {
            big += "\xFF";
            want += "\xEF\xBF\xBD";
        }
    }
    CHECK_EQ(to_utf8(big, Encoding::Gbk), want);
    // A UTF-8 BOM in front of forced legacy text is dropped.
    CHECK_EQ(to_utf8("\xEF\xBB\xBF\xD6\xD0", Encoding::Gbk), std::string("中"));
}

TEST(windows_1252_table) {
    CHECK_EQ(to_utf8("\x80\x92\x9C\xE9\xFF", Encoding::Latin1), std::string("€’œéÿ"));
    CHECK_EQ(to_utf8("\x81", Encoding::Latin1), std::string("\xC2\x81"));  // undefined → C1, as Windows does
    CHECK_EQ(to_utf8("plain", Encoding::Latin1), std::string("plain"));
}

TEST(decode_auto_never_produces_invalid_utf8) {
    // Deterministic pseudo-random garbage of various lengths.
    uint32_t x = 12345;
    for (int n = 0; n < 300; ++n) {
        std::string s;
        for (int i = 0; i < n % 37; ++i) {
            x = x * 1103515245u + 12345u;
            s.push_back(char(x >> 24));
        }
        Encoding e;
        const std::string out = decode_auto(s, &e);
        CHECK(is_valid_utf8(out));
        CHECK(e != Encoding::Unknown);
        for (Encoding f : {Encoding::Gbk, Encoding::Big5, Encoding::ShiftJis, Encoding::Latin1, Encoding::Utf16LE,
                           Encoding::Utf16BE, Encoding::Utf8})
            CHECK(is_valid_utf8(to_utf8(s, f)));
    }
}

// ---------------------------------------------------------------------------
// Mojibake repair
// ---------------------------------------------------------------------------

TEST(repair_gbk_mojibake) {
    CHECK_EQ(repair_latin1_mojibake("ÖÜ½ÜÂ×"), std::string("周杰伦"));
    CHECK_EQ(repair_latin1_mojibake("ÖÜ½ÜÂ× - ÇçÌì"), std::string("周杰伦 - 晴天"));
    CHECK_EQ(repair_latin1_mojibake("Íõ·Æ - ºì¶¹"), std::string("王菲 - 红豆"));
    CHECK_EQ(repair_latin1_mojibake("Jay ÖÜ½ÜÂ×"), std::string("Jay 周杰伦"));
}

TEST(repair_big5_and_sjis_mojibake) {
    CHECK_EQ(repair_latin1_mojibake("\xC2\xA9P\xC2\xAAN\xC2\xAD\xC3\x9B - \xC2\xB4\xC2\xB8\xC2\xA4\xC3\x91"),
             std::string("周杰倫 - 晴天"));
    // Shift-JIS lead bytes are C1 controls in Latin-1.
    CHECK_EQ(repair_latin1_mojibake("\xC2\x90\xC3\xA7\xC2\x82\xC3\x86\xC2\x90\xC3\xA7\xC2\x90q\xC2\x82\xC3\x8C\xC2\x90_"
                                    "\xC2\x89" "B\xC2\x82\xC2\xB5"),
             std::string("千と千尋の神隠し"));
}

TEST(repair_utf8_stored_as_latin1) {
    // UTF-8 bytes of "周杰伦" read as Latin-1.
    CHECK_EQ(repair_latin1_mojibake("\xC3\xA5\xC2\x91\xC2\xA8\xC3\xA6\xC2\x9D\xC2\xB0\xC3\xA4\xC2\xBC\xC2\xA6"),
             std::string("周杰伦"));
    CHECK_EQ(repair_latin1_mojibake("CafÃ©"), std::string("Café"));
}

TEST(repair_leaves_real_text_alone) {
    const char* western[] = {"Beyoncé",    "Motörhead",     "Café del Río", "Sigur Rós",   "naïve",
                             "Ærøskøbing", "Für Elise",     "Björk",        "Mötley Crüe", "Grüße",
                             "Größe",      "Rock´n´Roll",   "Don´t Stop",   "Summer 40°C", "¡Hola!",
                             "¿Qué pasa?", "col·lecció",    "Ça va",        "«Ça va»",     "À bientôt",
                             "½ Price",    "© 2003",        "Señorita",     "Zoë",         "Ágætis byrjun",
                             "",           "plain ascii",   "Ü"};
    for (const char* s : western) CHECK_EQ(repair_latin1_mojibake(s), std::string(s));
    // Not Latin-1 at all: unchanged.
    CHECK_EQ(repair_latin1_mojibake("周杰伦"), std::string("周杰伦"));
    CHECK_EQ(repair_latin1_mojibake("Ö周"), std::string("Ö周"));
    // Ill-formed input is returned as is.
    CHECK_EQ(repair_latin1_mojibake("\xFF\xFE"), std::string("\xFF\xFE"));
}

// ---------------------------------------------------------------------------
// Case folding, search, trim
// ---------------------------------------------------------------------------

TEST(fold_case_scripts) {
    CHECK_EQ(fold_case("Hello WORLD 123"), std::string("hello world 123"));
    CHECK_EQ(fold_case("ÀÉÎÕÜÞ×ß"), std::string("àéîõüþ×ß"));
    CHECK_EQ(fold_case("ĀĞŁŽŸİ"), std::string("āğłžÿi"));
    CHECK_EQ(fold_case("ΑΒΓ ΣΟΦΊΑ σοφός"), std::string("αβγ σοφία σοφόσ"));
    CHECK_EQ(fold_case("ДОБРО ЁЖ Ѣ"), std::string("добро ёж ѣ"));
    CHECK_EQ(fold_case("ＡＢＣ１２３！"), std::string("abc123!"));
    CHECK_EQ(fold_case("サクラ ヴ"), std::string("さくら ゔ"));
    CHECK_EQ(fold_case("ｻｸﾗ"), std::string("さくら"));
    CHECK_EQ(fold_case("ｶﾞｷﾞﾊﾟﾋﾟｳﾞ"), std::string("がぎぱぴゔ"));
    CHECK_EQ(fold_case("がぱ"), std::string("がぱ"));  // decomposed (NFD) kana
    CHECK_EQ(fold_case("A　B"), std::string("a b"));
    CHECK_EQ(fold_case("周杰伦"), std::string("周杰伦"));
    CHECK_EQ(fold_case("\xFF"), std::string("\xEF\xBF\xBD"));
    CHECK_EQ(fold_case(""), std::string());
}

TEST(contains_folded_search) {
    const std::string hay = fold_case("Jay Chou - サクラ (ＬＩＶＥ)");
    CHECK(contains_folded(hay, fold_case("jay")));
    CHECK(contains_folded(hay, fold_case("さくら")));
    CHECK(contains_folded(hay, fold_case("live")));
    CHECK(contains_folded(hay, ""));
    CHECK(!contains_folded(hay, fold_case("jolin")));
    CHECK(!contains_folded("", "a"));
}

TEST(trim_whitespace) {
    CHECK_EQ(trim("  a b \t\r\n"), std::string("a b"));
    CHECK_EQ(trim("\xE3\x80\x80标题\xE3\x80\x80"), std::string("标题"));
    CHECK_EQ(trim("\xC2\xA0x\xC2\xA0"), std::string("x"));
    CHECK_EQ(trim("\xEF\xBB\xBFx"), std::string("x"));
    CHECK_EQ(trim(std::string("x\0\0", 3)), std::string("x"));
    CHECK_EQ(trim("   "), std::string());
    CHECK_EQ(trim(""), std::string());
}

// ---------------------------------------------------------------------------
// Natural sort, time format
// ---------------------------------------------------------------------------

TEST(natural_compare_basics) {
    CHECK(natural_compare("Track 2", "Track 10") < 0);
    CHECK(natural_compare("Track 10", "Track 2") > 0);
    CHECK_EQ(natural_compare("track 2", "TRACK 2"), 0);
    CHECK_EQ(natural_compare("01", "1"), 0);
    CHECK(natural_compare("a01b", "a1c") < 0);
    CHECK(natural_compare("file9", "file10") < 0);
    CHECK(natural_compare("abc", "abd") < 0);
    CHECK(natural_compare("abc", "abcd") < 0);
    CHECK_EQ(natural_compare("", ""), 0);
    CHECK(natural_compare("", "a") < 0);
    CHECK(natural_compare("123456789012345678901234567890", "123456789012345678901234567891") < 0);
    CHECK(natural_compare("99999999999999999999", "100000000000000000000") < 0);
    CHECK(natural_compare("第１０首", "第9首") > 0);  // fullwidth digits
    CHECK_EQ(natural_compare("Ärger", "ärger"), 0);
    CHECK(natural_compare("é", "f") > 0);           // beyond ASCII: by code point
    CHECK(natural_compare("周", "王") < 0);          // U+5468 < U+738B
    CHECK(natural_compare("a.mp3", "a1.mp3") < 0);
}

TEST(natural_sort_order) {
    std::vector<std::string> v = {"Track 10.mp3", "track 1.mp3", "Track 2.mp3", "Track 02b.mp3",
                                  "Track 1a.mp3", "10 - x.mp3",  "9 - x.mp3",   "B.mp3",
                                  "a.mp3",        "周杰伦.mp3"};
    std::sort(v.begin(), v.end(), [](const std::string& a, const std::string& b) { return natural_compare(a, b) < 0; });
    const std::vector<std::string> want = {"9 - x.mp3",    "10 - x.mp3",  "a.mp3",        "B.mp3",
                                           "track 1.mp3",  "Track 1a.mp3", "Track 2.mp3", "Track 02b.mp3",
                                           "Track 10.mp3", "周杰伦.mp3"};
    CHECK(v == want);
    // Antisymmetry over all pairs.
    for (const auto& a : want)
        for (const auto& b : want) CHECK_EQ(natural_compare(a, b) < 0, natural_compare(b, a) > 0);
}

TEST(format_time_cases) {
    CHECK_EQ(format_time(75.4), std::string("1:15"));
    CHECK_EQ(format_time(3725), std::string("1:02:05"));
    CHECK_EQ(format_time(0), std::string("0:00"));
    CHECK_EQ(format_time(59.999), std::string("0:59"));
    CHECK_EQ(format_time(600), std::string("10:00"));
    CHECK_EQ(format_time(3600), std::string("1:00:00"));
    CHECK_EQ(format_time(-1), std::string("0:00"));
    CHECK_EQ(format_time(std::nan("")), std::string("0:00"));
    CHECK_EQ(format_time(std::numeric_limits<double>::infinity()), std::string("0:00"));
    CHECK(!format_time(1e300).empty());
}

TEST(encoding_names) {
    for (Encoding e : {Encoding::Unknown, Encoding::Ascii, Encoding::Utf8, Encoding::Utf16LE, Encoding::Utf16BE,
                       Encoding::Gbk, Encoding::Big5, Encoding::ShiftJis, Encoding::Latin1}) {
        const char* n = encoding_name(e);
        CHECK(n != nullptr && *n != 0);
    }
    CHECK_EQ(enc(Encoding::Gbk), std::string("GBK"));
}

TEST_MAIN()
