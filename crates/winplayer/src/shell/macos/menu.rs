//! The menu bar, as small as a Mac app can have it: the app's menu (About,
//! Hide, Quit) and Window (Minimize, Close); and what the items of all our
//! menus do. The shortcuts of Close, Minimize, Hide and Quit exist only
//! because these items have them.
//!
//! Quit and Close do not use AppKit's own actions: `terminate:` ends the
//! process instead of the loop, and `performClose:` wants a close button.
//!
//! There is no Edit menu: AppKit would take Command+C and its like from our
//! own text fields. It is put in only while a file dialog is open, whose
//! name field gets these shortcuts from it.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::{ns_string, NSString};
use wp_ui::window::mac;

use super::{tr, Emit, Event};
use crate::app::Command;

pub(super) struct Ivars {
    emit: Emit,
}

define_class!(
    // SAFETY:
    // - The superclass NSObject does not have any subclassing requirements.
    // - `Target` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WPMenuTarget"]
    #[ivars = Ivars]
    /// The target of our menu items.
    pub(super) struct Target;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        /// Of a menu item or a button: its tag is a [`Command::code`].
        // SAFETY: the signature of an action method.
        #[unsafe(method(wpCommand:))]
        fn command(&self, sender: &AnyObject) {
            // SAFETY: menu items and controls both have this getter.
            let tag: isize = unsafe { msg_send![sender, tag] };
            if let Some(c) = usize::try_from(tag).ok().and_then(Command::from_code) {
                (self.ivars().emit)(Event::Command(c));
            }
        }

        // SAFETY: the signature of an action method.
        #[unsafe(method(wpCloseWindow:))]
        fn close_window(&self, _sender: &NSMenuItem) {
            mac::close_key_window();
        }

        // SAFETY: the signature of an action method.
        #[unsafe(method(wpMinimize:))]
        fn minimize(&self, _sender: &NSMenuItem) {
            mac::minimize_key_window();
        }
    }
);

impl Target {
    pub(super) fn new(mtm: MainThreadMarker, emit: Emit) -> Retained<Target> {
        let this = Target::alloc(mtm).set_ivars(Ivars { emit });
        // SAFETY: the designated initialiser of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

/// An item that sends `action` to `target` (`None`: to whatever has the
/// focus, up to the application). `key` is with Command, unless empty.
fn item(
    mtm: MainThreadMarker,
    title: &NSString,
    action: Sel,
    key: &NSString,
    target: Option<&Target>,
) -> Retained<NSMenuItem> {
    // SAFETY: every action here is a method with one object argument.
    let i = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            title,
            Some(action),
            key,
        )
    };
    if let Some(t) = target {
        let t: &AnyObject = t;
        // SAFETY: `Target` has the methods it is the target for. The item
        // holds it weakly; whoever makes the menu keeps it.
        unsafe { i.setTarget(Some(t)) };
    }
    i
}

/// An item that runs `c`.
pub(super) fn command(
    mtm: MainThreadMarker,
    title: &NSString,
    c: Command,
    key: &NSString,
    target: &Target,
) -> Retained<NSMenuItem> {
    let i = item(mtm, title, sel!(wpCommand:), key, Some(target));
    i.setTag(c.code() as isize);
    i
}

fn submenu(mtm: MainThreadMarker, bar: &NSMenu, menu: &NSMenu) {
    let i = NSMenuItem::new(mtm);
    i.setTitle(&menu.title());
    i.setSubmenu(Some(menu));
    bar.addItem(&i);
}

fn titled(mtm: MainThreadMarker, title: &NSString) -> Retained<NSMenu> {
    NSMenu::initWithTitle(NSMenu::alloc(mtm), title)
}

fn build(mtm: MainThreadMarker, target: &Target, zh: bool) -> Retained<NSMenu> {
    let none = ns_string!("");
    let t = |en, cn| tr(zh, en, cn);
    let bar = NSMenu::new(mtm);

    let app = titled(mtm, ns_string!("WinPlayer"));
    app.addItem(&item(
        mtm,
        &t("About WinPlayer", "关于 WinPlayer"),
        sel!(orderFrontStandardAboutPanel:),
        none,
        None,
    ));
    app.addItem(&NSMenuItem::separatorItem(mtm));
    app.addItem(&item(
        mtm,
        &t("Hide WinPlayer", "隐藏 WinPlayer"),
        sel!(hide:),
        ns_string!("h"),
        None,
    ));
    let others = item(
        mtm,
        &t("Hide Others", "隐藏其他"),
        sel!(hideOtherApplications:),
        ns_string!("h"),
        None,
    );
    others
        .setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
    app.addItem(&others);
    app.addItem(&item(
        mtm,
        &t("Show All", "全部显示"),
        sel!(unhideAllApplications:),
        none,
        None,
    ));
    app.addItem(&NSMenuItem::separatorItem(mtm));
    app.addItem(&command(
        mtm,
        &t("Quit WinPlayer", "退出 WinPlayer"),
        Command::Exit,
        ns_string!("q"),
        target,
    ));
    submenu(mtm, &bar, &app);

    let window = titled(mtm, &t("Window", "窗口"));
    window.addItem(&item(
        mtm,
        &t("Minimize", "最小化"),
        sel!(wpMinimize:),
        ns_string!("m"),
        Some(target),
    ));
    window.addItem(&item(
        mtm,
        &t("Close", "关闭"),
        sel!(wpCloseWindow:),
        ns_string!("w"),
        Some(target),
    ));
    window.addItem(&NSMenuItem::separatorItem(mtm));
    window.addItem(&command(
        mtm,
        &t("Show WinPlayer", "显示 WinPlayer"),
        Command::ShowWindow,
        none,
        target,
    ));
    submenu(mtm, &bar, &window);
    bar
}

/// The menu bar of the app.
pub(super) struct MenuBar {
    target: Retained<Target>,
    zh: Cell<bool>,
}

impl MenuBar {
    pub(super) fn install(mtm: MainThreadMarker, target: Retained<Target>, zh: bool) -> MenuBar {
        NSApplication::sharedApplication(mtm).setMainMenu(Some(&build(mtm, &target, zh)));
        MenuBar {
            target,
            zh: Cell::new(zh),
        }
    }

    pub(super) fn set_language(&self, mtm: MainThreadMarker, zh: bool) {
        if self.zh.replace(zh) != zh {
            let bar = build(mtm, &self.target, zh);
            NSApplication::sharedApplication(mtm).setMainMenu(Some(&bar));
        }
    }
}

impl Drop for MenuBar {
    /// Its items' target goes too.
    fn drop(&mut self) {
        NSApplication::sharedApplication(self.target.mtm()).setMainMenu(None);
    }
}

/// Puts an Edit menu with the standard actions into the menu bar; the item
/// to take out again.
pub(super) fn add_edit_menu(mtm: MainThreadMarker, zh: bool) -> Option<Retained<NSMenuItem>> {
    let bar = NSApplication::sharedApplication(mtm).mainMenu()?;
    let edit = titled(mtm, &tr(zh, "Edit", "编辑"));
    for (en, cn, action, key) in [
        ("Undo", "撤销", sel!(undo:), ns_string!("z")),
        ("Cut", "剪切", sel!(cut:), ns_string!("x")),
        ("Copy", "拷贝", sel!(copy:), ns_string!("c")),
        ("Paste", "粘贴", sel!(paste:), ns_string!("v")),
        ("Select All", "全选", sel!(selectAll:), ns_string!("a")),
    ] {
        edit.addItem(&item(mtm, &tr(zh, en, cn), action, key, None));
    }
    let i = NSMenuItem::new(mtm);
    i.setSubmenu(Some(&edit));
    bar.insertItem_atIndex(&i, bar.numberOfItems().min(1));
    Some(i)
}

/// Takes `i` out of whatever menu it is in.
pub(super) fn remove(i: &NSMenuItem) {
    // SAFETY: the menu of an item that is in one is alive.
    if let Some(m) = unsafe { i.menu() } {
        m.removeItem(i);
    }
}
