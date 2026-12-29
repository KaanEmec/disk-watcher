//! Everything that asks Windows, without admin rights. The counterpart of `watcher-macos`.
#![cfg(windows)]

pub mod clipboard;
pub mod clock;
pub mod dialog;
pub mod files;
pub mod folders;
pub mod history;
pub mod journal;
pub mod processes;
pub mod volumes;
pub mod writers;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

/// Text as Windows wants it: 16 bits a letter, and a zero at the end.
fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}
