//! A native single-line EDIT control placed over a skinned field (the
//! search box), so typing gets the system IME, caret, selection and
//! clipboard. The skinned frame and placeholder are painted by the window
//! (`widgets::SearchBox`); the EDIT only draws its text in theme colours.
//!
//! The parent window forwards `WM_CTLCOLOREDIT` to [`NativeEdit::ctl_color`]
//! (through `Handler::message`) and receives `EN_CHANGE` in `WM_COMMAND`.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, SetBkColor, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::EM_SETMARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetWindowTextLengthW, GetWindowTextW, MoveWindow, SendMessageW,
    SetWindowTextW, EC_LEFTMARGIN, ES_AUTOHSCROLL, HMENU, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_SETFONT, WS_CHILD, WS_TABSTOP, WS_VISIBLE,
};

use crate::geom::Rect;
use crate::gfx;
use crate::theme::{Rgba, Theme, C, G};

fn colorref(c: Rgba) -> COLORREF {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    COLORREF(q(c.r) | q(c.g) << 8 | q(c.b) << 16)
}

/// A native EDIT child window.
pub struct NativeEdit {
    hwnd: HWND,
    font: HFONT,
    brush: HBRUSH,
    brush_color: u32,
    size: f32,
    font_dpi: u32,
}

impl NativeEdit {
    /// Creates the EDIT as child `id` of `parent` at `rect` (DIPs) with a
    /// `size`-DIP UI font.
    pub fn create(parent: HWND, id: u16, rect: Rect, dpi: u32, size: f32) -> Option<NativeEdit> {
        let s = dpi as f32 / 96.0;
        // SAFETY: creates a child window of a live parent.
        let hwnd = unsafe {
            let inst = GetModuleHandleW(None).ok()?;
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                (rect.l * s).round() as i32,
                (rect.t * s).round() as i32,
                (rect.w() * s).round() as i32,
                (rect.h() * s).round() as i32,
                Some(parent),
                Some(HMENU(id as usize as *mut _)),
                Some(inst.into()),
                None,
            )
            .ok()?
        };
        let mut e = NativeEdit {
            hwnd,
            font: HFONT::default(),
            brush: HBRUSH::default(),
            brush_color: u32::MAX,
            size,
            font_dpi: 0,
        };
        e.apply_font(dpi);
        Some(e)
    }

    fn apply_font(&mut self, dpi: u32) {
        if dpi == self.font_dpi {
            return;
        }
        self.font_dpi = dpi;
        let face = gfx::wide(&gfx::ui_font());
        let px = (self.size * dpi as f32 / 96.0).round() as i32;
        // SAFETY: creates a GDI font, hands it to our EDIT, frees the old one.
        unsafe {
            let f = CreateFontW(
                -px,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                PCWSTR(face.as_ptr()),
            );
            SendMessageW(
                self.hwnd,
                WM_SETFONT,
                Some(WPARAM(f.0 as usize)),
                Some(LPARAM(1)),
            );
            SendMessageW(
                self.hwnd,
                EM_SETMARGINS,
                Some(WPARAM(EC_LEFTMARGIN as usize)),
                Some(LPARAM(0)),
            );
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            self.font = f;
        }
    }

    /// The EDIT window.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Moves it (DIPs) and refreshes the font for a new DPI.
    pub fn set_rect(&mut self, rect: Rect, dpi: u32) {
        let s = dpi as f32 / 96.0;
        // SAFETY: moves our own child window.
        unsafe {
            let _ = MoveWindow(
                self.hwnd,
                (rect.l * s).round() as i32,
                (rect.t * s).round() as i32,
                (rect.w() * s).round() as i32,
                (rect.h() * s).round() as i32,
                true,
            );
        }
        self.apply_font(dpi);
    }

    /// The text.
    pub fn text(&self) -> String {
        // SAFETY: reads our own window text into a sized buffer.
        unsafe {
            let n = GetWindowTextLengthW(self.hwnd).max(0) as usize;
            let mut buf = vec![0u16; n + 1];
            let got = GetWindowTextW(self.hwnd, &mut buf).max(0) as usize;
            String::from_utf16_lossy(&buf[..got.min(n)])
        }
    }

    /// Replaces the text.
    pub fn set_text(&self, t: &str) {
        let w = gfx::wide(t);
        // SAFETY: sets our own window text from a NUL-terminated buffer.
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(w.as_ptr()));
        }
    }

    /// Answer for the parent's `WM_CTLCOLOREDIT` when `lp` is this EDIT:
    /// theme text on the field colour.
    pub fn ctl_color(&mut self, wp: WPARAM, lp: LPARAM, theme: &Theme) -> Option<LRESULT> {
        if lp.0 as *mut core::ffi::c_void != self.hwnd.0 {
            return None;
        }
        let bg = theme.g(G::Field).at(0.5);
        let key = bg.key();
        // SAFETY: colours the DC Windows handed us; the brush stays alive
        // while it is the current one (freed on change and in Drop).
        unsafe {
            if key != self.brush_color {
                if !self.brush.is_invalid() {
                    let _ = DeleteObject(self.brush.into());
                }
                self.brush = CreateSolidBrush(colorref(bg));
                self.brush_color = key;
            }
            let hdc = HDC(wp.0 as *mut _);
            SetTextColor(hdc, colorref(theme.c(C::Text)));
            SetBkColor(hdc, colorref(bg));
        }
        Some(LRESULT(self.brush.0 as isize))
    }
}

impl Drop for NativeEdit {
    fn drop(&mut self) {
        // SAFETY: destroys our own child and frees our GDI objects.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            if !self.brush.is_invalid() {
                let _ = DeleteObject(self.brush.into());
            }
        }
    }
}
