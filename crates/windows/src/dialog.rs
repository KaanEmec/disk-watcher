//! A message in a small window, drawn by Windows itself. It needs no permission, no registration and
//! no certificate, and it stays until someone answers. The process that shows it holds it.

use std::ptr::null_mut;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, EnumWindows, GetWindowThreadProcessId, IDCANCEL, IDNO, IDYES,
    IsWindowVisible, MB_DEFBUTTON3, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_TOPMOST,
    MB_YESNOCANCEL, MessageBoxW, PostMessageW, SetDlgItemTextW, WM_CLOSE,
};
use windows_sys::core::BOOL;

use crate::wide;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The first button, or closed.
    First,
    Second,
    Third,
}

/// An open window. It goes with this process.
pub struct Dialog(JoinHandle<Answer>);

/// Shows the window above all others, without taking the keyboard, and returns once it is visible.
/// Takes one name for a button or three. `None` when Windows did not show it within 4 seconds.
pub fn show(title: &str, text: &str, urgent: bool, buttons: &[&str]) -> Option<Dialog> {
    let (title, text) = (wide(title), wide(text));
    let three = <[&str; 3]>::try_from(buttons).ok();
    // The last one is chosen when the window is closed, so it takes the place of "Cancel".
    let kind = match three {
        Some(_) => MB_YESNOCANCEL | MB_DEFBUTTON3,
        None => MB_OK,
    };
    let (tell, thread_id) = mpsc::channel();
    let holder = thread::spawn(move || {
        let sign = if urgent { MB_ICONERROR } else { MB_ICONWARNING };
        // SAFETY: both texts end with zero and live until the window is answered.
        unsafe {
            // Else the letters are blurred on a screen with small dots.
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = tell.send(GetCurrentThreadId());
            let how = kind | sign | MB_TOPMOST;
            match MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), how) {
                IDYES => Answer::Second,
                IDNO => Answer::Third,
                _ => Answer::First,
            }
        }
    });
    let id = thread_id.recv().ok()?;
    for _ in 0..80 {
        let mut window: HWND = null_mut();
        // SAFETY: `find_visible` gets the pointer to `window` during this call only.
        unsafe { EnumThreadWindows(id, Some(find_visible), (&raw mut window) as LPARAM) };
        if !window.is_null() {
            if let Some([first, second, third]) = three {
                for (button, name) in [(IDCANCEL, first), (IDYES, second), (IDNO, third)] {
                    // SAFETY: the name ends with zero, and a window that is gone is refused.
                    unsafe { SetDlgItemTextW(window, button, wide(name).as_ptr()) };
                }
            }
            return Some(Dialog(holder));
        }
        if holder.is_finished() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    None
}

impl Dialog {
    /// Waits for a click, without using the processor.
    pub fn answer(self) -> Answer {
        self.0.join().unwrap_or(Answer::First)
    }
}

/// Closes the windows of another process as a click would, which ends it if it only held one.
pub fn close(process: u32) {
    // SAFETY: `close_if_of` gets only a number.
    unsafe { EnumWindows(Some(close_if_of), process as LPARAM) };
}

unsafe extern "system" fn find_visible(window: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `show` passed a pointer to a window that lives during the call.
    unsafe {
        if IsWindowVisible(window) != 0 {
            *(found as *mut HWND) = window;
        }
    }
    1
}

unsafe extern "system" fn close_if_of(window: HWND, process: LPARAM) -> BOOL {
    let mut owner = 0;
    // SAFETY: the window was just named by the system, and a message to one that is gone is refused.
    unsafe {
        GetWindowThreadProcessId(window, &mut owner);
        if owner == process as u32 && IsWindowVisible(window) != 0 {
            PostMessageW(window, WM_CLOSE, 0, 0);
        }
    }
    1
}
