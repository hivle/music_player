//! The sleep timer (Settings ▾ → "Sleep timer"): pauses the music after some
//! minutes or at a time of day, or stops it at the end of the song. For this once: it is not
//! kept in the settings, and gone when it has done its work.
//!
//! * **Minutes**: the one-shot [`Timer::Sleep`]. Music that does not play
//!   then stays as it is.
//! * **Time of day**: the same timer, but the clock counts: it looks once a
//!   minute, as timers stand still while the computer sleeps and the clock
//!   may be set.
//! * **End of the song**: the engine is told of no next song
//!   (`App::update_upcoming`), so it plays the song out and stops; the next
//!   one is made the current one, ready for Play. If the engine had taken the
//!   next song already, that one is paused as it starts. Another song chosen
//!   by the user does not end it: then that one is the last.

use std::time::{Duration, Instant};

use super::*;
use crate::shell::local_time;

/// What the sleep timer waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sleep {
    /// The time it was set for, in minutes, and when that is over.
    At(u32, Instant),
    /// A time of day (Unix seconds).
    Clock(i64),
    /// The end of the song that plays.
    SongEnd,
}

impl Sleep {
    /// The choices of minutes.
    pub const MINUTES: [u32; 4] = [15, 30, 60, 90];

    /// The minutes left, the one begun counted.
    pub fn minutes_left(&self) -> Option<u64> {
        match self {
            Sleep::At(_, end) => {
                let left = end.saturating_duration_since(Instant::now());
                Some(left.as_millis().div_ceil(60_000).max(1) as u64)
            }
            Sleep::Clock(end) => Some(((end - unix_now()).max(1) as u64).div_ceil(60)),
            Sleep::SongEnd => None,
        }
    }

    /// The time of day it was set for, as the player writes times.
    pub fn clock(&self) -> Option<String> {
        match self {
            Sleep::Clock(end) => Some(clock_text(*end)),
            _ => None,
        }
    }

    /// What to offer for a time of day: about an hour from now.
    pub fn offered_clock() -> String {
        let now = unix_now();
        let past = i64::from(local_time(now).minute % 30) * 60;
        clock_text(now - past + 5400)
    }

    /// The next time the clock shows what was typed ("23:30", "11:30 pm",
    /// "1130", "11"), or `None` if that is no time. Without "am" or "pm" a
    /// time up to 12:59 is the next of both, unless it starts with a 0.
    pub fn next_clock(typed: &str) -> Option<i64> {
        next_time(typed, unix_now(), |t| {
            let l = local_time(t);
            l.hour * 60 + l.minute
        })
    }
}

fn clock_text(unix: i64) -> String {
    let l = local_time(unix);
    format!("{:02}:{:02}", l.hour, l.minute)
}

/// Minutes of a day.
const DAY: i64 = 24 * 60;

/// [`Sleep::next_clock`]; `minute_of` gives the minute of the local day.
fn next_time(typed: &str, now: i64, minute_of: impl Fn(i64) -> u32) -> Option<i64> {
    let (minute, both) = parse_clock(typed)?;
    let this_minute = now - now.rem_euclid(60);
    let from = i64::from(minute_of(now));
    let after = |m: i64| {
        let wait = match (m - from).rem_euclid(DAY) {
            0 => DAY,
            w => w,
        };
        let t = this_minute + wait * 60;
        // The clocks change until then: by the difference.
        let off = (i64::from(minute_of(t)) - m + DAY / 2).rem_euclid(DAY) - DAY / 2;
        t - off * 60
    };
    let minute = i64::from(minute);
    let one = after(minute);
    Some(if both {
        one.min(after((minute + DAY / 2) % DAY))
    } else {
        one
    })
}

/// The minute of the day, and whether the one 12 hours later is meant too.
fn parse_clock(typed: &str) -> Option<(u32, bool)> {
    // Fullwidth characters as plain ones (Chinese keyboards).
    let mut s: String = typed
        .chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => (c as u32 - 0xFEE0) as u8 as char,
            c => c,
        })
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    let mut pm = None;
    for (word, is_pm) in [
        ("a.m.", false),
        ("p.m.", true),
        ("am", false),
        ("pm", true),
        ("上午", false),
        ("早上", false),
        ("凌晨", false),
        ("下午", true),
        ("晚上", true),
    ] {
        let rest = s.strip_suffix(word).or_else(|| s.strip_prefix(word));
        if let Some(rest) = rest.map(str::to_owned) {
            s = rest;
            pm = Some(is_pm);
            break;
        }
    }
    let s = s.replace(['点', '.'], ":").replace('分', "");
    let (h, m) = match s.split_once(':') {
        Some((h, "")) => (h, "0"),
        Some((_, m)) if m.len() != 2 => return None,
        Some(parts) => parts,
        // "2330", "930"
        None if s.is_ascii() && s.len() > 2 => s.split_at(s.len() - 2),
        None => (s.as_str(), "0"),
    };
    let number = |t: &str| {
        let ok = (1..=2).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit());
        ok.then(|| t.parse::<u32>().ok()).flatten()
    };
    let (hour, min) = (number(h)?, number(m)?);
    if min > 59 {
        return None;
    }
    let (hour, both) = match pm {
        // (12 am is midnight, 12 pm noon. "晚上 23:30" is as it says.)
        Some(pm) if (1..=12).contains(&hour) => (hour % 12 + if pm { 12 } else { 0 }, false),
        Some(true) if (13..=23).contains(&hour) => (hour, false),
        Some(_) => return None,
        None if hour == 24 && min == 0 => (0, false),
        None if hour > 23 => return None,
        None => (hour, (1..=12).contains(&hour) && !h.starts_with('0')),
    };
    Some((hour * 60 + min, both))
}

/// Milliseconds to look at the clock again.
fn until(end: i64) -> u32 {
    (end - unix_now()).clamp(1, 60) as u32 * 1000
}

impl App {
    /// The sleep timer, if it is on.
    pub fn sleep(&self) -> Option<Sleep> {
        self.sleep
    }

    /// Pauses the music in `minutes`.
    pub fn sleep_in(&mut self, minutes: u32) {
        let time = Duration::from_secs(u64::from(minutes) * 60);
        self.set_sleep(Some(Sleep::At(minutes, Instant::now() + time)));
    }

    /// Pauses the music at a time of day (Unix seconds).
    pub fn sleep_at(&mut self, time: i64) {
        self.set_sleep(Some(Sleep::Clock(time)));
    }

    /// Stops the music when the song that plays is over.
    pub fn sleep_at_song_end(&mut self) {
        self.set_sleep(Some(Sleep::SongEnd));
    }

    /// No sleep timer.
    pub fn sleep_off(&mut self) {
        self.set_sleep(None);
    }

    fn set_sleep(&mut self, sleep: Option<Sleep>) {
        self.sleep_undone |= self.sleep == Some(Sleep::SongEnd);
        self.sleep_undone &= sleep != Some(Sleep::SongEnd);
        self.sleep = sleep;
        let ms = match sleep {
            Some(Sleep::At(minutes, _)) => Some(minutes * 60_000),
            Some(Sleep::Clock(end)) => Some(until(end)),
            _ => None,
        };
        self.host.set_timer(Timer::Sleep, ms);
        self.update_upcoming();
        self.emit(AppEvent::SettingsChanged);
    }

    pub(super) fn on_sleep_timer(&mut self) {
        let due = match self.sleep {
            Some(Sleep::At(..)) => true,
            Some(Sleep::Clock(end)) => {
                if unix_now() < end {
                    self.host.set_timer(Timer::Sleep, Some(until(end)));
                    return;
                }
                true
            }
            _ => false,
        };
        self.host.set_timer(Timer::Sleep, None);
        if due {
            self.sleep_off();
            if self.state() == PlayState::Playing {
                self.play_pause();
            }
        }
    }

    /// A song has started; not one the user asked for.
    pub(super) fn sleep_at_next_song(&mut self) {
        // (Played to its end already: `PlaybackFinished` comes.)
        if self.sleep == Some(Sleep::SongEnd) && self.state() == PlayState::Playing {
            self.sleep_off();
            self.play_pause();
        }
    }

    /// The engine has stopped by itself: true if it was to.
    pub(super) fn sleep_at_end(&mut self) -> bool {
        // (A song that cannot be played was not the last one: the next is.)
        let failed = self.engine_failed == self.queue.current_id();
        if self.sleep != Some(Sleep::SongEnd) || failed {
            return false;
        }
        self.sleep = None;
        // (Repeat one: the same song.)
        self.queue.advance(self.modes, false);
        self.set_sleep(None);
        self.release_history();
        self.announce_track();
        self.state_changed();
        true
    }
}

#[cfg(test)]
#[path = "tests_sleep.rs"]
mod tests;
