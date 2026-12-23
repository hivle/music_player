//! What the winit backend needs from X11 and winit has no call for: the
//! pointer and window positions as they are now, work areas, the window
//! properties a window manager reads before a window appears, popups'
//! shapes, moving a window, and who has the keyboard.
//!
//! It has a connection of its own (and a second one with a thread for the
//! presses that close menus and the window in front, [`Listener`]), in safe Rust (no pointers shared with
//! winit's Xlib): it only asks and requests, and receives no events, so it
//! never wakes the loop. Requests on it are followed by a round trip where
//! what winit does next depends on them, because the server keeps the
//! order only within one connection. Every function answers `None` / does
//! nothing when there is no server or the window is gone.

use std::cell::{Cell, OnceCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use winit::dpi::PhysicalSize;
use winit::event::MouseButton;
use winit::keyboard::ModifiersState;
use winit::platform::x11::{WindowAttributesExtX11, WindowType};
use winit::window::{Window as WinitWindow, WindowAttributes};
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ClipOrdering,
    ConfigureWindowAux, ConnectionExt as _, EventMask, GrabMode, InputFocus, KeyButMask, MapState,
    PropMode, Rectangle, StackMode, UnmapNotifyEvent, UNMAP_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::CURRENT_TIME;

use super::{FrontKind, FrontWindow};
use crate::keys::{VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP};
use crate::ui::{Bars, HitArea, Modifiers, Monitor, PxRect, WinId, WindowOptions};
use crate::widget::Key;

x11rb::atom_manager! {
    /// The atoms used here.
    Atoms: AtomsCookie {
        WM_STATE,
        WM_CHANGE_STATE,
        XdndAware,
        UTF8_STRING,
        _GTK_WORKAREAS_D0,
        _NET_ACTIVE_WINDOW,
        _NET_CURRENT_DESKTOP,
        _NET_RESTACK_WINDOW,
        _NET_SUPPORTED,
        _NET_SUPPORTING_WM_CHECK,
        _NET_WM_ACTION_MINIMIZE,
        _NET_WM_MOVERESIZE,
        _NET_WM_NAME,
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_USER_TIME,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DESKTOP,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WORKAREA,
    }
}

/// `WM_STATE`'s value for a minimised window (ICCCM 4.1.3.1).
const NORMAL: u32 = 1;
const ICONIC: u32 = 3;
/// `WM_HINTS` says how the window starts.
const STATE_HINT: u32 = 2;

struct X {
    c: RustConnection,
    root: u32,
    a: Atoms,
}

thread_local! {
    static CONN: OnceCell<Option<X>> = const { OnceCell::new() };
}

/// Runs `f` with the connection (opened at the first use).
fn x<R>(f: impl FnOnce(&X) -> Option<R>) -> Option<R> {
    CONN.with(|c| {
        c.get_or_init(|| {
            let (c, screen) = x11rb::connect(None).ok()?;
            let root = c.setup().roots.get(screen)?.root;
            let a = Atoms::new(&c).ok()?.reply().ok()?;
            Some(X { c, root, a })
        })
        .as_ref()
        .and_then(f)
    })
}

fn xid(w: &WinitWindow) -> u32 {
    u64::from(w.id()) as u32
}

impl X {
    fn prop32(&self, w: u32, prop: Atom) -> Vec<u32> {
        self.c
            .get_property(false, w, prop, AtomEnum::ANY, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    /// A message to the window manager about `w`.
    fn tell_wm(&self, w: u32, what: Atom, data: [u32; 5]) -> Option<()> {
        let e = ClientMessageEvent::new(32, w, what, data);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.c.send_event(false, self.root, mask, e).ok()?;
        self.c.flush().ok()
    }

    /// Waits until the server has done what was asked (errors ignored).
    fn sync(&self) -> Option<()> {
        self.c.get_input_focus().ok()?.reply().ok().map(|_| ())
    }

    fn is_panel_or_desktop(&self, w: u32) -> bool {
        let t = self.prop32(w, self.a._NET_WM_WINDOW_TYPE);
        t.contains(&self.a._NET_WM_WINDOW_TYPE_DOCK)
            || t.contains(&self.a._NET_WM_WINDOW_TYPE_DESKTOP)
    }

    fn has_wm(&self) -> bool {
        // The check window names itself; a stale property of a dead
        // manager points at a window that is gone.
        let check = self.prop32(self.root, self.a._NET_SUPPORTING_WM_CHECK);
        check
            .first()
            .is_some_and(|&w| self.prop32(w, self.a._NET_SUPPORTING_WM_CHECK).first() == Some(&w))
    }

    /// Whether the window manager says it knows `what`.
    fn supports(&self, what: Atom) -> bool {
        self.prop32(self.root, self.a._NET_SUPPORTED)
            .contains(&what)
    }

    /// The window manager's name, in lower case.
    fn wm_name(&self) -> Option<String> {
        let check = *self
            .prop32(self.root, self.a._NET_SUPPORTING_WM_CHECK)
            .first()?;
        let name = self
            .c
            .get_property(false, check, self.a._NET_WM_NAME, self.a.UTF8_STRING, 0, 64)
            .ok()
            .and_then(|c| c.reply().ok())
            .map_or(Vec::new(), |r| r.value);
        Some(String::from_utf8_lossy(&name).to_lowercase())
    }
}

/// Whether a window manager runs. Without one the backend moves and
/// focuses windows itself.
pub(super) fn has_wm() -> bool {
    x(|x| Some(x.has_wm())).unwrap_or(false)
}

/// The window class, by which a desktop finds the app's menu entry
/// (`StartupWMClass` in `winplayer.desktop`) and so its name and icon.
const CLASS: &str = "winplayer";

/// The backend-specific part of a new window's attributes.
pub(super) fn attributes(a: WindowAttributes, opts: &WindowOptions) -> WindowAttributes {
    let a = WindowAttributesExtX11::with_name(a, CLASS, CLASS);
    if opts.no_activate {
        // A menu: the window manager leaves it alone, so it goes exactly
        // where it is put and never gets the keyboard.
        a.with_override_redirect(true)
            .with_x11_window_type(vec![WindowType::PopupMenu])
    } else if opts.owner.is_some() {
        a.with_x11_window_type(vec![WindowType::Dialog])
    } else {
        a
    }
}

/// The attributes of the tooltip window.
pub(super) fn tip_attributes(a: WindowAttributes) -> WindowAttributes {
    a.with_override_redirect(true)
        .with_x11_window_type(vec![WindowType::Tooltip])
}

/// Finishes a new, still hidden window.
pub(super) fn created(w: &WinitWindow, opts: &WindowOptions) {
    let id = xid(w);
    x(|x| {
        if let Some(o) = opts.owner {
            let prop = AtomEnum::WM_TRANSIENT_FOR;
            x.c.change_property32(
                PropMode::REPLACE,
                id,
                prop,
                AtomEnum::WINDOW,
                &[o.raw() as u32],
            )
            .ok()?;
        }
        // winit offers every window as a drop target.
        x.c.delete_property(id, x.a.XdndAware).ok()?;
        x.sync()
    });
}

/// Whether files can be dropped on the window.
pub(super) fn accept_files(w: &WinitWindow, on: bool) {
    let id = xid(w);
    x(|x| {
        if on {
            let version = [5];
            x.c.change_property32(
                PropMode::REPLACE,
                id,
                x.a.XdndAware,
                AtomEnum::ATOM,
                &version,
            )
            .ok()?;
        } else {
            x.c.delete_property(id, x.a.XdndAware).ok()?;
        }
        x.c.flush().ok()
    });
}

/// Writes the state the window manager reads when the window is mapped
/// (it forgets it when a window is hidden).
pub(super) fn before_show(
    w: &WinitWindow,
    opts: &WindowOptions,
    topmost: bool,
    skip_taskbar: bool,
    activate: bool,
    minimized: bool,
) {
    let id = xid(w);
    x(|x| {
        let mut state = Vec::new();
        if topmost {
            state.push(x.a._NET_WM_STATE_ABOVE);
        }
        if opts.tool || opts.owner.is_some() {
            state.push(x.a._NET_WM_STATE_SKIP_TASKBAR);
            state.push(x.a._NET_WM_STATE_SKIP_PAGER);
        } else if skip_taskbar {
            state.push(x.a._NET_WM_STATE_SKIP_TASKBAR);
        }
        x.c.change_property32(
            PropMode::REPLACE,
            id,
            x.a._NET_WM_STATE,
            AtomEnum::ATOM,
            &state,
        )
        .ok()?;
        // How it starts (ICCCM 4.1.2.4): the third of the hints, which its
        // bit in the first has to announce. winit has written the others.
        let mut hints = x.prop32(id, AtomEnum::WM_HINTS.into());
        hints.resize(9, 0);
        hints[0] |= STATE_HINT;
        hints[2] = if minimized { ICONIC } else { NORMAL };
        let kind = AtomEnum::WM_HINTS;
        x.c.change_property32(PropMode::REPLACE, id, kind, kind, &hints)
            .ok()?;
        // Time 0 = the user did not ask for it: do not activate.
        let user_time = x.a._NET_WM_USER_TIME;
        if activate {
            x.c.delete_property(id, user_time).ok()?;
        } else {
            x.c.change_property32(PropMode::REPLACE, id, user_time, AtomEnum::CARDINAL, &[0])
                .ok()?;
        }
        x.sync()
    });
}

/// Tells the window manager the window was hidden on purpose. Unmapping a
/// minimised window changes nothing, so without this it would stay in the
/// taskbar (ICCCM 4.1.4).
pub(super) fn after_hide(w: &WinitWindow) {
    let id = xid(w);
    x(|x| {
        let e = UnmapNotifyEvent {
            response_type: UNMAP_NOTIFY_EVENT,
            sequence: 0,
            event: x.root,
            window: id,
            from_configure: false,
        };
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        x.c.send_event(false, x.root, mask, e).ok()?;
        x.c.flush().ok()
    });
}

/// Always on top, for a window that is shown.
pub(super) fn set_topmost(w: &WinitWindow, on: bool) {
    let id = xid(w);
    x(|x| {
        let above = x.a._NET_WM_STATE_ABOVE;
        x.tell_wm(id, x.a._NET_WM_STATE, [on as u32, above, 0, 1, 0])
    });
}

/// No taskbar button, for a window that is shown. (It stays in the pager,
/// which shows where windows are and is no way to minimise one.)
pub(super) fn set_skip_taskbar(w: &WinitWindow, on: bool) {
    let id = xid(w);
    x(|x| {
        let skip = x.a._NET_WM_STATE_SKIP_TASKBAR;
        x.tell_wm(id, x.a._NET_WM_STATE, [on as u32, skip, 0, 1, 0])
    });
}

/// What the window manager reads, or the window manager has made of it.
#[cfg(test)]
pub(super) fn skips_taskbar(w: &WinitWindow) -> bool {
    let id = xid(w);
    x(|x| {
        let state = x.prop32(id, x.a._NET_WM_STATE);
        Some(state.contains(&x.a._NET_WM_STATE_SKIP_TASKBAR))
    })
    .unwrap_or(false)
}

/// (Each window says it for itself, when it is shown.)
pub(super) const SKIP_IS_THE_APPS: bool = false;

/// The top-left of the client area on the screen.
pub(super) fn origin(w: &WinitWindow) -> Option<(i32, i32)> {
    let id = xid(w);
    x(|x| {
        let r =
            x.c.translate_coordinates(id, x.root, 0, 0)
                .ok()?
                .reply()
                .ok()?;
        Some((r.dst_x as i32, r.dst_y as i32))
    })
}

/// The pointer on the screen.
pub(super) fn cursor() -> Option<(i32, i32)> {
    x(|x| {
        let r = x.c.query_pointer(x.root).ok()?.reply().ok()?;
        Some((r.root_x as i32, r.root_y as i32))
    })
}

/// Moves (and with `size` resizes) the window.
pub(super) fn place(w: &WinitWindow, (px, py): (i32, i32), size: Option<(i32, i32)>) {
    let id = xid(w);
    x(|x| {
        let mut a = ConfigureWindowAux::new().x(px).y(py);
        if let Some((w, h)) = size {
            a = a.width(w.max(1) as u32).height(h.max(1) as u32);
        }
        x.c.configure_window(id, &a).ok()?;
        x.sync()
    });
}

/// Whether the window is on the screen now: mapped, and so not minimised
/// or on another desktop.
pub(super) fn viewable(w: &WinitWindow) -> bool {
    let id = xid(w);
    x(|x| {
        let r = x.c.get_window_attributes(id).ok()?.reply().ok()?;
        Some(r.map_state == MapState::VIEWABLE)
    })
    .unwrap_or(false)
}

/// Whether the window manager has the window minimised, and whether it is
/// [`viewable`]. Both questions go out before either answer is waited for:
/// an animation asks at every frame.
pub(super) fn on_screen(w: &WinitWindow) -> (bool, bool) {
    let id = xid(w);
    x(|x| {
        let state = (x.c).get_property(false, id, x.a.WM_STATE, AtomEnum::ANY, 0, 1);
        let mapped = x.c.get_window_attributes(id);
        let state = state.ok().and_then(|c| c.reply().ok());
        let mapped = mapped.ok().and_then(|c| c.reply().ok());
        Some((
            state.is_some_and(|r| r.value32().and_then(|mut v| v.next()) == Some(ICONIC)),
            mapped.is_some_and(|r| r.map_state == MapState::VIEWABLE),
        ))
    })
    .unwrap_or_default()
}

/// Whether the window manager has the window maximised.
pub(super) fn maximized(w: &WinitWindow) -> bool {
    let id = xid(w);
    x(|x| {
        let s = x.prop32(id, x.a._NET_WM_STATE);
        Some(
            s.contains(&x.a._NET_WM_STATE_MAXIMIZED_HORZ)
                || s.contains(&x.a._NET_WM_STATE_MAXIMIZED_VERT),
        )
    })
    .unwrap_or(false)
}

/// Minimises the window; nothing happens without a window manager (there
/// would be no way back).
pub(super) fn minimize(w: &WinitWindow) {
    let id = xid(w);
    x(|x| x.tell_wm(id, x.a.WM_CHANGE_STATE, [ICONIC, 0, 0, 0, 0]));
}

/// Brings a shown window to the front with the keyboard focus, restoring
/// it if it is minimised.
pub(super) fn activate(w: &WinitWindow) {
    let id = xid(w);
    x(|x| {
        if x.has_wm() {
            // Mapping a minimised window restores it.
            x.c.map_window(id).ok()?;
            x.tell_wm(id, x.a._NET_ACTIVE_WINDOW, [1, CURRENT_TIME, 0, 0, 0])
        } else {
            let above = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
            x.c.configure_window(id, &above).ok()?;
            // Refused by the server while the window is not mapped yet:
            // the backend asks again when it is.
            x.c.set_input_focus(InputFocus::POINTER_ROOT, id, CURRENT_TIME)
                .ok()?;
            x.c.flush().ok()
        }
    });
}

/// The window that has the keyboard focus.
pub(super) fn focused() -> Option<u64> {
    x(|x| Some(x.c.get_input_focus().ok()?.reply().ok()?.focus as u64))
}

/// Lets the window manager move or resize the window with the held
/// button. False if it cannot (none runs, or it does not offer it).
pub(super) fn drag(w: &WinitWindow, area: HitArea) -> bool {
    let ask = x(|x| {
        let ok = x.has_wm()
            && x.prop32(x.root, x.a._NET_SUPPORTED)
                .contains(&x.a._NET_WM_MOVERESIZE);
        Some(ok)
    });
    if ask != Some(true) {
        return false;
    }
    match super::resize_direction(area) {
        Some(d) => w.drag_resize_window(d).is_ok(),
        None => w.drag_window().is_ok(),
    }
}

/// Hears of things that happen outside our windows, on a connection of its
/// own: presses and releases of the mouse buttons anywhere, another window
/// coming to the front or going full screen, the monitors and panels
/// changing; and keys, for a menu that has the keyboard for itself. A thread waits on it, started
/// with the first of them that is wanted. The server is told to send
/// nothing that is not wanted now, so the thread sleeps.
struct Listener {
    c: Arc<RustConnection>,
    root: u32,
    /// Buttons can be heard (XInput 2.1, whose raw events come during
    /// grabs too).
    buttons: bool,
    want: Cell<Heard>,
    /// The other application's window whose properties are followed.
    followed: Cell<u32>,
}

/// What a [`Listener`] listens to.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Heard {
    press: bool,
    release: bool,
    front: bool,
    keys: bool,
    screens: bool,
}

/// [`Heard::front`], for the thread: the property that says so is on the
/// root window with others.
static FRONT: AtomicBool = AtomicBool::new(false);

impl Listener {
    fn start() -> Option<Listener> {
        let (c, screen) = x11rb::connect(None).ok()?;
        let root = c.setup().roots.get(screen)?.root;
        let v = c.xinput_xi_query_version(2, 2).ok()?.reply().ok();
        let buttons = v.is_some_and(|v| (v.major_version, v.minor_version) >= (2, 1));
        let active = c.intern_atom(false, b"_NET_ACTIVE_WINDOW").ok()?;
        let state = c.intern_atom(false, b"_NET_WM_STATE").ok()?;
        let area = c.intern_atom(false, b"_NET_WORKAREA").ok()?;
        let atoms = [
            active.reply().ok()?.atom,
            state.reply().ok()?.atom,
            area.reply().ok()?.atom,
        ];
        let c = Arc::new(c);
        let theirs = c.clone();
        std::thread::Builder::new()
            .name("x11-listener".into())
            .stack_size(128 * 1024)
            .spawn(move || listen(&theirs, root, atoms))
            .ok()?;
        Some(Listener {
            c,
            root,
            buttons,
            want: Cell::default(),
            followed: Cell::new(0),
        })
    }

    fn set(&self, want: Heard) -> Option<()> {
        let old = self.want.replace(want);
        if self.buttons && (old.press, old.release) != (want.press, want.release) {
            let mut bits = XIEventMask::from(0u32);
            if want.press {
                bits |= XIEventMask::RAW_BUTTON_PRESS;
            }
            if want.release {
                bits |= XIEventMask::RAW_BUTTON_RELEASE;
            }
            let mask = xinput::EventMask {
                deviceid: xinput::Device::ALL_MASTER.into(),
                mask: vec![bits],
            };
            self.c.xinput_xi_select_events(self.root, &[mask]).ok()?;
        }
        FRONT.store(want.front, Ordering::Relaxed);
        if (old.front || old.screens) != (want.front || want.screens) {
            self.properties(self.root, want.front || want.screens)?;
        }
        if old.front && !want.front {
            self.follow(0);
        }
        if old.screens != want.screens {
            let mask = if want.screens {
                randr::NotifyMask::SCREEN_CHANGE | randr::NotifyMask::CRTC_CHANGE
            } else {
                randr::NotifyMask::from(0u16)
            };
            self.c.randr_select_input(self.root, mask).ok()?;
        }
        if old.keys != want.keys {
            if want.keys {
                // As menus do: every key comes here and to nobody else.
                // (Refused while somebody else does the same: no keys.)
                let mode = GrabMode::ASYNC;
                let grab = self
                    .c
                    .grab_keyboard(false, self.root, CURRENT_TIME, mode, mode);
                grab.ok()?.reply().ok()?;
            } else {
                self.c.ungrab_keyboard(CURRENT_TIME).ok()?;
            }
        }
        self.c.flush().ok()
    }

    /// Hear of the window's properties changing, or no more.
    fn properties(&self, w: u32, on: bool) -> Option<()> {
        let mask = if on {
            EventMask::PROPERTY_CHANGE
        } else {
            EventMask::NO_EVENT
        };
        let a = ChangeWindowAttributesAux::new().event_mask(mask);
        self.c.change_window_attributes(w, &a).ok().map(|_| ())
    }

    /// Follows the properties of this window and no other (0 = none). When
    /// it returns the server has heard, so what is asked next is not older
    /// than what will be reported.
    fn follow(&self, w: u32) -> Option<()> {
        let old = self.followed.replace(w);
        if old == w {
            return Some(());
        }
        if old != 0 {
            // (Gone by now, perhaps: that error is ignored by `listen`.)
            self.properties(old, false)?;
        }
        if w != 0 {
            self.properties(w, true)?;
        }
        self.c.get_input_focus().ok()?.reply().ok().map(|_| ())
    }
}

/// The thread of [`Listener`]; ends with the connection.
fn listen(c: &RustConnection, root: u32, [active, state, area]: [Atom; 3]) {
    while let Ok(e) = c.wait_for_event() {
        match e {
            // Buttons 4 to 7 are the wheel.
            Event::XinputRawButtonPress(e) if !(4..=7).contains(&e.detail) => {
                let at = c.query_pointer(root).ok().and_then(|q| q.reply().ok());
                if let Some(p) = at {
                    let (x, y) = (p.root_x as i32, p.root_y as i32);
                    super::post(move || super::pressed_at(x, y));
                }
            }
            Event::XinputRawButtonRelease(e) if !(4..=7).contains(&e.detail) => {
                super::post(super::button_released);
            }
            Event::PropertyNotify(e) if e.window == root && e.atom == area => {
                super::post(super::screens_changed);
            }
            Event::PropertyNotify(e)
                if e.atom == if e.window == root { active } else { state }
                    && FRONT.load(Ordering::Relaxed) =>
            {
                super::post(super::front_changed);
            }
            Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => {
                super::post(super::screens_changed);
            }
            // Comes only with the keyboard taken for a menu.
            Event::KeyPress(e) => {
                if let Some(vk) = menu_vk(c, e.detail) {
                    let held = |k: KeyButMask| u16::from(e.state) & u16::from(k) != 0;
                    let m = Modifiers {
                        ctrl: held(KeyButMask::CONTROL),
                        shift: held(KeyButMask::SHIFT),
                        alt: held(KeyButMask::MOD1),
                    };
                    super::post(move || super::menu_key(vk, m));
                }
            }
            _ => {}
        }
    }
}

/// The key a menu may want with this code: Esc, Tab, Return or an arrow.
fn menu_vk(c: &RustConnection, code: u8) -> Option<u16> {
    let map = c.get_keyboard_mapping(code, 1).ok()?.reply().ok()?;
    // (Unshifted; the keypad's keys are arrows without Num Lock.)
    keysym_vk(*map.keysyms.first()?)
}

/// (`X11/keysymdef.h`.)
fn keysym_vk(sym: u32) -> Option<u16> {
    Some(match sym {
        0xFF1B => VK_ESCAPE,
        0xFF09 => VK_TAB,
        0xFF0D | 0xFF8D => VK_RETURN,
        0xFF51 | 0xFF96 => VK_LEFT,
        0xFF52 | 0xFF97 => VK_UP,
        0xFF53 | 0xFF98 => VK_RIGHT,
        0xFF54 | 0xFF99 => VK_DOWN,
        _ => return None,
    })
}

thread_local! {
    static HEARD: Cell<Heard> = const { Cell::new(Heard { press: false, release: false, front: false, keys: false, screens: false }) };
    static LISTENER: OnceCell<Option<Listener>> = const { OnceCell::new() };
}

fn listener<R>(f: impl FnOnce(&Listener) -> Option<R>) -> Option<R> {
    LISTENER.with(|l| l.get_or_init(Listener::start).as_ref().and_then(f))
}

fn hear(change: impl FnOnce(&mut Heard)) {
    let mut want = HEARD.with(Cell::get);
    change(&mut want);
    if HEARD.with(|h| h.replace(want)) != want {
        listener(|l| l.set(want));
    }
}

/// Calls [`super::pressed_at`] for every press on the screen, or stops.
pub(super) fn watch_presses(on: bool) {
    hear(|h| h.press = on);
}

/// Takes the keyboard and calls [`super::menu_key`] for its keys, or gives
/// it back.
pub(super) fn watch_keys(on: bool) {
    hear(|h| h.keys = on);
}

/// Calls [`super::button_released`] for every release of a button, or stops.
pub(super) fn watch_release(on: bool) {
    hear(|h| h.release = on);
}

/// Calls [`super::front_changed`] when the active window changes or the
/// one [`front_window`] found last changes its state, or stops.
pub(super) fn watch_front(on: bool) {
    hear(|h| h.front = on);
}

/// Calls [`super::screens_changed`] when the monitors or the space that
/// panels take change, or stops.
pub(super) fn watch_screens(on: bool) {
    hear(|h| h.screens = on);
}

/// (The pointer coming and going is always said.)
pub(super) fn watch_pointer(_w: &WinitWindow, _on: bool) {}

/// A mouse button is held.
pub(super) fn button_held() -> bool {
    x(|x| {
        let p = x.c.query_pointer(x.root).ok()?.reply().ok()?;
        Some(u16::from(p.mask) & held_mask() != 0)
    })
    .unwrap_or(false)
}

fn held_mask() -> u16 {
    u16::from(KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3)
}

/// Under XWayland the X server does not know the windows of other Wayland
/// applications.
fn under_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

/// What is in front; `ours` says which windows are this process's.
pub(super) fn front_window(ours: &dyn Fn(u64) -> bool) -> FrontWindow {
    let front = x(|x| {
        let p = x.c.query_pointer(x.root).ok()?.reply().ok()?;
        let held = u16::from(p.mask) & held_mask() != 0;
        let w = if x.has_wm() {
            *x.prop32(x.root, x.a._NET_ACTIVE_WINDOW).first()?
        } else {
            // Nobody says; the window with the keyboard it is.
            let f = x.c.get_input_focus().ok()?.reply().ok()?.focus;
            if f == x.root {
                0
            } else {
                f
            }
        };
        let own = ours(w as u64);
        if HEARD.with(Cell::get).front {
            listener(|l| l.follow(if own || w <= 1 { 0 } else { w }));
        }
        if w <= 1 {
            // (0 = none, 1 = PointerRoot.) No X window at all is what a
            // Wayland application in front looks like.
            let kind = if under_wayland() {
                FrontKind::Other
            } else {
                FrontKind::Desktop
            };
            return Some(FrontWindow {
                kind,
                id: None,
                full_screen: false,
                held,
            });
        }
        let kind = if own {
            FrontKind::Own
        } else if x.is_panel_or_desktop(w) {
            FrontKind::Desktop
        } else {
            FrontKind::Other
        };
        let full = x.a._NET_WM_STATE_FULLSCREEN;
        Some(FrontWindow {
            kind,
            id: Some(WinId::from_raw(w as u64)),
            full_screen: kind == FrontKind::Other && x.prop32(w, x.a._NET_WM_STATE).contains(&full),
            held,
        })
    });
    front.unwrap_or_default()
}

/// The windows under the pointer, outermost first, and whether one of them
/// is a panel.
pub(super) fn under_pointer() -> (Vec<u64>, bool) {
    let mut ids = Vec::new();
    let panel = x(|x| {
        let mut w = x.root;
        // (Bounded in case the tree changes under it.)
        for _ in 0..16 {
            w = x.c.query_pointer(w).ok()?.reply().ok()?.child;
            if w == 0 {
                break;
            }
            ids.push(w as u64);
            if (x.prop32(w, x.a._NET_WM_WINDOW_TYPE)).contains(&x.a._NET_WM_WINDOW_TYPE_DOCK) {
                return Some(true);
            }
        }
        Some(false)
    });
    (ids, panel == Some(true))
}

/// The rectangle of any window on the screen.
pub(super) fn rect_of(w: u64) -> Option<PxRect> {
    let id = u32::try_from(w).ok()?;
    x(|x| {
        let g = x.c.get_geometry(id).ok()?.reply().ok()?;
        let at =
            x.c.translate_coordinates(id, x.root, 0, 0)
                .ok()?
                .reply()
                .ok()?;
        let (l, t) = (at.dst_x as i32, at.dst_y as i32);
        Some(PxRect {
            left: l,
            top: t,
            right: l + g.width as i32,
            bottom: t + g.height as i32,
        })
    })
}

/// Whether the window exists and is mapped.
pub(super) fn is_there(w: u64) -> bool {
    x(|x| {
        let id = u32::try_from(w).ok()?;
        let r = x.c.get_window_attributes(id).ok()?.reply().ok()?;
        Some(r.map_state == MapState::VIEWABLE)
    })
    .unwrap_or(false)
}

/// Asks the window manager to put the window right below `above`.
pub(super) fn place_below(w: &WinitWindow, above: u64) {
    /// The request comes from the user's side, not from an application
    /// that wants to be seen (EWMH's source indication).
    const PAGER: u32 = 2;
    /// X's stack mode "Below".
    const BELOW: u32 = 1;
    let id = xid(w);
    x(|x| {
        let sibling = u32::try_from(above).ok()?;
        let data = [PAGER, sibling, BELOW, 0, 0];
        x.tell_wm(id, x.a._NET_RESTACK_WINDOW, data)
    });
}

/// Whether the window manager keeps windows on top at all, and whether it
/// keeps them over a full-screen window that is in front.
///
/// Most managers put a full-screen window in front into a layer of its own
/// above everything (Openbox, KWin, Xfwm, Marco): nothing an application
/// may ask for goes over it. Only GNOME's and Cinnamon's do not. There is
/// no question that tells them apart, so it goes by the name.
pub(super) fn on_top_support() -> (bool, bool) {
    x(|x| {
        if !x.has_wm() {
            return None;
        }
        let above = x.supports(x.a._NET_WM_STATE_ABOVE);
        let name = x.wm_name()?;
        let over = ["gnome shell", "mutter", "muffin"]
            .iter()
            .any(|n| name.contains(n));
        Some((above, above && over))
    })
    .unwrap_or((false, false))
}

/// Puts the window above the others where no window manager runs (one that
/// does keeps those on top that ask for it).
pub(super) fn raise(w: &WinitWindow) {
    let id = xid(w);
    x(|x| {
        if x.has_wm() {
            return None;
        }
        let above = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        x.c.configure_window(id, &above).ok()?;
        x.c.flush().ok()
    });
}

/// Whether a window can hide at the edge of the screen and is found again:
/// parts of windows can be cut off, and the window manager, if one runs,
/// keeps the rest on top.
pub(super) fn edge_support() -> bool {
    x(|x| {
        x.c.shape_query_version().ok()?.reply().ok()?;
        Some(!x.has_wm() || x.supports(x.a._NET_WM_STATE_ABOVE))
    })
    .unwrap_or(false)
}

/// Windows stay at their place and are cut ([`super::Window::put`]).
pub(super) const CUTS: bool = true;

/// Shows only this part of the window (client px), or all of it. The rest
/// is not there for the pointer either.
pub(super) fn cut(w: &WinitWindow, part: Option<PxRect>) {
    let id = xid(w);
    let kind = shape::SK::BOUNDING;
    x(|x| {
        match part {
            Some(r) => {
                let r = Rectangle {
                    x: r.left as i16,
                    y: r.top as i16,
                    width: r.width().max(0) as u16,
                    height: r.height().max(0) as u16,
                };
                let order = ClipOrdering::UNSORTED;
                (x.c.shape_rectangles(shape::SO::SET, kind, order, id, 0, 0, &[r])).ok()?;
            }
            None => {
                x.c.shape_mask(shape::SO::SET, kind, id, 0, 0, x11rb::NONE)
                    .ok()?;
            }
        }
        x.sync()
    });
}

/// Whether the window looks cut: a window manager's frame around it has to
/// be cut as well.
pub(super) fn is_cut(w: &WinitWindow) -> bool {
    let id = xid(w);
    x(|x| {
        // Its outermost frame. (Bounded in case the tree changes under it.)
        let mut top = id;
        for _ in 0..16 {
            let t = x.c.query_tree(top).ok()?.reply().ok()?;
            if t.parent == x.root || t.parent == x11rb::NONE {
                break;
            }
            top = t.parent;
        }
        let e = x.c.shape_query_extents(top).ok()?.reply().ok()?;
        Some(e.bounding_shaped)
    })
    .unwrap_or(false)
}

/// Whether the window manager minimises windows and shows how to get them
/// back.
///
/// The request itself (`WM_CHANGE_STATE`) is as old as X and a manager that
/// does not know it says nothing. Those that do offer the action for a
/// window's menu; awesome does it without saying so. (Knowing the state
/// "hidden" is no sign: i3 uses it for tabs.)
pub(super) fn can_minimize() -> bool {
    x(|x| {
        let can = x.has_wm()
            && (x.supports(x.a._NET_WM_ACTION_MINIMIZE)
                || x.wm_name().is_some_and(|n| n == "awesome"));
        Some(can)
    })
    .unwrap_or(false)
}

/// The monitors, the primary one first.
pub(super) fn monitors() -> Vec<PxRect> {
    x(|x| {
        let r = x.c.randr_get_monitors(x.root, true).ok()?.reply().ok()?;
        let mut m = r.monitors;
        m.sort_by_key(|m| !m.primary);
        let rect = |l: i16, t: i16, w: u16, h: u16| PxRect {
            left: l as i32,
            top: t as i32,
            right: l as i32 + w as i32,
            bottom: t as i32 + h as i32,
        };
        Some(
            m.iter()
                .map(|m| rect(m.x, m.y, m.width, m.height))
                .collect(),
        )
    })
    .unwrap_or_default()
}

/// The monitors with their work areas. (A panel that hides itself says so
/// to nobody.)
pub(super) fn layout() -> Vec<Monitor> {
    monitors()
        .into_iter()
        .map(|rect| Monitor {
            rect,
            work: work_area(rect),
            desk: rect,
            bars: Bars::default(),
        })
        .collect()
}

/// The part of a monitor that panels leave free.
pub(super) fn work_area(monitor: PxRect) -> PxRect {
    let areas = x(|x| {
        let desk = *x
            .prop32(x.root, x.a._NET_CURRENT_DESKTOP)
            .first()
            .unwrap_or(&0);
        // One rectangle per monitor, where the window manager says so.
        let gtk = if desk == 0 {
            x.a._GTK_WORKAREAS_D0
        } else {
            let name = format!("_GTK_WORKAREAS_D{desk}");
            x.c.intern_atom(true, name.as_bytes())
                .ok()?
                .reply()
                .ok()?
                .atom
        };
        if gtk != 0 {
            let v = x.prop32(x.root, gtk);
            if v.len() >= 4 {
                return Some(v);
            }
        }
        // Else one rectangle per desktop, around every monitor's area.
        let v = x.prop32(x.root, x.a._NET_WORKAREA);
        v.chunks_exact(4)
            .nth(desk as usize)
            .or(v.chunks_exact(4).next())
            .map(<[u32]>::to_vec)
    });
    super::best_work_area(monitor, &areas.unwrap_or_default())
}

/// Whether a size that was asked for is given by the time the call
/// returns: a window manager may take its time, or refuse.
pub(super) const RESIZES_AT_ONCE: bool = false;

/// Pixels per DIP on the monitor the window is on.
pub(super) fn scale_factor(w: &WinitWindow) -> f64 {
    w.scale_factor()
}

/// Asks for a size (pixels).
pub(super) fn resize(w: &WinitWindow, size: PhysicalSize<u32>) {
    let _ = w.request_inner_size(size);
}

/// Shows or hides the window (whether it gets the keyboard: see
/// [`before_show`]).
pub(super) fn set_visible(w: &WinitWindow, on: bool, _activate: bool) {
    w.set_visible(on);
}

/// The modifier keys as the app knows them.
pub(super) fn modifiers(m: ModifiersState) -> Modifiers {
    Modifiers {
        ctrl: m.control_key(),
        shift: m.shift_key(),
        alt: m.alt_key(),
    }
}

/// Whether typing with these modifiers makes text.
pub(super) fn types_text(m: Modifiers) -> bool {
    !m.ctrl && !m.alt
}

/// What a key press is to the app: itself (it may be two on macOS).
pub(super) fn keys(k: Key, _in_field: bool) -> (Key, Option<Key>) {
    (k, None)
}

/// What a mouse button is to the app: itself.
pub(super) fn button(b: MouseButton, _pressed: bool) -> MouseButton {
    b
}

/// Shapes the tooltip window: rounded corners (`corner` = their
/// diameter), and the pointer goes through it. False if it did not work.
pub(super) fn shape_tip(win: &WinitWindow, w: i32, h: i32, corner: i32) -> bool {
    let id = xid(win);
    x(|x| {
        let rows = super::round_rows(w, h, corner);
        let rects: Vec<Rectangle> = rows
            .iter()
            .map(|r| Rectangle {
                x: r.left as i16,
                y: r.top as i16,
                width: r.width() as u16,
                height: r.height() as u16,
            })
            .collect();
        let set = |kind, rects: &[Rectangle]| {
            x.c.shape_rectangles(
                shape::SO::SET,
                kind,
                ClipOrdering::UNSORTED,
                id,
                0,
                0,
                rects,
            )
            .ok()?
            .check()
            .ok()
        };
        set(shape::SK::BOUNDING, &rects)?;
        set(shape::SK::INPUT, &[])
    })
    .is_some()
}
