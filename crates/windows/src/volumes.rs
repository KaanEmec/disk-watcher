//! Which drives are watched, and their quick numbers.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumePathNameW};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;

use crate::wide;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    /// `data` for the drive of Windows, which keeps its history whatever its letter is, or
    /// `other` for a home folder on another drive or a test volume.
    pub id: String,
    /// `C:\`
    pub root: PathBuf,
    pub free: u64,
    pub total: u64,
    /// Windows has no number of files. This one is counted from the change journal: only its
    /// growth means anything. `None` until it is counted, and where there is no journal.
    pub files: Option<u64>,
}

/// The drive of Windows, and the one with the home folder if that is another. Other drives are left
/// out: a full one does not endanger the computer, and backup disks fill up by design.
pub fn watched(home: &Path) -> io::Result<Vec<Volume>> {
    let mut all = vec![at(&system()?)?];
    all.extend(at(home).ok().filter(|v| v.root != all[0].root));
    Ok(all)
}

/// The folder of Windows, which is on the drive of the system.
fn system() -> io::Result<PathBuf> {
    // SAFETY: the buffer has the length that is given.
    text(|to, room| unsafe { GetSystemWindowsDirectoryW(to, room) })
}

/// The root of the drive of Windows, for its change journal.
pub fn system_root() -> io::Result<PathBuf> {
    root(&system()?)
}

fn root(path: &Path) -> io::Result<PathBuf> {
    let path = wide(path);
    // SAFETY: the path ends with zero, and the buffer has the length that is given.
    text(|to, room| unsafe {
        match GetVolumePathNameW(path.as_ptr(), to, room) {
            0 => 0,
            _ => 1,
        }
    })
}

/// The drive that a path is on.
pub fn at(path: &Path) -> io::Result<Volume> {
    let root = root(path)?;
    let (mut free, mut total) = (0, 0);
    // SAFETY: the path ends with zero, and the pointers are valid for the call.
    if unsafe { GetDiskFreeSpaceExW(wide(&root).as_ptr(), &mut free, &mut total, null_mut()) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let main = system_root().is_ok_and(|main| main == root);
    Ok(Volume {
        id: if main { "data" } else { "other" }.into(),
        root,
        free,
        total,
        files: None,
    })
}

/// Lets a call write a text that ends with zero. The call gives 0 when it failed.
fn text(call: impl FnOnce(*mut u16, u32) -> u32) -> io::Result<PathBuf> {
    let mut buffer = [0_u16; 1024];
    if call(buffer.as_mut_ptr(), buffer.len() as u32) == 0 {
        return Err(io::Error::last_os_error());
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    Ok(OsString::from_wide(&buffer[..end]).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_pc_has_its_system_drive_once() {
        let all = watched(&system().unwrap()).unwrap();
        assert_eq!(all.len(), 1);
        let data = &all[0];
        assert_eq!(data.id, "data");
        assert!(data.free > 0 && data.free < data.total);
        assert_eq!(data.root.components().count(), 2, "{:?}", data.root);
    }
}
