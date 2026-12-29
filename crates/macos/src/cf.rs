//! The few parts of CoreFoundation that more than one module needs.

use std::ffi::c_void;
use std::ptr;

const UTF8: u32 = 0x0800_0100;

/// Hands a system string to `take`, which has to keep it if it needs it later. Text that is not
/// UTF-8 is left out.
pub fn with_string(text: &[u8], take: impl FnOnce(*const c_void)) {
    // SAFETY: the text has this length, and the string is checked, and released once.
    unsafe {
        let string =
            CFStringCreateWithBytes(ptr::null(), text.as_ptr(), text.len() as isize, UTF8, 0);
        if !string.is_null() {
            take(string);
            CFRelease(string);
        }
    }
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithBytes(
        allocator: *const c_void,
        text: *const u8,
        length: isize,
        encoding: u32,
        with_mark: u8,
    ) -> *const c_void;
    pub fn CFRelease(object: *const c_void);
}
