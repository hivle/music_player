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

    /// The minute of the day it was set for.
    pub fn minute_of_day(&self) -> Option<u32> {
        match self {
            Sleep::Clock(end) => Some(minute_of(*end)),
            _ => None,
        }
    }

    /// The minute of the day to offer: about an hour from now.
    pub fn offered_minute() -> u32 {
        let now = unix_now();
        let past = i64::from(local_time(now).minute % 30) * 60;
        minute_of(now - past + 5400)
    }

    /// The next time (Unix seconds) the clock shows this minute of the day.
    pub fn next_clock(minute: u32) -> i64 {
        next_time(minute, unix_now(), minute_of)
    }
}

fn minute_of(unix: i64) -> u32 {
    let l = local_time(unix);
    l.hour * 60 + l.minute
}

fn clock_text(unix: i64) -> String {
    let l = local_time(unix);
    format!("{:02}:{:02}", l.hour, l.minute)
}

/// Minutes of a day.
const DAY: i64 = 24 * 60;

/// [`Sleep::next_clock`]; `minute_of` gives the minute of the local day.
fn next_time(minute: u32, now: i64, minute_of: impl Fn(i64) -> u32) -> i64 {
    let minute = i64::from(minute);
    let wait = match (minute - i64::from(minute_of(now))).rem_euclid(DAY) {
        0 => DAY,
        w => w,
    };
    let t = now - now.rem_euclid(60) + wait * 60;
    // The clocks change until then: by the difference. (A time that they
    // skip: as long from now as it looked.)
    let off = (i64::from(minute_of(t)) - minute + DAY / 2).rem_euclid(DAY) - DAY / 2;
    let there = t - off * 60;
    if i64::from(minute_of(there)) == minute && there > now {
        there
    } else {
        t
    }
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
