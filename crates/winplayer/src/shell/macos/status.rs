//! WinPlayer in the menu bar, the counterpart of the Windows tray icon: a
//! template image (the system colours it for a light or dark menu bar), a
//! tooltip with the track, and the tray's menu, which a click opens, as is
//! usual for menu-bar items. Beside the image the song's title, and right of
//! it, if the user wants them, Previous, Play / Pause and Next
//! ([`super::super::menubar`] says what is to be seen).
//!
//! Every button is a status item of its own. One item can hold several
//! controls as subviews, but since macOS 27 the menu bar no longer tells them
//! apart: it reports a click anywhere as one at the item's middle. An item
//! with an action is what AppKit documents, on every version; with it come
//! the tooltip, the disabled look and VoiceOver.
//!
//! The items are made when the event loop runs, a moment after
//! [`Status::new`]: one made before the app has finished launching may
//! never appear. A new one goes to the left of those there are, so they are
//! made from right to left, and all anew when the buttons come or go. Where
//! the user drags them (with Command) is kept.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{sel, AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSAccessibility, NSCellImagePosition, NSFont, NSImage, NSLineBreakMode, NSMenu, NSMenuItem,
    NSSquareStatusItemLength, NSStatusBar, NSStatusBarButton, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{ns_string, NSData, NSSize, NSString, NSUserDefaults};

use super::menu::{self, Target};
use super::tr;
use crate::app::Command;
use crate::shell::desktop::NowPlaying;
use crate::shell::menubar::{state, Look, State};

/// The note of the app's icon, black on nothing, 36 × 36 pixels
/// (`packaging/macos/icons/render.sh`).
const IMAGE: &[u8] = include_bytes!("../../../res/tray-mac.png");
/// Its size in points: the usual one of menu-bar images.
const SIZE: f64 = 18.0;
/// Widest note and title together (points): about 180 for the title.
const WIDEST: f64 = 204.0;
/// Width of a button (points); it is as high as the menu bar.
const BUTTON: f64 = 22.0;

struct Items {
    note: Retained<NSStatusItem>,
    /// Play / Pause in the note's menu.
    play: Retained<NSMenuItem>,
    /// Previous, Play / Pause, Next.
    buttons: Vec<Retained<NSStatusItem>>,
}

impl Drop for Items {
    fn drop(&mut self) {
        remove(&self.note);
        self.buttons.iter().for_each(|i| remove(i));
    }
}

/// Takes `item` away, but keeps the place the user dragged it to: AppKit
/// saves it under the item's name, but forgets it when the item is removed,
/// also when the app quits. (The key is not documented. Where a system does
/// not use it, this changes nothing.)
fn remove(item: &NSStatusItem) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(&format!(
        "NSStatusItem Preferred Position {}",
        item.autosaveName()
    ));
    let place = defaults.objectForKey(&key);
    NSStatusBar::systemStatusBar().removeStatusItem(item);
    if let Some(place) = place {
        // SAFETY: a value that came from there.
        unsafe { defaults.setObject_forKey(Some(&place), &key) };
    }
}

pub(super) struct Status {
    mtm: MainThreadMarker,
    items: RefCell<Option<Items>>,
    /// Whether it was tried to make them.
    made: Cell<bool>,
    /// Kept for the menu's items and the buttons, which hold it weakly.
    target: Retained<Target>,
    look: Cell<Look>,
    state: RefCell<State>,
    zh: Cell<bool>,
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
            items: RefCell::new(None),
            made: Cell::new(false),
            target,
            look: Cell::default(),
            state: RefCell::default(),
            zh: Cell::new(zh),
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
        !self.made.get()
            || self
                .items
                .borrow()
                .as_ref()
                .is_some_and(|i| i.note.isVisible())
    }

    /// Takes effect with the next [`update`](Self::update).
    pub(super) fn set_look(&self, look: Look) {
        self.look.set(look);
    }

    /// The player may have changed.
    pub(super) fn update(&self, now: &NowPlaying) {
        let new = state(self.look.get(), now);
        if *self.state.borrow() == new {
            return;
        }
        let old = self.state.replace(new);
        if self.items.borrow().is_none() {
            return; // (Not yet: `create` shows it.)
        }
        if old.buttons != self.state.borrow().buttons {
            self.create();
        } else {
            self.show();
        }
    }

    pub(super) fn set_language(&self, zh: bool) {
        if self.zh.replace(zh) == zh {
            return;
        }
        if let Some(items) = self.items.borrow_mut().as_mut() {
            let (menu, play) = self.menu();
            items.note.setMenu(Some(&menu));
            items.play = play;
        }
        self.show();
    }

    fn create(&self) {
        // The old ones go first, for their place and their names.
        self.items.replace(None);
        let bar = NSStatusBar::systemStatusBar();
        let mut buttons = Vec::new();
        let with_buttons = self.state.borrow().buttons;
        if with_buttons {
            for (c, name) in [
                (Command::Next, "WinPlayerNext"),
                (Command::PlayPause, "WinPlayerPlay"),
                (Command::Prev, "WinPlayerPrevious"),
            ] {
                let item = bar.statusItemWithLength(BUTTON);
                // Where the user drags it is remembered under this name.
                item.setAutosaveName(Some(&NSString::from_str(name)));
                if let Some(b) = item.button(self.mtm) {
                    let target: &AnyObject = &self.target;
                    b.setImagePosition(NSCellImagePosition::ImageOnly);
                    b.setTag(c.code() as isize);
                    // SAFETY: `Target` has this action method. The button
                    // holds it weakly; we keep it.
                    unsafe {
                        b.setTarget(Some(target));
                        b.setAction(Some(sel!(wpCommand:)));
                    }
                }
                buttons.insert(0, item);
            }
        }
        let note = bar.statusItemWithLength(NSSquareStatusItemLength);
        if with_buttons {
            // (Without them the place is the one of versions without them.)
            note.setAutosaveName(Some(ns_string!("WinPlayerNote")));
        }
        if let Some(b) = note.button(self.mtm) {
            if let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(IMAGE))
            {
                image.setSize(NSSize::new(SIZE, SIZE));
                image.setTemplate(true);
                b.setImage(Some(&image));
            }
            b.setFont(Some(&NSFont::menuBarFontOfSize(0.0)));
            b.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        }
        let (menu, play) = self.menu();
        note.setMenu(Some(&menu));
        self.items.replace(Some(Items {
            note,
            play,
            buttons,
        }));
        self.show();
    }

    /// Play / Pause, Previous, Next | Show | Quit, as in the Windows tray;
    /// and the first of them.
    fn menu(&self) -> (Retained<NSMenu>, Retained<NSMenuItem>) {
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
        (m, play)
    }

    fn play_title(&self) -> Retained<NSString> {
        if self.state.borrow().playing {
            tr(self.zh.get(), "Pause", "暂停")
        } else {
            tr(self.zh.get(), "Play", "播放")
        }
    }

    /// Makes the items there are show the state.
    fn show(&self) {
        let (items, s) = (self.items.borrow(), self.state.borrow());
        let Some(items) = items.as_ref() else { return };
        let zh = self.zh.get();
        items.play.setTitle(&self.play_title());
        if let Some(b) = items.note.button(self.mtm) {
            self.show_note(&items.note, &b, &s);
        }
        let looks = [
            (tr(zh, "Previous", "上一首"), "backward.fill"),
            (
                self.play_title(),
                if s.playing { "pause.fill" } else { "play.fill" },
            ),
            (tr(zh, "Next", "下一首"), "forward.fill"),
        ];
        for ((item, (name, symbol)), on) in items.buttons.iter().zip(looks).zip(s.enabled) {
            let Some(b) = item.button(self.mtm) else {
                continue;
            };
            // (A symbol is a template image, and there since macOS 11.)
            b.setImage(
                NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(symbol),
                    Some(&name),
                )
                .as_deref(),
            );
            b.setEnabled(on);
            b.setAccessibilityLabel(Some(&name));
            let tip = match &s.tip {
                Some(t) => NSString::from_str(&format!("{name}\n{t}")),
                None => name,
            };
            b.setToolTip(Some(&tip));
        }
    }

    fn show_note(&self, item: &NSStatusItem, b: &NSStatusBarButton, s: &State) {
        b.setToolTip(Some(&NSString::from_str(
            s.tip.as_deref().unwrap_or("WinPlayer"),
        )));
        b.setAccessibilityLabel(Some(&NSString::from_str(&match &s.tip {
            Some(t) => format!("WinPlayer, {t}"),
            None => "WinPlayer".to_owned(),
        })));
        let title = s.title.as_deref().unwrap_or("");
        b.setTitle(&NSString::from_str(title));
        if title.is_empty() {
            b.setImagePosition(NSCellImagePosition::ImageOnly);
            item.setLength(NSSquareStatusItemLength);
            return;
        }
        b.setImagePosition(NSCellImagePosition::ImageLeading);
        // As wide as its text, up to a point; the button cuts the rest.
        item.setLength(if b.intrinsicContentSize().width > WIDEST {
            WIDEST
        } else {
            NSVariableStatusItemLength
        });
    }
}
