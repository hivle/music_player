//! The artists of a library: every one a song names, with their songs.
//!
//! A song by "A, B" is one of A's and one of B's. Separators are `,` `;` `、`
//! and their fullwidth forms, and "vs."; a comma inside a number is none. A name like
//! "Tyler, The Creator" or "Earth, Wind & Fire" stays whole, unless all its
//! parts are artists of their own in the library. Guests ("A feat. B") count
//! where they are artists of their own.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::library::{fold, versus, without_guests, Library};
use crate::text;

/// An artist of the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artist {
    /// The folded name: spellings that differ in letter case are one artist.
    pub key: String,
    /// The name as most songs write it.
    pub name: String,
    /// Their songs ([`Library::tracks`] indices): album by album, oldest
    /// first (without a year last), each in its own order.
    pub tracks: Vec<usize>,
    /// How many albums those are of.
    pub albums: usize,
}

/// Every artist, by name (natural order).
#[derive(Clone, Debug, Default)]
pub struct Artists {
    all: Vec<Artist>,
    by_key: HashMap<String, usize>,
    /// The folded names that songs have as their only artist.
    known: HashSet<String>,
}

const SEPARATORS: [char; 6] = [',', '，', ';', '；', '、', '､'];

/// The parts of `name[range]` between the separators, without the spaces
/// around them.
fn split(name: &str, range: Range<usize>, amp: bool) -> Vec<Range<usize>> {
    let s = &name[range.clone()];
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let mut out = Vec::new();
    let mut from = 0;
    let mut push = |a: usize, b: usize| {
        let part = &s[a..b];
        let l = a + (part.len() - part.trim_start().len());
        let len = part.trim().len();
        if len > 0 {
            out.push(range.start + l..range.start + l + len);
        }
    };
    for (i, c) in s.char_indices() {
        let end = i + c.len_utf8();
        let number =
            c == ',' && digit(s[..i].chars().next_back()) && digit(s[end..].chars().next());
        if (SEPARATORS.contains(&c) && !number) || (amp && c == '&') {
            push(from, i);
            from = end;
        }
    }
    push(from, s.len());
    out
}

/// The sides of each "vs." in `name[range]`.
fn sides(name: &str, mut range: Range<usize>) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    while let Some(v) = versus(&name[range.clone()]) {
        out.push(range.start..range.start + v.start);
        range.start += v.end;
    }
    out.push(range);
    out
}

/// The range of what `name` says before its guests.
fn main_part(name: &str) -> Range<usize> {
    let start = name.len() - name.trim_start().len();
    start..start + without_guests(name).len()
}

/// Whether `name` (one with commas) looks like a single name.
fn looks_like_one(name: &str, parts: &[Range<usize>]) -> bool {
    parts.iter().skip(1).any(|r| {
        let p = fold(&name[r.clone()]);
        p.starts_with("the ") || p.contains(" & ") || p.contains(" and ") || p.starts_with("& ")
    })
}

impl Artists {
    /// The artists of `lib`.
    pub fn of(lib: &Library) -> Artists {
        let tracks = lib.tracks();
        let mut me = Artists::default();
        let names: HashSet<&str> = tracks.iter().map(credit).collect();
        for n in names {
            let main = main_part(n);
            if sides(n, main.clone()).len() == 1 && split(n, main.clone(), false).len() == 1 {
                me.known.insert(fold(&n[main]));
            }
        }
        let mut albums: Vec<usize> = (0..lib.albums().len()).collect();
        albums.sort_by_key(|&i| {
            let y = lib.albums()[i].year;
            (y <= 0, y)
        });
        // How the songs of each write the name, and the last album seen.
        let mut spelt: Vec<(Vec<(String, usize)>, usize)> = Vec::new();
        for ai in albums {
            for &ti in &lib.albums()[ai].tracks {
                let name = credit(&tracks[ti]);
                for r in me.parts(name) {
                    let written = &name[r];
                    let key = fold(written);
                    let at = *me.by_key.entry(key.clone()).or_insert_with(|| {
                        me.all.push(Artist {
                            key,
                            name: String::new(),
                            tracks: Vec::new(),
                            albums: 0,
                        });
                        spelt.push((Vec::new(), usize::MAX));
                        me.all.len() - 1
                    });
                    let (names, last) = &mut spelt[at];
                    match names.iter_mut().find(|n| n.0 == written) {
                        Some(n) => n.1 += 1,
                        None => names.push((written.to_owned(), 1)),
                    }
                    let a = &mut me.all[at];
                    if a.tracks.last() != Some(&ti) {
                        a.tracks.push(ti);
                    }
                    if std::mem::replace(last, ai) != ai {
                        a.albums += 1;
                    }
                }
            }
        }
        for (a, (names, _)) in me.all.iter_mut().zip(spelt) {
            // (The first of those written most often.)
            let most = names.iter().map(|n| n.1).max();
            let best = names.into_iter().find(|n| Some(n.1) == most);
            a.name = best.map(|n| n.0).unwrap_or_default();
        }
        me.all.sort_by_cached_key(|a| text::natural_key(&a.name));
        me.by_key = (me.all.iter().enumerate())
            .map(|(i, a)| (a.key.clone(), i))
            .collect();
        me
    }

    /// Every artist.
    pub fn all(&self) -> &[Artist] {
        &self.all
    }

    /// The artist called `name`, in any letter case.
    pub fn find(&self, name: &str) -> Option<&Artist> {
        self.all.get(*self.by_key.get(&fold(name))?)
    }

    /// Where the artists that this library has are in `name`, a song's
    /// artist (byte ranges).
    pub fn credits(&self, name: &str) -> Vec<Range<usize>> {
        let mut v = self.parts(name);
        v.retain(|r| self.by_key.contains_key(&fold(&name[r.clone()])));
        v
    }

    /// The artists that `name` lists.
    fn parts(&self, name: &str) -> Vec<Range<usize>> {
        let main = main_part(name);
        let known = |r: &Range<usize>| self.known.contains(&fold(&name[r.clone()]));
        let mut out = Vec::new();
        for side in sides(name, main.clone()) {
            let several = split(name, side.clone(), false);
            let commas = !name[side.clone()].contains([';', '；', '、', '､']);
            if several.len() > 1
                && commas
                && looks_like_one(name, &several)
                && !several.iter().all(known)
            {
                let s = &name[side.clone()];
                let from = side.start + (s.len() - s.trim_start().len());
                out.push(from..from + s.trim().len());
            } else {
                out.extend(several);
            }
        }
        // "(feat. B & C)": after the word.
        let rest = &name[main.end..];
        let word = rest.find(char::is_alphabetic).unwrap_or(rest.len());
        let names = rest[word..].find(|c: char| !c.is_alphabetic());
        if let Some(n) = names {
            let end = name.trim_end_matches([')', ']', '）', ' ']).len();
            let from =
                main.end + word + n + rest[word + n..].chars().next().map_or(0, char::len_utf8);
            if from < end {
                for side in sides(name, from..end) {
                    out.extend(split(name, side, true).into_iter().filter(known));
                }
            }
        }
        out.retain(|r| !r.is_empty());
        out
    }
}

/// Who a song is by: its artist, else its album's.
fn credit(t: &crate::track::TrackInfo) -> &str {
    if t.artist.trim().is_empty() {
        &t.album_artist
    } else {
        &t.artist
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(known: &[&str], name: &str) -> Vec<String> {
        let a = Artists {
            known: known.iter().map(|k| fold(k)).collect(),
            ..Artists::default()
        };
        (a.parts(name).into_iter().map(|r| name[r].to_owned())).collect()
    }

    #[test]
    fn who_a_name_lists() {
        for (known, name, want) in [
            (&[][..], "Adele", &["Adele"][..]),
            (&[], "  Adele ", &["Adele"]),
            (&[], "", &[]),
            (&[], " , ", &[]),
            (&[], "A, B", &["A", "B"]),
            (&[], "A; B、周杰伦，C", &["A", "B", "周杰伦", "C"]),
            (&[], "10,000 Maniacs", &["10,000 Maniacs"]),
            (&[], "Tyler, The Creator", &["Tyler, The Creator"]),
            (&["Earth"], "Earth, Wind & Fire", &["Earth, Wind & Fire"]),
            (
                &["Daft Punk", "the weeknd"],
                "Daft Punk, The Weeknd",
                &["Daft Punk", "The Weeknd"],
            ),
            (&[], "Simon & Garfunkel", &["Simon & Garfunkel"]),
            (&[], "AC/DC", &["AC/DC"]),
            (&[], "Eminem feat. Dido", &["Eminem"]),
            (&["Dido"], "Eminem feat. Dido", &["Eminem", "Dido"]),
            (
                &["Dido", "X"],
                "Eminem (ft. X & Dido)",
                &["Eminem", "X", "Dido"],
            ),
            (&[], "Eminem feat.", &["Eminem"]),
            (
                &["Kevin"],
                "DJ Sanny J Vs. Sonny Aka Feat. Kevin",
                &["DJ Sanny J", "Sonny Aka", "Kevin"],
            ),
            (&[], "A vs B, C VERSUS D", &["A", "B", "C", "D"]),
            (&["B", "C"], "A feat. B vs. C", &["A", "B", "C"]),
            (
                &[],
                "Tyler, The Creator vs. 林 ",
                &["Tyler, The Creator", "林"],
            ),
            (&[], "Vs. Them", &["Vs. Them"]),
            (&[], "Us vs.", &["Us vs."]),
            (&[], "Elvs Canvs", &["Elvs Canvs"]),
        ] {
            assert_eq!(parts(known, name), want, "{name:?}");
        }
    }
}
