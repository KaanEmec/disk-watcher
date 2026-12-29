//! What every process has written, from one call that needs no rights. Reads only.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Wdk::Storage::FileSystem::NtQueryInformationFile;
use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::Threading::{
    GetProcessIoCounters, GetProcessTimes, IO_COUNTERS, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

/// The list of all processes, and the same with what each really sent to a disk.
pub const USUAL: i32 = 5;
pub const FULL: i32 = 148;

#[derive(Clone, Debug)]
pub struct Process {
    pub id: u32,
    pub parent: u32,
    /// In 100 ns since 1601.
    pub started: u64,
    pub name: String,
    pub written: u64,
    pub writes: u64,
    pub other: u64,
}

/// All processes. `Err` is the status of the system.
pub fn all(class: i32) -> Result<Vec<Process>, i32> {
    let mut buffer = vec![0u64; 1 << 17];
    loop {
        let (mut need, size) = (0, buffer.len() * 8);
        // SAFETY: the buffer has the size given.
        let status = unsafe {
            NtQuerySystemInformation(
                class,
                buffer.as_mut_ptr().cast::<c_void>(),
                size as u32,
                &mut need,
            )
        };
        match status {
            0 => break,
            // Too small, and it grows while we look.
            s if s == 0xC000_0004_u32 as i32 && size < 1 << 26 => {
                buffer.resize(need as usize / 8 + 8192, 0);
            }
            s => return Err(s),
        }
    }
    let base = buffer.as_ptr() as usize;
    let long = |at: usize| buffer.get(at / 8).copied().unwrap_or(0);
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        // Every entry starts at a multiple of 8, and so does each field that is read whole.
        let length = (long(at + 56) & 0xffff) as usize;
        let from = (long(at + 64) as usize).wrapping_sub(base);
        let name: Vec<u16> = (0..length / 2)
            .map(|i| from + i * 2)
            .map(|b| (long(b) >> (b % 8 * 8)) as u16)
            .collect();
        out.push(Process {
            id: long(at + 80) as u32,
            parent: long(at + 88) as u32,
            started: long(at + 32),
            name: String::from_utf16_lossy(&name),
            writes: long(at + 216),
            written: long(at + 240),
            other: long(at + 248),
        });
        match (long(at) & 0xffff_ffff) as usize {
            0 => return Ok(out),
            next => at += next,
        }
    }
}

/// The parent, if it still runs. Numbers are used again, so it must be the older one.
pub fn parent<'a>(all: &'a [Process], of: &Process) -> Option<&'a Process> {
    all.iter()
        .find(|p| p.id == of.parent && p.id != 0 && p.id != of.id && p.started <= of.started)
}

/// What can be asked about one process: its program file, start, and bytes written.
pub fn ask(id: u32) -> io::Result<(String, u64, u64)> {
    // SAFETY: only a number goes in.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut path = vec![0u16; 32_768];
    let mut n = path.len() as u32;
    let mut t = [FILETIME::default(); 4];
    let [a, b, c, d] = &mut t;
    let mut io = IO_COUNTERS::default();
    // SAFETY: the handle is open, and every pointer is to a local value of the right type.
    let ok = unsafe {
        let ok = GetProcessTimes(handle, a, b, c, d) != 0
            && GetProcessIoCounters(handle, &mut io) != 0
            && QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut n) != 0;
        CloseHandle(handle);
        ok
    };
    if !ok {
        return Err(io::Error::last_os_error());
    }
    let started = (u64::from(t[0].dwHighDateTime) << 32) | u64::from(t[0].dwLowDateTime);
    let path = String::from_utf16_lossy(&path[..n as usize]);
    Ok((path, started, io.WriteTransferCount))
}

/// The processes that have a file open now. The file is opened for its attributes only.
pub fn using(path: &Path) -> io::Result<Vec<u32>> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .access_mode(0x80)
        .share_mode(7)
        .custom_flags(0x0200_0000)
        .open(path)?;
    let mut out = [0usize; 1024];
    let mut done = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open, and the buffer has the size given. 47 asks for the users of a file.
    let status = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut done,
            out.as_mut_ptr().cast::<c_void>(),
            size_of_val(&out) as u32,
            47,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!("status {status:x}")));
    }
    let n = (out[0] & 0xffff_ffff).min(out.len() - 1);
    Ok(out[1..=n].iter().map(|id| *id as u32).collect())
}
