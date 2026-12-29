//! The USN journal of an NTFS drive, read without admin rights. Reads only.

use std::collections::HashMap;
use std::ffi::{OsStr, c_void};
use std::io;
use std::mem;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_HANDLE_EOF, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FileIdType,
    GetFinalPathNameByHandleW, OPEN_EXISTING, OpenFileById, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
    FSCTL_READ_USN_JOURNAL, NTFS_VOLUME_DATA_BUFFER, READ_USN_JOURNAL_DATA_V1, USN_JOURNAL_DATA_V0,
};

pub const CREATE: u32 = 0x100;
pub const DELETE: u32 = 0x200;
pub const CLOSE: u32 = 0x8000_0000;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

pub struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by this value alone.
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain([0]).collect()
}

fn open(path: &str, access: u32) -> io::Result<Handle> {
    // SAFETY: the path ends with zero; the other pointers may be null.
    let handle = unsafe {
        CreateFileW(
            wide(path).as_ptr(),
            access,
            SHARE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(Handle(handle))
    }
}

/// Asks a drive something. Gives the number of bytes that came back.
fn ask<I, O: ?Sized>(on: &Handle, code: u32, input: Option<&I>, out: &mut O) -> io::Result<usize> {
    let (from, size) = input.map_or((null(), 0), |i| {
        ((&raw const *i).cast::<c_void>(), mem::size_of::<I>())
    });
    let room = mem::size_of_val(out);
    let mut got = 0;
    // SAFETY: both buffers are valid for the sizes given.
    let ok = unsafe {
        DeviceIoControl(
            on.0,
            code,
            from,
            size as u32,
            (&raw mut *out).cast::<c_void>(),
            room as u32,
            &mut got,
            null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(got as usize)
    }
}

pub struct Record {
    pub file: u64,
    pub parent: u64,
    pub usn: i64,
    /// Seconds since 1970.
    pub time: f64,
    pub reason: u32,
    pub name: String,
}

pub struct Journal {
    volume: Handle,
    root: Handle,
    pub about: USN_JOURNAL_DATA_V0,
}

impl Journal {
    /// `drive` is `C:`.
    pub fn open(drive: &str) -> io::Result<Journal> {
        let volume = open(&format!(r"\\.\{drive}"), FILE_TRAVERSE | SYNCHRONIZE)?;
        let root = open(&format!(r"{drive}\"), FILE_READ_ATTRIBUTES)?;
        // SAFETY: plain numbers, for which zero is valid.
        let mut about: USN_JOURNAL_DATA_V0 = unsafe { mem::zeroed() };
        ask(&volume, FSCTL_QUERY_USN_JOURNAL, None::<&()>, &mut about)?;
        Ok(Journal {
            volume,
            root,
            about,
        })
    }

    pub fn next(&self) -> io::Result<i64> {
        // SAFETY: as above.
        let mut about: USN_JOURNAL_DATA_V0 = unsafe { mem::zeroed() };
        ask(
            &self.volume,
            FSCTL_QUERY_USN_JOURNAL,
            None::<&()>,
            &mut about,
        )?;
        Ok(about.NextUsn)
    }

    /// Records from `start` to the end, at most `most`. Gives where it stopped.
    pub fn read(
        &self,
        start: i64,
        reasons: u32,
        only_on_close: bool,
        most: usize,
        privileged: bool,
        mut each: impl FnMut(Record),
    ) -> io::Result<i64> {
        let code = if privileged {
            FSCTL_READ_USN_JOURNAL
        } else {
            FSCTL_READ_UNPRIVILEGED_USN_JOURNAL
        };
        let mut buffer = vec![0u64; 8192];
        let (mut at, mut n) = (start, 0);
        loop {
            let input = READ_USN_JOURNAL_DATA_V1 {
                StartUsn: at,
                ReasonMask: reasons,
                ReturnOnlyOnClose: u32::from(only_on_close),
                Timeout: 0,
                BytesToWaitFor: 0,
                UsnJournalID: self.about.UsnJournalID,
                MinMajorVersion: 2,
                MaxMajorVersion: 2,
            };
            let got = match ask(&self.volume, code, Some(&input), buffer.as_mut_slice()) {
                Ok(got) => got,
                Err(e) if e.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) => return Ok(at),
                Err(e) => return Err(e),
            };
            let bytes: Vec<u8> = buffer
                .iter()
                .flat_map(|w| w.to_ne_bytes())
                .take(got)
                .collect();
            let Some(next) = number(&bytes, 0) else {
                return Ok(at);
            };
            let mut from = 8;
            while let Some((record, length)) = parse(&bytes[from.min(bytes.len())..]) {
                each(record);
                n += 1;
                from += length;
            }
            if next as i64 == at || n >= most {
                return Ok(next as i64);
            }
            at = next as i64;
        }
    }

    /// The path that a file or folder has now, from its number.
    pub fn path(&self, id: u64) -> io::Result<String> {
        // SAFETY: plain numbers, for which zero is valid.
        let mut what: FILE_ID_DESCRIPTOR = unsafe { mem::zeroed() };
        what.dwSize = mem::size_of_val(&what) as u32;
        what.Type = FileIdType;
        what.Anonymous.FileId = id as i64;
        // SAFETY: the handle is open, and `what` is complete.
        let handle = unsafe {
            OpenFileById(
                self.root.0,
                &what,
                FILE_READ_ATTRIBUTES,
                SHARE,
                null(),
                FILE_FLAG_BACKUP_SEMANTICS,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let handle = Handle(handle);
        let mut text = vec![0u16; 32_768];
        // SAFETY: the buffer has the length given.
        let n =
            unsafe { GetFinalPathNameByHandleW(handle.0, text.as_mut_ptr(), text.len() as u32, 0) }
                as usize;
        if n == 0 || n > text.len() {
            return Err(io::Error::last_os_error());
        }
        let path = String::from_utf16_lossy(&text[..n]);
        Ok(path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned())
    }

    /// Does the drive tell the size of its file table? (free records are in it too)
    pub fn table(&self) -> io::Result<NTFS_VOLUME_DATA_BUFFER> {
        // SAFETY: plain numbers, for which zero is valid.
        let mut out: NTFS_VOLUME_DATA_BUFFER = unsafe { mem::zeroed() };
        ask(
            &self.volume,
            FSCTL_GET_NTFS_VOLUME_DATA,
            None::<&()>,
            &mut out,
        )?;
        Ok(out)
    }
}

/// Paths of many folders, with the numbers of those that have none any more.
pub fn paths(
    journal: &Journal,
    ids: impl Iterator<Item = u64>,
) -> HashMap<u64, io::Result<String>> {
    ids.map(|id| (id, journal.path(id))).collect()
}

fn number(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// One `USN_RECORD_V2`, and its length.
fn parse(b: &[u8]) -> Option<(Record, usize)> {
    let short = |at: usize| Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let length = short(0)? as usize;
    if length < 60 || length > b.len() || short(4)? & 0xffff != 2 {
        return None;
    }
    let names = short(56)?;
    let (n, from) = ((names & 0xffff) as usize, (names >> 16) as usize);
    let name: Vec<u16> = b
        .get(from..from + n)?
        .as_chunks()
        .0
        .iter()
        .map(|c| u16::from_ne_bytes(*c))
        .collect();
    let record = Record {
        file: number(b, 8)?,
        parent: number(b, 16)?,
        usn: number(b, 24)? as i64,
        // From 100 ns since 1601.
        time: number(b, 32)? as f64 / 1e7 - 11_644_473_600.0,
        reason: short(40)?,
        name: String::from_utf16_lossy(&name),
    };
    Some((record, length))
}
