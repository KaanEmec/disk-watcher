//! Puts text on the clipboard.

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

use crate::wide;

pub fn copy(text: &str) -> io::Result<()> {
    let text = wide(text.replace('\n', "\r\n"));
    // Another program may have it open for a moment.
    let open = (0..20).any(|n: u64| {
        std::thread::sleep(std::time::Duration::from_millis(50 * n.min(1)));
        // SAFETY: the clipboard needs no window here, and is closed at the end.
        (unsafe { OpenClipboard(null_mut()) }) != 0
    });
    if !open {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the memory is as large as the text and is filled while it is locked. Once the clipboard
    // has taken it, it belongs to Windows.
    unsafe {
        EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(text.as_slice()));
        let to = if memory.is_null() {
            null_mut()
        } else {
            GlobalLock(memory).cast::<u16>()
        };
        let mut done = false;
        if !to.is_null() {
            to.copy_from_nonoverlapping(text.as_ptr(), text.len());
            GlobalUnlock(memory);
            done = !SetClipboardData(CF_UNICODETEXT.into(), memory).is_null();
        }
        let result = if done {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
        if !done && !memory.is_null() {
            GlobalFree(memory);
        }
        CloseClipboard();
        result
    }
}
