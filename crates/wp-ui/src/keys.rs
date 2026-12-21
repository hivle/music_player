//! Virtual-key codes for [`crate::window::Key::vk`]: the Win32 `VK_*`
//! numbers, which every window backend reports. Letters and digits are
//! their upper-case ASCII codes (`b'A' as u16`) and have no constant.

/// Backspace.
pub const VK_BACK: u16 = 0x08;
/// Tab.
pub const VK_TAB: u16 = 0x09;
/// Enter.
pub const VK_RETURN: u16 = 0x0D;
/// Shift (either side).
pub const VK_SHIFT: u16 = 0x10;
/// Ctrl (either side).
pub const VK_CONTROL: u16 = 0x11;
/// Esc.
pub const VK_ESCAPE: u16 = 0x1B;
/// Space bar.
pub const VK_SPACE: u16 = 0x20;
/// Page Up.
pub const VK_PRIOR: u16 = 0x21;
/// Page Down.
pub const VK_NEXT: u16 = 0x22;
/// End.
pub const VK_END: u16 = 0x23;
/// Home.
pub const VK_HOME: u16 = 0x24;
/// Left arrow.
pub const VK_LEFT: u16 = 0x25;
/// Up arrow.
pub const VK_UP: u16 = 0x26;
/// Right arrow.
pub const VK_RIGHT: u16 = 0x27;
/// Down arrow.
pub const VK_DOWN: u16 = 0x28;
/// Delete.
pub const VK_DELETE: u16 = 0x2E;

#[cfg(all(test, windows))]
mod tests {
    use windows::Win32::UI::Input::KeyboardAndMouse as win;

    #[test]
    fn same_numbers_as_win32() {
        let pairs = [
            (super::VK_BACK, win::VK_BACK),
            (super::VK_TAB, win::VK_TAB),
            (super::VK_RETURN, win::VK_RETURN),
            (super::VK_SHIFT, win::VK_SHIFT),
            (super::VK_CONTROL, win::VK_CONTROL),
            (super::VK_ESCAPE, win::VK_ESCAPE),
            (super::VK_SPACE, win::VK_SPACE),
            (super::VK_PRIOR, win::VK_PRIOR),
            (super::VK_NEXT, win::VK_NEXT),
            (super::VK_END, win::VK_END),
            (super::VK_HOME, win::VK_HOME),
            (super::VK_LEFT, win::VK_LEFT),
            (super::VK_UP, win::VK_UP),
            (super::VK_RIGHT, win::VK_RIGHT),
            (super::VK_DOWN, win::VK_DOWN),
            (super::VK_DELETE, win::VK_DELETE),
        ];
        for (ours, theirs) in pairs {
            assert_eq!(ours, theirs.0);
        }
    }
}
