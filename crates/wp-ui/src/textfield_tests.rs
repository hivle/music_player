//! The text field: clusters and words, every editing operation of
//! [`EditState`], the caret geometry with a fake measure function, the
//! widget's keys and events, and (off Windows, on the software renderer)
//! what it draws.

use super::*;
use crate::geom::tests::Rng;
use crate::widget::Event;

// Test strings.
const E_ACUTE: &str = "e\u{301}"; // e + combining acute
const FAMILY: &str = "👨\u{200D}👩\u{200D}👧"; // one cluster, 5 scalars, 18 bytes
const WAVE: &str = "👋🏽"; // emoji + skin tone
const JP: &str = "🇯🇵";
const FR: &str = "🇫🇷";
const KEYCAP: &str = "1\u{FE0F}\u{20E3}";
const HAN_JAMO: &str = "\u{1112}\u{1161}\u{11AB}"; // 한 in conjoining jamo
const THAI: &str = "น\u{0E49}\u{0E33}"; // น้ำ

/// All cluster boundaries of `s`, walking forward.
fn boundaries(s: &str) -> Vec<usize> {
    let mut v = vec![0];
    let mut i = 0;
    while i < s.len() {
        i = next_boundary(s, i);
        v.push(i);
    }
    v
}

/// The clusters of `s`.
fn clusters(s: &str) -> Vec<&str> {
    boundaries(s).windows(2).map(|w| &s[w[0]..w[1]]).collect()
}

// ---------------------------------------------------------------------------
// Clusters and words
// ---------------------------------------------------------------------------

#[test]
fn tables_are_sorted_and_disjoint() {
    for table in [EXTEND, CJK_WORD] {
        for w in table.windows(2) {
            assert!(w[0].0 <= w[0].1, "{:x?}", w[0]);
            assert!(w[0].1 < w[1].0, "{:x?} then {:x?}", w[0], w[1]);
        }
    }
}

#[test]
fn clusters_keep_sequences_whole() {
    assert_eq!(clusters("abc"), ["a", "b", "c"]);
    assert_eq!(clusters("周杰伦"), ["周", "杰", "伦"]);
    assert_eq!(clusters(&format!("x{E_ACUTE}y")), ["x", E_ACUTE, "y"]);
    assert_eq!(clusters(&format!("a{FAMILY}b")), ["a", FAMILY, "b"]);
    assert_eq!(clusters(&format!("{WAVE}{WAVE}")), [WAVE, WAVE]);
    assert_eq!(clusters(KEYCAP), [KEYCAP]);
    assert_eq!(clusters(HAN_JAMO), [HAN_JAMO]);
    assert_eq!(clusters(THAI), [THAI]);
    assert_eq!(clusters("か\u{3099}き"), ["か\u{3099}", "き"]);
    // A heart with a variation selector, then plain text.
    assert_eq!(clusters("❤\u{FE0F}!"), ["❤\u{FE0F}", "!"]);
    // A subdivision flag: black flag + tags.
    let scotland = "🏴\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}";
    assert_eq!(clusters(&format!("{scotland}a")), [scotland, "a"]);
}

#[test]
fn flags_pair_up_from_the_start_of_their_run() {
    assert_eq!(clusters(&format!("{JP}{FR}")), [JP, FR]);
    // Three indicators: a flag and a lone one.
    let one = "🇯";
    assert_eq!(clusters(&format!("{JP}{one}a")), [JP, one, "a"]);
    let s = format!("a{JP}{FR}{JP}");
    assert_eq!(prev_boundary(&s, s.len()), 1 + 16);
    assert_eq!(prev_boundary(&s, 1 + 16), 1 + 8);
    assert_eq!(prev_boundary(&s, 1 + 8), 1);
    // From inside a flag: back to its start.
    assert_eq!(prev_boundary(&s, 1 + 12), 1 + 8);
    assert!(!is_boundary(&s, 1 + 4));
    assert!(is_boundary(&s, 1 + 8));
}

#[test]
fn a_joiner_glues_only_pictographs() {
    // ZWJ after a letter stays with it, the next letter starts a cluster.
    assert_eq!(clusters("a\u{200D}b"), ["a\u{200D}", "b"]);
    assert_eq!(clusters(FAMILY).len(), 1);
}

#[test]
fn boundaries_at_the_edges() {
    assert_eq!(next_boundary("", 0), 0);
    assert_eq!(prev_boundary("", 0), 0);
    assert_eq!(next_boundary("a", 1), 1);
    assert_eq!(prev_boundary("a", 9), 0);
    assert!(is_boundary("", 0));
    // A text that starts with a mark: the mark is its own first cluster.
    assert_eq!(clusters("\u{301}a"), ["\u{301}", "a"]);
    assert_eq!(prev_boundary("\u{301}a", 2), 0);
    // Not a char boundary.
    assert!(!is_boundary("é", 1));
    assert_eq!(floor_boundary("é", 1), 0);
    assert_eq!(floor_boundary("aé", 99), 3);
}

#[test]
fn backward_and_forward_agree_on_random_text() {
    let parts = [
        "a", " ", "é", "周", "\u{301}", "\u{200D}", "👩", "🏽", "🇯", "🇵", "\u{FE0F}", "\u{1112}",
        "\u{1161}", "\u{11AB}", "❤", "\u{0E33}", "한", ",",
    ];
    let mut g = Rng::new(7);
    for _ in 0..400 {
        let n = g.below(12);
        let s: String = (0..n).map(|_| parts[g.below(parts.len())]).collect();
        let fwd = boundaries(&s);
        let mut back = vec![s.len()];
        let mut i = s.len();
        while i > 0 {
            i = prev_boundary(&s, i);
            back.push(i);
        }
        back.reverse();
        assert_eq!(fwd, back, "{s:?}");
        for i in 0..=s.len() {
            assert_eq!(is_boundary(&s, i), fwd.contains(&i), "{s:?} at {i}");
            let f = floor_boundary(&s, i);
            assert!(f <= i && fwd.contains(&f), "{s:?} at {i}");
            if s.is_char_boundary(i) {
                // From anywhere, the previous boundary is the one before.
                let want = fwd.iter().rev().find(|&&b| b < i).copied().unwrap_or(0);
                assert_eq!(prev_boundary(&s, i), want, "{s:?} at {i}");
            }
        }
    }
}

#[test]
fn words_latin_and_punctuation() {
    let s = "hello, big_world  42!";
    //       0    5 7        16 18
    assert_eq!(word_right(s, 0), 5); // to the comma (its own word)
    assert_eq!(word_right(s, 5), 7); // comma + space → "big_world"
    assert_eq!(word_right(s, 7), 18); // word + two spaces
    assert_eq!(word_right(s, 18), 20);
    assert_eq!(word_right(s, 20), 21);
    assert_eq!(word_right(s, 21), 21);
    assert_eq!(word_left(s, 21), 20);
    assert_eq!(word_left(s, 20), 18);
    assert_eq!(word_left(s, 18), 7); // over the spaces, then the word
    assert_eq!(word_left(s, 9), 7); // from inside a word: its start
    assert_eq!(word_left(s, 7), 5);
    assert_eq!(word_left(s, 5), 0);
    assert_eq!(word_left(s, 0), 0);
    assert_eq!(word_at(s, 8), (7, 16));
    assert_eq!(word_at(s, 5), (5, 6));
    assert_eq!(word_at(s, 16), (16, 18)); // a run of spaces
    assert_eq!(word_at(s, 21), (20, 21)); // at the end: the last word
    assert_eq!(word_at("", 0), (0, 0));
}

#[test]
fn words_cjk() {
    // Han next to Latin are separate words; full-width punctuation and
    // the ideographic space separate runs of Han.
    let s = "play周杰伦的歌，hello　世界";
    let b = |n: usize| s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    assert_eq!(word_right(s, 0), b(4));
    assert_eq!(word_right(s, b(4)), b(9)); // 周杰伦的歌
    assert_eq!(word_right(s, b(9)), b(10)); // ，
    assert_eq!(word_right(s, b(10)), b(16)); // hello + ideographic space
    assert_eq!(word_right(s, b(16)), s.len());
    assert_eq!(word_left(s, s.len()), b(16));
    assert_eq!(word_left(s, b(16)), b(10));
    assert_eq!(word_left(s, b(10)), b(9));
    assert_eq!(word_left(s, b(9)), b(4));
    assert_eq!(word_at(s, b(6)), (b(4), b(9)));
    assert_eq!(word_at(s, b(2)), (0, b(4)));
    // Kana and Han are one run; the long-vowel mark belongs to it.
    assert_eq!(word_at("ラーメン食べる a", 3), (0, "ラーメン食べる".len()));
    // Hangul syllables are words between spaces.
    assert_eq!(word_right("안녕 세계", 0), "안녕 ".len());
    // An accented word is one word, an emoji is not part of it.
    let s = format!("caf{E_ACUTE}{WAVE}x");
    assert_eq!(word_at(&s, 1), (0, 3 + E_ACUTE.len()));
    assert_eq!(word_right(&s, 0), 3 + E_ACUTE.len());
    assert_eq!(word_right(&s, 3 + E_ACUTE.len()), s.len() - 1);
}

#[test]
fn single_line_text() {
    assert!(matches!(single_line("plain 文字"), Cow::Borrowed(_)));
    assert_eq!(single_line("a\r\nb\nc\rd\te"), "a b c d e");
    assert_eq!(single_line("a\u{0}b\u{7}\u{7F}c\u{1B}"), "abc");
    assert_eq!(single_line("a\u{2028}b\n\nc"), "a b  c");
}

// ---------------------------------------------------------------------------
// EditState
// ---------------------------------------------------------------------------

/// A state with `text` and the selection `anchor..caret`.
fn st(text: &str, anchor: usize, caret: usize) -> EditState {
    let mut s = EditState::with_text(text);
    s.set_selection(anchor, caret);
    s
}

/// (text, anchor, caret).
fn see(s: &EditState) -> (&str, usize, usize) {
    (s.text(), s.anchor(), s.caret())
}

/// The state's invariants.
fn check(s: &EditState) {
    assert!(is_boundary(s.text(), s.caret()), "{s:?}");
    assert!(is_boundary(s.text(), s.anchor()), "{s:?}");
    if s.max_chars() > 0 {
        assert!(s.text().chars().count() <= s.max_chars(), "{s:?}");
    }
    if s.composing() {
        assert!(!s.has_selection(), "{s:?}");
    }
    assert!(!s.text().chars().any(char::is_control), "{s:?}");
}

#[test]
fn empty_state_takes_every_operation() {
    let mut s = EditState::new();
    let mut clip = MemClipboard::default();
    assert!(!s.backspace(false));
    assert!(!s.backspace(true));
    assert!(!s.delete(false));
    assert!(!s.delete(true));
    assert!(!s.insert(""));
    assert!(!s.cut(&mut clip));
    assert!(!s.copy(&mut clip));
    assert!(!s.paste(&mut clip));
    assert_eq!(clip.contents(), None);
    for extend in [false, true] {
        s.move_left(extend);
        s.move_right(extend);
        s.move_word_left(extend);
        s.move_word_right(extend);
        s.move_home(extend);
        s.move_end(extend);
    }
    s.select_all();
    s.select_word_at(5);
    s.set_caret(9, true);
    assert_eq!(see(&s), ("", 0, 0));
    assert_eq!(s.selected_text(), "");
    assert_eq!(s.display_caret(), Some(0));
    assert_eq!(s, EditState::new());
}

#[test]
fn insert_at_the_caret_and_over_a_selection() {
    let mut s = EditState::new();
    assert!(s.insert("ac"));
    assert_eq!(see(&s), ("ac", 2, 2));
    s.set_caret(1, false);
    assert!(s.insert("b"));
    assert_eq!(see(&s), ("abc", 2, 2));
    s.set_caret(0, false);
    assert!(s.insert("周"));
    assert_eq!(see(&s), ("周abc", 3, 3));
    // Over a selection, either direction.
    let mut s = st("hello world", 0, 5);
    assert!(s.insert("再见"));
    assert_eq!(see(&s), ("再见 world", 6, 6));
    let mut s = st("hello world", 11, 6);
    assert!(s.insert("x"));
    assert_eq!(see(&s), ("hello x", 7, 7));
    // Nothing to insert: the selection stays.
    let mut s = st("abc", 0, 2);
    assert!(!s.insert(""));
    assert!(!s.insert("\u{8}"));
    assert_eq!(see(&s), ("abc", 0, 2));
    // Control characters are dropped, breaks become spaces.
    let mut s = st("ab", 1, 1);
    assert!(s.insert("x\ny\u{7}"));
    assert_eq!(see(&s), ("ax yb", 4, 4));
}

#[test]
fn inserting_a_mark_keeps_the_caret_on_a_boundary() {
    // A combining accent typed after "e" joins it.
    let mut s = st("e", 1, 1);
    assert!(s.insert("\u{301}"));
    assert_eq!(see(&s), (E_ACUTE, 3, 3));
    check(&s);
    // An indicator typed before another one makes a flag: the caret
    // cannot stay in its middle.
    let mut s = st("🇵", 0, 0);
    assert!(s.insert("🇯"));
    assert_eq!(see(&s), (JP, 8, 8));
    check(&s);
}

#[test]
fn backspace() {
    let mut s = st("ab", 0, 0);
    assert!(!s.backspace(false));
    s.move_end(false);
    assert!(s.backspace(false));
    assert_eq!(see(&s), ("a", 1, 1));
    // Multi-byte, in the middle.
    let mut s = st("周杰伦", 6, 6);
    assert!(s.backspace(false));
    assert_eq!(see(&s), ("周伦", 3, 3));
    // A selection goes whole, whichever way it was made.
    for (a, c) in [(1, 4), (4, 1)] {
        let mut s = st("abcdef", a, c);
        assert!(s.backspace(false));
        assert_eq!(see(&s), ("aef", 1, 1));
        let mut s = st("abcdef", a, c);
        assert!(s.backspace(true));
        assert_eq!(see(&s), ("aef", 1, 1));
    }
}

#[test]
fn backspace_on_sequences() {
    // An accent goes alone, then its letter.
    let mut s = EditState::with_text(&format!("x{E_ACUTE}"));
    assert!(s.backspace(false));
    assert_eq!(s.text(), "xe");
    // Thai: the vowel sign, then the tone mark, then the consonant.
    let mut s = EditState::with_text(THAI);
    assert!(s.backspace(false));
    assert_eq!(s.text(), "น\u{0E49}");
    assert!(s.backspace(false));
    assert_eq!(s.text(), "น");
    // Emoji sequences, flags, keycaps and Hangul syllables go whole.
    for seq in [FAMILY, WAVE, JP, KEYCAP, HAN_JAMO, "❤\u{FE0F}"] {
        let mut s = EditState::with_text(&format!("a{seq}"));
        assert!(s.backspace(false), "{seq:?}");
        assert_eq!(see(&s), ("a", 1, 1), "{seq:?}");
    }
    // Two flags: only the last.
    let mut s = EditState::with_text(&format!("{JP}{FR}"));
    assert!(s.backspace(false));
    assert_eq!(s.text(), JP);
}

#[test]
fn delete() {
    let mut s = st("ab", 2, 2);
    assert!(!s.delete(false));
    assert!(!s.delete(true));
    s.move_home(false);
    assert!(s.delete(false));
    assert_eq!(see(&s), ("b", 0, 0));
    // Forward, a cluster is always whole.
    let mut s = st(&format!("{FAMILY}{E_ACUTE}周z"), 0, 0);
    assert!(s.delete(false));
    assert_eq!(s.text(), format!("{E_ACUTE}周z"));
    assert!(s.delete(false));
    assert_eq!(s.text(), "周z");
    assert!(s.delete(false));
    assert_eq!(see(&s), ("z", 0, 0));
    let mut s = st("abcdef", 5, 2);
    assert!(s.delete(false));
    assert_eq!(see(&s), ("abf", 2, 2));
}

#[test]
fn delete_by_word() {
    let mut s = st("one two  three", 14, 14);
    assert!(s.backspace(true));
    assert_eq!(see(&s), ("one two  ", 9, 9));
    assert!(s.backspace(true)); // the spaces and the word before them
    assert_eq!(see(&s), ("one ", 4, 4));
    s.move_home(false);
    assert!(s.delete(true)); // the word and the space after it
    assert_eq!(see(&s), ("", 0, 0));
    let mut s = st("播放 周杰伦, ok", 0, 0);
    assert!(s.delete(true));
    assert_eq!(s.text(), "周杰伦, ok");
    assert!(s.delete(true));
    assert_eq!(s.text(), ", ok");
    assert!(s.delete(true));
    assert_eq!(s.text(), "ok");
    // From inside a word: only the part on that side.
    let mut s = st("hello world", 8, 8);
    assert!(s.backspace(true));
    assert_eq!(see(&s), ("hello rld", 6, 6));
    assert!(s.delete(true));
    assert_eq!(see(&s), ("hello ", 6, 6));
}

#[test]
fn caret_moves() {
    let text = format!("a{E_ACUTE}周{FAMILY}");
    let b = boundaries(&text);
    let mut s = st(&text, 0, 0);
    for want in &b[1..] {
        s.move_right(false);
        assert_eq!((s.anchor(), s.caret()), (*want, *want));
    }
    s.move_right(false);
    assert_eq!(s.caret(), text.len());
    for want in b[..b.len() - 1].iter().rev() {
        s.move_left(false);
        assert_eq!((s.anchor(), s.caret()), (*want, *want));
    }
    s.move_left(false);
    assert_eq!(s.caret(), 0);
    s.move_end(false);
    assert_eq!(see(&s), (text.as_str(), text.len(), text.len()));
    s.move_home(false);
    assert_eq!((s.anchor(), s.caret()), (0, 0));
}

#[test]
fn shift_extends_and_plain_moves_collapse() {
    let mut s = st("hello world", 6, 6);
    s.move_right(true);
    s.move_right(true);
    assert_eq!((s.anchor(), s.caret(), s.selected_text()), (6, 8, "wo"));
    s.move_left(true);
    s.move_left(true);
    s.move_left(true);
    // Through the anchor: the selection is now reversed.
    assert_eq!((s.anchor(), s.caret(), s.selected_text()), (6, 5, " "));
    assert_eq!(s.selection(), (5, 6));
    s.move_home(true);
    assert_eq!((s.anchor(), s.caret()), (6, 0));
    s.move_end(true);
    assert_eq!((s.anchor(), s.caret()), (6, 11));
    s.move_word_left(true);
    assert_eq!((s.anchor(), s.caret()), (6, 6));
    assert!(!s.has_selection());
    s.move_word_left(true);
    assert_eq!(s.selected_text(), "hello ");
    s.move_word_right(true);
    s.move_word_right(true);
    assert_eq!(s.selected_text(), "world");
    // Left / Right without Shift go to that end of the selection and
    // stay there; the caret does not also move a character.
    for (a, c) in [(2, 7), (7, 2)] {
        let mut s = st("hello world", a, c);
        s.move_left(false);
        assert_eq!((s.anchor(), s.caret()), (2, 2));
        let mut s = st("hello world", a, c);
        s.move_right(false);
        assert_eq!((s.anchor(), s.caret()), (7, 7));
    }
    // Word moves and Home / End go from the caret.
    let mut s = st("hello world", 2, 7);
    s.move_word_left(false);
    assert_eq!((s.anchor(), s.caret()), (6, 6));
    let mut s = st("hello world", 7, 2);
    s.move_end(false);
    assert_eq!((s.anchor(), s.caret()), (11, 11));
}

#[test]
fn selecting() {
    let mut s = st("hello 周杰伦!", 0, 0);
    s.select_all();
    assert_eq!((s.anchor(), s.caret()), (0, s.text().len()));
    s.select_word_at(8);
    assert_eq!(s.selected_text(), "周杰伦");
    s.select_word_at(2);
    assert_eq!(s.selected_text(), "hello");
    // Offsets inside a character or a cluster move down to its start.
    let mut s = EditState::with_text(&format!("a{FAMILY}b"));
    s.set_selection(3, 1 + FAMILY.len() + 1);
    assert_eq!((s.anchor(), s.caret()), (1, 1 + FAMILY.len() + 1));
    s.set_caret(999, false);
    assert_eq!(s.caret(), s.text().len());
    s.set_caret(5, true);
    assert_eq!((s.anchor(), s.caret()), (s.text().len(), 1));
}

#[test]
fn set_text_replaces_everything() {
    let mut s = st("abc", 0, 2);
    s.set_preedit("x", None);
    assert!(s.set_text("周杰伦\nb"));
    assert_eq!(see(&s), ("周杰伦 b", 11, 11));
    assert!(!s.composing());
    assert!(!s.set_text("周杰伦 b"));
    assert!(s.set_text(""));
    assert_eq!(see(&s), ("", 0, 0));
}

#[test]
fn clipboard() {
    let mut clip = MemClipboard::default();
    let probe = clip.clone();
    // Copy and cut need a selection, and leave the clipboard alone
    // without one.
    let mut s = st("hello 世界", 3, 3);
    clip.set_text("kept");
    assert!(!s.copy(&mut clip));
    assert!(!s.cut(&mut clip));
    assert_eq!(probe.contents().as_deref(), Some("kept"));
    s.set_selection(s.text().len(), 6);
    assert!(s.copy(&mut clip));
    assert_eq!(probe.contents().as_deref(), Some("世界"));
    assert_eq!(s.text(), "hello 世界");
    assert!(s.cut(&mut clip));
    assert_eq!(see(&s), ("hello ", 6, 6));
    assert_eq!(probe.contents().as_deref(), Some("世界"));
    // Paste at the caret, then over a selection.
    assert!(s.paste(&mut clip));
    assert!(s.paste(&mut clip));
    assert_eq!(s.text(), "hello 世界世界");
    s.set_selection(0, 5);
    assert!(s.paste(&mut clip));
    assert_eq!(see(&s), ("世界 世界世界", 6, 6));
    // Several lines arrive as one.
    clip.set_text("Artist\r\nTitle\t(live)\n");
    s.select_all();
    assert!(s.paste(&mut clip));
    assert_eq!(s.text(), "Artist Title (live) ");
    // An empty clipboard changes nothing.
    let mut empty = MemClipboard::default();
    s.select_all();
    assert!(!s.paste(&mut empty));
    assert_eq!(s.selected_text(), "Artist Title (live) ");
    clip.set_text("");
    assert!(!s.paste(&mut clip));
    assert_eq!(s.text(), "Artist Title (live) ");
}

#[test]
fn max_length() {
    let mut s = EditState::new();
    assert!(!s.set_max_chars(5));
    assert!(s.insert("abc"));
    // Only what fits goes in.
    assert!(s.insert("defg"));
    assert_eq!(see(&s), ("abcde", 5, 5));
    assert!(!s.insert("x"));
    assert!(!s.insert("周"));
    // Replacing a selection frees its room.
    s.set_selection(1, 4);
    assert!(s.insert("周杰伦的歌"));
    assert_eq!(see(&s), ("a周杰伦e", 10, 10));
    // Full, and nothing of the insert fits: the selection is not deleted.
    let mut s = EditState::with_text("abcde");
    s.set_max_chars(5);
    s.set_selection(0, 1);
    assert!(!s.insert(FAMILY));
    assert_eq!(see(&s), ("abcde", 0, 1));
    // A cluster goes in whole or not at all: the family is 5 scalars.
    let mut s = EditState::new();
    s.set_max_chars(6);
    assert!(s.insert("ab"));
    assert!(!s.insert(FAMILY));
    assert!(s.insert(&format!("c{FAMILY}")));
    assert_eq!(s.text(), "abc");
    s.select_all();
    assert!(s.insert(&format!("{FAMILY}{WAVE}")));
    assert_eq!(s.text(), FAMILY);
    // set_text and a new, lower limit cut at a cluster boundary too.
    let mut s = EditState::new();
    s.set_max_chars(4);
    assert!(s.set_text(&format!("ab{E_ACUTE}cd")));
    assert_eq!(s.text(), format!("ab{E_ACUTE}"));
    let mut s = st(&format!("ab{WAVE}cd"), 0, 8);
    assert!(s.set_max_chars(3));
    assert_eq!(see(&s), ("ab", 0, 2));
    assert!(!s.set_max_chars(0));
    assert!(s.insert("no limit now"));
    // The limit holds through the IME as well.
    let mut s = EditState::with_text("abc");
    s.set_max_chars(4);
    s.set_preedit("zhongwen", Some((8, 8)));
    assert!(s.commit("中文"));
    assert_eq!(s.text(), "abc中");
}

#[test]
fn ime_preedit_then_commit() {
    let mut s = st("ab", 1, 1);
    let mut shown = String::new();
    assert!(!s.set_preedit("ni", Some((2, 2))));
    assert!(s.composing());
    assert_eq!(s.text(), "ab");
    s.display_into(&mut shown);
    assert_eq!(shown, "anib");
    assert_eq!(s.display_caret(), Some(3));
    assert_eq!(s.display_focus(), 3);
    assert!(!s.set_preedit("nihao", Some((5, 5))));
    s.display_into(&mut shown);
    assert_eq!(shown, "anihaob");
    // The IME converts: a selected segment, no caret.
    assert!(!s.set_preedit("你好", Some((0, 6))));
    assert_eq!(s.preedit_cursor(), Some((0, 6)));
    assert_eq!(s.display_caret(), None);
    assert_eq!(s.display_focus(), 7);
    // winit ends the composition, then commits.
    assert!(!s.set_preedit("", None));
    assert!(!s.composing());
    assert!(s.commit("你好"));
    assert_eq!(see(&s), ("a你好b", 7, 7));
    s.display_into(&mut shown);
    assert_eq!(shown, "a你好b");
    // A commit without the empty preedit first.
    s.set_preedit("ma", Some((2, 2)));
    assert!(s.commit("吗"));
    assert_eq!(see(&s), ("a你好吗b", 10, 10));
    assert!(!s.composing());
    check(&s);
}

#[test]
fn ime_preedit_cancelled() {
    let mut s = st("ab", 1, 1);
    s.set_preedit("ni", Some((2, 2)));
    assert!(!s.set_preedit("", None));
    assert_eq!(see(&s), ("ab", 1, 1));
    assert!(!s.composing());
    assert_eq!(s.display_caret(), Some(1));
    // clear_preedit says whether there was one.
    s.set_preedit("x", None);
    assert_eq!(s.display_caret(), None);
    assert_eq!(s.display_focus(), 2);
    assert!(s.clear_preedit());
    assert!(!s.clear_preedit());
    // An empty commit is nothing.
    assert!(!s.commit(""));
    assert_eq!(see(&s), ("ab", 1, 1));
    // Any edit or move ends a composition without committing it.
    let ops: [fn(&mut EditState); 8] = [
        |s| s.move_left(false),
        |s| s.move_end(true),
        |s| s.select_all(),
        |s| s.set_caret(0, false),
        |s| {
            s.backspace(false);
        },
        |s| {
            s.delete(true);
        },
        |s| {
            s.insert("z");
        },
        |s| {
            s.set_text("q");
        },
    ];
    for op in ops {
        let mut s = st("ab", 1, 1);
        s.set_preedit("ni", Some((2, 2)));
        op(&mut s);
        assert!(!s.composing());
        assert!(!s.text().contains("ni"));
        check(&s);
    }
}

#[test]
fn ime_preedit_replaces_a_selection_and_fixes_its_cursor() {
    let mut s = st("hello world", 0, 5);
    // An empty preedit (winit sends one when the IME turns on) leaves
    // the selection alone.
    assert!(!s.set_preedit("", None));
    assert_eq!((s.anchor(), s.caret()), (0, 5));
    // The first real one deletes it: that is a text change.
    assert!(s.set_preedit("z", Some((1, 1))));
    assert_eq!(see(&s), (" world", 0, 0));
    assert!(s.commit("在"));
    assert_eq!(s.text(), "在 world");
    // Cursor offsets: ordered, clamped, on char boundaries.
    s.set_preedit("你好", Some((4, 1)));
    assert_eq!(s.preedit_cursor(), Some((0, 3)));
    s.set_preedit("你好", Some((99, 99)));
    assert_eq!(s.preedit_cursor(), Some((6, 6)));
    assert_eq!(s.display_caret(), Some(3 + 6));
    // A preedit is one line as well.
    s.set_preedit("a\nb", None);
    assert_eq!(s.preedit(), "a b");
}

#[test]
fn random_operations_keep_the_invariants() {
    let parts = [
        "a", "b ", "周", E_ACUTE, FAMILY, JP, "🇫", "\u{301}", ", ", "x\ny", "한", WAVE, "",
    ];
    let mut g = Rng::new(99);
    let mut clip = MemClipboard::default();
    for round in 0..60 {
        let mut s = EditState::new();
        if round % 3 == 0 {
            s.set_max_chars(1 + g.below(12));
        }
        for _ in 0..80 {
            let part = parts[g.below(parts.len())];
            let (i, j) = (g.below(40), g.below(40));
            let extend = g.below(2) == 0;
            match g.below(20) {
                0..=2 => {
                    s.insert(part);
                }
                3 => {
                    s.backspace(extend);
                }
                4 => {
                    s.delete(extend);
                }
                5 => s.move_left(extend),
                6 => s.move_right(extend),
                7 => s.move_word_left(extend),
                8 => s.move_word_right(extend),
                9 => s.move_home(extend),
                10 => s.move_end(extend),
                11 => s.set_selection(i, j),
                12 => s.set_caret(i, extend),
                13 => s.select_word_at(i),
                14 => {
                    s.cut(&mut clip);
                }
                15 => {
                    s.copy(&mut clip);
                }
                16 => {
                    s.paste(&mut clip);
                }
                17 => {
                    s.set_preedit(part, Some((i, j)));
                }
                18 => {
                    s.commit(part);
                }
                _ => {
                    s.set_text(part);
                }
            }
            check(&s);
            let mut shown = String::new();
            s.display_into(&mut shown);
            assert_eq!(shown.len(), s.text().len() + s.preedit().len());
            if let Some(c) = s.display_caret() {
                assert!(shown.is_char_boundary(c));
            }
            assert!(shown.is_char_boundary(s.display_focus()));
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// A fake font: 10 per narrow character, 20 per wide one (CJK, emoji),
/// nothing for a mark; counts its calls.
fn fake(calls: &mut usize) -> impl FnMut(&str) -> f32 + '_ {
    move |s: &str| {
        *calls += 1;
        s.chars()
            .map(|c| {
                if is_extend(c) {
                    0.0
                } else if (c as u32) < 0x1100 {
                    10.0
                } else {
                    20.0
                }
            })
            .sum()
    }
}

fn stops_for(text: &str) -> Stops {
    let mut calls = 0;
    let mut s = Stops::default();
    s.update(text, &mut fake(&mut calls));
    s
}

#[test]
fn stops_place_every_boundary() {
    let text = format!("ab周{E_ACUTE}c");
    let s = stops_for(&text);
    assert_eq!(s.idx, [0, 1, 2, 5, 8, 9]);
    assert_eq!(s.x, [0.0, 10.0, 20.0, 40.0, 50.0, 60.0]);
    assert_eq!(s.width(), 60.0);
    assert_eq!(s.x_at(0), 0.0);
    assert_eq!(s.x_at(5), 40.0);
    assert_eq!(s.x_at(9), 60.0);
    // Inside a character or a cluster: its start. Past the end: the end.
    assert_eq!(s.x_at(3), 20.0);
    assert_eq!(s.x_at(6), 40.0);
    assert_eq!(s.x_at(100), 60.0);
    let empty = stops_for("");
    assert_eq!(
        (empty.width(), empty.x_at(0), empty.index_at(50.0)),
        (0.0, 0.0, 0)
    );
    assert_eq!(Stops::default().x_at(3), 0.0);
    assert_eq!(Stops::default().index_at(3.0), 0);
}

#[test]
fn hit_testing_goes_to_the_nearer_boundary() {
    let text = format!("ab周{E_ACUTE}c");
    let s = stops_for(&text);
    let cases = [
        (-50.0, 0),
        (0.0, 0),
        (4.9, 0),
        (5.1, 1),
        (10.0, 1),
        (14.0, 1),
        (16.0, 2),
        (29.0, 2), // left half of the wide character
        (31.0, 5), // right half
        (40.0, 5),
        (44.0, 5), // the accented e: before it …
        (46.0, 8), // … or after its accent, never between them
        (54.9, 8),
        (55.1, 9),
        (60.0, 9),
        (1.0e6, 9),
    ];
    for (x, want) in cases {
        assert_eq!(s.index_at(x), want, "x = {x}");
        assert!(is_boundary(&text, s.index_at(x)));
    }
    // Round trip: every boundary is hit at its own x.
    for (i, x) in s.idx.iter().zip(&s.x) {
        assert_eq!(s.index_at(*x), *i);
    }
}

#[test]
fn stops_measure_only_what_changed() {
    let mut calls = 0;
    let mut s = Stops::default();
    assert_eq!(s.update("hello", &mut fake(&mut calls)), 5);
    // The same text again: nothing.
    assert_eq!(s.update("hello", &mut fake(&mut calls)), 0);
    // Typing at the end: the last cluster again (a mark could have
    // joined it) and the new one.
    assert_eq!(s.update("hello!", &mut fake(&mut calls)), 2);
    assert_eq!(s.idx, [0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(s.x_at(6), 60.0);
    // Backspace at the end.
    assert_eq!(s.update("hello", &mut fake(&mut calls)), 1);
    assert_eq!(s.width(), 50.0);
    // An edit in the middle: from there on.
    assert_eq!(s.update("hel周lo", &mut fake(&mut calls)), 4);
    assert_eq!(s.x, [0.0, 10.0, 20.0, 30.0, 50.0, 60.0, 70.0]);
    // A mark joins the cluster before it: no boundary between them.
    let mut s = stops_for("xe");
    s.update(&format!("x{E_ACUTE}"), &mut fake(&mut calls));
    assert_eq!(s.idx, [0, 1, 4]);
    // Everything replaced, emptied, and after `invalidate`.
    assert_eq!(s.update("周杰伦", &mut fake(&mut calls)), 3);
    assert_eq!(s.x, [0.0, 20.0, 40.0, 60.0]);
    assert_eq!(s.update("", &mut fake(&mut calls)), 0);
    assert_eq!((s.idx.as_slice(), s.width()), (&[0usize][..], 0.0));
    s.update("ab", &mut fake(&mut calls));
    s.invalidate();
    assert_eq!(s.update("ab", &mut fake(&mut calls)), 2);
    assert_eq!(calls, 5 + 2 + 1 + 4 + 1 + 3 + 2 + 2);
}

#[test]
fn stops_match_a_full_rebuild_after_random_edits() {
    let parts = ["a", "周", E_ACUTE, FAMILY, "🇯", "\u{301}", " ", WAVE];
    let mut g = Rng::new(3);
    let mut calls = 0;
    let mut s = Stops::default();
    let mut text = String::new();
    for _ in 0..500 {
        let at = floor_boundary(&text, g.below(text.len() + 1));
        if g.below(3) == 0 {
            let end = next_boundary(&text, at);
            text.replace_range(at..end, "");
        } else {
            text.insert_str(at, parts[g.below(parts.len())]);
        }
        if text.len() > 60 {
            text.clear();
        }
        s.update(&text, &mut fake(&mut calls));
        let fresh = stops_for(&text);
        assert_eq!((&s.idx, &s.x), (&fresh.idx, &fresh.x), "{text:?}");
        assert_eq!(s.idx, boundaries(&text));
    }
}

#[test]
fn stops_never_go_backwards() {
    // A backend that reports a shorter width for a longer prefix.
    let mut s = Stops::default();
    s.update("abc", &mut |p: &str| [0.0, 10.0, 8.0, 21.0][p.len()]);
    assert_eq!(s.x, [0.0, 10.0, 10.0, 21.0]);
}

#[test]
fn scrolling_keeps_the_caret_in_view() {
    let f = scroll_into_view;
    // The text fits: never scrolled, even from a stale scroll.
    assert_eq!(f(0.0, 30.0, 50.0, 100.0, true), 0.0);
    assert_eq!(f(40.0, 50.0, 50.0, 100.0, true), 0.0);
    // It fits with exactly the caret after it.
    assert_eq!(f(0.0, 99.0, 99.0, 100.0, true), 0.0);
    // One more and the caret needs a pixel.
    assert_eq!(f(0.0, 100.0, 100.0, 100.0, true), 1.0);
    // Caret past the right edge: it comes to the right edge.
    assert_eq!(f(0.0, 150.0, 300.0, 100.0, true), 51.0);
    assert_eq!(f(0.0, 300.0, 300.0, 100.0, true), 201.0);
    // Inside the view: nothing moves.
    assert_eq!(f(51.0, 51.0, 300.0, 100.0, true), 51.0);
    assert_eq!(f(51.0, 150.0, 300.0, 100.0, true), 51.0);
    assert_eq!(f(51.0, 100.0, 300.0, 100.0, true), 51.0);
    // Before the left edge: it comes to the left edge.
    assert_eq!(f(51.0, 50.0, 300.0, 100.0, true), 50.0);
    assert_eq!(f(201.0, 0.0, 300.0, 100.0, true), 0.0);
    // Deleting at the end pulls the text back: no gap at the right.
    assert_eq!(f(201.0, 250.0, 250.0, 100.0, true), 151.0);
    assert_eq!(f(201.0, 90.0, 90.0, 100.0, true), 0.0);
    // Fractions: the scroll is whole, and the caret still fits.
    assert_eq!(f(0.0, 150.4, 300.0, 100.0, true), 52.0);
    assert_eq!(f(60.0, 50.7, 300.0, 100.0, true), 50.0);
    assert_eq!(f(0.0, 120.5, 120.5, 100.0, true), 22.0);
    // Without following, only the limits apply.
    assert_eq!(f(0.0, 300.0, 300.0, 100.0, false), 0.0);
    assert_eq!(f(500.0, 0.0, 300.0, 100.0, false), 201.0);
    assert_eq!(f(-5.0, 0.0, 300.0, 100.0, false), 0.0);
    // No room at all.
    assert_eq!(f(30.0, 10.0, 300.0, 0.0, true), 0.0);
    // Walking the caret through a long text never leaves it outside.
    let (text_w, view_w) = (1000.0, 137.0);
    let mut s = 0.0;
    let mut g = Rng::new(5);
    for _ in 0..500 {
        let caret = g.range(0.0, text_w);
        s = f(s, caret, text_w, view_w, true);
        assert!(s <= caret && caret + CARET_W <= s + view_w, "{caret} {s}");
        assert!((0.0..=text_w + CARET_W - view_w).contains(&s));
        assert_eq!(s, s.round());
    }
}

// ---------------------------------------------------------------------------
// The widget: keys, events, blinking (no drawing, no fonts)
// ---------------------------------------------------------------------------

fn key(vk: u16) -> Key {
    Key {
        vk,
        ctrl: false,
        shift: false,
        alt: false,
        repeat: false,
    }
}

fn ctrl(vk: u16) -> Key {
    Key {
        ctrl: true,
        ..key(vk)
    }
}

fn shift(vk: u16) -> Key {
    Key {
        shift: true,
        ..key(vk)
    }
}

/// What one call did: the handler's result, the field events, and
/// whether a repaint was asked for.
struct Did<R> {
    result: R,
    events: Vec<FieldEvent>,
    repaint: bool,
}

fn drive<R>(f: &mut TextField, call: impl FnOnce(&mut TextField, &mut Cx) -> R) -> Did<R> {
    let mut events: Vec<Event> = Vec::new();
    let (result, repaint) = {
        let mut cx = Cx::for_test(&mut events);
        let r = call(f, &mut cx);
        (r, cx.repaint_requested())
    };
    let events = events
        .into_iter()
        .map(|e| FieldEvent::from_kind(e.kind).expect("a field event"))
        .collect();
    Did {
        result,
        events,
        repaint,
    }
}

fn press(f: &mut TextField, k: Key) -> Did<bool> {
    drive(f, |f, cx| f.key(cx, k))
}

fn type_text(f: &mut TextField, s: &str) -> Did<()> {
    drive(f, |f, cx| f.text_input(cx, s))
}

/// A focused search field 200 wide.
fn field() -> TextField {
    let mut f = TextField::search(Rect::xywh(8.0, 4.0, 200.0, 22.0), "Search");
    f.base.focused = true;
    f
}

#[test]
fn field_events_round_trip() {
    for e in [
        FieldEvent::Changed,
        FieldEvent::Submit,
        FieldEvent::Cancel,
        FieldEvent::Blur,
    ] {
        assert_eq!(FieldEvent::from_kind(e.kind()), Some(e));
    }
    assert_eq!(FieldEvent::from_kind(EventKind::Clicked), None);
    assert_eq!(FieldEvent::from_kind(EventKind::Custom(0)), None);
}

#[test]
fn typing_reports_changes() {
    let mut f = field();
    let d = type_text(&mut f, "a");
    assert_eq!((d.events, d.repaint), (vec![FieldEvent::Changed], true));
    type_text(&mut f, "周杰伦");
    assert_eq!(f.text(), "a周杰伦");
    // The characters of Enter, Esc, Backspace and Tab type nothing.
    for s in ["\r", "\n", "\u{1B}", "\u{8}", "\t", "\u{7F}", ""] {
        let d = type_text(&mut f, s);
        assert!(d.events.is_empty() && !d.repaint, "{s:?}");
    }
    assert_eq!(f.text(), "a周杰伦");
    // Text with a control character in it keeps the rest.
    type_text(&mut f, "b\rc");
    assert_eq!(f.text(), "a周杰伦bc");
    // The host's own changes are not reported back to it.
    let d = drive(&mut f, |f, _| f.set_text("x"));
    assert!(d.result && d.events.is_empty());
    assert!(!f.set_text("x"));
}

#[test]
fn editing_keys() {
    let mut f = field();
    type_text(&mut f, "hello big world");
    let d = press(&mut f, key(VK_BACK));
    assert!(d.result && d.repaint);
    assert_eq!(d.events, [FieldEvent::Changed]);
    assert_eq!(f.text(), "hello big worl");
    assert!(press(&mut f, ctrl(VK_BACK)).result);
    assert_eq!(f.text(), "hello big ");
    press(&mut f, key(VK_HOME));
    assert_eq!(f.state().caret(), 0);
    // Nothing to delete: used, but no event and no repaint.
    let d = press(&mut f, key(VK_BACK));
    assert!(d.result && d.events.is_empty() && !d.repaint);
    let d = press(&mut f, key(VK_LEFT));
    assert!(d.result && d.events.is_empty() && !d.repaint);
    assert!(press(&mut f, key(VK_DELETE)).result);
    assert_eq!(f.text(), "ello big ");
    press(&mut f, ctrl(VK_DELETE));
    assert_eq!(f.text(), "big ");
    // A move: a repaint but no event.
    let d = press(&mut f, key(VK_RIGHT));
    assert!(d.result && d.events.is_empty() && d.repaint);
    assert_eq!(f.state().caret(), 1);
    press(&mut f, key(VK_END));
    assert_eq!(f.state().caret(), 4);
    press(&mut f, ctrl(VK_LEFT));
    assert_eq!(f.state().caret(), 0);
    press(&mut f, ctrl(VK_RIGHT));
    assert_eq!(f.state().caret(), 4);
    press(&mut f, shift(VK_HOME));
    assert_eq!(f.state().selected_text(), "big ");
    press(&mut f, shift(VK_RIGHT));
    assert_eq!(f.state().selected_text(), "ig ");
    let both = Key {
        shift: true,
        ..ctrl(VK_RIGHT)
    };
    press(&mut f, both);
    assert!(!f.state().has_selection());
    press(&mut f, ctrl(b'A' as u16));
    assert_eq!(f.state().selection(), (0, 4));
    // Typing replaces the selection.
    type_text(&mut f, "x");
    assert_eq!(f.text(), "x");
}

#[test]
fn clipboard_keys() {
    let clip = MemClipboard::default();
    let mut f = field();
    f.set_clipboard(Box::new(clip.clone()));
    type_text(&mut f, "hello world");
    // Nothing selected: copy and cut do nothing.
    for k in [ctrl(b'C' as u16), ctrl(b'X' as u16), shift(VK_DELETE)] {
        let d = press(&mut f, k);
        assert!(d.result && d.events.is_empty());
    }
    assert_eq!(clip.contents(), None);
    press(
        &mut f,
        Key {
            shift: true,
            ..ctrl(VK_LEFT)
        },
    );
    let d = press(&mut f, ctrl(b'C' as u16));
    assert!(d.result && d.events.is_empty());
    assert_eq!(clip.contents().as_deref(), Some("world"));
    assert_eq!(f.text(), "hello world");
    let d = press(&mut f, ctrl(b'X' as u16));
    assert_eq!(d.events, [FieldEvent::Changed]);
    assert_eq!(f.text(), "hello ");
    let d = press(&mut f, ctrl(b'V' as u16));
    assert_eq!(d.events, [FieldEvent::Changed]);
    press(&mut f, ctrl(b'V' as u16));
    assert_eq!(f.text(), "hello worldworld");
    // The old shortcuts: Ctrl+Insert, Shift+Insert, Shift+Delete.
    press(&mut f, ctrl(b'A' as u16));
    assert!(press(&mut f, ctrl(VK_INSERT)).result);
    assert_eq!(clip.contents().as_deref(), Some("hello worldworld"));
    assert_eq!(
        press(&mut f, shift(VK_DELETE)).events,
        [FieldEvent::Changed]
    );
    assert_eq!(f.text(), "");
    assert_eq!(
        press(&mut f, shift(VK_INSERT)).events,
        [FieldEvent::Changed]
    );
    assert_eq!(f.text(), "hello worldworld");
    // Another program's text, several lines of it.
    clip.clone().set_text("a\nb");
    press(&mut f, ctrl(b'V' as u16));
    assert_eq!(f.text(), "hello worldworlda b");
    // Until the host gives it one, a field has a clipboard of its own.
    let mut g = field();
    type_text(&mut g, "abc");
    press(&mut g, ctrl(b'A' as u16));
    press(&mut g, ctrl(b'X' as u16));
    press(&mut g, ctrl(b'V' as u16));
    press(&mut g, ctrl(b'V' as u16));
    assert_eq!(g.text(), "abcabc");
}

#[test]
fn enter_and_esc_are_reported_and_navigation_is_left_to_the_host() {
    let mut f = field();
    type_text(&mut f, "abc");
    let d = press(&mut f, key(VK_RETURN));
    assert!(d.result);
    assert_eq!(d.events, [FieldEvent::Submit]);
    let d = press(&mut f, key(VK_ESCAPE));
    assert!(d.result);
    assert_eq!(d.events, [FieldEvent::Cancel]);
    assert_eq!(f.text(), "abc");
    // Held down: once.
    let held = Key {
        repeat: true,
        ..key(VK_RETURN)
    };
    let d = press(&mut f, held);
    assert!(d.result && d.events.is_empty());
    // The list's keys, the focus key, function keys, unknown shortcuts
    // and Alt combinations are not used.
    let mut theirs = vec![
        key(VK_UP),
        key(VK_DOWN),
        key(VK_PRIOR),
        key(VK_NEXT),
        key(VK_TAB),
        shift(VK_TAB),
        shift(VK_DOWN),
        key(0x70), // F1
        key(0x74), // F5
        key(0xB3), // media play/pause
        key(crate::keys::VK_SHIFT),
        key(crate::keys::VK_CONTROL),
        ctrl(b'F' as u16),
        ctrl(b'Z' as u16),
        ctrl(VK_SPACE),
    ];
    for vk in [b'A' as u16, VK_LEFT, VK_BACK, VK_DELETE] {
        theirs.push(Key {
            alt: true,
            ..key(vk)
        });
    }
    for k in theirs {
        let d = press(&mut f, k);
        assert!(!d.result && d.events.is_empty() && !d.repaint, "{k:?}");
    }
    assert_eq!((f.text(), f.state().caret()), ("abc", 3));
    // Keys that type are used, so the host does not take Space for
    // "play": their text comes through `text_input`.
    for vk in [VK_SPACE, b'A' as u16, b'7' as u16, 0x60, 0xBA, 0xE5] {
        let d = press(&mut f, key(vk));
        assert!(d.result && d.events.is_empty(), "{vk:#x}");
        assert!(press(&mut f, shift(vk)).result, "{vk:#x}");
    }
    assert_eq!(f.text(), "abc");
}

#[test]
fn a_disabled_field_does_nothing() {
    let mut f = field();
    type_text(&mut f, "abc");
    f.base.enabled = false;
    assert!(!f.focusable());
    assert!(!f.wants_tick());
    assert!(!f.caret_visible());
    for k in [key(VK_BACK), key(VK_RETURN), key(VK_ESCAPE), key(VK_LEFT)] {
        let d = press(&mut f, k);
        assert!(!d.result && d.events.is_empty());
    }
    type_text(&mut f, "x");
    drive(&mut f, |f, cx| f.ime_preedit(cx, "ni", None));
    drive(&mut f, |f, cx| f.ime_commit(cx, "你"));
    let d = drive(&mut f, |f, cx| f.mouse_down(cx, 50.0, 10.0));
    assert!(!d.repaint);
    assert_eq!((f.text(), f.state().caret()), ("abc", 3));
    assert!(!f.state().composing());
}

#[test]
fn ime_through_the_widget() {
    let mut f = field();
    type_text(&mut f, "ab");
    press(&mut f, key(VK_LEFT));
    let d = drive(&mut f, |f, cx| f.ime_preedit(cx, "ni", Some((2, 2))));
    assert!(d.events.is_empty() && d.repaint);
    assert_eq!(f.text(), "ab");
    // The same preedit again: nothing to repaint.
    let d = drive(&mut f, |f, cx| f.ime_preedit(cx, "ni", Some((2, 2))));
    assert!(!d.repaint);
    // While composing every key is the IME's: used, without effect.
    for k in [
        key(VK_LEFT),
        key(VK_BACK),
        key(VK_RETURN),
        key(VK_DOWN),
        key(VK_TAB),
        ctrl(b'A' as u16),
    ] {
        let d = press(&mut f, k);
        assert!(d.result && d.events.is_empty(), "{k:?}");
    }
    assert_eq!((f.text(), f.state().preedit()), ("ab", "ni"));
    // winit: an empty preedit, then the commit.
    let d = drive(&mut f, |f, cx| f.ime_preedit(cx, "", None));
    assert!(d.events.is_empty() && d.repaint);
    let d = drive(&mut f, |f, cx| f.ime_commit(cx, "你"));
    assert_eq!((d.events, d.repaint), (vec![FieldEvent::Changed], true));
    assert_eq!((f.text(), f.state().caret()), ("a你b", 4));
    // Esc that reaches the field drops a composition; it is not Cancel.
    drive(&mut f, |f, cx| f.ime_preedit(cx, "hao", Some((3, 3))));
    let d = press(&mut f, key(VK_ESCAPE));
    assert!(d.result && d.events.is_empty() && d.repaint);
    assert!(!f.state().composing());
    assert_eq!(press(&mut f, key(VK_ESCAPE)).events, [FieldEvent::Cancel]);
    // A composition that starts over a selection deletes it: a change.
    press(&mut f, ctrl(b'A' as u16));
    let d = drive(&mut f, |f, cx| f.ime_preedit(cx, "x", Some((1, 1))));
    assert_eq!(d.events, [FieldEvent::Changed]);
    assert_eq!(f.text(), "");
    // Losing the focus drops the composition and reports it.
    let d = drive(&mut f, |f, cx| f.focus_changed(cx, false));
    assert_eq!((d.events, d.repaint), (vec![FieldEvent::Blur], true));
    assert!(!f.state().composing());
    let d = drive(&mut f, |f, cx| f.focus_changed(cx, true));
    assert!(d.events.is_empty() && d.repaint);
}

#[test]
fn the_caret_blinks_only_while_it_shows() {
    let mut f = field();
    f.base.focused = false;
    // Unfocused: no timer, no caret.
    assert!(!f.wants_tick());
    assert!(!f.caret_visible());
    let d = drive(&mut f, |f, cx| f.tick(cx, 5.0));
    assert!(!d.repaint);
    // Focused: on at once, before any tick.
    f.base.focused = true;
    assert!(f.wants_tick());
    assert!(f.caret_visible());
    let tick = |f: &mut TextField, dt: f32| drive(f, |f, cx| f.tick(cx, dt)).repaint;
    assert!(!tick(&mut f, 0.033)); // the first tick only starts the clock
    let mut flips = 0;
    let mut t = 0.0;
    while t < BLINK_S * 0.9 * 4.0 + 0.1 {
        let before = f.caret_visible();
        let repaint = tick(&mut f, 0.033);
        // A repaint exactly when the caret flips.
        assert_eq!(repaint, before != f.caret_visible());
        flips += repaint as u32;
        t += 0.033;
    }
    assert_eq!(flips, 4);
    // Typing shows it again and restarts the blink.
    while f.caret_visible() {
        tick(&mut f, 0.033);
    }
    type_text(&mut f, "a");
    assert!(f.caret_visible());
    assert!(!tick(&mut f, BLINK_S)); // (part of it was before the key)
    assert!(f.caret_visible());
    assert!(tick(&mut f, BLINK_S));
    assert!(!f.caret_visible());
    // One wake-up a flip, and after some seconds none: the caret stays on.
    assert_eq!(f.tick_ms(), 530);
    let mut n = 1;
    while f.wants_tick() {
        assert!(tick(&mut f, BLINK_S));
        n += 1;
    }
    assert!(n == BLINK_HALVES && f.caret_visible());
    press(&mut f, key(VK_HOME)); // a key starts it again
    assert!(f.wants_tick() && f.caret_visible());
    // A selection has no caret, so no timer; neither has a composition
    // whose cursor the IME hides.
    press(&mut f, ctrl(b'A' as u16));
    assert!(!f.wants_tick() && !f.caret_visible());
    press(&mut f, key(VK_END));
    assert!(f.wants_tick() && f.caret_visible());
    drive(&mut f, |f, cx| f.ime_preedit(cx, "ni", None));
    assert!(!f.wants_tick());
    drive(&mut f, |f, cx| f.ime_preedit(cx, "ni", Some((1, 1))));
    assert!(f.wants_tick());
}

#[test]
fn a_blink_repaints_only_the_caret() {
    // An empty field: no text to measure.
    let mut f = field();
    assert_eq!(f.changed_area(), None); // never painted: everything
    let tr = f.text_rect();
    drive(&mut f, |f, cx| f.tick(cx, 0.01));
    drive(&mut f, |f, cx| f.tick(cx, BLINK_S));
    assert!(!f.caret_visible());
    let area = f.changed_area().expect("only the caret");
    assert!(area.w() <= 3.0 && area.h() <= 18.0, "{area:?}");
    assert!(area.l <= tr.l && area.r >= tr.l + CARET_W);
    assert!(f.paint_bounds().union(&area) == f.paint_bounds());
    // The focus going is a full repaint (the frame changes colour).
    f.base.focused = false;
    assert_eq!(f.changed_area(), None);
    f.base.focused = true;
    assert_eq!(f.changed_area(), None);
    assert!(f.changed_area().is_some());
    // So is any edit, and any change from the host.
    drive(&mut f, |f, cx| f.ime_preedit(cx, "", Some((0, 0))));
    assert!(f.changed_area().is_some());
    f.set_placeholder("Search what you played");
    assert_eq!(f.changed_area(), None);
    assert!(!f.set_placeholder("Search what you played"));
    assert!(f.changed_area().is_some());
    f.select_all();
    assert_eq!(f.changed_area(), None);
}

#[test]
fn the_text_starts_after_the_icon() {
    let r = Rect::xywh(8.0, 221.0, 322.0, 22.0);
    let search = TextField::search(r, "Search");
    // Where `widgets::SearchBox` puts its text and its EDIT's right edge.
    assert_eq!(search.text_rect(), Rect::new(34.0, 222.0, 323.0, 242.0));
    assert_eq!(search.placeholder(), "Search");
    let plain = TextField::new(r);
    assert_eq!(plain.text_rect(), Rect::new(14.0, 222.0, 324.0, 242.0));
    let mut f = TextField::search(r, "");
    f.set_icon(None);
    assert_eq!(f.text_rect(), plain.text_rect());
    // No text: the IME's area is the caret at the start of the text.
    let a = plain.ime_cursor_area();
    assert_eq!((a.l, a.r), (14.0, 15.0));
    assert!(a.t >= 222.0 && a.b <= 242.0 && a.h() >= 12.0);
}

// ---------------------------------------------------------------------------
// With the real text backend: mouse, scrolling, painting. Off Windows
// only: there the field is not used, and DirectWrite under Wine wants
// every test that measures on one thread (see `widgets_tests.rs`).
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
mod drawn {
    use super::*;
    use crate::paint::{Canvas, Surface};
    use crate::theme::{Rgba, Theme};

    const OUT_ENV: &str = "WP_TEXTFIELD_OUT";

    fn width(f: &TextField, s: &str) -> f32 {
        gfx::measure(s, &f.style).0
    }

    fn measures(f: &TextField) -> usize {
        f.geo.borrow().measures
    }

    fn click(f: &mut TextField, x: f32) -> Did<()> {
        f.base.pressed = true;
        let d = drive(f, |f, cx| f.mouse_down(cx, x, 15.0));
        f.base.pressed = false;
        drive(f, |f, cx| f.mouse_up(cx, x, 15.0, true));
        d
    }

    #[test]
    fn clicks_place_the_caret() {
        let mut f = field();
        f.set_text("hello 周杰伦 world");
        let x0 = f.text_rect().l;
        let text = f.text().to_string();
        for i in boundaries(&text) {
            let x = x0 + width(&f, &text[..i]);
            click(&mut f, x);
            assert_eq!((f.state().caret(), f.state().anchor()), (i, i));
            // A little to either side still lands on it.
            // (Less than half of an "l" in any font.)
            click(&mut f, x + 1.0);
            assert_eq!(f.state().caret(), i);
            click(&mut f, x - 1.0);
            assert_eq!(f.state().caret(), i);
        }
        // Left of the text (on the icon), and right of it.
        let r = f.base.rect;
        click(&mut f, r.l + 2.0);
        assert_eq!(f.state().caret(), 0);
        click(&mut f, r.r - 1.0);
        assert_eq!(f.state().caret(), text.len());
        // A click repaints when it moves the caret.
        assert!(click(&mut f, x0).repaint);
    }

    #[test]
    fn dragging_selects_and_multi_clicks_select_words_and_all() {
        let mut f = field();
        f.set_text("hello 周杰伦 world");
        let x0 = f.text_rect().l;
        let at = |f: &TextField, i: usize| x0 + width(f, &f.text()[..i]);
        // Drag from "h|ello" to "wor|ld", then back past the start.
        f.base.pressed = true;
        let (a, b) = (at(&f, 1), at(&f, 19));
        drive(&mut f, |f, cx| f.mouse_down(cx, a, 15.0));
        let d = drive(&mut f, |f, cx| f.mouse_move(cx, b, 15.0));
        assert!(d.repaint && d.events.is_empty());
        assert_eq!((f.state().anchor(), f.state().caret()), (1, 19));
        // The same position again: nothing to repaint.
        assert!(!drive(&mut f, |f, cx| f.mouse_move(cx, b, 15.0)).repaint);
        drive(&mut f, |f, cx| f.mouse_move(cx, -500.0, 15.0));
        assert_eq!((f.state().anchor(), f.state().caret()), (1, 0));
        f.base.pressed = false;
        drive(&mut f, |f, cx| f.mouse_up(cx, 0.0, 15.0, false));
        // Moving without the button held does nothing.
        drive(&mut f, |f, cx| f.mouse_move(cx, b, 15.0));
        assert_eq!((f.state().anchor(), f.state().caret()), (1, 0));
        // Double click: the word; it stays while the button is held.
        let mid = at(&f, 9) + 2.0;
        f.base.pressed = true;
        drive(&mut f, |f, cx| f.double_click(cx, mid, 15.0));
        assert_eq!(f.state().selected_text(), "周杰伦");
        drive(&mut f, |f, cx| f.mouse_move(cx, mid + 3.0, 15.0));
        assert_eq!(f.state().selected_text(), "周杰伦");
        f.base.pressed = false;
        drive(&mut f, |f, cx| f.mouse_up(cx, mid, 15.0, true));
        // A third click at once: everything.
        click(&mut f, mid + 1.0);
        assert_eq!(f.state().selection(), (0, f.text().len()));
        // The next one is an ordinary click again.
        click(&mut f, mid);
        assert_eq!(f.state().caret(), f.state().anchor());
        // A double click, then a click elsewhere: no triple.
        drive(&mut f, |f, cx| f.double_click(cx, mid, 15.0));
        let x = at(&f, 2);
        click(&mut f, x);
        assert_eq!((f.state().anchor(), f.state().caret()), (2, 2));
        // A lost capture ends a drag.
        f.base.pressed = true;
        drive(&mut f, |f, cx| f.mouse_down(cx, a, 15.0));
        drive(&mut f, |f, cx| f.capture_lost(cx));
        drive(&mut f, |f, cx| f.mouse_move(cx, b, 15.0));
        assert_eq!((f.state().anchor(), f.state().caret()), (1, 1));
    }

    #[test]
    fn a_long_text_scrolls_with_the_caret() {
        let mut f = field();
        let long = "Search all songs by title, artist or album — 按标题、歌手或专辑搜索";
        type_text(&mut f, long);
        let tr = f.text_rect(); // (with text: it ends at the ×)
        assert!(width(&f, long) > tr.w() * 2.0);
        // Caret at the end: at the right edge of the text area.
        let a = f.ime_cursor_area();
        assert!(
            a.r <= tr.r + CARET_W && a.l >= tr.r - 2.0,
            "{a:?} in {tr:?}"
        );
        let end_scroll = f.scroll.get();
        assert_eq!(end_scroll, (width(&f, long) + CARET_W - tr.w()).ceil());
        // Moving inside the view does not scroll.
        press(&mut f, key(VK_LEFT));
        press(&mut f, key(VK_LEFT));
        let a = f.ime_cursor_area();
        assert_eq!(f.scroll.get(), end_scroll);
        assert!(a.l < tr.r - 10.0);
        // A click lands on what is shown, scrolled.
        click(&mut f, tr.l + 1.0);
        let c = f.state().caret();
        assert!(c > 20 && c < long.len());
        assert!((width(&f, &long[..c]) - end_scroll).abs() < 12.0);
        // Home: back to the start, placeholder position.
        press(&mut f, key(VK_HOME));
        let a = f.ime_cursor_area();
        assert_eq!((f.scroll.get(), a.l), (0.0, tr.l));
        // Walking right keeps the caret inside all the way.
        for _ in 0..long.chars().count() {
            press(&mut f, key(VK_RIGHT));
            let a = f.ime_cursor_area();
            assert!(a.l >= tr.l && a.r <= tr.r + CARET_W, "{a:?}");
        }
        assert_eq!(f.scroll.get(), end_scroll);
        // Deleting at the end pulls the text back in.
        press(&mut f, ctrl(VK_BACK));
        assert!(f.ime_cursor_area().l >= tr.r - 2.0);
        assert!(f.scroll.get() < end_scroll);
        // The host sets a text: shown from its start, even a long one.
        f.base.focused = false;
        f.set_text(long);
        f.ime_cursor_area();
        assert_eq!(f.scroll.get(), 0.0);
        // During a composition the IME's area is the composition.
        let mut f = field();
        type_text(&mut f, "ab");
        drive(&mut f, |f, cx| f.ime_preedit(cx, "nihao", Some((5, 5))));
        let a = f.ime_cursor_area();
        assert_eq!(a.l, (tr.l + width(&f, "ab")).round());
        assert_eq!(a.r, (tr.l + width(&f, "abnihao")).round() + CARET_W);
    }

    // -- Painting -----------------------------------------------------------

    const W: u32 = 340;
    const H: u32 = 30;

    fn toolbar(p: &mut Painter) {
        skin::toolbar(p, Rect::new(0.0, 0.0, W as f32, H as f32));
    }

    fn render_clipped(
        f: &TextField,
        theme: Theme,
        scale: f32,
        into: Option<Surface>,
        clip: Rect,
    ) -> Surface {
        let fresh = into.is_none();
        let mut s = into.unwrap_or_else(|| {
            Surface::new((W as f32 * scale) as u32, (H as f32 * scale) as u32, scale)
        });
        let mut c = Canvas::default();
        c.begin_frame();
        let all = Rect::new(0.0, 0.0, W as f32, H as f32);
        {
            let mut p = Painter::new(&mut s, &mut c, theme, if fresh { all } else { clip });
            toolbar(&mut p);
            f.paint(&mut p);
        }
        s
    }

    fn render(f: &TextField, theme: Theme) -> Surface {
        render_clipped(f, theme, 1.0, None, Rect::ZERO)
    }

    fn px(s: &Surface, x: f32, y: f32) -> [u8; 4] {
        let o = ((y as u32 * s.width() + x as u32) * 4) as usize;
        s.data()[o..o + 4].try_into().unwrap()
    }

    fn bgra(c: Rgba) -> [u8; 4] {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        [q(c.b), q(c.g), q(c.r), 255]
    }

    fn near(a: [u8; 4], b: [u8; 4], tol: i32) -> bool {
        a.iter()
            .zip(&b)
            .all(|(x, y)| (*x as i32 - *y as i32).abs() <= tol)
    }

    /// The columns (DIP x) whose pixels differ between two frames within
    /// rows `y0..y1`.
    fn changed_columns(a: &Surface, b: &Surface, y0: u32, y1: u32) -> Vec<u32> {
        (0..a.width())
            .filter(|&x| (y0..y1).any(|y| px(a, x as f32, y as f32) != px(b, x as f32, y as f32)))
            .collect()
    }

    fn crc32(data: &[u8], mut crc: u32) -> u32 {
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        crc
    }

    /// An RGB PNG (stored, not compressed) of BGRA pixels.
    fn png(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend((data.len() as u32).to_be_bytes());
            out.extend(kind);
            out.extend(data);
            let crc = crc32(data, crc32(kind, 0xFFFF_FFFF)) ^ 0xFFFF_FFFF;
            out.extend(crc.to_be_bytes());
        }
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

    /// Writes a frame to `$WP_TEXTFIELD_OUT/<name>.png` when that is set
    /// (to look at; the tests check pixels themselves).
    fn save(name: &str, s: &Surface) {
        let Some(dir) = std::env::var_os(OUT_ENV) else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("the output directory");
        let path = dir.join(format!("{name}.png"));
        std::fs::write(&path, png(s.width(), s.height(), s.data())).expect("write the PNG");
    }

    fn search_field() -> TextField {
        // The Songs tab's search box: x 8..330, 22 tall, in the 28 toolbar.
        TextField::search(
            Rect::xywh(8.0, 4.0, 322.0, 22.0),
            "Search all songs by title, artist or album",
        )
    }

    const LONG: &str = "纸飞机与灯塔 lanterns over the harbour, the long way home (live 2010)";

    /// The states the design and the brief name, by file name.
    fn scenes() -> Vec<(&'static str, TextField)> {
        let mut v = Vec::new();
        let f = search_field();
        v.push(("1-empty", f));
        let mut f = search_field();
        f.base.focused = true;
        v.push(("2-empty-focused", f));
        let mut f = search_field();
        f.set_text("周杰伦 lanterns");
        v.push(("3-text", f));
        let mut f = search_field();
        f.base.focused = true;
        f.set_text("周杰伦 lanterns");
        v.push(("4-caret-at-end", f));
        let mut f = search_field();
        f.base.focused = true;
        f.set_text("周杰伦 lanterns over");
        f.set_selection(3, 14);
        v.push(("5-selection", f));
        let mut f = search_field();
        f.base.focused = true;
        f.set_text(LONG);
        v.push(("6-overflow-scrolled", f));
        let mut f = search_field();
        f.base.focused = true;
        f.set_text("周杰伦 ");
        f.state.set_preedit("qing tian", Some((9, 9)));
        f.changed();
        v.push(("7-preedit", f));
        let mut f = search_field();
        f.base.focused = true;
        f.set_text("周杰伦 ");
        f.state.set_preedit("晴天 de", Some((0, 6)));
        f.changed();
        v.push(("8-preedit-segment", f));
        let mut f = search_field();
        f.base.enabled = false;
        v.push(("9-disabled", f));
        let mut f = TextField::new(Rect::xywh(8.0, 4.0, 218.0, 22.0));
        f.base.focused = true;
        f.set_text("New playlist");
        f.select_all();
        v.push(("10-prompt-selected", f));
        v
    }

    #[test]
    fn scenes_in_both_themes() {
        for (theme, tname) in [(Theme::LIGHT, "light"), (Theme::DARK, "dark")] {
            let scenes = scenes();
            // One sheet per theme, at 200 %, to look at.
            let rows = scenes.len() as u32;
            let mut sheet = Surface::new(W * 2, H * 2 * rows, 2.0);
            for (row, (name, f)) in scenes.iter().enumerate() {
                let s = render(f, theme);
                save(&format!("{name}-{tname}"), &s);
                let big = render_clipped(f, theme, 2.0, None, Rect::ZERO);
                let stride = (W * 2 * 4) as usize;
                let o = row * (H * 2) as usize * stride;
                sheet.data_mut()[o..o + big.data().len()].copy_from_slice(big.data());
            }
            save(&format!("sheet-{tname}"), &sheet);

            let get = |name: &str| &scenes.iter().find(|(n, _)| *n == name).expect(name).1;
            let ink = bgra(theme.c(C::Text));
            let empty = render(get("1-empty"), theme);
            let tr = get("1-empty").text_rect();
            let (top, bottom) = (tr.t as u32, tr.b as u32);

            // 1. Empty, unfocused: the placeholder in its colour, the
            // field border, no caret.
            let ph = bgra(theme.c(C::Placeholder));
            let has = |s: &Surface, c: [u8; 4], x0: f32, x1: f32| {
                (x0 as u32..x1 as u32)
                    .any(|x| (top..bottom).any(|y| near(px(s, x as f32, y as f32), c, 40)))
            };
            assert!(has(&empty, ph, tr.l, tr.l + 60.0), "{tname}: placeholder");
            assert!(near(
                px(&empty, 100.0, 4.0),
                bgra(theme.c(C::FieldBorder)),
                2
            ));
            // The magnifier, left of the text.
            let icon = bgra(theme.c(C::Text2));
            assert!(has(&empty, icon, 15.0, 29.0), "{tname}: icon");

            // 2. Focused: the focus border, the placeholder still there,
            // and a caret at the start of the text: one column, 14 tall.
            let focused = render(get("2-empty-focused"), theme);
            assert!(near(
                px(&focused, 100.0, 4.0),
                bgra(theme.c(C::BtnHoverBorder)),
                2
            ));
            let mut cols = changed_columns(&empty, &focused, top + 2, bottom - 2);
            // (The border's sides changed colour too.)
            cols.retain(|&x| x > 9 && x < 328);
            assert_eq!(cols, [tr.l as u32], "{tname}: caret column");
            let caret: Vec<u32> = (top..bottom)
                .filter(|&y| near(px(&focused, tr.l, y as f32), ink, 2))
                .collect();
            assert_eq!(caret.len(), 14, "{tname}: {caret:?}");
            assert_eq!(caret[0] + caret[13], top + bottom - 1, "{tname}: centred");

            // 3. Text: in the text colour, and no placeholder under it.
            let f = get("3-text");
            let text = render(f, theme);
            let w = width(f, f.text());
            assert!(has(&text, ink, tr.l, tr.l + w), "{tname}: text");
            let after = changed_columns(&empty, &text, top, bottom);
            let last = *after.last().expect("the text differs from the placeholder");
            // The placeholder is longer than the text: it is gone beyond.
            assert!(last as f32 > tr.l + w + 20.0, "{tname}");
            let plain = TextField::search(get("1-empty").base.rect, "");
            let bare = render(&plain, theme);
            let mut cols = changed_columns(&bare, &text, top, bottom);
            // The ×, at the end of the field, comes with the text.
            let cross = clear_box(f.base.rect);
            let n = cols.len();
            cols.retain(|&x| (x as f32) < cross.l);
            assert!(cols.len() < n, "{tname}: no ×");
            assert!(*cols.first().unwrap() as f32 >= tr.l - 1.0, "{tname}");
            assert!(*cols.last().unwrap() as f32 <= tr.l + w + 1.0, "{tname}");

            // 4. Caret at the end of the text.
            let f = get("4-caret-at-end");
            let end = render(f, theme);
            let cx = (tr.l + w).round();
            assert!(near(px(&end, cx, tr.cy()), ink, 2), "{tname}: caret at end");
            assert_eq!(f.ime_cursor_area().l, cx);

            // 5. Selection: the selection bar between the two offsets,
            // the selected text in the selection's text colour, the caret
            // hidden.
            let f = get("5-selection");
            let sel = render(f, theme);
            let (x0, x1) = (
                (tr.l + width(f, &f.text()[..3])).round(),
                (tr.l + width(f, &f.text()[..14])).round(),
            );
            let bar = |y: f32| bgra(theme.g(G::RowSel).at((y + 0.5 - (tr.cy() - 8.0)) / 16.0));
            for x in [x0, x0 + 1.0, x1 - 1.0] {
                // The top row of the bar is above every glyph.
                let y = tr.cy() - 8.0;
                assert!(near(px(&sel, x, y), bar(y), 6), "{tname}: bar at {x}");
            }
            let unsel = {
                let mut g = search_field();
                g.set_text(f.text());
                render(&g, theme)
            };
            for x in [x0 - 1.0, x1] {
                let y = tr.cy() - 8.0;
                assert_eq!(px(&sel, x, y), px(&unsel, x, y), "{tname}: outside at {x}");
            }
            let on_sel = bgra(theme.c(C::RowSelText));
            assert!(has(&sel, on_sel, x0, x1), "{tname}: selected text");
            assert!(!f.caret_visible());

            // 6. Overflow: scrolled so the caret is at the right edge;
            // nothing is drawn outside the text area.
            let f = get("6-overflow-scrolled");
            let over = render(f, theme);
            let tr = f.text_rect();
            assert!(f.scroll.get() > 50.0);
            let a = f.ime_cursor_area();
            assert!(a.l >= tr.r - 2.0 && a.l <= tr.r, "{tname}: {a:?}");
            assert!(
                near(px(&over, a.l, tr.cy()), ink, 2),
                "{tname}: caret at the edge"
            );
            let focused_bare = {
                let mut g = TextField::search(f.base.rect, "");
                g.base.focused = true;
                // Its caret is at the start: compare right of it.
                render(&g, theme)
            };
            let cols = changed_columns(&focused_bare, &over, 0, H);
            let cols: Vec<u32> = cols
                .into_iter()
                .filter(|&x| x != tr.l as u32 && (x as f32) < cross.l)
                .collect();
            assert!(*cols.first().unwrap() as f32 >= tr.l, "{tname}: {cols:?}");
            assert!(*cols.last().unwrap() as f32 <= tr.r, "{tname}: {cols:?}");
            // The text is cut at the left edge, not trimmed with "…":
            // there is ink in the first columns.
            assert!(
                has(&over, ink, tr.l, tr.l + 6.0),
                "{tname}: cut at the left"
            );

            // 7. Preedit: underlined from the caret to its end, the
            // caret at the IME's cursor.
            let f = get("7-preedit");
            let pre = render(f, theme);
            let (p0, p1) = (
                (tr.l + width(f, "周杰伦 ")).round(),
                (tr.l + width(f, "周杰伦 qing tian")).round(),
            );
            let uy = tr.cy() + 7.0;
            for x in [p0, (p0 + p1) / 2.0, p1 - 1.0] {
                assert!(near(px(&pre, x, uy), ink, 2), "{tname}: underline at {x}");
            }
            assert_eq!(px(&pre, p0 - 2.0, uy), px(&bare, p0 - 2.0, uy));
            assert_eq!(px(&pre, p1 + 2.0, uy), px(&bare, p1 + 2.0, uy));
            assert!(
                near(px(&pre, p1, tr.cy()), ink, 2),
                "{tname}: preedit caret"
            );
            assert_eq!(f.text(), "周杰伦 ");

            // 8. The segment being converted: a thicker line, no caret.
            let f = get("8-preedit-segment");
            let seg = render(f, theme);
            let s1 = (tr.l + width(f, "周杰伦 晴天")).round();
            assert!(near(px(&seg, p0 + 3.0, uy - 1.0), ink, 2), "{tname}: thick");
            assert!(
                !near(px(&seg, s1 + 8.0, uy - 1.0), ink, 60),
                "{tname}: thin after"
            );
            assert!(near(px(&seg, s1 + 8.0, uy), ink, 2), "{tname}");
            assert!(!f.caret_visible());

            // 9. Disabled: the placeholder in the disabled colour.
            let dis = render(get("9-disabled"), theme);
            assert_ne!(dis.data(), empty.data(), "{tname}: disabled differs");

            // 10. The prompt: no icon, everything selected.
            let f = get("10-prompt-selected");
            let prompt = render(f, theme);
            let ptr = f.text_rect();
            let y = ptr.cy() - 8.0;
            assert!(
                near(px(&prompt, ptr.l + 1.0, y), bar(y), 6),
                "{tname}: prompt bar"
            );
            assert_eq!(ptr.l, f.base.rect.l + 6.0);
        }
    }

    #[test]
    fn painting_again_measures_nothing_and_a_blink_repaint_is_exact() {
        let mut f = search_field();
        f.base.focused = true;
        f.set_text(LONG);
        let first = render(&f, Theme::LIGHT);
        let n = measures(&f);
        assert_eq!(n, boundaries(LONG).len() - 1);
        for _ in 0..3 {
            let again = render(&f, Theme::DARK);
            assert_ne!(again.data(), first.data());
            f.ime_cursor_area();
            f.changed_area();
        }
        assert_eq!(measures(&f), n, "steady state: no measuring");
        // Typing at the end measures the last cluster and the new one.
        type_text(&mut f, "!");
        render(&f, Theme::LIGHT);
        assert_eq!(measures(&f), n + 2);
        // A caret move measures nothing.
        press(&mut f, key(VK_HOME));
        press(&mut f, key(VK_END));
        let shown = render(&f, Theme::LIGHT);
        assert_eq!(measures(&f), n + 2);
        assert_eq!(f.changed_area(), None);

        // The caret blinks off: repainting only the reported area over
        // the old frame gives the frame a full paint gives, at 100 % and
        // at a fractional scale.
        drive(&mut f, |f, cx| f.tick(cx, 0.01));
        let d = drive(&mut f, |f, cx| f.tick(cx, BLINK_S));
        assert!(d.repaint && !f.caret_visible());
        let area = f.changed_area().expect("the caret's area");
        let full = render(&f, Theme::LIGHT);
        assert_ne!(full.data(), shown.data());
        let part = render_clipped(&f, Theme::LIGHT, 1.0, Some(shown), area);
        assert!(part.data() == full.data(), "partial repaint differs");
        for scale in [1.25, 1.5, 2.0] {
            let off = render_clipped(&f, Theme::LIGHT, scale, None, Rect::ZERO);
            f.caret_on = true;
            let on = render_clipped(&f, Theme::LIGHT, scale, None, Rect::ZERO);
            assert_ne!(on.data(), off.data(), "{scale}");
            f.caret_on = false;
            let part = render_clipped(&f, Theme::LIGHT, scale, Some(on), area);
            assert!(part.data() == off.data(), "partial repaint at {scale}");
        }
    }

    #[test]
    fn the_caret_and_the_selection_sit_on_the_glyphs() {
        // Where the layout draws a glyph and where the prefix width puts
        // the boundary before it must agree: the ink of "l" in "…l" starts
        // at or just after the caret stop, never before it.
        let mut f = TextField::new(Rect::xywh(0.0, 4.0, 330.0, 22.0));
        let text = "WAVE Tolkien fi llll 周杰伦 lanterns";
        f.set_text(text);
        let bare = render(&TextField::new(f.base.rect), Theme::LIGHT);
        let tr = f.text_rect();
        for (i, c) in text.char_indices().filter(|(_, c)| *c != ' ') {
            // The text up to and including this character, alone.
            let mut g = TextField::new(f.base.rect);
            let end = i + c.len_utf8();
            g.set_text(&text[..end]);
            let s = render(&g, Theme::LIGHT);
            let cols = changed_columns(&bare, &s, tr.t as u32, tr.b as u32);
            let right = *cols.last().unwrap() as f32 + 1.0;
            let stop = tr.l + width(&f, &text[..end]);
            // Its ink ends within a pixel or so of its right stop …
            assert!(
                right <= stop + 1.5,
                "{c:?} at {i}: ink to {right}, stop {stop}"
            );
            assert!(right >= stop - width(&f, &text[i..end]), "{c:?} at {i}");
            // … and drawing the whole text puts the same ink there (the
            // prefix is shaped as the full text is).
            let whole = render(&f, Theme::LIGHT);
            let x = (right - 1.0).max(tr.l);
            let col = |s: &Surface| -> Vec<[u8; 4]> {
                (tr.t as u32..tr.b as u32)
                    .map(|y| px(s, x - 1.0, y as f32))
                    .collect()
            };
            if c != 'f' && c != 'W' && c != 'A' && c != 'V' && c != 'T' {
                assert_eq!(col(&whole), col(&s), "{c:?} at {i}");
            }
        }
    }
}

#[test]
fn the_cross_of_a_search_field_empties_it() {
    let r = Rect::xywh(8.0, 4.0, 322.0, 22.0);
    let press = |f: &mut TextField, x: f32| {
        let mut events = Vec::new();
        let mut cx = Cx::for_test(&mut events);
        f.mouse_down(&mut cx, x, 15.0);
        f.mouse_up(&mut cx, x, 15.0, true);
        events.into_iter().map(|e| e.kind).collect::<Vec<_>>()
    };
    let at = clear_box(r).cx();
    let changed = [FieldEvent::Changed.kind()];
    let mut f = TextField::search(r, "Search");
    assert!(press(&mut f, at).is_empty(), "nothing to empty");
    f.set_text("lanterns");
    assert!(f.text_rect().r <= clear_box(r).l);
    assert!(press(&mut f, 60.0).is_empty());
    assert_eq!(f.text(), "lanterns");
    assert_eq!(press(&mut f, at), changed);
    assert_eq!(f.text(), "");
    // The name prompt has none.
    let mut f = TextField::new(r);
    f.set_text("Mix");
    press(&mut f, at);
    assert_eq!(f.text(), "Mix");
}
