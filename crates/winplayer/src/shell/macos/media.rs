//! Media keys and the system's Now Playing display (Control Center, the lock
//! screen, headphones): `MPRemoteCommandCenter` brings the keys,
//! `MPNowPlayingInfoCenter` is told what plays. The counterpart of the
//! Windows media flyout. The system counts the position on by itself from
//! the last one it was given, so it is told only of real changes
//! ([`Told::is_news`]).

use std::cell::RefCell;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_app_kit::NSImage;
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSMutableDictionary, NSNumber, NSString};
use objc2_media_player::{
    MPChangePlaybackPositionCommandEvent, MPMediaItemArtwork, MPMediaItemPropertyAlbumTitle,
    MPMediaItemPropertyArtist, MPMediaItemPropertyArtwork, MPMediaItemPropertyPlaybackDuration,
    MPMediaItemPropertyTitle, MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyElapsedPlaybackTime,
    MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommand,
    MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};
use wp_audio::engine::PlayState;

use super::{Emit, Event, NowPlaying};
use crate::app::Command;
use crate::shell::desktop::Told;

pub(super) struct Media {
    /// The commands we answer, with what stops that.
    commands: Vec<(Retained<MPRemoteCommand>, Retained<AnyObject>)>,
    told: RefCell<Told>,
    emit: Emit,
}

impl Media {
    pub(super) fn new(emit: &Emit) -> Media {
        // SAFETY: plain getters of the framework.
        let center = unsafe { MPRemoteCommandCenter::sharedCommandCenter() };
        let mut m = Media {
            commands: Vec::new(),
            told: RefCell::default(),
            emit: emit.clone(),
        };
        // SAFETY: as above.
        unsafe {
            m.on(center.togglePlayPauseCommand(), Command::PlayPause);
            m.on(center.playCommand(), Command::Play);
            m.on(center.pauseCommand(), Command::Pause);
            m.on(center.stopCommand(), Command::Stop);
            m.on(center.nextTrackCommand(), Command::Next);
            m.on(center.previousTrackCommand(), Command::Prev);
        }
        // SAFETY: as above; the superclass of the command.
        let position = unsafe { center.changePlaybackPositionCommand() };
        m.answer(Retained::into_super(position), |e| {
            let e = e.downcast_ref::<MPChangePlaybackPositionCommandEvent>()?;
            // SAFETY: a plain getter.
            Some(Event::SeekTo(unsafe { e.positionTime() }))
        });
        m
    }

    fn on(&mut self, command: Retained<MPRemoteCommand>, c: Command) {
        self.answer(command, move |_| Some(Event::Command(c)));
    }

    fn answer(
        &mut self,
        command: Retained<MPRemoteCommand>,
        event: impl Fn(&MPRemoteCommandEvent) -> Option<Event> + Send + 'static,
    ) {
        let emit = self.emit.clone();
        let handler = RcBlock::new(move |e: NonNull<MPRemoteCommandEvent>| {
            // SAFETY: the event is alive during the call.
            match event(unsafe { e.as_ref() }) {
                Some(e) => {
                    emit(e);
                    MPRemoteCommandHandlerStatus::Success
                }
                None => MPRemoteCommandHandlerStatus::CommandFailed,
            }
        });
        // SAFETY: the block only uses what may be used on any thread
        // (`Emit`, and `event`, which is `Send`).
        let token = unsafe {
            command.setEnabled(true);
            command.addTargetWithHandler(&handler)
        };
        self.commands.push((command, token));
    }

    /// The next [`update`](Self::update) is passed on in any case.
    pub(super) fn jumped(&self) {
        self.told.borrow_mut().forget();
    }

    /// Tells the system, if it does not know (`force`: anyway).
    pub(super) fn update(&self, now: &NowPlaying, force: bool) {
        let at = Instant::now();
        if !self.told.borrow_mut().is_news(now, at) && !force {
            return;
        }
        // SAFETY: a plain getter of the framework.
        let center = unsafe { MPNowPlayingInfoCenter::defaultCenter() };
        let Some(t) = &now.track else {
            // SAFETY: no dictionary, a state.
            unsafe {
                center.setNowPlayingInfo(None);
                center.setPlaybackState(MPNowPlayingPlaybackState::Stopped);
            }
            return;
        };
        let playing = now.state == PlayState::Playing;
        let info = NSMutableDictionary::<NSString, AnyObject>::new();
        let text = |key: &'static NSString, s: &str| {
            if !s.is_empty() {
                info.insert(key, &*NSString::from_str(s));
            }
        };
        let number = |key: &'static NSString, v: f64| {
            info.insert(key, &*NSNumber::new_f64(v));
        };
        // SAFETY: constants of the framework.
        unsafe {
            text(MPMediaItemPropertyTitle, &t.title);
            text(MPMediaItemPropertyArtist, &t.artist);
            text(MPMediaItemPropertyAlbumTitle, &t.album);
            if t.length > 0.0 {
                number(MPMediaItemPropertyPlaybackDuration, t.length);
            }
            number(
                MPNowPlayingInfoPropertyElapsedPlaybackTime,
                now.position.max(0.0),
            );
            number(
                MPNowPlayingInfoPropertyPlaybackRate,
                f64::from(u8::from(playing)),
            );
            if let Some(a) = t.art.as_deref().and_then(artwork) {
                info.insert(MPMediaItemPropertyArtwork, &*a);
            }
        }
        // SAFETY: every value has the type its key asks for.
        unsafe {
            center.setNowPlayingInfo(Some(&info));
            center.setPlaybackState(match now.state {
                PlayState::Playing => MPNowPlayingPlaybackState::Playing,
                PlayState::Paused => MPNowPlayingPlaybackState::Paused,
                PlayState::Stopped => MPNowPlayingPlaybackState::Stopped,
            });
        }
    }
}

/// The picture in a file (a cached thumbnail) for the system to show.
fn artwork(path: &str) -> Option<Retained<MPMediaItemArtwork>> {
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))?;
    let size: CGSize = image.size();
    let give = RcBlock::new(move |_wanted: CGSize| NonNull::from(&*image));
    // SAFETY: the block returns a valid image: the artwork keeps the block,
    // and that the image, which nobody changes, so that it may be drawn on
    // any thread.
    Some(unsafe {
        MPMediaItemArtwork::initWithBoundsSize_requestHandler(
            MPMediaItemArtwork::alloc(),
            size,
            &give,
        )
    })
}

impl Drop for Media {
    fn drop(&mut self) {
        for (command, token) in &self.commands {
            // SAFETY: what `addTargetWithHandler` returned for this command.
            unsafe { command.removeTarget(Some(token)) };
        }
        self.update(&NowPlaying::default(), true);
    }
}
