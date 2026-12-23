//! The menu-bar item, the counterpart of the Windows tray icon: a template
//! image (the system colours it for a light or dark menu bar), a tooltip
//! with the track, and the tray's menu, which a click opens, as is usual
//! for menu-bar items.
//!
//! The item is made when the event loop runs, a moment after
//! [`Status::new`]: one made before the app has finished launching may
//! never appear.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuItem, NSSquareStatusItemLength, NSStatusBar, NSStatusItem,
};
use objc2_foundation::{ns_string, NSData, NSSize, NSString};

use super::menu::{self, Target};
use super::tr;
use crate::app::Command;

/// The note of the app's icon, black on nothing, 36 × 36 pixels
/// (`packaging/macos/icons/render.sh`).
const IMAGE: &[u8] = include_bytes!("../../../res/tray-mac.png");
/// Its size in points: the usual one of menu-bar images.
const SIZE: f64 = 18.0;

pub(super) struct Status {
    mtm: MainThreadMarker,
    item: RefCell<Option<Retained<NSStatusItem>>>,
    /// Whether it was tried to make it.
    made: Cell<bool>,
    /// Kept for the menu's items, which hold it weakly.
    target: Retained<Target>,
    play: RefCell<Option<Retained<NSMenuItem>>>,
    playing: Cell<bool>,
    zh: Cell<bool>,
    tip: RefCell<Option<String>>,
}

impl Status {
    /// `lost` is called if there is none after all.
    pub(super) fn new(
        mtm: MainThreadMarker,
        target: Retained<Target>,
        zh: bool,
        lost: impl FnOnce() + 'static,
    ) -> Rc<Status> {
        let s = Rc::new(Status {
            mtm,
            item: RefCell::new(None),
            made: Cell::new(false),
            target,
            play: RefCell::new(None),
            playing: Cell::new(false),
            zh: Cell::new(zh),
            tip: RefCell::new(None),
        });
        let weak = Rc::downgrade(&s);
        wp_ui::window::defer(move || {
            if let Some(s) = weak.upgrade() {
                s.create();
                s.made.set(true);
                if !s.is_there() {
                    lost();
                }
            }
        });
        s
    }

    /// The item is in the menu bar, or about to be. (It may still be behind
    /// a notch: nothing tells.)
    pub(super) fn is_there(&self) -> bool {
        !self.made.get() || self.item.borrow().as_ref().is_some_and(|i| i.isVisible())
    }

    fn create(&self) {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        let Some(button) = item.button(self.mtm) else {
            return;
        };
        match NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(IMAGE)) {
            Some(image) => {
                image.setSize(NSSize::new(SIZE, SIZE));
                image.setTemplate(true);
                button.setImage(Some(&image));
            }
            None => button.setTitle(ns_string!("\u{266A}")),
        }
        *self.item.borrow_mut() = Some(item);
        self.set_menu();
        self.show_tip();
    }

    /// Play / Pause, Previous, Next | Show | Quit, as in the Windows tray.
    fn set_menu(&self) {
        let item = self.item.borrow();
        let Some(item) = item.as_ref() else { return };
        let (mtm, zh) = (self.mtm, self.zh.get());
        let none = ns_string!("");
        let add = |m: &NSMenu, title: &NSString, c| {
            let i = menu::command(mtm, title, c, none, &self.target);
            m.addItem(&i);
            i
        };
        let m = NSMenu::new(mtm);
        let play = add(&m, &self.play_title(), Command::PlayPause);
        add(&m, &tr(zh, "Previous", "上一首"), Command::Prev);
        add(&m, &tr(zh, "Next", "下一首"), Command::Next);
        m.addItem(&NSMenuItem::separatorItem(mtm));
        add(
            &m,
            &tr(zh, "Show WinPlayer", "显示 WinPlayer"),
            Command::ShowWindow,
        );
        m.addItem(&NSMenuItem::separatorItem(mtm));
        add(&m, &tr(zh, "Quit", "退出"), Command::Exit);
        *self.play.borrow_mut() = Some(play);
        item.setMenu(Some(&m));
    }

    fn play_title(&self) -> Retained<NSString> {
        if self.playing.get() {
            tr(self.zh.get(), "Pause", "暂停")
        } else {
            tr(self.zh.get(), "Play", "播放")
        }
    }

    pub(super) fn set_playing(&self, on: bool) {
        if self.playing.replace(on) != on {
            if let Some(i) = self.play.borrow().as_ref() {
                i.setTitle(&self.play_title());
            }
        }
    }

    pub(super) fn set_language(&self, zh: bool) {
        if self.zh.replace(zh) != zh {
            self.set_menu();
        }
    }

    /// "Title – Artist", or `None` when nothing is loaded.
    pub(super) fn set_tip(&self, tip: Option<String>) {
        if *self.tip.borrow() != tip {
            *self.tip.borrow_mut() = tip;
            self.show_tip();
        }
    }

    fn show_tip(&self) {
        let item = self.item.borrow();
        if let Some(b) = item.as_ref().and_then(|i| i.button(self.mtm)) {
            let tip = self.tip.borrow();
            let tip = NSString::from_str(tip.as_deref().unwrap_or("WinPlayer"));
            b.setToolTip(Some(&tip));
        }
    }
}

impl Drop for Status {
    fn drop(&mut self) {
        if let Some(i) = self.item.borrow_mut().take() {
            NSStatusBar::systemStatusBar().removeStatusItem(&i);
        }
    }
}
