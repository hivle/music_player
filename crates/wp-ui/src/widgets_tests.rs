//! Widget behaviour without a window: input handling, layout, and — on an
//! off-screen target of the platform's renderer (Direct2D under Wine, the
//! software renderer elsewhere) — that painting part of a widget gives the
//! pixels a full paint gives.

use super::*;
use crate::geom::tests::Rng;
use crate::paint::Canvas;
use crate::theme::Theme;
use crate::window::Event;

#[cfg(windows)]
use windows::core::Interface;
#[cfg(windows)]
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
#[cfg(windows)]
use windows::Win32::Graphics::Direct2D::{
    ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_RENDER_TARGET_PROPERTIES,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
#[cfg(windows)]
use windows::Win32::Graphics::Imaging::{
    GUID_WICPixelFormat32bppPBGRA, IWICBitmap, WICBitmapCacheOnLoad,
};
#[cfg(windows)]
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

fn key(vk: u16) -> Key {
    Key {
        vk,
        ctrl: false,
        shift: false,
        alt: false,
        repeat: false,
    }
}

/// Runs one handler; returns its events and whether it asked to repaint.
fn drive<W: Widget>(w: &mut W, f: impl FnOnce(&mut W, &mut Cx)) -> (Vec<EventKind>, bool) {
    let mut events: Vec<Event> = Vec::new();
    let dirty = {
        let mut cx = Cx::for_test(&mut events);
        f(w, &mut cx);
        cx.repaint_requested()
    };
    (events.into_iter().map(|e| e.kind).collect(), dirty)
}

/// Runs a test body that measures or draws on the one thread all such
/// tests share, as the app draws from one thread only: Wine's shared
/// DirectWrite factory misbehaves (crashes, garbage metrics) when the test
/// harness's threads take turns with it, and graphics objects released at
/// a thread's exit can hang it. (Off Windows it saves each test listing
/// the fonts again: the text caches are per thread.)
fn on_gfx_thread(body: fn()) {
    use std::sync::{mpsc, Mutex, OnceLock};
    type Job = (fn(), mpsc::Sender<std::thread::Result<()>>);
    static JOBS: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for (body, done) in rx {
                let _ = done.send(std::panic::catch_unwind(body));
            }
        });
        Mutex::new(tx)
    });
    let (done, result) = mpsc::channel();
    jobs.lock()
        .unwrap_or_else(|e| e.into_inner())
        .send((body, done))
        .expect("the graphics thread is running");
    if let Err(panic) = result.recv().expect("the graphics thread answers") {
        std::panic::resume_unwind(panic);
    }
}

fn changed(value: f32, dragging: bool) -> EventKind {
    EventKind::Changed { value, dragging }
}

// ---- seek bar and slider ----

const SEEK: Rect = Rect::new(100.0, 40.0, 302.0, 56.0); // groove 101..301

#[test]
fn seek_bar_drag_previews_then_seeks() {
    let mut s = SeekBar::new(SEEK);
    s.duration = 200;
    let (ev, dirty) = drive(&mut s, |s, cx| s.mouse_down(cx, 151.0, 48.0));
    assert_eq!(ev, [changed(0.25, true)]);
    assert!(dirty && s.dragging() && s.value == 0.25);
    // Playback progress must not fight the drag.
    s.set_value(0.9);
    assert_eq!(s.value, 0.25);
    let (ev, _) = drive(&mut s, |s, cx| s.mouse_move(cx, 201.0, 500.0));
    assert_eq!(ev, [changed(0.5, true)]);
    assert_eq!(s.tooltip().as_deref(), Some("1:40"));
    // Far past the right end, with the pointer off the bar.
    let (ev, _) = drive(&mut s, |s, cx| s.mouse_move(cx, 9000.0, -50.0));
    assert_eq!(ev, [changed(1.0, true)]);
    let (ev, _) = drive(&mut s, |s, cx| s.mouse_up(cx, -9000.0, 48.0, false));
    assert_eq!(ev, [changed(0.0, false)]);
    assert!(!s.dragging() && s.value == 0.0);
    // Released: a second release does nothing, progress is taken again.
    let (ev, dirty) = drive(&mut s, |s, cx| s.mouse_up(cx, 200.0, 48.0, true));
    assert!(ev.is_empty() && !dirty);
    s.set_value(0.9);
    assert_eq!(s.value, 0.9);
    s.set_value(7.0);
    assert_eq!(s.value, 1.0);
    s.set_value(-7.0);
    assert_eq!(s.value, 0.0);
}

#[test]
fn seek_bar_hover_shows_the_time_without_seeking() {
    let mut s = SeekBar::new(SEEK);
    s.duration = 3725;
    s.set_value(0.1);
    let (ev, dirty) = drive(&mut s, |s, cx| s.mouse_move(cx, 201.0, 48.0));
    assert!(ev.is_empty() && dirty);
    assert_eq!(s.hover_pos(), Some(0.5));
    assert_eq!(s.value, 0.1);
    assert_eq!(s.tooltip().as_deref(), Some("31:03")); // 1862.5 s, rounded
    assert_eq!(s.tip_place(), TipPlace::AboveWidget);
    let (_, dirty) = drive(&mut s, |s, cx| s.mouse_leave(cx));
    assert!(dirty && s.hover_pos().is_none() && s.tooltip().is_none());
    // Leaving again repaints nothing.
    assert!(!drive(&mut s, |s, cx| s.mouse_leave(cx)).1);
    // Unknown length: no time to show.
    s.duration = 0;
    drive(&mut s, |s, cx| s.mouse_move(cx, 201.0, 48.0));
    assert!(s.tooltip().is_none());
}

#[test]
fn seek_bar_capture_lost_ends_the_drag_where_it_was() {
    let mut s = SeekBar::new(SEEK);
    s.duration = 100;
    drive(&mut s, |s, cx| s.mouse_down(cx, 251.0, 48.0));
    let (ev, _) = drive(&mut s, |s, cx| s.capture_lost(cx));
    assert_eq!(ev, [changed(0.75, false)]);
    assert!(!s.dragging());
    assert!(drive(&mut s, |s, cx| s.capture_lost(cx)).0.is_empty());
}

#[test]
fn seek_bar_with_nothing_loaded_ignores_input() {
    let mut s = SeekBar::new(SEEK);
    s.idle = true;
    s.duration = 100;
    for x in [0.0, 150.0, 400.0] {
        let (ev, dirty) = drive(&mut s, |s, cx| {
            s.mouse_move(cx, x, 48.0);
            s.mouse_down(cx, x, 48.0);
            s.mouse_up(cx, x, 48.0, true);
        });
        assert!(ev.is_empty() && !dirty);
    }
    assert!(!s.dragging() && s.hover_pos().is_none() && s.tooltip().is_none());
    assert!(!drive(&mut s, |s, cx| assert!(!s.key(cx, key(VK_RIGHT)))).1);
}

#[test]
fn seek_bar_keys_step_five_seconds_and_stop_at_the_ends() {
    let mut s = SeekBar::new(SEEK);
    s.duration = 100;
    s.set_value(0.5);
    let (ev, _) = drive(&mut s, |s, cx| assert!(s.key(cx, key(VK_RIGHT))));
    assert_eq!(ev, [changed(0.55, false)]);
    let (ev, _) = drive(&mut s, |s, cx| assert!(s.key(cx, key(VK_LEFT))));
    assert_eq!(ev, [changed(0.5, false)]);
    s.set_value(0.98);
    drive(&mut s, |s, cx| assert!(s.key(cx, key(VK_RIGHT))));
    assert_eq!(s.value, 1.0);
    s.set_value(0.01);
    drive(&mut s, |s, cx| assert!(s.key(cx, key(VK_LEFT))));
    assert_eq!(s.value, 0.0);
    // A 3-second clip: one step is the whole of it, never beyond.
    s.duration = 3;
    drive(&mut s, |s, cx| assert!(s.key(cx, key(VK_RIGHT))));
    assert_eq!(s.value, 1.0);
    // Other keys are not taken; no length, no stepping.
    assert!(drive(&mut s, |s, cx| assert!(!s.key(cx, key(VK_UP))))
        .0
        .is_empty());
    s.duration = 0;
    assert!(drive(&mut s, |s, cx| assert!(!s.key(cx, key(VK_LEFT))))
        .0
        .is_empty());
}

#[test]
fn slider_mouse_wheel_and_keys() {
    let mut s = Slider::new(SEEK, 0.5, 11.0);
    let (ev, _) = drive(&mut s, |s, cx| s.mouse_move(cx, 151.0, 48.0));
    assert!(ev.is_empty(), "moving without a press changes nothing");
    let (ev, _) = drive(&mut s, |s, cx| {
        s.mouse_down(cx, 151.0, 48.0);
        s.mouse_move(cx, 301.0, 48.0);
        s.mouse_up(cx, 9999.0, 48.0, false);
    });
    assert_eq!(
        ev,
        [changed(0.25, true), changed(1.0, true), changed(1.0, false)]
    );
    // Wheel and arrows step 5 % and stay within 0..=1.
    let (ev, _) = drive(&mut s, |s, cx| assert!(s.wheel(cx, 1.0)));
    assert_eq!(ev, [changed(1.0, false)]);
    for _ in 0..30 {
        drive(&mut s, |s, cx| assert!(s.wheel(cx, -1.0)));
    }
    assert_eq!(s.value, 0.0);
    let (ev, _) = drive(&mut s, |s, cx| assert!(s.key(cx, key(VK_UP))));
    assert_eq!(ev, [changed(0.05, false)]);
    drive(&mut s, |s, cx| assert!(s.key(cx, key(VK_LEFT))));
    assert_eq!(s.value, 0.0);
    assert!(!drive(&mut s, |s, cx| assert!(!s.key(cx, key(VK_HOME)))).1);
    // The knob may hang over the ends: the repaint area allows for it.
    let b = s.paint_bounds();
    assert!(b.l <= SEEK.l - 5.5 && b.r >= SEEK.r + 5.5);
}

// ---- tabs ----

fn tabs(selected: usize) -> Tabs {
    let items = ["Now", "Library", "Lists", "Lyrics"]
        .into_iter()
        .map(|t| (Icon::Gear, t.to_string()))
        .collect();
    Tabs::new(Rect::xywh(0.0, 100.0, 760.0, 24.0), items, selected)
}

#[test]
fn tabs_select_by_click_and_arrow_keys() {
    let mut t = tabs(0);
    assert_eq!(t.tab_rect(0), Rect::new(8.0, 101.0, 193.0, 124.0));
    assert_eq!(t.tab_rect(1), Rect::new(195.0, 103.0, 379.0, 123.0));
    let (ev, dirty) = drive(&mut t, |t, cx| t.mouse_down(cx, 300.0, 110.0));
    assert_eq!(ev, [EventKind::Selected(1)]);
    assert!(dirty && t.selected == 1);
    // The selected tab grew: its rectangle is the tall one now.
    assert_eq!(t.tab_rect(1), Rect::new(195.0, 101.0, 379.0, 124.0));
    // Clicking it again, the gap between tabs, or the margin: nothing.
    for x in [300.0, 194.0, 3.0, 756.0] {
        let (ev, dirty) = drive(&mut t, |t, cx| t.mouse_down(cx, x, 110.0));
        assert!(ev.is_empty() && !dirty, "{x}");
    }
    // Arrows wrap around.
    let mut seen = vec![];
    for _ in 0..4 {
        let (ev, _) = drive(&mut t, |t, cx| assert!(t.key(cx, key(VK_RIGHT))));
        seen.extend(ev);
    }
    assert_eq!(
        seen,
        [2, 3, 0, 1].map(EventKind::Selected),
        "right wraps from the last tab to the first"
    );
    t.selected = 0;
    let (ev, _) = drive(&mut t, |t, cx| assert!(t.key(cx, key(VK_LEFT))));
    assert_eq!(ev, [EventKind::Selected(3)]);
    assert!(drive(&mut t, |t, cx| assert!(!t.key(cx, key(VK_DOWN))))
        .0
        .is_empty());
    // No tabs: nothing to select, nothing to hit.
    let mut none = Tabs::new(Rect::xywh(0.0, 0.0, 300.0, 24.0), vec![], 0);
    let (ev, _) = drive(&mut none, |t, cx| {
        assert!(!t.key(cx, key(VK_RIGHT)));
        t.mouse_down(cx, 50.0, 10.0);
        t.mouse_move(cx, 50.0, 10.0);
    });
    assert!(ev.is_empty());
}

// ---- list view ----

struct Rows {
    heights: Vec<f32>,
    headers: Vec<usize>,
}

impl ListModel for Rows {
    fn len(&self) -> usize {
        self.heights.len()
    }
    fn height(&self, i: usize) -> f32 {
        self.heights[i]
    }
    fn paint_row(&self, p: &mut Painter, i: usize, r: Rect, s: RowState) {
        let t = p.theme;
        if s.selected {
            p.fill_rect(r, t.c(C::RowSelTop));
        } else if i % 2 == 1 {
            p.fill_rect(r, t.c(C::RowAlt));
        }
        let text = format!("Row {i} of the invented list");
        p.text(&text, r.inset(3.0), &TextStyle::new(12.0), t.c(C::Text));
    }
    fn selectable(&self, i: usize) -> bool {
        !self.headers.contains(&i)
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// 200 tall: nine 22-DIP rows fit.
const LIST: Rect = Rect::new(10.0, 50.0, 310.0, 250.0);

fn list(rows: usize) -> ListView {
    ListView::new(
        LIST,
        Rows {
            heights: vec![22.0; rows],
            headers: vec![],
        },
    )
}

#[test]
fn list_rows_under_the_pointer_follow_the_scroll() {
    let mut l = list(100);
    assert_eq!(l.row_at(50.0), Some(0));
    assert_eq!(l.row_at(71.9), Some(0));
    assert_eq!(l.row_at(72.0), Some(1));
    assert_eq!(l.row_at(49.9), None);
    l.set_scroll(220.0);
    assert_eq!(l.row_at(50.0), Some(10));
    assert_eq!(l.row_at(249.9), Some(19));
    l.set_scroll(231.0); // half a row
    assert_eq!(l.row_at(50.0), Some(10));
    assert_eq!(l.row_at(61.0), Some(11));
    // A short list: nothing below its last row.
    let l = list(3);
    assert_eq!(l.row_at(50.0 + 65.9), Some(2));
    assert_eq!(l.row_at(50.0 + 66.0), None);
    assert_eq!(list(0).row_at(60.0), None);
}

#[test]
fn list_scroll_is_clamped_to_the_content() {
    let mut l = list(100); // 2200 of content, 200 visible
    l.set_scroll(-50.0);
    assert_eq!(l.scroll(), 0.0);
    l.set_scroll(1e9);
    assert_eq!(l.scroll(), 2000.0);
    assert_eq!(l.row_at(249.9), Some(99));
    // Fewer rows than fit: no scrolling at all.
    let mut l = list(5);
    l.set_scroll(40.0);
    assert_eq!(l.scroll(), 0.0);
    let (ev, _) = drive(&mut l, |l, cx| assert!(l.wheel(cx, -3.0)));
    assert!(ev.is_empty());
    // The model shrinks while scrolled to the end: back inside.
    let mut l = list(100);
    l.set_scroll(2000.0);
    l.model_mut::<Rows>().unwrap().heights.truncate(20);
    l.model_changed();
    assert_eq!(l.scroll(), 240.0);
    assert_eq!(l.row_at(249.9), Some(19));
    l.model_mut::<Rows>().unwrap().heights.clear();
    l.model_changed();
    assert_eq!(l.scroll(), 0.0);
    assert_eq!(l.row_at(60.0), None);
}

#[test]
fn list_wheel_scrolls_three_rows_a_notch() {
    let mut l = list(100);
    let (ev, dirty) = drive(&mut l, |l, cx| assert!(l.wheel(cx, -1.0)));
    assert_eq!(ev, [EventKind::Scrolled(66.0)]);
    assert!(dirty);
    let (ev, _) = drive(&mut l, |l, cx| assert!(l.wheel(cx, 0.5)));
    assert_eq!(ev, [EventKind::Scrolled(33.0)]);
    // At the top already: taken, but no event and no repaint.
    drive(&mut l, |l, cx| assert!(l.wheel(cx, 10.0)));
    let (ev, dirty) = drive(&mut l, |l, cx| assert!(l.wheel(cx, 1.0)));
    assert!(ev.is_empty() && !dirty && l.scroll() == 0.0);
    drive(&mut l, |l, cx| assert!(l.wheel(cx, -1000.0)));
    assert_eq!(l.scroll(), 2000.0);
}

#[test]
fn list_ensure_visible() {
    let mut l = list(100);
    l.ensure_visible(3);
    assert_eq!(l.scroll(), 0.0);
    l.ensure_visible(9); // row 9 ends at 220, the view at 200
    assert_eq!(l.scroll(), 20.0);
    l.ensure_visible(99);
    assert_eq!(l.scroll(), 2000.0);
    l.ensure_visible(0);
    assert_eq!(l.scroll(), 0.0);
    l.set_scroll(500.0);
    l.ensure_visible(22); // cut by the top edge (484..506)
    assert_eq!(l.scroll(), 484.0);
    // Rows that do not exist are ignored.
    for i in [100, 101, usize::MAX - 1, usize::MAX] {
        l.ensure_visible(i);
        assert_eq!(l.scroll(), 484.0, "{i}");
    }
    let mut g = Rng::new(31);
    for _ in 0..300 {
        l.set_scroll(g.range(0.0, 2000.0));
        let i = g.below(100);
        l.ensure_visible(i);
        let top = LIST.t + i as f32 * 22.0 - l.scroll();
        assert!(top >= LIST.t && top + 22.0 <= LIST.b, "row {i} at {top}");
        assert_eq!(l.row_at(top + 11.0), Some(i));
    }
}

#[test]
fn list_click_selects_and_double_click_activates() {
    let mut l = list(100);
    l.set_scroll(220.0);
    let (ev, dirty) = drive(&mut l, |l, cx| l.mouse_down(cx, 100.0, 50.0 + 30.0));
    assert_eq!(ev, [EventKind::RowClicked(11)]);
    assert!(dirty && l.selected == Some(11));
    let (ev, _) = drive(&mut l, |l, cx| l.double_click(cx, 100.0, 50.0 + 100.0));
    assert_eq!(ev, [EventKind::RowActivated(14)]);
    assert_eq!(l.selected, Some(14));
    // Enter activates the row the keyboard is on.
    let (ev, _) = drive(&mut l, |l, cx| assert!(l.key(cx, key(VK_RETURN))));
    assert_eq!(ev, [EventKind::RowActivated(11)]);
    // Below the last row of a short list: nothing.
    let mut l = list(2);
    let (ev, dirty) = drive(&mut l, |l, cx| {
        l.mouse_down(cx, 100.0, 200.0);
        l.double_click(cx, 100.0, 200.0);
    });
    assert!(ev.is_empty() && !dirty && l.selected.is_none());
}

#[test]
fn list_hover_tracks_rows_but_not_headers_or_the_scroll_bar() {
    let mut l = ListView::new(
        LIST,
        Rows {
            heights: vec![22.0; 50],
            headers: vec![0, 3],
        },
    );
    let (_, dirty) = drive(&mut l, |l, cx| l.mouse_move(cx, 100.0, 50.0 + 30.0));
    assert!(dirty && l.hover == Some(1));
    // Same row: no repaint.
    assert!(!drive(&mut l, |l, cx| l.mouse_move(cx, 140.0, 50.0 + 35.0)).1);
    // A header row is not hovered, clicked or activated.
    let (ev, dirty) = drive(&mut l, |l, cx| {
        l.mouse_move(cx, 100.0, 50.0 + 70.0);
        l.mouse_down(cx, 100.0, 50.0 + 70.0);
        l.double_click(cx, 100.0, 50.0 + 5.0);
    });
    assert!(ev.is_empty() && dirty && l.hover.is_none() && l.selected.is_none());
    // Over the scroll bar (the last 15 DIPs): no row.
    drive(&mut l, |l, cx| l.mouse_move(cx, 100.0, 50.0 + 30.0));
    drive(&mut l, |l, cx| l.mouse_move(cx, 300.0, 50.0 + 30.0));
    assert!(l.hover.is_none());
    drive(&mut l, |l, cx| l.mouse_move(cx, 100.0, 50.0 + 30.0));
    assert!(drive(&mut l, |l, cx| l.mouse_leave(cx)).1 && l.hover.is_none());
}

#[test]
fn list_keyboard_moves_over_headers_and_keeps_the_row_in_view() {
    let mut l = ListView::new(
        LIST,
        Rows {
            heights: vec![22.0; 60],
            headers: vec![0, 1, 5, 59],
        },
    );
    let press = |l: &mut ListView, vk| drive(l, |l, cx| assert!(l.key(cx, key(vk)))).0;
    // Down with nothing selected: the first row that can be.
    assert_eq!(press(&mut l, VK_DOWN), [EventKind::RowClicked(2)]);
    assert_eq!(press(&mut l, VK_DOWN), [EventKind::RowClicked(3)]);
    assert_eq!(press(&mut l, VK_DOWN), [EventKind::RowClicked(4)]);
    assert_eq!(press(&mut l, VK_DOWN), [EventKind::RowClicked(6)]);
    assert_eq!(press(&mut l, VK_UP), [EventKind::RowClicked(4)]);
    assert_eq!(press(&mut l, VK_HOME), [EventKind::RowClicked(2)]);
    // Nothing above: stays (the key is still taken).
    assert_eq!(press(&mut l, VK_UP), []);
    assert_eq!(l.selected, Some(2));
    assert_eq!(press(&mut l, VK_END), [EventKind::RowClicked(58)]);
    assert_eq!(press(&mut l, VK_DOWN), []);
    // The selected row is scrolled into view.
    let top = LIST.t + 58.0 * 22.0 - l.scroll();
    assert!(top >= LIST.t && top + 22.0 <= LIST.b);
    // A page is nine rows here.
    assert_eq!(press(&mut l, VK_PRIOR), [EventKind::RowClicked(49)]);
    assert_eq!(press(&mut l, VK_NEXT), [EventKind::RowClicked(58)]);
    assert_eq!(press(&mut l, VK_NEXT), [EventKind::RowClicked(58)]);
    for _ in 0..10 {
        press(&mut l, VK_PRIOR);
    }
    assert_eq!(l.selected, Some(2));
    assert_eq!(l.scroll(), 44.0);
    // Other keys are left to the window; an empty list takes none.
    assert!(drive(&mut l, |l, cx| assert!(!l.key(cx, key(VK_LEFT))))
        .0
        .is_empty());
    let mut empty = list(0);
    for vk in [
        VK_DOWN, VK_UP, VK_HOME, VK_END, VK_NEXT, VK_PRIOR, VK_RETURN,
    ] {
        assert!(drive(&mut empty, |l, cx| assert!(!l.key(cx, key(vk))))
            .0
            .is_empty());
    }
    // Every row a header: nothing is ever selected.
    let mut headers = ListView::new(
        LIST,
        Rows {
            heights: vec![22.0; 4],
            headers: vec![0, 1, 2, 3],
        },
    );
    for vk in [VK_DOWN, VK_UP, VK_HOME, VK_END, VK_NEXT, VK_PRIOR] {
        assert!(drive(&mut headers, |l, cx| assert!(l.key(cx, key(vk))))
            .0
            .is_empty());
        assert!(headers.selected.is_none());
    }
}

#[test]
fn list_scroll_bar_arrows_track_and_thumb() {
    let mut l = list(100);
    let x = LIST.r - 7.0;
    // Down arrow: one row. Up arrow at the top: nothing more.
    let (ev, _) = drive(&mut l, |l, cx| {
        l.mouse_down(cx, x, LIST.b - 5.0);
        l.mouse_up(cx, x, LIST.b - 5.0, true);
    });
    assert_eq!(ev, [EventKind::Scrolled(22.0)]);
    drive(&mut l, |l, cx| {
        l.mouse_down(cx, x, LIST.t + 5.0);
        l.mouse_up(cx, x, LIST.t + 5.0, true);
    });
    assert_eq!(l.scroll(), 0.0);
    // Track below the thumb: a page.
    drive(&mut l, |l, cx| {
        l.mouse_down(cx, x, LIST.b - 30.0);
        l.mouse_up(cx, x, LIST.b - 30.0, true);
    });
    assert_eq!(l.scroll(), 200.0);
    assert!(l.selected.is_none(), "the scroll bar never selects a row");
    // Drag the thumb to the bottom and far beyond, then back above the top.
    l.set_scroll(0.0);
    let (ev, _) = drive(&mut l, |l, cx| {
        l.mouse_down(cx, x, LIST.t + 20.0);
        l.mouse_move(cx, x, 9000.0);
    });
    assert_eq!(ev, [EventKind::Scrolled(2000.0)]);
    drive(&mut l, |l, cx| l.mouse_move(cx, -500.0, -9000.0));
    assert_eq!(l.scroll(), 0.0);
    drive(&mut l, |l, cx| l.mouse_up(cx, x, 0.0, false));
    // Released: moving no longer scrolls.
    let (ev, _) = drive(&mut l, |l, cx| l.mouse_move(cx, x, LIST.b - 40.0));
    assert!(ev.is_empty() && l.scroll() == 0.0);
}

#[test]
fn scroll_bar_widget_reports_positions_within_range() {
    let mut s = ScrollBar::new(Rect::new(285.0, 10.0, 300.0, 310.0));
    s.set(600.0, 300.0, 9999.0);
    assert_eq!(s.pos(), 300.0);
    s.set(600.0, 300.0, -5.0);
    assert_eq!(s.pos(), 0.0);
    // Content shorter than the page: position 0, clicks do nothing.
    s.set(100.0, 300.0, 50.0);
    assert_eq!(s.pos(), 0.0);
    let (ev, _) = drive(&mut s, |s, cx| {
        s.mouse_down(cx, 290.0, 300.0);
        s.mouse_up(cx, 290.0, 300.0, true);
        let _ = s.wheel(cx, -1.0);
    });
    assert!(ev.is_empty() && s.pos() == 0.0);
    s.set(600.0, 300.0, 0.0);
    let (ev, _) = drive(&mut s, |s, cx| {
        s.mouse_down(cx, 290.0, 305.0);
        s.mouse_up(cx, 290.0, 305.0, true);
    });
    assert_eq!(ev, [EventKind::Scrolled(22.0)]);
    for _ in 0..40 {
        drive(&mut s, |s, cx| {
            s.mouse_down(cx, 290.0, 305.0);
            s.mouse_up(cx, 290.0, 305.0, true);
        });
    }
    assert_eq!(s.pos(), 300.0);
}

// ---- text metrics cache ----

#[test]
fn text_layouts_are_cached_with_their_extent() {
    on_gfx_thread(text_layouts_are_cached_with_their_extent_on_gfx);
}

/// Whether two layouts from the cache are one object.
#[cfg(windows)]
fn same_layout<T: Interface>(a: &T, b: &T) -> bool {
    a.as_raw() == b.as_raw()
}

/// Whether two layouts from the cache are one object.
#[cfg(not(windows))]
fn same_layout<T>(a: &std::rc::Rc<T>, b: &std::rc::Rc<T>) -> bool {
    std::rc::Rc::ptr_eq(a, b)
}

fn text_layouts_are_cached_with_their_extent_on_gfx() {
    let st = TextStyle::new(12.0);
    let text = "An invented title, measured once";
    let (a, ea) = gfx::layout_with_extent(text, &st, 300.0, 16.0).expect("a text layout");
    let (b, eb) = gfx::layout_with_extent(text, &st, 300.0, 16.0).unwrap();
    assert!(same_layout(&a, &b), "the same layout object is reused");
    let ea = ea.expect("metrics");
    assert_eq!(Some(ea), eb);
    assert!(
        ea.width > 20.0 && ea.height > 8.0 && ea.left == 0.0,
        "{ea:?}"
    );
    // `layout` is the same cache.
    let c = gfx::layout(text, &st, 300.0, 16.0).unwrap();
    assert!(same_layout(&a, &c));
    // Another box, style or text is another layout.
    let (d, _) = gfx::layout_with_extent(text, &st, 301.0, 16.0).unwrap();
    assert!(!same_layout(&a, &d));
    let (e, ee) = gfx::layout_with_extent(text, &st.bold(), 300.0, 16.0).unwrap();
    assert!(!same_layout(&a, &e));
    assert!(ee.unwrap().width >= ea.width, "bold is not narrower");
    let (f, _) =
        gfx::layout_with_extent("An invented title, measured twice", &st, 300.0, 16.0).unwrap();
    assert!(!same_layout(&a, &f));
    // A negative box is an empty one, not an error.
    assert!(gfx::layout_with_extent(text, &st, -5.0, -5.0).is_some());
}

#[test]
fn cached_extents_say_where_the_text_is() {
    on_gfx_thread(cached_extents_say_where_the_text_is_on_gfx);
}

fn cached_extents_say_where_the_text_is_on_gfx() {
    let text = "Right or centre";
    let left = TextStyle::new(12.0);
    let (w, h) = gfx::measure(text, &left);
    assert!(w > 0.0 && h > 0.0);
    let e = |st: &TextStyle, bw: f32| {
        gfx::layout_with_extent(text, st, bw, 40.0)
            .unwrap()
            .1
            .unwrap()
    };
    let l = e(&left, 400.0);
    assert!((l.width - w).abs() < 0.01 && l.left == 0.0);
    // Aligned right and centred in a 400-wide box.
    let r = e(&left.right(), 400.0);
    assert!((r.left + r.width - 400.0).abs() < 0.5, "{r:?}");
    let c = e(&left.center(), 400.0);
    assert!((c.left + c.width / 2.0 - 200.0).abs() < 0.5, "{c:?}");
    // Vertically centred by default; `top` puts it at the top.
    assert!(
        l.top > 0.0 && (l.top + l.height / 2.0 - 20.0).abs() < 1.0,
        "{l:?}"
    );
    assert_eq!(e(&left.top(), 400.0).top, 0.0);
    // Without an ellipsis the text overflows a narrow box: the extent
    // (what culling uses) still covers all of it.
    let o = e(&left.no_ellipsis(), 20.0);
    assert!(o.width > 20.0 && (o.width - w).abs() < 0.01, "{o:?}");
    // With one, it stays inside.
    let t = e(&left, 40.0);
    assert!(t.left + t.width <= 40.5, "{t:?}");
}

#[test]
fn measure_is_consistent_and_cached() {
    on_gfx_thread(measure_is_consistent_and_cached_on_gfx);
}

fn measure_is_consistent_and_cached_on_gfx() {
    let st = TextStyle::new(12.0);
    assert_eq!(gfx::measure("", &st), (0.0, 0.0));
    let one = gfx::measure("Invented", &st);
    assert_eq!(gfx::measure("Invented", &st), one);
    let two = gfx::measure("Invented Invented", &st);
    assert!(two.0 > one.0 * 1.9 && two.1 == one.1, "{one:?} {two:?}");
    assert!(gfx::measure("Invented", &TextStyle::new(24.0)).0 > one.0 * 1.5);
    // Wrapping is ignored when measuring: one line.
    assert_eq!(gfx::measure("Invented Invented", &st.wrapping()), two);
    // Trailing spaces count (the karaoke sweep runs over them).
    assert!(gfx::measure("Invented  ", &st).0 > one.0);
    // CJK and emoji measure to something, whatever fonts are installed.
    for s in [
        "发明的歌名",
        "つくりもの",
        "가짜 노래",
        "🎵 tune",
        "e\u{301}",
    ] {
        let (w, h) = gfx::measure(s, &st);
        assert!(w > 0.0 && h > 0.0, "{s}: {w} × {h}");
    }
}

#[test]
fn layout_cache_survives_eviction() {
    on_gfx_thread(layout_cache_survives_eviction_on_gfx);
}

fn layout_cache_survives_eviction_on_gfx() {
    let st = TextStyle::new(12.0);
    let first = gfx::measure("Entry 0 of the cache test", &st);
    // More distinct strings than the cache holds, twice over.
    let mut widths = vec![];
    for i in 0..600 {
        widths.push(gfx::measure(&format!("Entry {i} of the cache test"), &st).0);
    }
    for (i, w) in widths.iter().enumerate() {
        let again = gfx::measure(&format!("Entry {i} of the cache test"), &st).0;
        assert_eq!(again, *w, "entry {i} measures the same after eviction");
    }
    assert_eq!(gfx::measure("Entry 0 of the cache test", &st), first);
    // Strings with the same length and different text do not collide.
    assert_ne!(
        gfx::measure("iiiiiiii", &st).0,
        gfx::measure("WWWWWWWW", &st).0
    );
}

// ---- lyric line: what a change makes stale ----

const LYRIC: Rect = Rect::new(8.0, 60.0, 338.0, 82.0);
const SUNG_LINE: &str = "An invented line to sing along";

fn lyric(line: &str, translation: &str, sung: f32) -> LyricLineMode {
    LyricLineMode::Lyric {
        line: line.into(),
        translation: translation.into(),
        sung,
    }
}

fn lyric_width(line: &str) -> f32 {
    gfx::measure(line, &LyricLine::karaoke_style()).0
}

#[test]
fn lyric_line_first_show_repaints_everything() {
    on_gfx_thread(lyric_line_first_show_repaints_everything_on_gfx);
}

fn lyric_line_first_show_repaints_everything_on_gfx() {
    let mut l = LyricLine::new(LYRIC);
    assert_eq!(l.changed_area(), None, "hidden: nothing known");
    l.mode = lyric(SUNG_LINE, "", 0.3);
    assert_eq!(l.changed_area(), None, "a new line is all new");
    // Asked again with nothing changed: nothing is stale.
    assert_eq!(l.changed_area(), Some(Rect::default()));
    assert_eq!(l.changed_area(), Some(Rect::default()));
}

#[test]
fn lyric_line_sweep_steps_report_the_strip_crossed() {
    on_gfx_thread(lyric_line_sweep_steps_report_the_strip_crossed_on_gfx);
}

fn lyric_line_sweep_steps_report_the_strip_crossed_on_gfx() {
    let w = lyric_width(SUNG_LINE);
    assert!(w > 50.0, "the line has a width under this font: {w}");
    let left = LYRIC.l + 10.0;
    let mut l = LyricLine::new(LYRIC);
    l.mode = lyric(SUNG_LINE, "", 0.0);
    assert_eq!(l.changed_area(), None);
    let step = |l: &mut LyricLine, sung: f32| {
        l.mode = lyric(SUNG_LINE, "", sung);
        l.changed_area().expect("a sweep step is a partial change")
    };
    // First step: from where an overlay would start (1 left of the text).
    let s = step(&mut l, 0.1);
    assert_eq!(
        s,
        Rect::new(left - 2.0, LYRIC.t, left + w * 0.1 + 1.0, LYRIC.b)
    );
    // Forward.
    let s = step(&mut l, 0.25);
    assert_eq!(
        s,
        Rect::new(
            left + w * 0.1 - 1.0,
            LYRIC.t,
            left + w * 0.25 + 1.0,
            LYRIC.b
        )
    );
    // Zero step.
    assert!(step(&mut l, 0.25).is_empty());
    // Backward (a seek back within the line).
    let s = step(&mut l, 0.15);
    assert_eq!(
        s,
        Rect::new(
            left + w * 0.15 - 1.0,
            LYRIC.t,
            left + w * 0.25 + 1.0,
            LYRIC.b
        )
    );
    // Last step, then past the end: nothing more to repaint.
    let s = step(&mut l, 1.0);
    assert_eq!(
        s,
        Rect::new(left + w * 0.15 - 1.0, LYRIC.t, left + w + 1.0, LYRIC.b)
    );
    assert!(step(&mut l, 1.0).is_empty());
    assert!(step(&mut l, 1.4).is_empty());
    // Back to nothing sung: the whole sung part, from the overlay's start.
    let s = step(&mut l, 0.0);
    assert_eq!(s, Rect::new(left - 2.0, LYRIC.t, left + w + 1.0, LYRIC.b));
    // The strips always stay within the widget's repaint bounds vertically.
    assert!(s.t >= l.paint_bounds().t && s.b <= l.paint_bounds().b);
}

#[test]
fn lyric_line_other_changes_repaint_everything() {
    on_gfx_thread(lyric_line_other_changes_repaint_everything_on_gfx);
}

fn lyric_line_other_changes_repaint_everything_on_gfx() {
    let mut l = LyricLine::new(LYRIC);
    let set = |l: &mut LyricLine, mode: LyricLineMode| {
        l.mode = mode;
        l.changed_area()
    };
    assert_eq!(set(&mut l, lyric(SUNG_LINE, "", 0.2)), None);
    assert!(set(&mut l, lyric(SUNG_LINE, "", 0.3)).is_some());
    // The next line (with or without a new sung position).
    assert_eq!(set(&mut l, lyric("Another invented line", "", 0.3)), None);
    assert!(set(&mut l, lyric("Another invented line", "", 0.4)).is_some());
    assert_eq!(set(&mut l, lyric("A third invented line", "", 0.0)), None);
    // Only the translation changed.
    assert_eq!(
        set(
            &mut l,
            lyric("A third invented line", "Une ligne inventée", 0.0)
        ),
        None
    );
    assert!(set(
        &mut l,
        lyric("A third invented line", "Une ligne inventée", 0.5)
    )
    .is_some());
    assert_eq!(set(&mut l, lyric("A third invented line", "", 0.5)), None);
    // The widget moved or was resized.
    l.base.rect = LYRIC.offset(0.0, 30.0);
    assert_eq!(l.changed_area(), None);
    l.base.rect = Rect::new(8.0, 90.0, 400.0, 112.0);
    assert_eq!(set(&mut l, lyric("A third invented line", "", 0.6)), None);
    // ... and sweeps are relative to the new place from then on.
    let s = set(&mut l, lyric("A third invented line", "", 0.7)).unwrap();
    assert_eq!((s.t, s.b), (90.0, 112.0));
    // Any other mode: everything, and the sweep starts afresh after it.
    for other in [
        LyricLineMode::Hidden,
        LyricLineMode::NoLyrics("No lyrics for this song".into()),
        LyricLineMode::From {
            pre: "Playing from ".into(),
            playlist: "Invented list".into(),
            rest: " · 2 of 13".into(),
        },
    ] {
        assert_eq!(set(&mut l, other.clone()), None);
        assert_eq!(
            set(&mut l, other),
            None,
            "no partial repaint outside karaoke"
        );
        assert_eq!(set(&mut l, lyric("A third invented line", "", 0.7)), None);
        assert!(set(&mut l, lyric("A third invented line", "", 0.8)).is_some());
    }
}

#[test]
fn lyric_line_hit_testing_follows_the_mode() {
    on_gfx_thread(lyric_line_hit_testing_follows_the_mode_on_gfx);
}

fn lyric_line_hit_testing_follows_the_mode_on_gfx() {
    let mut l = LyricLine::new(LYRIC);
    assert!(!l.hit_test(100.0, 70.0), "hidden");
    l.mode = lyric(SUNG_LINE, "", 0.5);
    assert!(l.hit_test(100.0, 70.0));
    assert!(!l.hit_test(100.0, 82.0) && !l.hit_test(7.9, 70.0));
    l.mode = LyricLineMode::NoLyrics("No lyrics".into());
    assert!(l.hit_test(100.0, 70.0));
    l.mode = LyricLineMode::From {
        pre: "Playing from ".into(),
        playlist: "Invented".into(),
        rest: String::new(),
    };
    assert!(!l.hit_test(100.0, 70.0));
    let (ev, _) = drive(&mut l, |l, cx| {
        l.mouse_up(cx, 100.0, 70.0, false);
        l.mouse_up(cx, 100.0, 70.0, true);
    });
    assert_eq!(ev, [EventKind::Clicked]);
}

// ---- off-screen rendering: partial paints give the full paint's pixels ----

const W: u32 = 360;
const H: u32 = 300;

#[cfg(windows)]
struct Target {
    bitmap: IWICBitmap,
    rt: ID2D1RenderTarget,
    canvas: Canvas,
}

#[cfg(windows)]
impl Target {
    /// `None` when this machine cannot render (no Direct2D device: Wine
    /// without a display). The caller then has nothing to compare.
    fn new() -> Option<Target> {
        // SAFETY: COM for this test thread; the calls create objects from
        // local data and are checked.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let bitmap = gfx::wic()?
                .CreateBitmap(W, H, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
                .ok()?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = gfx::d2d()?
                .CreateWicBitmapRenderTarget(&bitmap, &props)
                .ok()?;
            Some(Target {
                bitmap,
                rt,
                canvas: Canvas::default(),
            })
        }
    }

    /// One frame as the window paints it: everything, or only `clip`.
    fn frame(&mut self, clip: Option<Rect>, widgets: &[&dyn Widget]) {
        let theme = Theme::LIGHT;
        let bg = theme.c(C::ListBg);
        let area = clip.unwrap_or(Rect::new(0.0, 0.0, W as f32, H as f32));
        self.canvas.begin_frame();
        // SAFETY: one BeginDraw/EndDraw frame with a balanced clip.
        unsafe {
            self.rt.BeginDraw();
            self.rt
                .SetTransform(&windows::Foundation::Numerics::Matrix3x2::identity());
            if clip.is_some() {
                self.rt.PushAxisAlignedClip(
                    &D2D_RECT_F {
                        left: area.l,
                        top: area.t,
                        right: area.r,
                        bottom: area.b,
                    },
                    D2D1_ANTIALIAS_MODE_ALIASED,
                );
            }
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: bg.r,
                g: bg.g,
                b: bg.b,
                a: 1.0,
            }));
        }
        {
            let mut p = Painter::new(&self.rt, &mut self.canvas, theme, area);
            for w in widgets {
                if w.base().visible && w.paint_bounds().intersects(&area) {
                    w.paint(&mut p);
                }
            }
        }
        // SAFETY: closes the frame opened above.
        unsafe {
            if clip.is_some() {
                self.rt.PopAxisAlignedClip();
            }
            self.rt.EndDraw(None, None).expect("EndDraw");
        }
    }

    fn pixels(&self) -> Vec<u8> {
        let mut px = vec![0u8; (W * H * 4) as usize];
        // SAFETY: the buffer holds W × H 32-bit pixels.
        unsafe {
            self.bitmap
                .CopyPixels(std::ptr::null(), W * 4, &mut px)
                .expect("CopyPixels")
        };
        px
    }
}

/// The software renderer's off-screen target, at 100 %.
#[cfg(not(windows))]
struct Target {
    surface: crate::paint::Surface,
    canvas: Canvas,
}

#[cfg(not(windows))]
impl Target {
    fn new() -> Option<Target> {
        Some(Target {
            surface: crate::paint::Surface::new(W, H, 1.0),
            canvas: Canvas::default(),
        })
    }

    /// One frame as a window paints it: everything, or only `clip`.
    fn frame(&mut self, clip: Option<Rect>, widgets: &[&dyn Widget]) {
        let theme = Theme::LIGHT;
        let area = clip.unwrap_or(Rect::new(0.0, 0.0, W as f32, H as f32));
        self.canvas.begin_frame();
        let mut p = Painter::new(&mut self.surface, &mut self.canvas, theme, area);
        p.fill_rect(area, theme.c(C::ListBg));
        for w in widgets {
            if w.base().visible && w.paint_bounds().intersects(&area) {
                w.paint(&mut p);
            }
        }
    }

    fn pixels(&self) -> Vec<u8> {
        self.surface.data().to_vec()
    }
}

/// The first pixel where two frames differ.
fn first_difference(a: &[u8], b: &[u8]) -> Option<(u32, u32)> {
    let i = a.chunks(4).zip(b.chunks(4)).position(|(p, q)| p != q)? as u32;
    Some((i % W, i / W))
}

fn differing_pixels(a: &[u8], b: &[u8]) -> usize {
    a.chunks(4).zip(b.chunks(4)).filter(|(p, q)| p != q).count()
}

/// One of every widget, in the states that draw the most.
fn scene() -> Vec<Box<dyn Widget>> {
    let mut v: Vec<Box<dyn Widget>> = Vec::new();
    let mut lcd = Lcd::new(Rect::xywh(80.0, 8.0, 250.0, 26.0));
    lcd.elapsed = seg7::lcd_time(83);
    lcd.next = "An invented next song".into();
    lcd.total = format!("/ {}", seg7::duration(227));
    lcd.set_bars(11);
    v.push(Box::new(lcd));
    v.push(Box::new(RoundButton::new(
        Rect::xywh(8.0, 6.0, 30.0, 30.0),
        Transport::Play,
        true,
        13.0,
    )));
    v.push(Box::new(RoundButton::new(
        Rect::xywh(44.0, 8.0, 26.0, 26.0),
        Transport::Next,
        false,
        11.0,
    )));
    let mut seek = SeekBar::new(Rect::xywh(8.0, 40.0, 322.0, 16.0));
    seek.duration = 227;
    seek.set_value(0.37);
    seek.set_hover(Some(0.6));
    v.push(Box::new(seek));
    let mut line = LyricLine::new(LYRIC);
    line.mode = lyric(SUNG_LINE, "Une ligne inventée", 0.45);
    v.push(Box::new(line));
    v.push(Box::new(Button::new(
        Rect::xywh(8.0, 88.0, 90.0, 22.0),
        Some(Icon::Gear),
        "Settings",
    )));
    let mut toggle = Button::toggle(Rect::xywh(104.0, 88.0, 80.0, 22.0), Icon::Gear, "Shuffle");
    toggle.checked = true;
    toggle.base.focused = true;
    toggle.base.show_focus = true;
    v.push(Box::new(toggle));
    v.push(Box::new(Slider::new(
        Rect::xywh(200.0, 90.0, 120.0, 16.0),
        0.7,
        11.0,
    )));
    let items = ["Now", "Library", "Lists"]
        .into_iter()
        .map(|t| (Icon::Gear, t.to_string()))
        .collect();
    v.push(Box::new(Tabs::new(
        Rect::xywh(0.0, 114.0, 338.0, 24.0),
        items,
        1,
    )));
    v.push(Box::new(Combo::new(
        Rect::xywh(8.0, 142.0, 118.0, 22.0),
        "Invented list",
    )));
    v.push(Box::new(SearchBox::new(
        Rect::xywh(131.0, 142.0, 199.0, 22.0),
        "Search in Invented list",
    )));
    let mut list = ListView::new(
        Rect::xywh(0.0, 168.0, 338.0, 110.0),
        Rows {
            heights: vec![22.0; 40],
            headers: vec![],
        },
    );
    list.selected = Some(3);
    list.set_scroll(33.0);
    v.push(Box::new(list));
    let mut label = Label::new(
        Rect::xywh(8.0, 280.0, 322.0, 16.0),
        "13 songs · 54:08 — an invented status line that is rather long",
        TextStyle::new(12.0),
        C::Text,
    );
    label.drop = true;
    v.push(Box::new(label));
    let mut sb = ScrollBar::new(Rect::xywh(342.0, 8.0, 15.0, 280.0));
    sb.set(2000.0, 280.0, 400.0);
    v.push(Box::new(sb));
    v
}

fn refs(v: &[Box<dyn Widget>]) -> Vec<&dyn Widget> {
    v.iter().map(|w| w.as_ref()).collect()
}

#[test]
fn painting_any_part_gives_the_pixels_of_a_full_paint() {
    on_gfx_thread(painting_any_part_gives_the_pixels_of_a_full_paint_on_gfx);
}

fn painting_any_part_gives_the_pixels_of_a_full_paint_on_gfx() {
    let (Some(mut full), Some(mut part)) = (Target::new(), Target::new()) else {
        eprintln!("SKIPPED: no render target here (Wine needs a display)");
        return;
    };
    let scene = scene();
    let widgets = refs(&scene);
    full.frame(None, &widgets);
    let want = full.pixels();
    // The scene is not blank: a third of it or more is not background.
    let bg = &want[..4].to_vec();
    let drawn = want.chunks(4).filter(|p| p != bg).count();
    assert!(drawn > (W * H / 6) as usize, "only {drawn} pixels drawn");

    part.frame(None, &widgets);
    assert_eq!(
        first_difference(&want, &part.pixels()),
        None,
        "two full paints differ"
    );
    // Repaint parts of every size and place over it: culled draw calls
    // must leave no hole, and nothing outside the part may change.
    let mut g = Rng::new(41);
    for i in 0..400 {
        let (w, h) = match i % 4 {
            0 => (1.0 + g.below(6) as f32, 1.0 + g.below(300) as f32),
            1 => (1.0 + g.below(360) as f32, 1.0 + g.below(6) as f32),
            2 => (1.0 + g.below(40) as f32, 1.0 + g.below(40) as f32),
            _ => (1.0 + g.below(360) as f32, 1.0 + g.below(300) as f32),
        };
        let clip = Rect::xywh(
            g.below(W as usize) as f32 - 8.0,
            g.below(H as usize) as f32 - 8.0,
            w,
            h,
        )
        .intersect(&Rect::new(0.0, 0.0, W as f32, H as f32));
        if clip.is_empty() {
            continue;
        }
        part.frame(Some(clip), &widgets);
        let got = part.pixels();
        if let Some((x, y)) = first_difference(&want, &got) {
            panic!(
                "repainting {clip:?} changed pixel ({x}, {y}); {} pixels differ",
                differing_pixels(&want, &got)
            );
        }
    }
}

/// What `Ui::update` invalidates for a change, as whole pixels at 100 %.
fn update<Wd: Widget>(w: &mut Wd, f: impl FnOnce(&mut Wd)) -> Rect {
    let before = w.paint_bounds();
    let was = (w.base().visible, w.base().enabled);
    f(w);
    let after = w.paint_bounds();
    let same = was == (w.base().visible, w.base().enabled);
    let dirty = layout::dirty_area(before, after, same, w.changed_area());
    if dirty.is_empty() {
        return Rect::default();
    }
    let [l, t, r, b] = layout::px_rect(dirty, 1.0);
    Rect::new(l as f32, t as f32, r as f32, b as f32)
        .intersect(&Rect::new(0.0, 0.0, W as f32, H as f32))
}

#[test]
fn karaoke_sweep_repaints_exactly_what_changed() {
    on_gfx_thread(karaoke_sweep_repaints_exactly_what_changed_on_gfx);
}

fn karaoke_sweep_repaints_exactly_what_changed_on_gfx() {
    let (Some(mut full), Some(mut live)) = (Target::new(), Target::new()) else {
        eprintln!("SKIPPED: no render target here (Wine needs a display)");
        return;
    };
    let mut line = LyricLine::new(LYRIC);
    let dirty = update(&mut line, |l| {
        l.mode = lyric(SUNG_LINE, "Une ligne inventée", 0.0)
    });
    assert!(!dirty.is_empty());
    live.frame(None, &[&line]);
    let text_w = lyric_width(SUNG_LINE);
    let mut g = Rng::new(42);
    // A whole line sung at the frame rate, seeks back and forth, the ends.
    let mut steps: Vec<f32> = (1..=120).map(|i| i as f32 / 120.0).collect();
    steps.extend([
        1.0, 1.3, 0.0, 0.0, 0.004, 0.5, 0.5, 0.2, 1.0, 0.0, 0.999, 1.0,
    ]);
    steps.extend((0..60).map(|_| g.range(-0.1, 1.1)));
    let (mut area, mut narrow) = (0.0, 0usize);
    let n = steps.len();
    for (i, sung) in steps.into_iter().enumerate() {
        let dirty = update(&mut line, |l| {
            l.mode = lyric(SUNG_LINE, "Une ligne inventée", sung)
        });
        if !dirty.is_empty() {
            live.frame(Some(dirty), &[&line]);
        }
        full.frame(None, &[&line]);
        let (want, got) = (full.pixels(), live.pixels());
        if let Some((x, y)) = first_difference(&want, &got) {
            panic!(
                "step {i} to {sung}: pixel ({x}, {y}) is stale after repainting {dirty:?}; {} differ",
                differing_pixels(&want, &got)
            );
        }
        area += dirty.w() * dirty.h();
        if dirty.w() < 12.0 {
            narrow += 1;
        }
    }
    // And it is a saving: a frame-rate step repaints a sliver, not the line.
    let whole = line.paint_bounds().w() * line.paint_bounds().h();
    assert!(narrow >= 120, "{narrow} narrow steps");
    assert!(
        area / n as f32 <= whole / 4.0,
        "mean {} of {whole}",
        area / n as f32
    );
    assert!(text_w > 50.0);

    // Changes that are not a sweep step repaint everything and stay right.
    let changes: [&dyn Fn(&mut LyricLine); 7] = [
        &|l| l.mode = lyric("Another invented line", "", 0.3),
        &|l| l.mode = lyric("Another invented line", "Autre ligne", 0.3),
        &|l| l.mode = LyricLineMode::NoLyrics("No lyrics for this song".into()),
        &|l| l.mode = lyric(SUNG_LINE, "", 0.8),
        &|l| l.base.rect = LYRIC.offset(4.0, 40.0),
        &|l| l.mode = lyric(SUNG_LINE, "", 0.9),
        &|l| l.mode = LyricLineMode::Hidden,
    ];
    for (i, change) in changes.iter().enumerate() {
        let dirty = update(&mut line, |l| change(l));
        assert!(!dirty.is_empty(), "change {i}");
        live.frame(Some(dirty), &[&line]);
        full.frame(None, &[&line]);
        let (want, got) = (full.pixels(), live.pixels());
        if let Some((x, y)) = first_difference(&want, &got) {
            panic!("change {i}: pixel ({x}, {y}) is stale after repainting {dirty:?}");
        }
    }
}

#[test]
fn widget_changes_repaint_all_they_touch() {
    on_gfx_thread(widget_changes_repaint_all_they_touch_on_gfx);
}

fn widget_changes_repaint_all_they_touch_on_gfx() {
    let (Some(mut full), Some(mut live)) = (Target::new(), Target::new()) else {
        eprintln!("SKIPPED: no render target here (Wine needs a display)");
        return;
    };
    // The knob hangs over the groove's ends and the hover tick is drawn
    // above it: `paint_bounds` must cover both at every value.
    let mut seek = SeekBar::new(Rect::xywh(20.0, 40.0, 300.0, 16.0));
    seek.duration = 227;
    let mut slider = Slider::new(Rect::xywh(20.0, 80.0, 120.0, 16.0), 0.5, 11.0);
    let mut lcd = Lcd::new(Rect::xywh(20.0, 120.0, 250.0, 26.0));
    lcd.total = "/ 3:47".into();
    live.frame(None, &[&seek, &slider, &lcd]);
    let mut g = Rng::new(43);
    for i in 0..150 {
        let dirty = match i % 3 {
            0 => {
                let (v, h) = (g.range(-0.2, 1.2), g.unit());
                update(&mut seek, |s| {
                    s.set_value(v);
                    s.set_hover((i % 2 == 0).then_some(h));
                })
            }
            1 => {
                let v = [0.0, 1.0, g.unit()][g.below(3)];
                update(&mut slider, |s| {
                    s.set_value(v);
                    s.muted = i % 2 == 0;
                })
            }
            _ => {
                let secs = g.below(4000) as u32;
                update(&mut lcd, |l| {
                    l.elapsed = seg7::lcd_time(secs);
                    l.next = format!("Invented song {secs}");
                })
            }
        };
        if !dirty.is_empty() {
            live.frame(Some(dirty), &[&seek, &slider, &lcd]);
        }
        full.frame(None, &[&seek, &slider, &lcd]);
        let (want, got) = (full.pixels(), live.pixels());
        if let Some((x, y)) = first_difference(&want, &got) {
            panic!("change {i}: pixel ({x}, {y}) is stale after repainting {dirty:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// The jumping bars in the LCD
// ---------------------------------------------------------------------------

const LCD: Rect = Rect {
    l: 20.0,
    t: 120.0,
    r: 270.0,
    b: 146.0,
};

fn lcd(total: &str, bars: usize) -> Lcd {
    let mut l = Lcd::new(LCD);
    l.elapsed = seg7::lcd_time(83);
    l.next = "An invented next song".into();
    l.total = total.into();
    l.set_bars(bars);
    l
}

#[test]
fn the_bars_have_a_place_of_their_own_in_the_lcd() {
    on_gfx_thread(|| {
        let place = |total| lcd(total, 11).bars().map(|b| b.rect());
        let r = place("/ 3:47").expect("on");
        assert_eq!((r.w(), r.h()), (43.0, 20.0));
        assert!(r.t >= LCD.t && r.b <= LCD.b && r.r < LCD.r);
        // The same from song to song, and with no song.
        assert_eq!(place("/ -:--"), Some(r));
        assert!(place("/ 12:34").is_some_and(|b| b.r < r.r));
        // NEXT ends before them, its box is still a button, they are not.
        let l = lcd("/ 3:47", 11);
        assert!(!l.hit_test(r.cx(), r.cy()));
        assert!(l.hit_test(r.l - 12.0, r.cy()));
        // Off: as if they had never been.
        let mut off = lcd("/ 3:47", 11);
        off.set_bars(0);
        assert!(off.bars().is_none() && off.hit_test(r.cx() - 10.0, r.cy()));
    });
}

#[test]
fn next_stays_readable_beside_the_times_of_a_long_song() {
    on_gfx_thread(|| {
        let at = |elapsed: &str, total: &str, w: f32| {
            let mut l = lcd(total, 0);
            l.base.rect.r = l.base.rect.l + w;
            l.elapsed = elapsed.into();
            l.set_bars(11);
            let (next, title) = l.next_box();
            let b = l.bars().expect("on");
            assert!(next.r < b.rect().l, "{total}: nothing touches");
            (b.count(), title)
        };
        // Below an hour the bars are the same from song to song.
        assert_eq!(at("12:44", "/ 58:34", 250.0).0, 11);
        for (elapsed, total) in [("1:01:24", "/ 1:02:33"), ("2:09:59", "/ 2:10:00")] {
            let (n, title) = at(elapsed, total, 250.0);
            assert!(
                (5..11).contains(&n) && title >= 30.0,
                "{total}: {n} {title}"
            );
            // They do not change when the first hour is over.
            assert_eq!(at("00:03", total, 250.0).0, n);
            assert_eq!(at(elapsed, total, 330.0).0, 11);
        }
        let (n, title) = at("12:01:24", "/ 12:10:00", 250.0);
        assert!(n >= 5 && title > 15.0, "{n} {title}");
    });
}

#[test]
fn a_step_of_the_bars_repaints_all_that_changed() {
    on_gfx_thread(a_step_of_the_bars_repaints_all_that_changed_on_gfx);
}

fn a_step_of_the_bars_repaints_all_that_changed_on_gfx() {
    let (Some(mut full), Some(mut live)) = (Target::new(), Target::new()) else {
        eprintln!("SKIPPED: no render target here (Wine needs a display)");
        return;
    };
    let mut l = lcd("/ 3:47", 11);
    live.frame(None, &[&l]);
    let mut g = Rng::new(44);
    let (mut painted, mut still) = (0, 0);
    for i in 0..120 {
        // Every other step hardly moves: most of those change no block.
        let by = if i % 2 == 0 { 1.0 } else { 0.002 };
        let v: Vec<f32> = (0..11).map(|_| g.unit() * by).collect();
        let b = l.bars_mut().expect("on");
        let caps: Vec<f32> = v.iter().map(|v| v.max(g.unit())).collect();
        if let Some(area) = b.set(&v, if i % 3 == 0 { &caps } else { &v }, 1.0) {
            let [x0, y0, x1, y1] = layout::px_rect(area, 1.0);
            let dirty = Rect::new(x0 as f32, y0 as f32, x1 as f32, y1 as f32);
            live.frame(Some(dirty), &[&l]);
            painted += 1;
        } else {
            still += 1;
        }
        full.frame(None, &[&l]);
        if let Some((x, y)) = first_difference(&full.pixels(), &live.pixels()) {
            panic!("step {i}: pixel ({x}, {y}) is stale");
        }
    }
    assert!(painted >= 60, "{painted} {still}");
}

#[test]
fn a_long_placeholder_never_looks_out_behind_the_edit() {
    let frame = |placeholder: &str, editing: bool| {
        let mut s = SearchBox::new(Rect::xywh(10.0, 4.0, 120.0, 22.0), placeholder);
        s.focused_edit = editing;
        let mut t = Target::new()?;
        t.frame(None, &[&s as &dyn Widget]);
        Some(t.pixels())
    };
    let long = "Search in a playlist with a long name";
    let (Some(shown), Some(empty)) = (frame(long, false), frame("", false)) else {
        return;
    };
    assert_ne!(first_difference(&shown, &empty), None);
    // The native control covers only the part before the cross.
    let (a, b) = (frame(long, true).unwrap(), frame("", true).unwrap());
    assert_eq!(first_difference(&a, &b), None);
}

#[test]
fn the_cross_of_a_search_box_is_there_only_with_text() {
    let mut s = SearchBox::new(Rect::xywh(10.0, 4.0, 200.0, 22.0), "Search");
    s.clear_tip = "Clear".into();
    let click = |s: &mut SearchBox, x: f32| {
        let mut events = Vec::new();
        let mut cx = Cx::for_test(&mut events);
        s.mouse_move(&mut cx, x, 15.0);
        s.mouse_up(&mut cx, x, 15.0, true);
        events.into_iter().map(|e| e.kind).collect::<Vec<_>>()
    };
    assert_eq!(click(&mut s, 199.0), [EventKind::Clicked]);
    assert_eq!(s.tooltip(), None);
    s.text = "a".into();
    assert_eq!(click(&mut s, 199.0), [EventKind::Custom(SEARCH_CLEAR)]);
    assert_eq!(s.tooltip().as_deref(), Some("Clear"));
    assert_eq!(click(&mut s, 100.0), [EventKind::Clicked]);
    assert_eq!(s.tooltip(), None);
    // The native control does not cover it.
    assert!(s.edit_rect().r <= clear_box(s.base.rect).l);
    s.base.enabled = false;
    assert_eq!(click(&mut s, 199.0), [EventKind::Clicked]);
}
