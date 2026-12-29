//! The same program for the scheduled checks on Windows, which would otherwise show a black window
//! for a moment every minute. On a Mac it is not needed and not installed.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    disk_watcher::main()
}
