//! "Update" in the banner: downloads the new version on a worker thread
//! ([`crate::update::install`]) and, when it is in place, saves everything
//! and quits; `main` then starts it ([`crate::update::restart`]). Nothing of
//! this runs without a click. Windows and Linux; elsewhere the banner only
//! has "Download".

use std::sync::Arc;

use wp_audio::engine::PlayState;

use super::{keys, lock, App, AppEvent, Background, Timer, Wake};
use crate::update::install::{self, Exchanged, Job, Order, Stop};
use crate::update::restart::{Restart, Session};
use crate::update::{Failure, Step};

/// How long the new version has to run before it says so and the old one is
/// deleted.
pub const SETTLE_DELAY_MS: u32 = 2000;

/// What the worker thread answers.
pub(super) type Answer = Result<Exchanged, Stop>;

/// The App's part of an update.
#[derive(Debug, Default)]
pub(super) struct Updating {
    /// The one under way.
    job: Option<Arc<Job>>,
    /// Why the last one did not work.
    pub(super) failure: Option<Failure>,
    /// The program has been exchanged.
    restart: Option<Restart>,
    /// This run was started by an update.
    after: Option<Session>,
    /// [`Timer::Settled`] is to delete what an update left.
    leftovers: bool,
}

impl Updating {
    pub fn step(&self) -> Step {
        match (&self.restart, &self.job, self.failure) {
            (Some(_), ..) => Step::Restarting,
            (_, Some(job), _) => job.step(),
            (.., Some(f)) => Step::Failed(f),
            _ => Step::Offer,
        }
    }
}

impl App {
    /// The banner's "Update": downloads the new version, puts it in place
    /// and restarts. Does nothing if that is not on offer.
    pub fn install_update(&mut self) {
        if self.quitting
            || self.updating.job.is_some()
            || self.updating.restart.is_some()
            || !self.update_notice().is_some_and(|n| n.install)
        {
            return;
        }
        let Some((cfg, place)) = self
            .update
            .clone()
            .and_then(|c| c.place.clone().map(|p| (c, p)))
        else {
            return;
        };
        self.updating.failure = None;
        let ib = Arc::clone(&self.inbox);
        let job = Arc::new(Job::new(move || ib.wake(Wake::Update)));
        let (ib, mine) = (Arc::clone(&self.inbox), Arc::clone(&job));
        let thread = std::thread::Builder::new().name("wp-install".into());
        let started = thread.spawn(move || {
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let order = Order {
                    place: &place,
                    url: &cfg.url,
                    current: &cfg.current,
                    fetcher: &*cfg.fetcher,
                    version_of: &*cfg.version_of,
                };
                install::run(&order, &mine)
            }));
            let answer = answer.unwrap_or_else(|_| {
                mine.cancel();
                Err(Stop::Failed(Failure::NoAccess))
            });
            lock(&ib.install).push((mine, answer));
            ib.wake(Wake::Update);
        });
        if started.is_ok() {
            self.updating.job = Some(job);
        } else {
            self.updating.failure = Some(Failure::NoAccess);
        }
        self.emit(AppEvent::UpdateChanged);
    }

    /// The × while it downloads. (Too late once the program is exchanged.)
    pub fn cancel_update(&mut self) {
        if self.updating.step() == Step::Restarting {
            return;
        }
        if self.updating.job.as_ref().is_some_and(|j| j.cancel()) {
            self.updating.job = None;
            self.emit(AppEvent::UpdateChanged);
        }
    }

    /// The program ends: no half a download stays behind. If the program is
    /// being exchanged right now, that is waited for.
    pub(super) fn end_update(&mut self) {
        if let Some(job) = self.updating.job.take() {
            job.cancel();
        }
    }

    /// A check found `version`: what failed yesterday may work today, except
    /// that a version that does not start here never will.
    pub(super) fn forget_update_failure(&mut self, version: &str) {
        let same = self.settings.get(keys::UPDATE_SEEN) == Some(version);
        if !(same && self.updating.failure == Some(Failure::WontStart)) {
            self.updating.failure = None;
        }
    }

    pub(super) fn on_install_progress(&mut self) {
        let answers = std::mem::take(&mut *lock(&self.inbox.install));
        for (job, answer) in answers {
            // (One that was cancelled may still answer.)
            if !(self.updating.job.as_ref()).is_some_and(|j| Arc::ptr_eq(j, &job)) {
                continue;
            }
            self.updating.job = None;
            match answer {
                Err(Stop::Cancelled) => {}
                Err(Stop::Failed(f)) => self.updating.failure = Some(f),
                Ok(exchanged) => return self.restart_for_update(exchanged),
            }
            self.emit(AppEvent::UpdateChanged);
        }
        if self.updating.job.is_some() {
            self.emit(AppEvent::UpdateChanged);
        }
    }

    fn restart_for_update(&mut self, exchanged: Exchanged) {
        let Some(place) = self.update.as_ref().and_then(|c| c.place.clone()) else {
            return;
        };
        self.updating.restart = Some(Restart {
            exchanged,
            place,
            session: Session {
                playing: self.state() == PlayState::Playing,
                mini: self.nav.mini,
                ..Session::default()
            },
        });
        self.quit(); // saves the song, the position, the lists
    }

    /// The restart to carry out as the last thing, if the App quit for one.
    pub fn take_restart(&mut self) -> Option<Restart> {
        self.updating.restart.take()
    }

    /// This run was started by an update ([`Session::take`]). Call it before
    /// the screens are made and before [`start`](Self::start).
    pub fn after_update(&mut self, s: Session) {
        self.nav.mini = s.mini;
        if s.failed {
            self.updating.failure = Some(Failure::WontStart);
        }
        self.updating.after = Some(s);
    }

    /// The song comes back whatever "Resume" says.
    pub(super) fn is_after_update(&self) -> bool {
        self.updating.after.is_some()
    }

    /// The end of [`start`](Self::start).
    pub(super) fn go_on_after_update(&mut self) {
        let place = self.update.as_ref().and_then(|c| c.place.as_ref());
        self.updating.leftovers = place.is_some_and(|p| !install::leftovers(&p.program).is_empty());
        if self.updating.after.is_some_and(|s| s.playing) && self.resume.is_some() {
            // (It was announced when it started.)
            self.noticed_id = self.queue.current_id();
            self.play_pause();
        }
        if self.updating.after.is_some() || self.updating.leftovers {
            self.host.set_timer(Timer::Settled, Some(SETTLE_DELAY_MS));
        }
    }

    /// The new version has run for a moment.
    pub(super) fn on_settled_timer(&mut self) {
        self.host.set_timer(Timer::Settled, None);
        if let Some(s) = self.updating.after {
            s.confirm();
            // It started hidden, and there is no tray to bring it back.
            let tray = matches!(
                self.host.background(),
                Some(Background::Tray | Background::Dock)
            );
            if s.away == Some(Background::Tray) && !tray {
                self.emit(AppEvent::ShowWindow);
            }
        }
        if std::mem::take(&mut self.updating.leftovers) {
            if let Some(p) = self.update.as_ref().and_then(|c| c.place.as_ref()) {
                install::clean_up_soon(p.program.clone());
            }
        }
    }
}
