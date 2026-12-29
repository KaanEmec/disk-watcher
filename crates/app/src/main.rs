//! The program for people. Everything is in the library, which the program of the checks shares.

use std::process::ExitCode;

fn main() -> ExitCode {
    disk_watcher::main()
}
