//! A tiny persistent key/value store: `settings.ini` in the data directory.
//!
//! # File format
//!
//! UTF-8 text, one `key=value` per line, written with keys sorted and `\n`
//! line ends. Values escape `\` as `\\`, newline as `\n` and carriage return
//! as `\r`; nothing else is escaped. Keys use dotted names such as
//! `"window.main.x"` or `"playlists.name.<id>"`.
//!
//! Reading is tolerant, so a hand-edited file or one written by the C++ app
//! loads unchanged: a UTF-8 BOM, CRLF line ends, blank lines and `#` comment
//! lines (also indented) are ignored, as are lines without `=` or with an
//! empty key. Spaces and tabs around a key are trimmed; the value is taken
//! verbatim after the first `=` (an unknown escape such as `\t` and a
//! trailing lone `\` are kept as they are). A later duplicate key wins.
//! Invalid UTF-8 becomes U+FFFD.
//!
//! # Semantics
//!
//! Changing the store marks it dirty only if a value really changes, and
//! [`Settings::save`] writes (atomically, see
//! [`paths::write_file_atomic`]) only when dirty. Keys that could not
//! survive a save / load round trip are refused (see [`Settings::set`]).
//! Numbers are written in a locale-independent form and doubles round-trip
//! exactly.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::ops::Bound;

use crate::paths;

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;

/// The settings file's name inside the data directory (the C++ app's name;
/// the file is shared with it).
pub const FILE_NAME: &str = "settings.ini";

/// The settings store. See the [module documentation](self) for the format.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    file: String,
    values: BTreeMap<String, String>,
    dirty: bool,
}

/// Whitespace trimmed around keys and in typed values (not newlines: lines
/// are already split, and an escaped newline in a value is significant).
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{B}' | '\u{C}')
}

fn trim_space(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// Keys are stored trimmed and must survive a save / load round trip.
fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with('#')
        && !key.starts_with(is_space)
        && !key.ends_with(is_space)
        && !key.contains(['=', '\n', '\r', '\0'])
}

fn unescape(value: &str) -> String {
    if !value.contains('\\') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut lookahead = chars.clone();
        match lookahead.next() {
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            // Unknown escape or a trailing backslash: keep the backslash;
            // the next character is read normally.
            _ => {
                out.push('\\');
                continue;
            }
        }
        chars = lookahead;
    }
    out
}

fn push_escaped(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
}

/// Parses the text of a settings file into `values`.
fn parse_into(text: &str, values: &mut BTreeMap<String, String>) {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = trim_space(line);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = trim_space(key);
        if !valid_key(key) {
            continue;
        }
        values.insert(key.to_owned(), unescape(value));
    }
}

/// `value` as the C++ `std::to_chars(double)` writes it: the shortest digits
/// that read back to the same double, in fixed or `printf`-style scientific
/// notation (`1e+21`, `5e-324`), whichever is shorter, fixed on a tie.
/// Infinity and NaN are `inf`, `-inf` and `nan`.
fn format_double(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-inf" } else { "inf" }.to_owned();
    }
    // `{:e}` gives the shortest round-trip digits: "-1.2345e-7", "1e21".
    let mut sci = format!("{value:e}");
    // When two candidates of that length both read back (the value lies
    // exactly halfway between them, e.g. 246746824257112.125), `{:e}` takes
    // the upper one but C++ takes the one nearer to the value, ties to even:
    // the correctly rounded digits, if they read back to the same double.
    let shortest_len = sci.find('e').unwrap_or(sci.len());
    let digit_count = sci[..shortest_len]
        .bytes()
        .filter(u8::is_ascii_digit)
        .count();
    if digit_count > 1 {
        let nearest = format!("{value:.*e}", digit_count - 1);
        let same_shape = nearest.find('e') == Some(shortest_len)
            && nearest[shortest_len..] == sci[shortest_len..];
        if same_shape && nearest != sci && nearest.parse::<f64>() == Ok(value) {
            sci = nearest;
        }
    }
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(m) => ("-", m),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let n = digits.len() as i32;

    let mut fixed = String::from(sign);
    if exp >= n - 1 {
        // A whole number: C++ prints its exact value (12345678901234567168,
        // not 12345678901234567000), which has the same length.
        let _ = write!(fixed, "{:.0}", value.abs());
    } else if exp >= 0 {
        let (int, frac) = digits.split_at(exp as usize + 1);
        let _ = write!(fixed, "{int}.{frac}");
    } else {
        fixed.push_str("0.");
        fixed.extend(std::iter::repeat_n('0', (-exp - 1) as usize));
        fixed.push_str(&digits);
    }

    let mut scientific = String::from(sign);
    scientific.push_str(&digits[..1]);
    if n > 1 {
        scientific.push('.');
        scientific.push_str(&digits[1..]);
    }
    let exp_sign = if exp < 0 { '-' } else { '+' };
    let _ = write!(scientific, "e{exp_sign}{:02}", exp.unsigned_abs());

    if scientific.len() < fixed.len() {
        scientific
    } else {
        fixed
    }
}

/// Parses a double the way C++ `std::from_chars` does (after the caller has
/// trimmed and removed one leading `+`): decimal or scientific notation,
/// `inf`, `infinity`, `nan` or `nan(chars)`; no further sign, no hex,
/// nothing trailing. Out-of-range values (overflow to infinity, underflow to
/// zero) fail.
fn parse_double(s: &str) -> Option<f64> {
    if s.starts_with('+') {
        return None;
    }
    let body = s.strip_prefix('-').unwrap_or(s);
    // "nan(chars)": a NaN with a payload description, which is ignored.
    // Byte-wise: the value may hold any text, so never slice it as `str`.
    let is_nan_payload = |b: &[u8]| {
        b.len() > 4
            && b[..4].eq_ignore_ascii_case(b"nan(")
            && b.ends_with(b")")
            && b[4..b.len() - 1]
                .iter()
                .all(|&c| c.is_ascii_alphanumeric() || c == b'_')
    };
    if is_nan_payload(body.as_bytes()) {
        return Some(if s.starts_with('-') {
            -f64::NAN
        } else {
            f64::NAN
        });
    }
    let special = ["inf", "infinity", "nan"]
        .iter()
        .any(|w| body.eq_ignore_ascii_case(w));
    if !special
        && !body
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return None;
    }
    let value: f64 = s.parse().ok()?;
    if special {
        return Some(value);
    }
    if value.is_infinite() {
        return None;
    }
    if value == 0.0 {
        let mantissa = body.split(['e', 'E']).next().unwrap_or("");
        if mantissa.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
            return None;
        }
    }
    Some(value)
}

impl Settings {
    /// An empty store with no file.
    pub fn new() -> Settings {
        Settings::default()
    }

    /// Replaces the contents with those of `file` and remembers it for
    /// [`save`](Self::save). A missing file gives an empty store and
    /// succeeds. On failure (the file exists but cannot be read, e.g. it is a
    /// directory) the store is left empty, still bound to `file`.
    pub fn load(&mut self, file: &str) -> io::Result<()> {
        self.file = file.to_owned();
        self.values.clear();
        self.dirty = false;
        let data = match paths::read_file(file, paths::DEFAULT_READ_LIMIT) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound || !paths::exists(file) => return Ok(()),
            Err(e) => return Err(e),
        };
        parse_into(&String::from_utf8_lossy(&data), &mut self.values);
        Ok(())
    }

    /// [`load`](Self::load) into a new store; the error, if any, is returned
    /// next to the (then empty) store so the app can carry on with defaults.
    pub fn open(file: &str) -> (Settings, io::Result<()>) {
        let mut settings = Settings::new();
        let result = settings.load(file);
        (settings, result)
    }

    /// Writes the store to its file if it is dirty (atomically: a crash
    /// leaves the old or the new file). Succeeds without writing when nothing
    /// changed; fails if there is no file yet (use [`save_as`](Self::save_as)).
    pub fn save(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        if self.file.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "settings have no file",
            ));
        }
        let file = self.file.clone();
        self.save_as(&file)
    }

    /// Writes the store to `file` (dirty or not) and, on success, makes it
    /// the store's file and clears the dirty flag. On failure the file name
    /// and the dirty flag are unchanged.
    pub fn save_as(&mut self, file: &str) -> io::Result<()> {
        if file.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty path"));
        }
        let size: usize = self.values.iter().map(|(k, v)| k.len() + v.len() + 2).sum();
        let mut out = String::with_capacity(size + size / 16);
        for (key, value) in &self.values {
            out.push_str(key);
            out.push('=');
            push_escaped(&mut out, value);
            out.push('\n');
        }
        paths::write_file_atomic(file, out.as_bytes())?;
        self.file = file.to_owned();
        self.dirty = false;
        Ok(())
    }

    /// The file given to the last [`load`](Self::load) or successful
    /// [`save_as`](Self::save_as); empty if none.
    pub fn file(&self) -> &str {
        &self.file
    }

    /// True if there are changes not yet saved.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// True if the store holds no keys.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// True if `key` is present (with any value, empty included).
    pub fn has(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// The raw value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// The raw value of `key`, or `default` if it is absent.
    pub fn get_or<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.get(key).unwrap_or(default)
    }

    /// `key` as an integer, or `default` if absent or not a whole number in
    /// range. Surrounding spaces and one leading `+` are accepted (`" 12 "`,
    /// `"+5"`, `"-0"`); anything else (`"12.5"`, `"7x"`, `"--1"`) is not.
    pub fn get_int(&self, key: &str, default: i32) -> i32 {
        self.get(key).and_then(parse_int).unwrap_or(default)
    }

    /// `key` as a double, or `default` if absent or not a number. Accepts
    /// surrounding spaces, one leading `+`, decimal and scientific notation
    /// with `.` as the decimal point in every locale, `inf` and `nan`.
    pub fn get_double(&self, key: &str, default: f64) -> f64 {
        self.get(key)
            .and_then(|v| {
                let s = trim_space(v);
                let s = s.strip_prefix('+').unwrap_or(s);
                parse_double(s)
            })
            .unwrap_or(default)
    }

    /// `key` as a boolean: `1` / `true` / `yes` / `on` and `0` / `false` /
    /// `no` / `off` (ASCII case-insensitive, surrounding spaces allowed), or
    /// `default` if absent or anything else.
    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        let Some(value) = self.get(key) else {
            return default;
        };
        let s = trim_space(value);
        let is = |word: &str| s.eq_ignore_ascii_case(word);
        if s == "1" || is("true") || is("yes") || is("on") {
            true
        } else if s == "0" || is("false") || is("no") || is("off") {
            false
        } else {
            default
        }
    }

    /// Sets `key` to `value`, marking the store dirty if the value changes.
    ///
    /// Keys that could not survive a save / load round trip are ignored:
    /// empty, starting with `#`, with leading or trailing spaces / tabs, or
    /// containing `=`, a newline, a carriage return or NUL. Values may hold
    /// anything.
    pub fn set(&mut self, key: &str, value: &str) {
        if !valid_key(key) {
            return;
        }
        match self.values.get_mut(key) {
            Some(old) if old == value => return,
            Some(old) => {
                old.clear();
                old.push_str(value);
            }
            None => {
                self.values.insert(key.to_owned(), value.to_owned());
            }
        }
        self.dirty = true;
    }

    /// Sets `key` to a decimal integer.
    pub fn set_int(&mut self, key: &str, value: i32) {
        self.set(key, &value.to_string());
    }

    /// Sets `key` to the shortest decimal text that reads back to exactly
    /// `value` (`0.1`, `1e+21`, `-0`), independent of the locale.
    pub fn set_double(&mut self, key: &str, value: f64) {
        self.set(key, &format_double(value));
    }

    /// Sets `key` to `1` or `0`.
    pub fn set_bool(&mut self, key: &str, value: bool) {
        self.set(key, if value { "1" } else { "0" });
    }

    /// Removes `key`, marking the store dirty if it was present.
    pub fn remove(&mut self, key: &str) {
        if self.values.remove(key).is_some() {
            self.dirty = true;
        }
    }

    /// Removes every key that starts with `prefix` (all keys for `""`).
    pub fn remove_prefix(&mut self, prefix: &str) {
        let doomed: Vec<String> = self.keys_with_prefix(prefix).map(str::to_owned).collect();
        if doomed.is_empty() {
            return;
        }
        for key in doomed {
            self.values.remove(&key);
        }
        self.dirty = true;
    }

    /// The keys that start with `prefix`, in sorted (byte) order.
    pub fn keys_with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.values
            .range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
            .map(|(k, _)| k.as_str())
            .take_while(move |k| k.starts_with(prefix))
    }
}

/// Integer parsing as in [`Settings::get_int`].
fn parse_int(value: &str) -> Option<i32> {
    let s = trim_space(value);
    let s = s.strip_prefix('+').unwrap_or(s);
    // Only an optional '-' and digits (Rust's parser would also take '+').
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let wide: i64 = s.parse().ok()?;
    i32::try_from(wide).ok()
}
