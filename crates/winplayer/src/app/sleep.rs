//! The sleep timer (Settings ▾ → "Sleep timer"): pauses the music after some
//! minutes, or stops it at the end of the song. For this once: it is not
//! kept in the settings, and gone when it has done its work.
//!
//! * **Minutes**: the one-shot [`Timer::Sleep`]. Music that does not play
//!   then stays as it is.
//! * **End of the song**: the engine is told of no next song
//!   (`App::update_upcoming`), so it plays the song out and stops; the next
//!   one is made the current one, ready for Play. If the engine had taken the
//!   next song already, that one is paused as it starts. Another song chosen
//!   by the user does not end it: then that one is the last.

use std::time::{Duration, Instant};

use super::*;

/// What the sleep timer waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sleep {
    /// The time it was set for, in minutes, and when that is over.
    At(u32, Instant),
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
            Sleep::SongEnd => None,
        }
    }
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
            _ => None,
        };
        self.host.set_timer(Timer::Sleep, ms);
        self.update_upcoming();
        self.emit(AppEvent::SettingsChanged);
    }

    pub(super) fn on_sleep_timer(&mut self) {
        let due = matches!(self.sleep, Some(Sleep::At(..)));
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
