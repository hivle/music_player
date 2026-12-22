//! The text field the search box and the name prompt type into: [`Input`].
//!
//! On Windows it is a native EDIT child window placed over the skinned
//! field (`wp_ui::edit::NativeEdit`: system IME, caret, selection,
//! clipboard), subclassed so the keys the window wants (Esc, Enter …)
//! reach it. Everything native about it lives in this file: the handler
//! that owns one implements [`InputOwner`], puts
//! [`native_messages!`](native_messages) in its `Handler` impl, and gets
//! [`InputEvent`]s. Elsewhere there is no native control: `Input` only
//! holds its text until the screens there use wp-ui's own text field.

#[cfg(not(windows))]
use wp_ui::geom::Rect;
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
pub(super) use win::{message, Input};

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
    use wp_ui::window::Ui;

    use super::{InputEvent, InputKind, InputOwner};

    /// `EM_SETSEL` (Win32 UI Controls).
    const EM_SETSEL: u32 = 0x00B1;
    const EN_CHANGE: usize = 0x0300;
    const EN_KILLFOCUS: usize = 0x0200;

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
        pub fn create(ui: &Ui, kind: InputKind, rect: Rect, text: &str) -> Option<Input> {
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
        pub fn text(&self) -> String {
            self.edit.text()
        }

        /// Replaces the text.
        pub fn set_text(&self, t: &str) {
            self.edit.set_text(t);
        }

        /// Moves it (DIPs; `dpi` as the window's now).
        pub fn set_rect(&mut self, rect: Rect, dpi: u32) {
            self.edit.set_rect(rect, dpi);
        }

        /// Whether it has the keyboard focus.
        pub fn has_focus(&self) -> bool {
            // SAFETY: plain query.
            unsafe { GetFocus() == self.edit.hwnd() }
        }

        /// Gives it the keyboard focus with all its text selected.
        pub fn focus_select_all(&self) {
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

/// No native control here: the field only remembers its text.
#[cfg(not(windows))]
pub(super) struct Input {
    text: std::cell::RefCell<String>,
}

#[cfg(not(windows))]
impl Input {
    /// Creates the field in `ui`'s window at `rect` (DIPs) holding `text`.
    pub fn create(_ui: &Ui, _kind: InputKind, _rect: Rect, text: &str) -> Option<Input> {
        Some(Input {
            text: std::cell::RefCell::new(text.to_owned()),
        })
    }

    /// The text.
    pub fn text(&self) -> String {
        self.text.borrow().clone()
    }

    /// Replaces the text.
    pub fn set_text(&self, t: &str) {
        t.clone_into(&mut self.text.borrow_mut());
    }

    /// Moves it (DIPs; `dpi` as the window's now).
    pub fn set_rect(&mut self, _rect: Rect, _dpi: u32) {}

    /// Whether it has the keyboard focus.
    pub fn has_focus(&self) -> bool {
        false
    }

    /// Gives it the keyboard focus with all its text selected.
    pub fn focus_select_all(&self) {}
}
