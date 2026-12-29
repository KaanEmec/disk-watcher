//! A message in a small window with buttons, drawn by macOS itself. It needs no permission, no app
//! bundle and no certificate, and it stays until someone answers.

use std::ffi::c_void;
use std::time::Duration;
use std::{mem, process, ptr, thread};

use crate::cf::{CFRelease, with_string};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The first button, or closed.
    First,
    Second,
    Third,
}

/// An open window. It would outlive this process, so `SIGTERM` closes it first.
pub struct Dialog(*mut c_void);

const STOP_SIGN: usize = 0;
const NOTE: usize = 1;

/// Shows the window and returns at once. `None` when macOS refuses. Only once in a process, and
/// before any other thread is started.
pub fn show(title: &str, text: &str, urgent: bool, buttons: &[&str]) -> Option<Dialog> {
    // Before there is a window, so that the signal can never end the process and leave it behind.
    let end = hold_back_the_end();
    // SAFETY: the keys are constants of the system, and the dictionary keeps what is put in.
    unsafe {
        let all = CFDictionaryCreateMutable(
            ptr::null(),
            0,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        let put = |key: *const c_void, text: &str| {
            with_string(text.as_bytes(), |text| CFDictionarySetValue(all, key, text));
        };
        put(kCFUserNotificationAlertHeaderKey, title);
        put(kCFUserNotificationAlertMessageKey, text);
        let keys = [
            kCFUserNotificationDefaultButtonTitleKey,
            kCFUserNotificationAlternateButtonTitleKey,
            kCFUserNotificationOtherButtonTitleKey,
        ];
        for (key, button) in keys.into_iter().zip(buttons) {
            put(key, button);
        }
        let mut error = 0;
        let sign = if urgent { STOP_SIGN } else { NOTE };
        // 0 seconds: it never closes by itself.
        let dialog = CFUserNotificationCreate(ptr::null(), 0.0, sign, &mut error, all);
        CFRelease(all);
        (!dialog.is_null() && error == 0).then(|| {
            close_when_ended(dialog as usize, end);
            Dialog(dialog)
        })
    }
}

/// From here on `SIGTERM` only waits.
fn hold_back_the_end() -> libc::sigset_t {
    // SAFETY: a set of signals that lives on this stack, first emptied.
    unsafe {
        let mut end = mem::zeroed();
        libc::sigemptyset(&mut end);
        libc::sigaddset(&mut end, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &end, ptr::null_mut());
        end
    }
}

fn close_when_ended(dialog: usize, end: libc::sigset_t) {
    thread::spawn(move || {
        let mut signal = 0;
        // SAFETY: the dialog is never released, and it may be cancelled from another thread.
        unsafe {
            libc::sigwait(&end, &mut signal);
            CFUserNotificationCancel(dialog as *mut c_void);
        }
        // Time for what a click has begun. After that nothing may keep the process alive.
        thread::sleep(Duration::from_secs(2));
        process::exit(0);
    });
}

impl Dialog {
    /// Waits for a click, without using the processor.
    pub fn answer(self) -> Answer {
        let mut answer = 0;
        // SAFETY: `show` made it, and it is used only once.
        let failed = unsafe { CFUserNotificationReceiveResponse(self.0, 0.0, &mut answer) } != 0;
        match answer & 3 {
            1 if !failed => Answer::Second,
            2 if !failed => Answer::Third,
            _ => Answer::First,
        }
    }
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFUserNotificationAlertHeaderKey: *const c_void;
    static kCFUserNotificationAlertMessageKey: *const c_void;
    static kCFUserNotificationDefaultButtonTitleKey: *const c_void;
    static kCFUserNotificationAlternateButtonTitleKey: *const c_void;
    static kCFUserNotificationOtherButtonTitleKey: *const c_void;
    fn CFDictionaryCreateMutable(
        allocator: *const c_void,
        most: isize,
        keys: *const c_void,
        values: *const c_void,
    ) -> *mut c_void;
    fn CFDictionarySetValue(all: *mut c_void, key: *const c_void, value: *const c_void);
    fn CFUserNotificationCreate(
        allocator: *const c_void,
        seconds: f64,
        flags: usize,
        error: *mut i32,
        texts: *const c_void,
    ) -> *mut c_void;
    fn CFUserNotificationCancel(dialog: *mut c_void) -> i32;
    fn CFUserNotificationReceiveResponse(
        dialog: *mut c_void,
        seconds: f64,
        answer: *mut usize,
    ) -> i32;
}
