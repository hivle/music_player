//! The text field the search box and the name prompt type into: [`Input`].
//!
//! On Windows it is a native EDIT child window placed over the skinned
//! field (`wp_ui::edit::NativeEdit`: system IME, caret, selection,
//! clipboard), subclassed so the keys the window wants (Esc, Enter …)
//! reach it. Everything native about it lives in this file: the handler
//! that owns one implements [`InputOwner`], puts
//! [`native_messages!`](native_messages) in its `Handler` impl, and gets
//! [`InputEvent`]s. Elsewhere it is wp-ui's own text field
//! (`wp_ui::textfield`), a widget of the window; its events and keys come
//! through the owner's `event` and `key`, which ask [`event`] and [`key`]
//! first (on Windows those never have anything to say).

use wp_ui::window::Ui;

/// Which field: they differ in the keys they hand to their window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InputKind {
    /// The search box: Esc, Enter, Down and Tab go to the window.
    Search,
    /// The name prompt: Enter and Esc go to the window.
    Prompt,
}

/// What an [`Input`] tells its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InputEvent {
    /// One of the kind's keys was pressed in the field (`VK_*`).
    Key(u16),
    /// The text changed (search box only).
    Changed,
    /// The field lost the keyboard focus (search box only).
    FocusLost,
}

/// A window handler with an [`Input`].
pub(super) trait InputOwner {
    /// Where it keeps the input (`None` while there is none), and its kind.
    fn input(&mut self) -> (&mut Option<Input>, InputKind);
    /// Something happened in the input.
    fn input_event(&mut self, ui: &mut Ui, e: InputEvent);
    /// A key pressed in the search box, before the box gets it: an open menu
    /// may want it. True if used. (Only the native control asks; elsewhere
    /// the owner's `key_first` is asked for every key.)
    #[cfg(windows)]
    fn menu_key(&mut self, _ui: &mut Ui, _k: wp_ui::window::Key) -> bool {
        false
    }
}

/// Put this in the `impl Handler` of an [`InputOwner`]: on Windows it is
/// the raw message hook that feeds the native control's notifications to
/// [`InputOwner::input_event`]; elsewhere it is nothing.
#[cfg(windows)]
macro_rules! native_messages {
    () => {
        fn message(
            &mut self,
            ui: &mut wp_ui::window::Ui,
            msg: u32,
            wp: windows::Win32::Foundation::WPARAM,
            lp: windows::Win32::Foundation::LPARAM,
        ) -> Option<windows::Win32::Foundation::LRESULT> {
            $crate::ui::input::message(self, ui, msg, wp, lp)
        }
    };
}
#[cfg(not(windows))]
macro_rules! native_messages {
    () => {};
}
pub(super) use native_messages;

#[cfg(windows)]
pub(super) use win::{event, key, message, Input};

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetParent, PostMessageW, SendMessageW, WM_APP, WM_CHAR, WM_COMMAND, WM_CTLCOLOREDIT,
        WM_KEYDOWN,
    };
    use wp_ui::edit::NativeEdit;
    use wp_ui::geom::Rect;
    use wp_ui::keys::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB};
    use wp_ui::window::{modifiers, Event, Key, Ui};

    use super::{InputEvent, InputKind, InputOwner};

    /// `EM_SETSEL` (Win32 UI Controls).
    const EM_SETSEL: u32 = 0x00B1;
    const EN_CHANGE: usize = 0x0300;
    const EN_KILLFOCUS: usize = 0x0200;
    /// Sent by the search box's subclass for a key (`wParam`): an answer
    /// other than 0 means that an open menu used it.
    const MENU_KEY: u32 = WM_APP + 0x43;

    impl InputKind {
        /// The EDIT's child id (its `WM_COMMAND` notifications carry it).
        fn child_id(self) -> u16 {
            match self {
                InputKind::Search => 1001,
                InputKind::Prompt => 1101,
            }
        }

        /// The message the subclass posts to the parent for a key.
        fn key_message(self) -> u32 {
            match self {
                InputKind::Search => WM_APP + 0x41,
                InputKind::Prompt => WM_APP + 0x42,
            }
        }

        fn subclass_id(self) -> usize {
            match self {
                InputKind::Search => 1,
                InputKind::Prompt => 2,
            }
        }
    }

    /// The native text field.
    pub(in crate::ui) struct Input {
        edit: NativeEdit,
    }

    impl Input {
        /// Creates the field in `ui`'s window at `rect` (DIPs) holding
        /// `text`.
        pub fn create(ui: &mut Ui, kind: InputKind, rect: Rect, text: &str) -> Option<Input> {
            let edit = NativeEdit::create(ui.id().hwnd(), kind.child_id(), rect, ui.dpi(), 12.0)?;
            edit.set_text(text);
            // SAFETY: subclasses our own child EDIT; the procedure only
            // posts to its parent.
            unsafe {
                let _ = SetWindowSubclass(
                    edit.hwnd(),
                    Some(edit_proc),
                    kind.subclass_id(),
                    kind as usize,
                );
            }
            Some(Input { edit })
        }

        /// The text.
        pub fn text(&self, _ui: &Ui) -> String {
            self.edit.text()
        }

        /// Replaces the text.
        pub fn set_text(&self, _ui: &mut Ui, t: &str) {
            self.edit.set_text(t);
        }

        /// (The native control covers the painted placeholder.)
        pub fn set_placeholder(&self, _ui: &mut Ui, _t: &str) {}

        /// Moves it (DIPs; `dpi` as the window's now).
        pub fn set_rect(&mut self, _ui: &mut Ui, rect: Rect, dpi: u32) {
            self.edit.set_rect(rect, dpi);
        }

        /// Whether it has the keyboard focus.
        pub fn has_focus(&self, _ui: &Ui) -> bool {
            // SAFETY: plain query.
            unsafe { GetFocus() == self.edit.hwnd() }
        }

        /// Gives it the keyboard focus with all its text selected.
        pub fn focus_select_all(&self, _ui: &mut Ui) {
            // SAFETY: focuses our own child window and selects its text.
            unsafe {
                let _ = SetFocus(Some(self.edit.hwnd()));
                SendMessageW(
                    self.edit.hwnd(),
                    EM_SETSEL,
                    Some(WPARAM(0)),
                    Some(LPARAM(-1)),
                );
            }
        }

        /// Takes it off the window (dropping it destroys the control).
        pub fn close(self, _ui: &mut Ui) {}
    }

    /// The control's events come through [`message`].
    pub(in crate::ui) fn event<H: InputOwner>(_h: &mut H, _ui: &mut Ui, _e: &Event) -> bool {
        false
    }

    /// The control gets its keys itself.
    pub(in crate::ui) fn key<H: InputOwner>(_h: &mut H, _ui: &mut Ui, _k: Key) -> bool {
        false
    }

    /// The owner window's raw message hook (see `native_messages!`).
    pub(in crate::ui) fn message<H: InputOwner>(
        h: &mut H,
        ui: &mut Ui,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> Option<LRESULT> {
        let (slot, kind) = h.input();
        if msg == kind.key_message() {
            // Also when the field is gone by now: the key was pressed.
            h.input_event(ui, InputEvent::Key(wp.0 as u16));
            return Some(LRESULT(0));
        }
        if msg == MENU_KEY {
            let m = modifiers();
            let k = Key {
                vk: wp.0 as u16,
                ctrl: m.ctrl,
                shift: m.shift,
                alt: m.alt,
                repeat: lp.0 & (1 << 30) != 0,
            };
            return Some(LRESULT(h.menu_key(ui, k) as isize));
        }
        let input = slot.as_mut()?;
        match msg {
            WM_CTLCOLOREDIT => {
                let theme = ui.theme();
                input.edit.ctl_color(wp, lp, &theme)
            }
            WM_COMMAND
                if kind == InputKind::Search && wp.0 & 0xFFFF == kind.child_id() as usize =>
            {
                match wp.0 >> 16 {
                    EN_CHANGE => h.input_event(ui, InputEvent::Changed),
                    EN_KILLFOCUS => h.input_event(ui, InputEvent::FocusLost),
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    /// The EDIT's subclass: the kind's keys go to the window (posted),
    /// their characters are swallowed, Ctrl+A selects everything.
    extern "system" fn edit_proc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        let kind = if data == InputKind::Prompt as usize {
            InputKind::Prompt
        } else {
            InputKind::Search
        };
        let search = kind == InputKind::Search;
        // SAFETY: forwards to our parent / the default subclass procedure.
        unsafe {
            if msg == WM_KEYDOWN {
                let vk = wp.0 as u16;
                if search {
                    let used = GetParent(hwnd)
                        .map(|p| SendMessageW(p, MENU_KEY, Some(wp), Some(lp)))
                        .is_ok_and(|r| r.0 != 0);
                    if used {
                        return LRESULT(0);
                    }
                }
                if vk == VK_ESCAPE || vk == VK_RETURN || (search && (vk == VK_DOWN || vk == VK_TAB))
                {
                    if let Ok(parent) = GetParent(hwnd) {
                        let _ = PostMessageW(
                            Some(parent),
                            kind.key_message(),
                            WPARAM(vk as usize),
                            LPARAM(0),
                        );
                    }
                    return LRESULT(0);
                }
            }
            if msg == WM_CHAR {
                match wp.0 {
                    0x0D | 0x1B => return LRESULT(0),
                    0x09 if search => return LRESULT(0),
                    0x01 => {
                        SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            DefSubclassProc(hwnd, msg, wp, lp)
        }
    }
}

#[cfg(not(windows))]
pub(super) use portable::{event, key, Input};

#[cfg(not(windows))]
mod portable {
    use wp_ui::geom::Rect;
    use wp_ui::keys::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB};
    use wp_ui::textfield::{FieldEvent, TextField};
    use wp_ui::window::{Event, Key, SystemClipboard, Ui, WidgetId};

    use super::{InputEvent, InputKind, InputOwner};

    /// The own-drawn text field: a widget of the window, drawn over the
    /// skinned field with the same frame. Widgets are never removed, so a
    /// closed one is hidden and used again.
    pub(in crate::ui) struct Input {
        id: WidgetId,
        kind: InputKind,
    }

    /// The whole field around the text area `r` (what `SearchBox::edit_rect`
    /// and the name prompt take off it for the native control).
    fn frame(kind: InputKind, r: Rect) -> Rect {
        let (left, right) = match kind {
            InputKind::Search => (26.0, 21.0), // with the magnifier and the ×
            InputKind::Prompt => (6.0, 6.0),
        };
        Rect::new(r.l - left, r.t - 3.0, r.r + right, r.b + 3.0)
    }

    impl Input {
        /// Creates the field in `ui`'s window at `rect` (DIPs) holding
        /// `text`.
        pub fn create(ui: &mut Ui, kind: InputKind, rect: Rect, text: &str) -> Option<Input> {
            let id = ui.find::<TextField>().unwrap_or_else(|| {
                let mut f = match kind {
                    InputKind::Search => TextField::search(Rect::default(), ""),
                    InputKind::Prompt => TextField::new(Rect::default()),
                };
                f.set_clipboard(Box::new(SystemClipboard));
                ui.add(f)
            });
            ui.set_rect(id, frame(kind, rect));
            ui.set_visible(id, true);
            ui.update::<TextField, _>(id, |f| f.set_text(text));
            Some(Input { id, kind })
        }

        /// The text.
        pub fn text(&self, ui: &Ui) -> String {
            ui.get::<TextField>(self.id)
                .map(|f| f.text().to_owned())
                .unwrap_or_default()
        }

        /// Replaces the text.
        pub fn set_text(&self, ui: &mut Ui, t: &str) {
            ui.update::<TextField, _>(self.id, |f| f.set_text(t));
        }

        /// What it shows while it is empty.
        pub fn set_placeholder(&self, ui: &mut Ui, t: &str) {
            let same = (ui.get::<TextField>(self.id)).is_some_and(|f| f.placeholder() == t);
            if !same {
                ui.update::<TextField, _>(self.id, |f| f.set_placeholder(t));
            }
        }

        /// Moves it (DIPs; `dpi` as the window's now).
        pub fn set_rect(&mut self, ui: &mut Ui, rect: Rect, _dpi: u32) {
            let r = frame(self.kind, rect);
            if ui.rect(self.id) != Some(r) {
                ui.set_rect(self.id, r);
            }
        }

        /// Whether it has the keyboard focus.
        pub fn has_focus(&self, ui: &Ui) -> bool {
            ui.get::<TextField>(self.id).is_some_and(|f| f.base.focused)
        }

        /// Gives it the keyboard focus with all its text selected.
        pub fn focus_select_all(&self, ui: &mut Ui) {
            ui.set_focus(Some(self.id));
            ui.update::<TextField, _>(self.id, TextField::select_all);
        }

        /// Takes it off the window.
        pub fn close(self, ui: &mut Ui) {
            if self.has_focus(ui) {
                ui.set_focus(None);
            }
            ui.set_visible(self.id, false);
        }
    }

    /// First thing in the owner's `Handler::event`: true if `e` came from
    /// its input (and was turned into an [`InputEvent`]).
    pub(in crate::ui) fn event<H: InputOwner>(h: &mut H, ui: &mut Ui, e: &Event) -> bool {
        if ui.get::<TextField>(e.id).is_none() {
            return false;
        }
        let (slot, kind) = h.input();
        // (The last words of a field that is closed: dropped.)
        if slot.is_none() {
            return true;
        }
        let search = kind == InputKind::Search;
        let e = match FieldEvent::from_kind(e.kind) {
            Some(FieldEvent::Submit) => InputEvent::Key(VK_RETURN),
            Some(FieldEvent::Cancel) => InputEvent::Key(VK_ESCAPE),
            Some(FieldEvent::Changed) if search => InputEvent::Changed,
            Some(FieldEvent::Blur) if search => InputEvent::FocusLost,
            _ => return true,
        };
        h.input_event(ui, e);
        true
    }

    /// In the owner's `Handler::key`: true if the key was pressed in the
    /// focused input. Down and Tab leave the search box; a key the field
    /// has no use for does nothing, as in the native control (Up is not
    /// the volume there). Shortcuts with Ctrl or Alt stay the window's.
    pub(in crate::ui) fn key<H: InputOwner>(h: &mut H, ui: &mut Ui, k: Key) -> bool {
        let (slot, kind) = h.input();
        if k.ctrl || k.alt || !slot.as_ref().is_some_and(|i| i.has_focus(ui)) {
            return false;
        }
        if kind == InputKind::Search && (k.vk == VK_DOWN || k.vk == VK_TAB) {
            h.input_event(ui, InputEvent::Key(k.vk));
        }
        true
    }
}
