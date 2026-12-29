//! The change journal of an NTFS drive (USN journal), read without admin rights. Windows gives no
//! number of files, so they are counted here: created minus deleted since the last time. What a
//! closer look reads from it is in `history`.

use std::ffi::{OsString, c_void};
use std::io;
use std::mem;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_HANDLE_EOF, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, OPEN_EXISTING, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL, READ_USN_JOURNAL_DATA_V1,
    USN_JOURNAL_DATA_V0,
};

use crate::clock::seconds;
use crate::wide;

pub(crate) const CREATED: u32 = 0x100;
pub(crate) const DELETED: u32 = 0x200;
pub(crate) const CLOSED: u32 = 0x8000_0000;
/// The answer comes in portions of this many bytes, about 700 changes each.
const PORTION: usize = 64 * 1024;

/// A place in the journal. It only means something in the journal with the same number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Position {
    pub journal: u64,
    pub next: u64,
}

/// The end of the journal now. An error where there is none, as on a drive that is not NTFS.
pub fn position(root: &Path) -> io::Result<Position> {
    end(&open(root)?)
}

/// Where the journal ends now, and how many files and folders came since `from`, less those that
/// went. `None` when the journal does not go back that far any more.
pub fn added_since(root: &Path, from: Position) -> io::Result<(Position, Option<i64>)> {
    let drive = open(root)?;
    let end = end(&drive)?;
    if from.journal != end.journal || from.next > end.next {
        return Ok((end, None));
    }
    Ok((end, count(&drive, from, end).ok()))
}

fn count(drive: &Drive, from: Position, end: Position) -> io::Result<i64> {
    let mut added = 0;
    // Only when it is closed, else a new file has several records.
    read(drive, from, end, CREATED | DELETED, true, &mut |r| {
        // One that came and went while it was open is both.
        added += i64::from(r.reason & CREATED != 0) - i64::from(r.reason & DELETED != 0);
        true
    })?;
    Ok(added)
}

/// One change of one file or folder. Without admin rights Windows leaves its name out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Record {
    pub file: u64,
    /// The folder it is in.
    pub folder: u64,
    pub position: u64,
    /// In seconds since 1970.
    pub time: u64,
    pub reason: u32,
    pub is_folder: bool,
}

/// Gives every record from `from` up to `end` that has one of the `reasons`, until `each` says no.
pub(crate) fn read(
    drive: &Drive,
    from: Position,
    end: Position,
    reasons: u32,
    only_closed: bool,
    each: &mut dyn FnMut(Record) -> bool,
) -> io::Result<()> {
    let mut buffer = vec![0_u64; PORTION / 8];
    let mut at = from.next;
    while at < end.next {
        let question = READ_USN_JOURNAL_DATA_V1 {
            StartUsn: at as i64,
            ReasonMask: reasons,
            ReturnOnlyOnClose: only_closed.into(),
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: end.journal,
            MinMajorVersion: 2,
            MaxMajorVersion: 2,
        };
        let code = FSCTL_READ_UNPRIVILEGED_USN_JOURNAL;
        let got = match ask(drive, code, Some(&question), buffer.as_mut_slice()) {
            Err(e) if e.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) => break,
            got => got?,
        };
        // SAFETY: the buffer is longer than `got`, and any bytes are valid numbers.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), got) };
        let Some(next) = bytes.first_chunk().map(|b| u64::from_ne_bytes(*b)) else {
            break;
        };
        if !portion(&bytes[8..], end.next, each) || next <= at {
            break;
        }
        at = next;
    }
    Ok(())
}

/// Takes a portion of records apart. Those from `end` on are left for the next time.
fn portion(mut records: &[u8], end: u64, each: &mut dyn FnMut(Record) -> bool) -> bool {
    while let Some((length, record)) = record(records) {
        if record.position < end && !each(record) {
            return false;
        }
        records = &records[length..];
    }
    true
}

/// The first `USN_RECORD_V2` and its length.
fn record(b: &[u8]) -> Option<(usize, Record)> {
    let short = |at: usize| Some(u32::from_ne_bytes(*b.get(at..)?.first_chunk()?));
    let long = |at: usize| Some(u64::from_ne_bytes(*b.get(at..)?.first_chunk()?));
    let length = short(0)? as usize;
    let record = Record {
        file: long(8)?,
        folder: long(16)?,
        position: long(24)?,
        time: seconds(long(32)? as i64) as u64,
        reason: short(40)?,
        is_folder: short(52)? & FILE_ATTRIBUTE_DIRECTORY != 0,
    };
    (length >= 60 && length <= b.len()).then_some((length, record))
}

/// Where the journal begins and ends now.
pub(crate) fn reach(drive: &Drive) -> io::Result<(Position, Position)> {
    let about = about(drive)?;
    let at = |next: i64| Position {
        journal: about.UsnJournalID,
        next: next as u64,
    };
    Ok((at(about.FirstUsn), at(about.NextUsn)))
}

fn end(drive: &Drive) -> io::Result<Position> {
    Ok(reach(drive)?.1)
}

fn about(drive: &Drive) -> io::Result<USN_JOURNAL_DATA_V0> {
    // SAFETY: a plain struct of numbers, for which zero is valid.
    let mut about: USN_JOURNAL_DATA_V0 = unsafe { mem::zeroed() };
    ask(drive, FSCTL_QUERY_USN_JOURNAL, None::<&()>, &mut about)?;
    Ok(about)
}

pub(crate) struct Drive(HANDLE);

impl Drop for Drive {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by this value alone.
        unsafe { CloseHandle(self.0) };
    }
}

/// `root` is `C:\`. These rights are the most that a user without admin rights gets, and enough.
pub(crate) fn open(root: &Path) -> io::Result<Drive> {
    let mut path = OsString::from(r"\\.\");
    path.push(root.to_string_lossy().trim_end_matches('\\'));
    // SAFETY: the path ends with zero; the other pointers may be null.
    let handle = unsafe {
        CreateFileW(
            wide(path).as_ptr(),
            FILE_TRAVERSE | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    match handle {
        INVALID_HANDLE_VALUE => Err(io::Error::last_os_error()),
        handle => Ok(Drive(handle)),
    }
}

/// Asks the drive something and gives the number of bytes that came back.
fn ask<I, O: ?Sized>(
    drive: &Drive,
    code: u32,
    question: Option<&I>,
    answer: &mut O,
) -> io::Result<usize> {
    let (from, size) = question.map_or((null(), 0), |q| {
        ((&raw const *q).cast::<c_void>(), mem::size_of::<I>())
    });
    let room = mem::size_of_val(answer);
    let mut got = 0;
    // SAFETY: both buffers are valid for the sizes that are given.
    let ok = unsafe {
        DeviceIoControl(
            drive.0,
            code,
            from,
            size as u32,
            (&raw mut *answer).cast::<c_void>(),
            room as u32,
            &mut got,
            null_mut(),
        )
    };
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(got as usize),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volumes::system_root;

    fn made_up(position: u64, reason: u32) -> Vec<u8> {
        let mut record = vec![0; 64];
        record[..4].copy_from_slice(&64_u32.to_ne_bytes());
        record[24..32].copy_from_slice(&position.to_ne_bytes());
        record[40..44].copy_from_slice(&reason.to_ne_bytes());
        record
    }

    #[test]
    fn records_are_read_up_to_the_end() {
        let mut all = Vec::new();
        for n in 0..5 {
            all.extend(made_up(n, CREATED | CLOSED));
        }
        all.extend(made_up(5, DELETED | CLOSED));
        all.extend(made_up(6, CREATED | DELETED | CLOSED));
        all.extend(made_up(7, CREATED | CLOSED));
        let positions = |records: &[u8], end| {
            let mut found = Vec::new();
            portion(records, end, &mut |r| {
                found.push(r.position);
                true
            });
            found
        };
        assert_eq!(positions(&all, 7), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(positions(&all, 8).len(), 8);
        // A cut or damaged record ends the reading.
        assert_eq!(positions(&all[..100], 8), [0]);
        assert_eq!(positions(&[0; 64], 8), []);
    }

    #[test]
    fn the_journal_of_this_pc_is_readable() {
        let root = system_root().unwrap();
        let now = position(&root).unwrap();
        let (later, added) = added_since(&root, now).unwrap();
        assert!(later.next >= now.next && added.is_some());
        let another = Position { journal: 1, ..now };
        assert_eq!(added_since(&root, another).unwrap().1, None);
        let gone = Position { next: 8, ..now };
        assert_eq!(added_since(&root, gone).unwrap().1, None);
    }
}
