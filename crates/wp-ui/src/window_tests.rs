//! The Windows backend's portable hooks, with real messages sent to a real
//! (hidden) window. Under Wine these need a display; without one the
//! window cannot be created and the tests say SKIPPED.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{mpsc, Mutex, MutexGuard};

use super::*;

/// One test at a time: `post` goes to the thread that called `init` last.
static ONE: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A context-menu request: screen point, client point.
type Menu = ((i32, i32), Option<(f32, f32)>);

#[derive(Default)]
struct Seen {
    buttons: Vec<MouseButton>,
    activations: Vec<(bool, Option<WinId>)>,
    menus: Vec<Menu>,
    drops: Vec<Vec<String>>,
}

struct Rec(Rc<RefCell<Seen>>);

impl Handler for Rec {
    fn hit_test(&mut self, _ui: &Ui, _x: f32, _y: f32) -> Option<Hit> {
        Some(Hit::Client)
    }
    fn button_down(&mut self, _ui: &mut Ui, b: MouseButton) {
        self.0.borrow_mut().buttons.push(b);
    }
    fn activation(&mut self, _ui: &mut Ui, active: bool, other: Option<WinId>) {
        self.0.borrow_mut().activations.push((active, other));
    }
    fn context_menu(
        &mut self,
        _ui: &mut Ui,
        screen: (i32, i32),
        at: Option<(f32, f32)>,
        _w: Option<WidgetId>,
    ) -> bool {
        self.0.borrow_mut().menus.push((screen, at));
        true
    }
    fn files_dropped(&mut self, _ui: &mut Ui, paths: Vec<String>) {
        self.0.borrow_mut().drops.push(paths);
    }
}

fn window(no_activate: bool) -> Option<(Window, Rc<RefCell<Seen>>)> {
    init();
    let seen = Rc::new(RefCell::new(Seen::default()));
    let opts = WindowOptions {
        size: (200.0, 100.0),
        pos: Some((30, 40)),
        no_activate,
        ..WindowOptions::default()
    };
    let w = Window::create(opts, Rec(seen.clone()));
    if w.is_none() {
        eprintln!("SKIPPED: no window here (Wine needs a display)");
    }
    w.map(|w| (w, seen))
}

fn send(w: &Window, msg: u32, wp: usize, lp: isize) -> isize {
    // SAFETY: sends a message to our own window.
    unsafe { SendMessageW(w.hwnd(), msg, Some(WPARAM(wp)), Some(LPARAM(lp))).0 }
}

/// Dispatches what is queued for this thread.
fn pump() {
    let mut msg = MSG::default();
    // SAFETY: standard message dispatch with a local MSG.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

fn xy(x: i32, y: i32) -> isize {
    ((y as u32 & 0xFFFF) << 16 | (x as u32 & 0xFFFF)) as i32 as isize
}

#[test]
fn every_button_press_is_announced_and_a_right_release_asks_for_the_menu() {
    let _one = alone();
    let Some((w, seen)) = window(false) else {
        return;
    };
    send(&w, WM_RBUTTONDOWN, 0, xy(10, 20));
    send(&w, WM_NCRBUTTONDOWN, HTCAPTION as usize, xy(40, 60));
    send(&w, WM_LBUTTONDOWN, 0, xy(10, 20));
    send(&w, WM_LBUTTONUP, 0, xy(10, 20));
    assert_eq!(
        seen.borrow().buttons,
        [MouseButton::Right, MouseButton::Right, MouseButton::Left]
    );
    // The release posts the request; the handler gets it from the loop,
    // in screen pixels and client DIPs, for client and caption releases.
    send(&w, WM_RBUTTONUP, 0, xy(10, 20));
    assert!(seen.borrow().menus.is_empty());
    pump();
    send(&w, WM_NCRBUTTONUP, HTCAPTION as usize, xy(45, 65));
    pump();
    let s = w.scale();
    let (ox, oy) = w.client_to_screen(0.0, 0.0);
    assert_eq!(
        seen.borrow().menus,
        [
            ((ox + 10, oy + 20), Some((10.0 / s, 20.0 / s))),
            ((45, 65), Some(((45 - ox) as f32 / s, (65 - oy) as f32 / s)))
        ]
    );
    // From the keyboard: no client point.
    send(&w, WM_CONTEXTMENU, 0, -1);
    assert_eq!(seen.borrow().menus.len(), 3);
    assert_eq!(seen.borrow().menus[2].1, None);
    w.destroy();
}

#[test]
fn activation_changes_name_the_other_window() {
    let _one = alone();
    let Some((w, seen)) = window(false) else {
        return;
    };
    let Some((other, _)) = window(true) else {
        return;
    };
    seen.borrow_mut().activations.clear();
    send(
        &w,
        WM_ACTIVATE,
        WA_INACTIVE as usize,
        other.hwnd().0 as isize,
    );
    send(&w, WM_ACTIVATE, WA_ACTIVE as usize, 0);
    assert_eq!(
        seen.borrow().activations,
        [(false, Some(other.id())), (true, None)]
    );
    // A menu-like window refuses activation by a click; a normal one not.
    assert_eq!(send(&other, WM_MOUSEACTIVATE, 0, 0), MA_NOACTIVATE as isize);
    assert_ne!(send(&w, WM_MOUSEACTIVATE, 0, 0), MA_NOACTIVATE as isize);
    assert_eq!(w.rect().map(|r| (r.left, r.top)), Some((30, 40)));
    assert_eq!(w.normal_rect(), w.rect());
    assert!(!w.is_minimized());
    assert!(w.work_area().is_some_and(|a| a.width() > 0));
    assert_eq!(work_area_at(35, 45), w.work_area());
    assert!(on_screen(35, 45) && !on_screen(-30000, -30000));
    other.destroy();
    w.destroy();
    assert_eq!(w.rect(), None);
}

#[test]
fn dropped_files_arrive_as_one_list_of_paths() {
    let _one = alone();
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut u8;
    }
    let Some((w, seen)) = window(false) else {
        return;
    };
    w.with::<Rec, _>(|_, ui| ui.accept_files(true));
    // A DROPFILES block: 20-byte header (offset of the list, point,
    // fNC, fWide = 1), then NUL-terminated UTF-16 names, then one more NUL.
    let names: Vec<u16> = "C:\\Music\\One.flac\0C:\\Music\\第二.mp3\0\0"
        .encode_utf16()
        .collect();
    // SAFETY: a zeroed fixed block (GPTR) large enough for the header and
    // the names; WM_DROPFILES hands it over (DragFinish frees it).
    let block = unsafe {
        let p = GlobalAlloc(0x40, 20 + names.len() * 2);
        assert!(!p.is_null());
        p.cast::<u32>().write_unaligned(20);
        p.add(16).cast::<u32>().write_unaligned(1);
        std::ptr::copy_nonoverlapping(names.as_ptr().cast::<u8>(), p.add(20), names.len() * 2);
        p
    };
    send(&w, WM_DROPFILES, block as usize, 0);
    assert_eq!(
        seen.borrow().drops,
        [vec![
            "C:\\Music\\One.flac".to_string(),
            "C:\\Music\\第二.mp3".to_string()
        ]]
    );
    w.destroy();
}

#[test]
fn deferred_and_posted_closures_run_from_the_loop_in_order() {
    let _one = alone();
    init();
    let log = Rc::new(RefCell::new(Vec::new()));
    for i in 0..3 {
        let l = log.clone();
        defer(move || {
            l.borrow_mut().push(i);
            if i == 0 {
                // Deferred from a deferred closure: after those waiting.
                let l2 = l.clone();
                defer(move || l2.borrow_mut().push(10));
            }
        });
    }
    assert!(log.borrow().is_empty());
    pump();
    if log.borrow().is_empty() {
        eprintln!("SKIPPED: no message window here");
        return;
    }
    assert_eq!(*log.borrow(), [0, 1, 2, 10]);
    // From another thread, to the thread that called init().
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for i in 0..3 {
            let tx = tx.clone();
            post(move || {
                let _ = tx.send(i);
            });
        }
    })
    .join()
    .expect("the posting thread");
    assert!(rx.try_recv().is_err());
    pump();
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [0, 1, 2]);
}
