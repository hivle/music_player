//! What the winit backend needs from X11 and winit has no call for: the
//! pointer and window positions as they are now, work areas, the window
//! properties a window manager reads before a window appears, popups'
//! shapes, moving a window, and who has the keyboard.
//!
//! It has a connection of its own (and a second one with a thread for the
//! presses that close menus, [`watch_presses`]), in safe Rust (no pointers shared with
//! winit's Xlib): it only asks and requests, and receives no events, so it
//! never wakes the loop. Requests on it are followed by a round trip where
//! what winit does next depends on them, because the server keeps the
//! order only within one connection. Every function answers `None` / does
//! nothing when there is no server or the window is gone.

use std::cell::{Cell, OnceCell};
use std::sync::Arc;

use winit::dpi::PhysicalSize;
use winit::event::MouseButton;
use winit::keyboard::ModifiersState;
use winit::platform::x11::{WindowAttributesExtX11, WindowType};
use winit::window::{Window as WinitWindow, WindowAttributes};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ClipOrdering, ConfigureWindowAux, ConnectionExt as _,
    EventMask, InputFocus, MapState, PropMode, Rectangle, StackMode, UnmapNotifyEvent,
    UNMAP_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::CURRENT_TIME;

use crate::ui::{HitArea, Modifiers, PxRect, WindowOptions};
use crate::widget::Key;

x11rb::atom_manager! {
    /// The atoms used here.
    Atoms: AtomsCookie {
        WM_STATE,
        WM_CHANGE_STATE,
        XdndAware,
        _GTK_WORKAREAS_D0,
        _NET_ACTIVE_WINDOW,
        _NET_CURRENT_DESKTOP,
        _NET_SUPPORTED,
        _NET_SUPPORTING_WM_CHECK,
        _NET_WM_MOVERESIZE,
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_USER_TIME,
        _NET_WORKAREA,
    }
}

/// `WM_STATE`'s value for a minimised window (ICCCM 4.1.3.1).
const ICONIC: u32 = 3;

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

    fn has_wm(&self) -> bool {
        // The check window names itself; a stale property of a dead
        // manager points at a window that is gone.
        let check = self.prop32(self.root, self.a._NET_SUPPORTING_WM_CHECK);
        check
            .first()
            .is_some_and(|&w| self.prop32(w, self.a._NET_SUPPORTING_WM_CHECK).first() == Some(&w))
    }
}

/// Whether a window manager runs. Without one the backend moves and
/// focuses windows itself.
pub(super) fn has_wm() -> bool {
    x(|x| Some(x.has_wm())).unwrap_or(false)
}

/// The backend-specific part of a new window's attributes.
pub(super) fn attributes(a: WindowAttributes, opts: &WindowOptions) -> WindowAttributes {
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
pub(super) fn before_show(w: &WinitWindow, opts: &WindowOptions, topmost: bool, activate: bool) {
    let id = xid(w);
    x(|x| {
        let mut state = Vec::new();
        if topmost {
            state.push(x.a._NET_WM_STATE_ABOVE);
        }
        if opts.tool || opts.owner.is_some() {
            state.push(x.a._NET_WM_STATE_SKIP_TASKBAR);
            state.push(x.a._NET_WM_STATE_SKIP_PAGER);
        }
        x.c.change_property32(
            PropMode::REPLACE,
            id,
            x.a._NET_WM_STATE,
            AtomEnum::ATOM,
            &state,
        )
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

/// Whether the window manager has the window minimised.
pub(super) fn minimized(w: &WinitWindow) -> bool {
    let id = xid(w);
    x(|x| Some(x.prop32(id, x.a.WM_STATE).first() == Some(&ICONIC))).unwrap_or(false)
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

/// Presses anywhere on the screen, heard on a connection of its own: a
/// thread waits on it, started with the first menu. While no menu is open
/// the server is told to send nothing, so the thread sleeps.
struct Presses {
    c: Arc<RustConnection>,
    root: u32,
}

impl Presses {
    fn start() -> Option<Presses> {
        let (c, screen) = x11rb::connect(None).ok()?;
        let root = c.setup().roots.get(screen)?.root;
        // Raw events come during grabs too, from version 2.1 on.
        let v = c.xinput_xi_query_version(2, 2).ok()?.reply().ok()?;
        if (v.major_version, v.minor_version) < (2, 1) {
            return None;
        }
        let c = Arc::new(c);
        let theirs = c.clone();
        std::thread::Builder::new()
            .name("menu-presses".into())
            .stack_size(128 * 1024)
            .spawn(move || listen(&theirs, root))
            .ok()?;
        Some(Presses { c, root })
    }

    fn listen_to(&self, on: bool) -> Option<()> {
        let mask = xinput::EventMask {
            deviceid: xinput::Device::ALL_MASTER.into(),
            mask: vec![if on {
                XIEventMask::RAW_BUTTON_PRESS
            } else {
                XIEventMask::from(0u32)
            }],
        };
        self.c.xinput_xi_select_events(self.root, &[mask]).ok()?;
        self.c.flush().ok()
    }
}

/// The thread of [`Presses`]; ends with the connection.
fn listen(c: &RustConnection, root: u32) {
    while let Ok(e) = c.wait_for_event() {
        // Buttons 4 to 7 are the wheel.
        let Event::XinputRawButtonPress(e) = e else {
            continue;
        };
        if (4..=7).contains(&e.detail) {
            continue;
        }
        let at = c.query_pointer(root).ok().and_then(|q| q.reply().ok());
        if let Some(p) = at {
            let (x, y) = (p.root_x as i32, p.root_y as i32);
            super::post(move || super::pressed_at(x, y));
        }
    }
}

/// Calls [`super::pressed_at`] for every press on the screen, or stops.
pub(super) fn watch_presses(on: bool) {
    thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
        static PRESSES: OnceCell<Option<Presses>> = const { OnceCell::new() };
    }
    if ON.with(|o| o.replace(on)) != on {
        PRESSES.with(|p| {
            p.get_or_init(Presses::start)
                .as_ref()
                .and_then(|p| p.listen_to(on))
        });
    }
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
