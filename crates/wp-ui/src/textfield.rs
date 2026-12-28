//! An own-drawn single-line text field: the search box and the name
//! prompt where there is no native EDIT control to place over the skinned
//! frame (everywhere but Windows, which keeps the EDIT of `edit.rs` and its IME).
//!
//! Three layers, the first two pure (no drawing, no fonts):
//!
//! * [`EditState`]: the text, the caret, the selection anchor and the IME
//!   preedit, with every editing operation. Indices are byte offsets that
//!   always lie on grapheme cluster boundaries (see [`next_boundary`]).
//! * [`Stops`]: where each cluster boundary lies horizontally, from a
//!   measure function; caret and selection geometry, hit-testing, and
//!   [`scroll_into_view`].
//! * [`TextField`]: the widget. It draws the field frame, an optional
//!   leading icon, the placeholder, the text, the selection, the preedit
//!   and a blinking caret, and turns keys and mouse into edits.
//!
//! The widget reports [`FieldEvent`]s as [`EventKind::Custom`] codes; the
//! host reads the text with [`TextField::text`]. Text does not arrive
//! through [`Widget::key`]: the window backend forwards typed characters to
//! [`TextField::text_input`] and its IME events to
//! [`TextField::ime_preedit`] / [`TextField::ime_commit`].
//!
//! Text is laid out left to right in logical order: right-to-left scripts
//! are drawn by the text backend but the caret and selection assume
//! visual order = logical order.

use std::any::Any;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::geom::Rect;
use crate::gfx;
use crate::icons::{self, Icon};
use crate::keys::{
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use crate::paint::Painter;
use crate::skin;
use crate::text_style::TextStyle;
use crate::theme::{Font, C, G};
use crate::widget::{Cx, EventKind, Key, Widget, WidgetBase};
use crate::widgets::{clear_box, draw_clear};

/// Insert (no constant in [`crate::keys`]).
const VK_INSERT: u16 = 0x2D;

// ---------------------------------------------------------------------------
// Grapheme clusters and words
// ---------------------------------------------------------------------------

/// Scalars that attach to the one before them (sorted, inclusive): the
/// combining marks of the scripts the UI is likely to meet, variation
/// selectors, the zero-width joiners, emoji modifiers and tags, and the
/// conjoining Hangul vowels and finals. An approximation of the Unicode
/// `Extend` + `SpacingMark` properties, not the full tables.
const EXTEND: &[(u32, u32)] = &[
    (0x0300, 0x036F), // combining diacritical marks
    (0x0483, 0x0489), // Cyrillic
    (0x0591, 0x05BD), // Hebrew points
    (0x05BF, 0x05BF),
    (0x05C1, 0x05C2),
    (0x05C4, 0x05C5),
    (0x05C7, 0x05C7),
    (0x0610, 0x061A), // Arabic
    (0x064B, 0x065F),
    (0x0670, 0x0670),
    (0x06D6, 0x06DC),
    (0x06DF, 0x06E4),
    (0x06E7, 0x06E8),
    (0x06EA, 0x06ED),
    (0x0711, 0x0711), // Syriac
    (0x0730, 0x074A),
    (0x07A6, 0x07B0), // Thaana
    (0x07EB, 0x07F3), // NKo
    (0x0816, 0x0819), // Samaritan
    (0x081B, 0x0823),
    (0x0825, 0x0827),
    (0x0829, 0x082D),
    (0x0859, 0x085B),
    (0x08D3, 0x08E1), // Arabic extended
    (0x08E3, 0x0903), // … and Devanagari signs
    (0x093A, 0x093C),
    (0x093E, 0x094F),
    (0x0951, 0x0957),
    (0x0962, 0x0963),
    (0x0981, 0x0983), // Bengali
    (0x09BC, 0x09BC),
    (0x09BE, 0x09CD),
    (0x09D7, 0x09D7),
    (0x09E2, 0x09E3),
    (0x09FE, 0x09FE),
    (0x0A01, 0x0A03), // Gurmukhi
    (0x0A3C, 0x0A51),
    (0x0A70, 0x0A71),
    (0x0A75, 0x0A75),
    (0x0A81, 0x0A83), // Gujarati
    (0x0ABC, 0x0ABC),
    (0x0ABE, 0x0ACD),
    (0x0AE2, 0x0AE3),
    (0x0B01, 0x0B03), // Oriya
    (0x0B3C, 0x0B3C),
    (0x0B3E, 0x0B57),
    (0x0B62, 0x0B63),
    (0x0B82, 0x0B82), // Tamil
    (0x0BBE, 0x0BCD),
    (0x0BD7, 0x0BD7),
    (0x0C00, 0x0C04), // Telugu
    (0x0C3C, 0x0C3C),
    (0x0C3E, 0x0C56),
    (0x0C62, 0x0C63),
    (0x0C81, 0x0C83), // Kannada
    (0x0CBC, 0x0CBC),
    (0x0CBE, 0x0CD6),
    (0x0CE2, 0x0CE3),
    (0x0D00, 0x0D03), // Malayalam
    (0x0D3B, 0x0D3C),
    (0x0D3E, 0x0D4D),
    (0x0D57, 0x0D57),
    (0x0D62, 0x0D63),
    (0x0D81, 0x0D83), // Sinhala
    (0x0DCA, 0x0DDF),
    (0x0DF2, 0x0DF3),
    (0x0E31, 0x0E31), // Thai
    (0x0E33, 0x0E3A),
    (0x0E47, 0x0E4E),
    (0x0EB1, 0x0EB1), // Lao
    (0x0EB3, 0x0EBC),
    (0x0EC8, 0x0ECE),
    (0x0F18, 0x0F19), // Tibetan
    (0x0F35, 0x0F35),
    (0x0F37, 0x0F37),
    (0x0F39, 0x0F39),
    (0x0F3E, 0x0F3F),
    (0x0F71, 0x0F84),
    (0x0F86, 0x0F87),
    (0x0F8D, 0x0FBC),
    (0x0FC6, 0x0FC6),
    (0x102B, 0x103E), // Myanmar
    (0x1056, 0x1059),
    (0x105E, 0x1060),
    (0x1062, 0x1064),
    (0x1067, 0x106D),
    (0x1071, 0x1074),
    (0x1082, 0x108D),
    (0x108F, 0x108F),
    (0x109A, 0x109D),
    (0x1160, 0x11FF), // Hangul conjoining vowels and finals
    (0x135D, 0x135F), // Ethiopic
    (0x17B4, 0x17D3), // Khmer
    (0x17DD, 0x17DD),
    (0x180B, 0x180D), // Mongolian variation selectors
    (0x180F, 0x180F),
    (0x18A9, 0x18A9),
    (0x1AB0, 0x1AFF), // combining diacritical marks extended
    (0x1DC0, 0x1DFF), // combining diacritical marks supplement
    (0x200C, 0x200D), // ZWNJ, ZWJ
    (0x20D0, 0x20F0), // combining marks for symbols (keycap)
    (0x302A, 0x302F), // ideographic tone marks
    (0x3099, 0x309A), // kana voiced marks
    (0xA66F, 0xA672),
    (0xA674, 0xA67D),
    (0xA69E, 0xA69F),
    (0xA6F0, 0xA6F1),
    (0xA8E0, 0xA8F1), // Devanagari extended
    (0xD7B0, 0xD7FF), // Hangul jamo extended-B
    (0xFB1E, 0xFB1E),
    (0xFE00, 0xFE0F),   // variation selectors
    (0xFE20, 0xFE2F),   // combining half marks
    (0xFF9E, 0xFF9F),   // half-width kana voiced marks
    (0x1F3FB, 0x1F3FF), // emoji skin tones
    (0xE0020, 0xE007F), // tags (flag sequences)
    (0xE0100, 0xE01EF), // variation selectors supplement
];

/// Zero-width joiner.
const ZWJ: char = '\u{200D}';

fn in_ranges(table: &[(u32, u32)], u: u32) -> bool {
    use std::cmp::Ordering::{Equal, Greater, Less};
    table
        .binary_search_by(|&(lo, hi)| {
            if u < lo {
                Greater
            } else if u > hi {
                Less
            } else {
                Equal
            }
        })
        .is_ok()
}

/// True for a scalar that belongs to the cluster of the one before it.
fn is_extend(c: char) -> bool {
    let u = c as u32;
    u >= 0x0300 && in_ranges(EXTEND, u)
}

/// Roughly `Extended_Pictographic`: what a ZWJ can glue to (emoji
/// sequences such as a family or a flag with a rainbow).
fn is_pictographic(c: char) -> bool {
    let u = c as u32;
    matches!(u, 0x2190..=0x2BFF | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0x1F000..=0x1FAFF)
}

/// A regional indicator: two of them make a flag.
fn is_regional(c: char) -> bool {
    matches!(c as u32, 0x1F1E6..=0x1F1FF)
}

/// A mark that Backspace removes on its own, leaving its base (accents,
/// vowel signs), as opposed to the parts of an emoji sequence or of a
/// Hangul syllable, which go together.
fn is_lone_mark(c: char) -> bool {
    let u = c as u32;
    is_extend(c)
        && !matches!(u,
            0x1160..=0x11FF
                | 0x200C..=0x200D
                | 0x20D0..=0x20F0
                | 0xD7B0..=0xD7FF
                | 0xFE00..=0xFE0F
                | 0x1F3FB..=0x1F3FF
                | 0xE0020..=0xE007F
                | 0xE0100..=0xE01EF)
}

/// The end of the grapheme cluster that starts at byte `i` of `s` (`i`
/// must be a cluster boundary, or at least a char boundary); `s.len()` at
/// the end.
///
/// A cluster is one scalar plus what attaches to it: combining marks,
/// variation selectors, emoji modifiers and tags, anything pictographic
/// after a zero-width joiner, the second of a pair of regional
/// indicators, and conjoining Hangul vowels and finals. This follows the
/// shape of UAX #29 extended clusters with reduced tables (see `EXTEND`).
pub fn next_boundary(s: &str, i: usize) -> usize {
    let mut it = s[i..].char_indices();
    let Some((_, first)) = it.next() else {
        return s.len();
    };
    let mut flag_open = is_regional(first);
    let mut prev = first;
    for (o, c) in it {
        let pair = flag_open && is_regional(c) && is_regional(prev);
        if !(pair || is_extend(c) || (prev == ZWJ && is_pictographic(c))) {
            return i + o;
        }
        if pair {
            flag_open = false;
        }
        prev = c;
    }
    s.len()
}

/// The start of the grapheme cluster that ends at or contains byte `i - 1`
/// of `s`: the last cluster boundary before `i` (0 at the start).
pub fn prev_boundary(s: &str, i: usize) -> usize {
    let i = i.min(s.len());
    if i == 0 {
        return 0;
    }
    // Back to a scalar that certainly starts a cluster…
    let mut j = i;
    loop {
        j -= 1;
        while !s.is_char_boundary(j) {
            j -= 1;
        }
        if j == 0 {
            break;
        }
        let c = s[j..].chars().next().unwrap_or(' ');
        let before = s[..j].chars().next_back().unwrap_or(' ');
        let attached = is_extend(c)
            || (is_regional(c) && is_regional(before))
            || (before == ZWJ && is_pictographic(c));
        if !attached {
            break;
        }
    }
    // … then forward to the last boundary before `i`.
    loop {
        let n = next_boundary(s, j);
        if n >= i {
            return j;
        }
        j = n;
    }
}

/// True if byte `i` of `s` is a grapheme cluster boundary.
pub fn is_boundary(s: &str, i: usize) -> bool {
    i == 0 || i == s.len() || (s.is_char_boundary(i) && next_boundary(s, prev_boundary(s, i)) == i)
}

/// `i` moved down to the nearest cluster boundary of `s`.
pub fn floor_boundary(s: &str, i: usize) -> usize {
    let i = i.min(s.len());
    if is_boundary(s, i) {
        i
    } else {
        prev_boundary(s, i)
    }
}

/// `i` moved down to the nearest char boundary of `s`.
fn floor_char(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// What a cluster counts as when moving or selecting by word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Space,
    /// Letters, digits, `_` (any script that writes words with spaces).
    Word,
    /// Han, kana, Hangul, bopomofo: a run of them is one word (there is
    /// no dictionary to split it), apart from Latin text next to it.
    Cjk,
    /// Punctuation, symbols, emoji.
    Punct,
}

const CJK_WORD: &[(u32, u32)] = &[
    (0x1100, 0x115F), // Hangul leading jamo
    (0x2E80, 0x2FDF), // radicals
    (0x3005, 0x3007), // 々 〆 〇
    (0x3040, 0x3096), // hiragana
    (0x309D, 0x309F),
    (0x30A1, 0x30FA), // katakana
    (0x30FC, 0x30FF),
    (0x3105, 0x312F), // bopomofo
    (0x3131, 0x318E), // Hangul compatibility jamo
    (0x31A0, 0x31BF),
    (0x31F0, 0x31FF),
    (0x3400, 0x4DBF), // CJK Ext-A
    (0x4E00, 0x9FFF), // CJK Unified
    (0xA960, 0xA97F),
    (0xAC00, 0xD7A3),   // Hangul syllables
    (0xF900, 0xFAFF),   // compatibility ideographs
    (0xFF66, 0xFF9D),   // half-width katakana
    (0x20000, 0x323AF), // CJK Ext-B..H
];

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if in_ranges(CJK_WORD, c as u32) {
        Class::Cjk
    } else if c.is_alphanumeric() || c == '_' || is_extend(c) {
        Class::Word
    } else {
        Class::Punct
    }
}

/// The class of the cluster starting at `i` (`None` at the end).
fn class_at(s: &str, i: usize) -> Option<Class> {
    s[i..].chars().next().map(class)
}

/// Where Ctrl+Left goes from `i`: the start of the word before it
/// (spaces before `i` are skipped first).
pub fn word_left(s: &str, i: usize) -> usize {
    let mut j = i.min(s.len());
    while j > 0 {
        let p = prev_boundary(s, j);
        if class_at(s, p) != Some(Class::Space) {
            break;
        }
        j = p;
    }
    if j == 0 {
        return 0;
    }
    let cl = class_at(s, prev_boundary(s, j));
    while j > 0 {
        let p = prev_boundary(s, j);
        if class_at(s, p) != cl {
            break;
        }
        j = p;
    }
    j
}

/// Where Ctrl+Right goes from `i`: the start of the next word (the rest
/// of the word at `i`, then the spaces after it).
pub fn word_right(s: &str, i: usize) -> usize {
    let mut j = i.min(s.len());
    if let Some(cl) = class_at(s, j).filter(|c| *c != Class::Space) {
        while class_at(s, j) == Some(cl) {
            j = next_boundary(s, j);
        }
    }
    while class_at(s, j) == Some(Class::Space) {
        j = next_boundary(s, j);
    }
    j
}

/// The word a double click at `i` selects: the run of one class around
/// the cluster at `i` (the one before it at the end of the text).
pub fn word_at(s: &str, i: usize) -> (usize, usize) {
    if s.is_empty() {
        return (0, 0);
    }
    let i = floor_boundary(s, i);
    let mut lo = if i >= s.len() { prev_boundary(s, i) } else { i };
    let cl = class_at(s, lo);
    let mut hi = lo;
    while hi < s.len() && class_at(s, hi) == cl {
        hi = next_boundary(s, hi);
    }
    while lo > 0 {
        let p = prev_boundary(s, lo);
        if class_at(s, p) != cl {
            break;
        }
        lo = p;
    }
    (lo, hi)
}

/// `s` as one line: line breaks and tabs become a space (CR LF one
/// space), other control characters are dropped.
fn single_line(s: &str) -> Cow<'_, str> {
    let odd = |c: char| c.is_control() || c == '\u{2028}' || c == '\u{2029}';
    if !s.chars().any(odd) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut prev_cr = false;
    for c in s.chars() {
        match c {
            '\n' if prev_cr => {}
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' | '\u{85}' | '\u{0B}' | '\u{0C}' => {
                out.push(' ')
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
        prev_cr = c == '\r';
    }
    Cow::Owned(out)
}

// ---------------------------------------------------------------------------
// Clipboard
// ---------------------------------------------------------------------------

/// The system clipboard, as much of it as a text field needs. The host
/// implements it (this crate has no clipboard access of its own).
pub trait Clipboard {
    /// The text on the clipboard, if it holds any.
    fn get_text(&mut self) -> Option<String>;
    /// Puts `text` on the clipboard.
    fn set_text(&mut self, text: &str);
}

/// A clipboard that lives in memory: for tests, and what a field uses
/// until the host gives it the real one (cut, copy and paste then work
/// inside that field only). Clones share one content.
#[derive(Clone, Debug, Default)]
pub struct MemClipboard(Rc<RefCell<Option<String>>>);

impl MemClipboard {
    /// What it holds.
    pub fn contents(&self) -> Option<String> {
        self.0.borrow().clone()
    }
}

impl Clipboard for MemClipboard {
    fn get_text(&mut self) -> Option<String> {
        self.0.borrow().clone()
    }

    fn set_text(&mut self, text: &str) {
        *self.0.borrow_mut() = Some(text.to_string());
    }
}

// ---------------------------------------------------------------------------
// The editing core
// ---------------------------------------------------------------------------

/// A line of text being edited: the text, the caret, the selection anchor
/// and the IME preedit. No drawing and no fonts.
///
/// `caret` and `anchor` are byte offsets on grapheme cluster boundaries;
/// the selection is the range between them (empty when equal). While a
/// preedit is shown it sits at the caret and the selection is empty; any
/// other edit or caret move ends it without committing.
///
/// Methods that can change the text return whether they did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditState {
    text: String,
    caret: usize,
    anchor: usize,
    preedit: String,
    preedit_cursor: Option<(usize, usize)>,
    max_chars: usize,
}

impl EditState {
    /// An empty line.
    pub fn new() -> EditState {
        EditState::default()
    }

    /// A line holding `text` (made single-line), caret at the end.
    pub fn with_text(text: &str) -> EditState {
        let mut s = EditState::new();
        s.set_text(text);
        s
    }

    /// The text (without the preedit).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The caret (byte offset).
    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The other end of the selection (= the caret when nothing is
    /// selected).
    pub fn anchor(&self) -> usize {
        self.anchor
    }

    /// The selected range, start ≤ end.
    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    /// Something is selected.
    pub fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }

    /// The selected text ("" when nothing is).
    pub fn selected_text(&self) -> &str {
        let (lo, hi) = self.selection();
        &self.text[lo..hi]
    }

    /// The longest text allowed, in Unicode scalars (0 = no limit).
    pub fn max_chars(&self) -> usize {
        self.max_chars
    }

    /// Limits the text to `n` Unicode scalars (0 = no limit); a longer
    /// text is cut at a cluster boundary.
    pub fn set_max_chars(&mut self, n: usize) -> bool {
        self.max_chars = n;
        if n == 0 || self.text.chars().count() <= n {
            return false;
        }
        let end = fitting_prefix(&self.text, n);
        self.text.truncate(end);
        self.caret = self.caret.min(end);
        self.anchor = self.anchor.min(end);
        self.snap();
        true
    }

    /// Replaces everything: caret at the end, nothing selected, no
    /// preedit.
    pub fn set_text(&mut self, text: &str) -> bool {
        self.clear_preedit();
        let clean = single_line(text);
        let end = match self.max_chars {
            0 => clean.len(),
            n => fitting_prefix(&clean, n),
        };
        let changed = self.text != clean[..end];
        if changed {
            self.text.clear();
            self.text.push_str(&clean[..end]);
        }
        self.caret = self.text.len();
        self.anchor = self.caret;
        changed
    }

    /// Selects from `anchor` to `caret` (each moved down to a cluster
    /// boundary).
    pub fn set_selection(&mut self, anchor: usize, caret: usize) {
        self.clear_preedit();
        self.anchor = floor_boundary(&self.text, anchor);
        self.caret = floor_boundary(&self.text, caret);
    }

    /// Moves the caret to `i`; `extend` keeps the anchor (Shift, a drag).
    pub fn set_caret(&mut self, i: usize, extend: bool) {
        self.clear_preedit();
        self.caret = floor_boundary(&self.text, i);
        if !extend {
            self.anchor = self.caret;
        }
    }

    /// Selects everything, caret at the end.
    pub fn select_all(&mut self) {
        self.clear_preedit();
        self.anchor = 0;
        self.caret = self.text.len();
    }

    /// Selects the word around `i` (a double click), caret at its end.
    pub fn select_word_at(&mut self, i: usize) {
        self.clear_preedit();
        let (lo, hi) = word_at(&self.text, i);
        self.anchor = lo;
        self.caret = hi;
    }

    /// Keeps the caret and the anchor on cluster boundaries after an edit
    /// joined clusters around them (they move to the end of the cluster).
    fn snap(&mut self) {
        for i in [&mut self.caret, &mut self.anchor] {
            *i = (*i).min(self.text.len());
            if !is_boundary(&self.text, *i) {
                *i = next_boundary(&self.text, prev_boundary(&self.text, *i));
            }
        }
    }

    fn delete_range(&mut self, lo: usize, hi: usize) -> bool {
        if lo >= hi {
            return false;
        }
        self.text.replace_range(lo..hi, "");
        self.caret = lo;
        self.anchor = lo;
        self.snap();
        true
    }

    fn delete_selection(&mut self) -> bool {
        let (lo, hi) = self.selection();
        self.delete_range(lo, hi)
    }

    /// Types or pastes `s` (made single-line) over the selection. With a
    /// length limit, as many whole clusters of `s` go in as fit; when
    /// none does, nothing changes (the selection stays).
    pub fn insert(&mut self, s: &str) -> bool {
        self.clear_preedit();
        let clean = single_line(s);
        let (lo, hi) = self.selection();
        let take = match self.max_chars {
            0 => clean.len(),
            n => {
                let kept = self.text.chars().count() - self.text[lo..hi].chars().count();
                fitting_prefix(&clean, n.saturating_sub(kept))
            }
        };
        if take == 0 {
            return false;
        }
        self.text.replace_range(lo..hi, &clean[..take]);
        self.caret = lo + take;
        self.anchor = self.caret;
        self.snap();
        true
    }

    /// Backspace: deletes the selection, else what is before the caret:
    /// the previous word (`word`, Ctrl), a trailing combining mark alone
    /// (an accent, a vowel sign), or the whole cluster (an emoji sequence,
    /// a flag, a Hangul syllable).
    pub fn backspace(&mut self, word: bool) -> bool {
        self.clear_preedit();
        if self.has_selection() {
            return self.delete_selection();
        }
        let c = self.caret;
        if c == 0 {
            return false;
        }
        let lo = if word {
            word_left(&self.text, c)
        } else {
            let start = prev_boundary(&self.text, c);
            let last = floor_char(&self.text, c - 1);
            let mark = self.text[last..].chars().next().is_some_and(is_lone_mark);
            if mark && last > start {
                last
            } else {
                start
            }
        };
        self.delete_range(lo, c)
    }

    /// Delete: deletes the selection, else the cluster after the caret,
    /// or (`word`, Ctrl) up to the start of the next word.
    pub fn delete(&mut self, word: bool) -> bool {
        self.clear_preedit();
        if self.has_selection() {
            return self.delete_selection();
        }
        let c = self.caret;
        let hi = if word {
            word_right(&self.text, c)
        } else {
            next_boundary(&self.text, c)
        };
        self.delete_range(c, hi)
    }

    fn go(&mut self, to: usize, extend: bool) {
        self.caret = to;
        if !extend {
            self.anchor = to;
        }
    }

    /// Left: one cluster back; without `extend` (Shift) a selection
    /// collapses to its start instead.
    pub fn move_left(&mut self, extend: bool) {
        self.clear_preedit();
        if !extend && self.has_selection() {
            let lo = self.selection().0;
            self.go(lo, false);
        } else {
            self.go(prev_boundary(&self.text, self.caret), extend);
        }
    }

    /// Right: one cluster forward; without `extend` a selection collapses
    /// to its end instead.
    pub fn move_right(&mut self, extend: bool) {
        self.clear_preedit();
        if !extend && self.has_selection() {
            let hi = self.selection().1;
            self.go(hi, false);
        } else {
            self.go(next_boundary(&self.text, self.caret), extend);
        }
    }

    /// Ctrl+Left: to the start of the previous word.
    pub fn move_word_left(&mut self, extend: bool) {
        self.clear_preedit();
        self.go(word_left(&self.text, self.caret), extend);
    }

    /// Ctrl+Right: to the start of the next word.
    pub fn move_word_right(&mut self, extend: bool) {
        self.clear_preedit();
        self.go(word_right(&self.text, self.caret), extend);
    }

    /// Home.
    pub fn move_home(&mut self, extend: bool) {
        self.clear_preedit();
        self.go(0, extend);
    }

    /// End.
    pub fn move_end(&mut self, extend: bool) {
        self.clear_preedit();
        self.go(self.text.len(), extend);
    }

    /// Copies the selection; false (clipboard untouched) when nothing is
    /// selected.
    pub fn copy(&self, clip: &mut dyn Clipboard) -> bool {
        if !self.has_selection() {
            return false;
        }
        clip.set_text(self.selected_text());
        true
    }

    /// Cuts the selection.
    pub fn cut(&mut self, clip: &mut dyn Clipboard) -> bool {
        self.clear_preedit();
        self.copy(clip) && self.delete_selection()
    }

    /// Pastes the clipboard's text over the selection.
    pub fn paste(&mut self, clip: &mut dyn Clipboard) -> bool {
        match clip.get_text() {
            Some(t) => self.insert(&t),
            None => false,
        }
    }

    // -- IME ---------------------------------------------------------------

    /// The IME's composition changed: `text` is shown at the caret,
    /// underlined, without being part of [`EditState::text`]; `cursor` is
    /// the IME's cursor or selected segment inside it (byte offsets,
    /// `None` = hidden). An empty `text` ends the composition. A selection
    /// is deleted when a composition starts (the return value).
    pub fn set_preedit(&mut self, text: &str, cursor: Option<(usize, usize)>) -> bool {
        let changed = !text.is_empty() && self.delete_selection();
        let clean = single_line(text);
        self.preedit.clear();
        self.preedit.push_str(&clean);
        self.preedit_cursor = match cursor {
            Some((a, b)) if !self.preedit.is_empty() => {
                let (a, b) = (floor_char(&self.preedit, a), floor_char(&self.preedit, b));
                Some((a.min(b), a.max(b)))
            }
            _ => None,
        };
        changed
    }

    /// The IME committed `text`: the preedit goes and `text` is inserted.
    pub fn commit(&mut self, text: &str) -> bool {
        self.insert(text)
    }

    /// Drops the preedit without committing; true if there was one.
    pub fn clear_preedit(&mut self) -> bool {
        let had = !self.preedit.is_empty();
        self.preedit.clear();
        self.preedit_cursor = None;
        had
    }

    /// The preedit text ("" = not composing).
    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    /// The IME's cursor inside the preedit (start ≤ end).
    pub fn preedit_cursor(&self) -> Option<(usize, usize)> {
        self.preedit_cursor
    }

    /// A preedit is shown.
    pub fn composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    /// Writes what is on screen into `out`: the text with the preedit at
    /// the caret.
    pub fn display_into(&self, out: &mut String) {
        out.clear();
        out.push_str(&self.text[..self.caret]);
        out.push_str(&self.preedit);
        out.push_str(&self.text[self.caret..]);
    }

    /// Where the caret is drawn, as an offset into the displayed text:
    /// the caret, or the IME's cursor inside the preedit (`None` while the
    /// IME hides it or shows a selected segment instead).
    pub fn display_caret(&self) -> Option<usize> {
        if !self.composing() {
            return Some(self.caret);
        }
        match self.preedit_cursor {
            Some((a, b)) if a == b => Some(self.caret + a),
            _ => None,
        }
    }

    /// The offset into the displayed text that scrolling keeps in view.
    pub fn display_focus(&self) -> usize {
        match self.preedit_cursor {
            Some((_, b)) if self.composing() => self.caret + b,
            _ => self.caret + self.preedit.len(),
        }
    }
}

/// The length of the longest prefix of `s` made of whole clusters and at
/// most `max` scalars.
fn fitting_prefix(s: &str, max: usize) -> usize {
    let (mut end, mut n) = (0, 0);
    while end < s.len() {
        let next = next_boundary(s, end);
        n += s[end..next].chars().count();
        if n > max {
            break;
        }
        end = next;
    }
    end
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// Width of the caret in DIPs.
pub const CARET_W: f32 = 1.0;

/// Where each cluster boundary of a text lies: its byte offset and the
/// width of the text before it. Built with a measure function (the width
/// of a string), so it is the text backend's own shaping that places the
/// caret; kept between paints, and only the part after the first changed
/// byte is measured again when the text changes.
#[derive(Debug, Default)]
pub struct Stops {
    text: String,
    idx: Vec<usize>,
    x: Vec<f32>,
}

impl Stops {
    /// Brings the stops up to date with `text`; returns how many times
    /// `measure` was called (0 when the text is the one already held).
    pub fn update(&mut self, text: &str, measure: &mut dyn FnMut(&str) -> f32) -> usize {
        if !self.idx.is_empty() && self.text == text {
            return 0;
        }
        // Stops before the first changed byte keep their place: the text
        // before them is the same, and so is the scalar that starts the
        // next cluster.
        let common = self
            .text
            .bytes()
            .zip(text.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let common = floor_char(text, common);
        let keep = self.idx.partition_point(|&i| i < common).max(1);
        if self.idx.is_empty() {
            self.idx.push(0);
            self.x.push(0.0);
        }
        self.idx.truncate(keep);
        self.x.truncate(keep);
        self.text.clear();
        self.text.push_str(text);
        let mut calls = 0;
        let mut at = self.idx[keep - 1];
        let mut x = self.x[keep - 1];
        while at < text.len() {
            at = next_boundary(text, at);
            // Never to the left of the stop before (a mark with a negative
            // advance, a backend rounding down).
            x = x.max(measure(&text[..at]));
            calls += 1;
            self.idx.push(at);
            self.x.push(x);
        }
        calls
    }

    /// Forgets the measurements (the font changed).
    pub fn invalidate(&mut self) {
        self.idx.clear();
        self.x.clear();
        self.text.clear();
    }

    /// The x of byte offset `i` (of the boundary at or before it).
    pub fn x_at(&self, i: usize) -> f32 {
        let k = self.idx.partition_point(|&s| s <= i);
        if k == 0 {
            0.0
        } else {
            self.x[k - 1]
        }
    }

    /// The boundary nearest to `x`: a click on the left half of a cluster
    /// goes before it, on the right half after it.
    pub fn index_at(&self, x: f32) -> usize {
        let k = self.x.partition_point(|&s| s < x);
        if k == 0 {
            return 0;
        }
        if k >= self.x.len() {
            return self.idx.last().copied().unwrap_or(0);
        }
        if x - self.x[k - 1] < self.x[k] - x {
            self.idx[k - 1]
        } else {
            self.idx[k]
        }
    }

    /// The width of the whole text.
    pub fn width(&self) -> f32 {
        self.x.last().copied().unwrap_or(0.0)
    }
}

/// The horizontal scroll (how far the text is shifted left, whole DIPs)
/// for a view `view_w` wide showing a text `text_w` wide, starting from
/// `scroll`.
///
/// The text never leaves a gap at the right while part of it is hidden at
/// the left, and never scrolls when it fits (with room for the caret
/// after its last character). With `follow`, the caret at `caret_x` is
/// brought to the nearer edge when it is out of view; otherwise the
/// scroll only obeys the limits.
pub fn scroll_into_view(scroll: f32, caret_x: f32, text_w: f32, view_w: f32, follow: bool) -> f32 {
    if view_w <= 0.0 {
        return 0.0;
    }
    let max = (text_w + CARET_W - view_w).ceil().max(0.0);
    let mut s = scroll;
    if follow {
        if caret_x < s {
            s = caret_x.floor();
        } else if caret_x + CARET_W > s + view_w {
            s = (caret_x + CARET_W - view_w).ceil();
        }
    }
    s.clamp(0.0, max)
}

// ---------------------------------------------------------------------------
// The widget
// ---------------------------------------------------------------------------

/// What a [`TextField`] reports, as [`EventKind::Custom`] codes (the
/// events a native EDIT gives the app: `EN_CHANGE`, Enter, Esc,
/// `EN_KILLFOCUS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldEvent {
    /// The text changed by the user's doing; read [`TextField::text`].
    Changed,
    /// Enter.
    Submit,
    /// Esc.
    Cancel,
    /// The field lost the keyboard focus (from
    /// [`TextField::focus_changed`]).
    Blur,
}

impl FieldEvent {
    /// The event as a widget event.
    pub fn kind(self) -> EventKind {
        EventKind::Custom(match self {
            FieldEvent::Changed => 1,
            FieldEvent::Submit => 2,
            FieldEvent::Cancel => 3,
            FieldEvent::Blur => 4,
        })
    }

    /// The field event in a widget event of a [`TextField`].
    pub fn from_kind(kind: EventKind) -> Option<FieldEvent> {
        match kind {
            EventKind::Custom(1) => Some(FieldEvent::Changed),
            EventKind::Custom(2) => Some(FieldEvent::Submit),
            EventKind::Custom(3) => Some(FieldEvent::Cancel),
            EventKind::Custom(4) => Some(FieldEvent::Blur),
            _ => None,
        }
    }
}

/// Half a caret blink: on this long, then off this long (the Windows
/// default caret blink time).
const BLINK_S: f32 = 0.53;
/// After so many halves without a key or click (about 10 s) the caret
/// stays on and the timer stops, as in GTK: a player left with the
/// keyboard in its search box must not wake for it. An even number.
const BLINK_HALVES: u8 = 20;

/// Two clicks this close in time and place continue a multi-click.
const MULTI_CLICK: Duration = Duration::from_millis(500);
const MULTI_CLICK_SLOP: f32 = 4.0;

/// The width of the box the text is laid out in: wide enough never to
/// trim or wrap, and constant so the layout cache has one entry per text.
const LAYOUT_W: f32 = 100_000.0;

/// What a held left button does when the pointer moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
    /// Nothing held.
    None,
    /// Extends the selection from where the press landed.
    Select,
    /// The press was a double or triple click: the word / everything
    /// stays selected.
    Hold,
}

/// The cached geometry of what is displayed.
#[derive(Debug, Default)]
struct Geo {
    /// Text + preedit, built only while composing.
    display: String,
    stops: Stops,
    /// How often the text has been measured.
    #[cfg(test)]
    measures: usize,
}

/// An own-drawn single-line text field: the skinned field frame, an
/// optional leading icon, a placeholder, and editable text with caret,
/// selection, clipboard, horizontal scrolling and IME preedit.
///
/// It emits [`FieldEvent`]s. [`Widget::key`] returns false for the keys it
/// leaves to the host: Up, Down, Page Up, Page Down, Tab, function keys
/// and Ctrl/Alt shortcuts it does not know. Typed text comes through
/// [`TextField::text_input`], not through `key`.
pub struct TextField {
    /// Shared widget state.
    pub base: WidgetBase,
    state: EditState,
    placeholder: String,
    icon: Option<Icon>,
    style: TextStyle,
    clipboard: Box<dyn Clipboard>,
    geo: RefCell<Geo>,
    geo_stale: Cell<bool>,
    scroll: Cell<f32>,
    /// Seconds into the current blink half.
    blink: f32,
    caret_on: bool,
    /// The blink has run since the field was last seen without the
    /// focus, or since the last edit or click (until then the caret is on).
    blink_focus: Cell<bool>,
    /// Halves since then.
    halves: u8,
    drag: Drag,
    last_double: Option<(Instant, f32, f32)>,
    /// Something other than the caret's blink changed since
    /// `changed_area` last answered.
    repaint_all: bool,
    /// The focus state at that answer.
    shown_focus: bool,
    /// The pointer is on the × of a search field.
    on_clear: bool,
}

impl TextField {
    /// A plain field in `rect` (22 tall in the design): the name prompt.
    pub fn new(rect: Rect) -> TextField {
        TextField {
            base: WidgetBase::new(rect),
            state: EditState::new(),
            placeholder: String::new(),
            icon: None,
            style: TextStyle::role(Font::Base).no_ellipsis(),
            clipboard: Box::new(MemClipboard::default()),
            geo: RefCell::new(Geo::default()),
            geo_stale: Cell::new(true),
            scroll: Cell::new(0.0),
            blink: 0.0,
            caret_on: true,
            blink_focus: Cell::new(false),
            halves: 0,
            drag: Drag::None,
            last_double: None,
            repaint_all: true,
            shown_focus: false,
            on_clear: false,
        }
    }

    /// The search field: the magnifier, then `placeholder` until
    /// something is typed.
    pub fn search(rect: Rect, placeholder: &str) -> TextField {
        let mut f = TextField::new(rect);
        f.icon = Some(Icon::Search);
        f.style = TextStyle::role(Font::SearchPlaceholder).no_ellipsis();
        f.placeholder = placeholder.into();
        f
    }

    /// The text.
    pub fn text(&self) -> &str {
        self.state.text()
    }

    /// The editing state (caret, selection, preedit).
    pub fn state(&self) -> &EditState {
        &self.state
    }

    fn changed(&mut self) {
        self.geo_stale.set(true);
        self.repaint_all = true;
        self.restart_blink();
    }

    /// The caret is on now and for at least one half from here: the tick
    /// that is under way only starts the count.
    fn restart_blink(&mut self) {
        self.blink = 0.0;
        self.caret_on = true;
        self.blink_focus.set(false);
        self.halves = 0;
    }

    /// Replaces the text from the host's side: no event, caret at the
    /// end, shown from its start. True if it was different.
    pub fn set_text(&mut self, text: &str) -> bool {
        let changed = self.state.set_text(text);
        self.scroll.set(0.0);
        self.changed();
        changed
    }

    /// Selects everything (what a prompt does when it opens).
    pub fn select_all(&mut self) {
        self.state.select_all();
        self.changed();
    }

    /// Selects from `anchor` to `caret` (byte offsets, moved down to
    /// cluster boundaries).
    pub fn set_selection(&mut self, anchor: usize, caret: usize) {
        self.state.set_selection(anchor, caret);
        self.changed();
    }

    /// The placeholder.
    pub fn placeholder(&self) -> &str {
        &self.placeholder
    }

    /// Sets the text shown, in the placeholder colour, while the field is
    /// empty (focused or not). True if it was different.
    pub fn set_placeholder(&mut self, text: &str) -> bool {
        if self.placeholder == text {
            return false;
        }
        self.placeholder.clear();
        self.placeholder.push_str(text);
        self.repaint_all = true;
        true
    }

    /// Sets the icon drawn before the text (`None` = no icon).
    pub fn set_icon(&mut self, icon: Option<Icon>) {
        self.icon = icon;
        self.repaint_all = true;
    }

    /// Sets the text style (size, weight, family; never trimmed or
    /// wrapped).
    pub fn set_style(&mut self, style: TextStyle) {
        let mut style = style.no_ellipsis();
        style.wrap = false;
        self.style = style;
        self.metrics_changed();
    }

    /// The UI font changed: measure the text again at the next paint.
    pub fn metrics_changed(&mut self) {
        self.geo.borrow_mut().stops.invalidate();
        self.changed();
    }

    /// Limits the text to `n` Unicode scalars (0 = no limit). True if the
    /// text had to be cut.
    pub fn set_max_chars(&mut self, n: usize) -> bool {
        let cut = self.state.set_max_chars(n);
        if cut {
            self.changed();
        }
        cut
    }

    /// Gives the field the host's clipboard.
    pub fn set_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.clipboard = clipboard;
    }

    /// Where the text is drawn (DIPs): inside the frame, after the icon.
    pub fn text_rect(&self) -> Rect {
        let r = self.base.rect;
        match self.icon {
            // As `widgets::SearchBox`: border 1, padding 6, icon 14, gap 5.
            // With text there is a × at the end.
            Some(_) => {
                let end = if self.state.text().is_empty() {
                    7.0
                } else {
                    21.0
                };
                Rect::new(r.l + 26.0, r.t + 1.0, r.r - end, r.b - 1.0)
            }
            None => Rect::new(r.l + 6.0, r.t + 1.0, r.r - 6.0, r.b - 1.0),
        }
    }

    /// The × of a search field is at this place.
    fn at_clear(&self, x: f32, y: f32) -> bool {
        self.icon.is_some()
            && self.base.enabled
            && !self.state.text().is_empty()
            && clear_box(self.base.rect).contains(x, y)
    }

    /// The caret is in its "on" half of the blink and would be drawn (the
    /// field has the focus, nothing is selected, the IME shows a cursor).
    pub fn caret_visible(&self) -> bool {
        self.caret_shown() && (self.caret_on || !self.blink_focus.get())
    }

    /// There is a caret to blink at all.
    fn caret_shown(&self) -> bool {
        self.base.focused
            && self.base.enabled
            && !self.state.has_selection()
            && self.state.display_caret().is_some()
    }

    /// Runs `f` with the geometry of what is displayed, measured anew
    /// only if the text or the preedit changed since the last call.
    fn with_geo<R>(&self, f: impl FnOnce(&str, &Stops) -> R) -> R {
        let mut geo = self.geo.borrow_mut();
        let geo = &mut *geo;
        if self.geo_stale.replace(false) || geo.stops.idx.is_empty() {
            let style = self.style;
            let mut measure = |s: &str| gfx::measure(s, &style).0;
            let n = if self.state.composing() {
                self.state.display_into(&mut geo.display);
                geo.stops.update(&geo.display, &mut measure)
            } else {
                geo.display.clear();
                geo.stops.update(self.state.text(), &mut measure)
            };
            #[cfg(test)]
            {
                geo.measures += n;
            }
            let _ = n;
        }
        let shown = if self.state.composing() {
            geo.display.as_str()
        } else {
            self.state.text()
        };
        f(shown, &geo.stops)
    }

    /// The scroll for the current state, remembered for hit-testing.
    fn sync_scroll(&self, stops: &Stops) -> f32 {
        let s = scroll_into_view(
            self.scroll.get(),
            stops.x_at(self.state.display_focus()),
            stops.width(),
            self.text_rect().w(),
            self.base.focused,
        );
        self.scroll.set(s);
        s
    }

    /// The caret's rectangle (client DIPs) for display offset `at`.
    fn caret_rect_at(&self, stops: &Stops, scroll: f32, at: usize) -> Rect {
        let tr = self.text_rect();
        let h = (self.style.line_box() - 2.0).min(tr.h());
        let x = (tr.l - scroll + stops.x_at(at)).round();
        let top = (tr.cy() - h / 2.0).round();
        Rect::xywh(x, top, CARET_W, h)
    }

    /// Where the IME should put its candidate window (client DIPs): the
    /// composition (or the caret when there is none), one line tall, kept
    /// inside the field.
    pub fn ime_cursor_area(&self) -> Rect {
        let tr = self.text_rect();
        self.with_geo(|_, stops| {
            let scroll = self.sync_scroll(stops);
            let c = self.state.caret();
            let a = self.caret_rect_at(stops, scroll, c);
            let b = self.caret_rect_at(stops, scroll, c + self.state.preedit().len());
            let l = a.l.clamp(tr.l, tr.r.max(tr.l));
            let r = b.r.clamp(l + CARET_W, (tr.r + CARET_W).max(l + CARET_W));
            Rect::new(l, a.t, r, a.b)
        })
    }

    /// The text offset under client x `x`.
    fn index_at(&self, x: f32) -> usize {
        let tr = self.text_rect();
        self.with_geo(|_, stops| stops.index_at(x - tr.l + self.scroll.get()))
    }

    fn emit(cx: &mut Cx, e: FieldEvent) {
        cx.emit(e.kind());
    }

    /// Repaints and reports after an operation: `text` = the text changed,
    /// `before` = [`TextField::ends`] before it.
    fn after(&mut self, cx: &mut Cx, text: bool, before: (usize, usize, bool)) {
        if text {
            Self::emit(cx, FieldEvent::Changed);
        }
        if text || before != self.ends() {
            self.changed();
            cx.invalidate();
        }
    }

    /// What a repaint depends on besides the text: caret, anchor, and
    /// whether a preedit is shown.
    fn ends(&self) -> (usize, usize, bool) {
        (
            self.state.caret(),
            self.state.anchor(),
            self.state.composing(),
        )
    }

    /// Drops a preedit (the user clicked or the host changed the text).
    fn end_composition(&mut self, cx: &mut Cx) {
        if self.state.clear_preedit() {
            self.changed();
            cx.invalidate();
        }
    }

    /// Typed characters (a `WM_CHAR`, a winit key event's text): replaces
    /// the selection. Control characters are ignored, so Enter, Esc,
    /// Backspace and Tab may be passed through here as well as to `key`.
    pub fn text_input(&mut self, cx: &mut Cx, text: &str) {
        if !self.base.enabled {
            return;
        }
        let before = self.ends();
        let changed = if text.chars().any(char::is_control) {
            let typed: String = text.chars().filter(|c| !c.is_control()).collect();
            self.state.insert(&typed)
        } else {
            self.state.insert(text)
        };
        self.after(cx, changed, before);
    }

    /// The IME's composition changed (winit `Ime::Preedit`): `text` is
    /// shown underlined at the caret; `cursor` is the IME's cursor or
    /// selected segment inside it in bytes. `("", None)` ends it.
    pub fn ime_preedit(&mut self, cx: &mut Cx, text: &str, cursor: Option<(usize, usize)>) {
        if !self.base.enabled {
            return;
        }
        let same = self.state.preedit() == text
            && match cursor {
                Some((a, b)) => self.state.preedit_cursor() == Some((a.min(b), a.max(b))),
                None => self.state.preedit_cursor().is_none(),
            };
        if same || (text.is_empty() && !self.state.composing()) {
            return;
        }
        if self.state.set_preedit(text, cursor) {
            Self::emit(cx, FieldEvent::Changed);
        }
        self.changed();
        cx.invalidate();
    }

    /// The IME committed `text` (winit `Ime::Commit`).
    pub fn ime_commit(&mut self, cx: &mut Cx, text: &str) {
        if !self.base.enabled {
            return;
        }
        let before = self.ends();
        let changed = self.state.commit(text);
        self.after(cx, changed, before);
    }

    /// The host tells the field its focus changed (the window sets
    /// `base.focused` itself): the caret restarts; on a loss the preedit
    /// is dropped and [`FieldEvent::Blur`] is sent.
    pub fn focus_changed(&mut self, cx: &mut Cx, focused: bool) {
        self.changed();
        self.drag = Drag::None;
        if !focused {
            self.state.clear_preedit();
            Self::emit(cx, FieldEvent::Blur);
        }
        cx.invalidate();
    }

    fn copy(&mut self) {
        self.state.copy(self.clipboard.as_mut());
    }
}

impl Widget for TextField {
    fn base(&self) -> &WidgetBase {
        &self.base
    }

    fn base_mut(&mut self) -> &mut WidgetBase {
        &mut self.base
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        let r = self.base.rect;
        let enabled = self.base.enabled;
        let focused = self.base.focused && enabled;
        if !focused {
            self.blink_focus.set(false);
        }
        skin::field(p, r, focused, 2.0);
        if let Some(icon) = self.icon {
            icons::draw(
                p,
                icon,
                Rect::xywh(r.l + 7.0, (r.cy() - 7.0).round(), 14.0, 14.0),
                if enabled {
                    t.c(C::Text2)
                } else {
                    t.c(C::Text3)
                },
            );
            if !self.state.text().is_empty() {
                draw_clear(p, r, self.on_clear);
            }
        }
        let tr = self.text_rect();
        if tr.w() <= 0.0 || tr.h() <= 0.0 {
            return;
        }
        self.with_geo(|shown, stops| {
            let scroll = self.sync_scroll(stops);
            if shown.is_empty() {
                let mut st = self.style;
                st.ellipsis = true;
                let c = if enabled { C::Placeholder } else { C::Text3 };
                p.text(&self.placeholder, tr, &st, t.c(c));
            } else {
                // One DIP more at the right: the caret after the last
                // character of a text that just fits.
                p.push_clip(Rect::new(tr.l, tr.t, tr.r + CARET_W, tr.b));
                let x0 = tr.l - scroll;
                let line = Rect::new(x0, tr.t, x0 + LAYOUT_W, tr.b);
                let ink = if enabled { t.c(C::Text) } else { t.c(C::Text3) };
                p.text(shown, line, &self.style, ink);
                let lh = self.style.line_box().min(tr.h());
                let top = (tr.cy() - lh / 2.0).round();
                if focused && self.state.has_selection() {
                    let (lo, hi) = self.state.selection();
                    let sel = Rect::new(
                        (x0 + stops.x_at(lo)).round(),
                        top,
                        (x0 + stops.x_at(hi)).round(),
                        top + lh,
                    );
                    p.fill_rect(sel, t.g(G::RowSel));
                    p.push_clip(sel);
                    p.text(shown, line, &self.style, t.c(C::RowSelText));
                    p.pop_clip();
                }
                if self.state.composing() {
                    // The composition is underlined; the segment the IME
                    // is converting, twice as thick.
                    let c = self.state.caret();
                    let x = |i: usize| (x0 + stops.x_at(c + i)).round();
                    let y = top + lh - 1.0;
                    let end = self.state.preedit().len();
                    p.fill_rect(Rect::new(x(0), y, x(end), y + 1.0), ink);
                    if let Some((a, b)) = self.state.preedit_cursor().filter(|(a, b)| a != b) {
                        p.fill_rect(Rect::new(x(a), y - 1.0, x(b), y + 1.0), ink);
                    }
                }
                p.pop_clip();
            }
            if self.caret_visible() {
                if let Some(at) = self.state.display_caret() {
                    p.fill_rect(self.caret_rect_at(stops, scroll, at), t.c(C::Text));
                }
            }
        });
    }

    fn changed_area(&mut self) -> Option<Rect> {
        let all = self.repaint_all || self.shown_focus != self.base.focused;
        self.repaint_all = false;
        self.shown_focus = self.base.focused;
        if all {
            return None;
        }
        // Only the caret blinked.
        let at = self.state.display_caret()?;
        Some(self.with_geo(|_, stops| {
            self.caret_rect_at(stops, self.scroll.get(), at)
                .inflate(1.0, 1.0)
        }))
    }

    fn mouse_down(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if !self.base.enabled {
            return;
        }
        if self.at_clear(x, y) {
            // (At the press: the field keeps the keyboard, to type anew.)
            self.end_composition(cx);
            let before = self.ends();
            self.set_text("");
            self.drag = Drag::Hold;
            self.after(cx, true, before);
            return;
        }
        self.end_composition(cx);
        let before = self.ends();
        let third = self.last_double.take().is_some_and(|(at, dx, dy)| {
            at.elapsed() <= MULTI_CLICK
                && (x - dx).abs() <= MULTI_CLICK_SLOP
                && (y - dy).abs() <= MULTI_CLICK_SLOP
        });
        if third {
            self.state.select_all();
            self.drag = Drag::Hold;
        } else {
            let i = self.index_at(x);
            self.state.set_caret(i, false);
            self.drag = Drag::Select;
        }
        self.after(cx, false, before);
        // A click always restarts the blink, even where the caret was.
        if !self.caret_on {
            cx.invalidate();
        }
        self.restart_blink();
    }

    fn mouse_move(&mut self, cx: &mut Cx, x: f32, y: f32) {
        let on = self.at_clear(x, y);
        if std::mem::replace(&mut self.on_clear, on) != on {
            self.repaint_all = true;
            cx.invalidate();
        }
        if self.drag != Drag::Select || !self.base.pressed {
            return;
        }
        let before = self.ends();
        let i = self.index_at(x);
        self.state.set_caret(i, true);
        self.after(cx, false, before);
    }

    fn mouse_up(&mut self, _cx: &mut Cx, _x: f32, _y: f32, _inside: bool) {
        self.drag = Drag::None;
    }

    fn mouse_leave(&mut self, cx: &mut Cx) {
        if std::mem::take(&mut self.on_clear) {
            self.repaint_all = true;
            cx.invalidate();
        }
    }

    fn double_click(&mut self, cx: &mut Cx, x: f32, y: f32) {
        if !self.base.enabled {
            return;
        }
        self.end_composition(cx);
        let before = self.ends();
        let i = self.index_at(x);
        self.state.select_word_at(i);
        self.drag = Drag::Hold;
        self.last_double = Some((Instant::now(), x, y));
        self.after(cx, false, before);
    }

    fn capture_lost(&mut self, _cx: &mut Cx) {
        self.drag = Drag::None;
    }

    fn key(&mut self, cx: &mut Cx, k: Key) -> bool {
        if !self.base.enabled {
            return false;
        }
        if self.state.composing() {
            // The keyboard belongs to the IME while it composes; Esc that
            // still reaches us drops the composition.
            if k.vk == VK_ESCAPE {
                self.end_composition(cx);
            }
            return true;
        }
        if k.alt {
            // Menu shortcuts; AltGr text arrives through `text_input`.
            return false;
        }
        let (ctrl, shift) = (k.ctrl, k.shift);
        let before = self.ends();
        let mut text = false;
        match k.vk {
            VK_LEFT if ctrl => self.state.move_word_left(shift),
            VK_LEFT => self.state.move_left(shift),
            VK_RIGHT if ctrl => self.state.move_word_right(shift),
            VK_RIGHT => self.state.move_right(shift),
            VK_HOME => self.state.move_home(shift),
            VK_END => self.state.move_end(shift),
            VK_BACK => text = self.state.backspace(ctrl),
            VK_DELETE if shift && !ctrl => text = self.state.cut(self.clipboard.as_mut()),
            VK_DELETE => text = self.state.delete(ctrl),
            VK_INSERT if ctrl && !shift => self.copy(),
            VK_INSERT if shift && !ctrl => text = self.state.paste(self.clipboard.as_mut()),
            VK_INSERT => {}
            v if ctrl && !shift && v == b'A' as u16 => self.state.select_all(),
            v if ctrl && !shift && v == b'C' as u16 => self.copy(),
            v if ctrl && !shift && v == b'X' as u16 => {
                text = self.state.cut(self.clipboard.as_mut())
            }
            v if ctrl && !shift && v == b'V' as u16 => {
                text = self.state.paste(self.clipboard.as_mut())
            }
            VK_RETURN => {
                if !k.repeat {
                    Self::emit(cx, FieldEvent::Submit);
                }
            }
            VK_ESCAPE => {
                if !k.repeat {
                    Self::emit(cx, FieldEvent::Cancel);
                }
            }
            // The host's: list navigation and focus.
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_TAB => return false,
            // Shortcuts we do not know are the host's too.
            _ if ctrl => return false,
            // Keys that type: their text comes through `text_input`, and
            // the host must not take them as commands (Space = play).
            VK_SPACE
            | 0x30..=0x39
            | 0x41..=0x5A
            | 0x60..=0x6F
            | 0xBA..=0xC0
            | 0xDB..=0xDF
            | 0xE2
            | 0xE5
            | 0xE7 => {}
            _ => return false,
        }
        self.after(cx, text, before);
        true
    }

    fn focusable(&self) -> bool {
        self.base.enabled
    }

    fn focus_changed(&mut self, cx: &mut Cx, focused: bool) {
        TextField::focus_changed(self, cx, focused);
    }

    fn wants_tick(&self) -> bool {
        // Only a visible caret needs a timer: none while the field is
        // unfocused, disabled or shows a selection, and none for one that
        // has blinked long enough.
        self.caret_shown() && self.halves < BLINK_HALVES
    }

    fn tick_ms(&self) -> u32 {
        // One wake-up a flip.
        (BLINK_S * 1000.0) as u32
    }

    fn tick(&mut self, cx: &mut Cx, dt: f32) {
        if !self.caret_shown() {
            return;
        }
        if !self.blink_focus.replace(true) {
            // First tick since the focus came: start with the caret on.
            self.blink = 0.0;
            if !self.caret_on {
                self.caret_on = true;
                cx.invalidate();
            }
            return;
        }
        self.blink += dt.max(0.0);
        // (A timer may come a little early.)
        if self.blink >= BLINK_S * 0.9 {
            self.blink = 0.0;
            self.halves += 1;
            self.caret_on = !self.caret_on;
            cx.invalidate();
        }
    }
}

#[cfg(test)]
#[path = "textfield_tests.rs"]
mod tests;
