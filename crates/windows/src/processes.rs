//! What has to be known about processes, and how to start one that outlives this one.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE_FLAG_INHERIT, SetHandleInformation};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, GetCurrentProcess, OpenProcess,
    PROCESS_MODE_BACKGROUND_BEGIN, PROCESS_MODE_BACKGROUND_END, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, SetPriorityClass,
};

/// The program for people, and the same one without a console, for the checks: Windows would show
/// a black window for a moment every time it starts the first one.
pub const PROGRAMS: [&str; 2] = ["disk-watcher.exe", "disk-watcher-check.exe"];

/// Whether it is another process of this program. By name: the installed one and a newer one that
/// removes or replaces it are not the same file.
pub fn is_another_of_this_program(pid: u32) -> bool {
    pid != std::process::id() && program(pid).is_some_and(|path| is_ours(&path))
}

fn is_ours(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    PROGRAMS.iter().any(|p| name.eq_ignore_ascii_case(p))
}

/// The file that a process was started from. `None` when it has ended or belongs to others.
fn program(pid: u32) -> Option<PathBuf> {
    let mut path = [0_u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: the handle is closed after its only use, and the buffer has the length that is given.
    let ok = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let to = path.as_mut_ptr();
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, to, &mut length);
        CloseHandle(process);
        ok
    };
    (ok != 0).then(|| OsString::from_wide(&path[..length as usize]).into())
}

/// Starts a process without a console window that stays when this one ends.
pub fn start_apart(command: &mut Command) -> io::Result<Child> {
    keep_own_output();
    // Whoever started this one may hold it in a group that ends together. Not every group lets go.
    command.creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
    command.spawn().or_else(|_| {
        command.creation_flags(CREATE_NO_WINDOW);
        command.spawn()
    })
}

/// Else the new process would get the output of this one too, and whoever reads it, such as a
/// script, would wait until the new one ends.
fn keep_own_output() {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: changes only whether a handle is passed on. A missing one is refused.
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
}

/// For helpers of Windows itself, such as `schtasks`.
pub fn without_window(command: &mut Command) -> &mut Command {
    command.creation_flags(CREATE_NO_WINDOW)
}

/// Lowest priority for processor, disk and memory, or back to normal.
pub fn background(on: bool) {
    let mode = if on {
        PROCESS_MODE_BACKGROUND_BEGIN
    } else {
        PROCESS_MODE_BACKGROUND_END
    };
    // SAFETY: only a number, and it concerns this process alone.
    unsafe { SetPriorityClass(GetCurrentProcess(), mode) };
}

/// The most memory that this process has used so far, in bytes.
#[cfg(test)]
pub(crate) fn most_memory() -> usize {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    let mut used = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of_val(&used) as u32;
    // SAFETY: the struct has the size that is given.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut used, size) };
    used.PeakWorkingSetSize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_two_programs_are_ours() {
        assert!(is_ours(Path::new(r"C:\x\Disk-Watcher.EXE")));
        assert!(is_ours(Path::new(r"C:\x\disk-watcher-check.exe")));
        assert!(!is_ours(Path::new(r"C:\disk-watcher.exe\other.exe")));
        let me = std::process::id();
        assert!(program(me).is_some() && !is_another_of_this_program(me));
        assert!(!is_another_of_this_program(4));
    }
}
