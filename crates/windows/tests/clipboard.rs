//! A test program of its own, because it moves this whole process to another window station. Each
//! has its own clipboard, so the one of the user stays as it is.
#![cfg(windows)]

use std::ptr::null;

use watcher_windows::clipboard::copy;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::StationsAndDesktops::{
    CreateDesktopW, CreateWindowStationW, SetProcessWindowStation, SetThreadDesktop,
};

const ALL: u32 = 0x1000_0000;

#[test]
fn text_arrives_whole_and_the_newest_wins() {
    let name: Vec<u16> = "desk\0".encode_utf16().collect();
    // SAFETY: the name ends with zero, and the other pointers may be null.
    unsafe {
        let station = CreateWindowStationW(null(), 0, ALL, null());
        assert!(!station.is_null() && SetProcessWindowStation(station) != 0);
        let desk = CreateDesktopW(name.as_ptr(), null(), null(), 0, ALL, null());
        assert!(!desk.is_null() && SetThreadDesktop(desk) != 0);
    }
    for text in ["first", "Zürich\n\"~\\AppData\"\n\u{1f600}\n"] {
        copy(text).unwrap();
        assert_eq!(read(), text.replace('\n', "\r\n"));
    }
}

fn read() -> String {
    // SAFETY: the text on the clipboard ends with zero and stays there while it is open.
    unsafe {
        assert!(OpenClipboard(std::ptr::null_mut()) != 0);
        let memory = GetClipboardData(13);
        let text = GlobalLock(memory).cast::<u16>();
        assert!(!text.is_null());
        let length = (0..).take_while(|i| *text.add(*i) != 0).count();
        let text = String::from_utf16(std::slice::from_raw_parts(text, length)).unwrap();
        GlobalUnlock(memory);
        CloseClipboard();
        text
    }
}
