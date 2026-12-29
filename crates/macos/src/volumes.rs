//! Which volumes are watched, and their quick numbers.

use std::ffi::{CStr, CString, OsStr};
use std::io;
use std::mem;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;

const DATA: &str = "/System/Volumes/Data";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    /// `data`, or `other` for a home folder on another disk or a test volume.
    pub id: String,
    pub root: PathBuf,
    pub free: u64,
    pub total: u64,
    pub files: u64,
    /// The device, as the change history wants it.
    pub device: i32,
}

/// The disk of macOS and the user, and the one with the home folder if that is another. Other disks
/// are left out: a full one does not endanger the computer, and backup disks fill up by design.
pub fn watched(home: &Path) -> io::Result<Vec<Volume>> {
    let mut all = vec![at(Path::new(DATA))?];
    all.extend(at(home).ok().filter(|v| v.device != all[0].device));
    Ok(all)
}

/// The volume that a path is on.
pub fn at(path: &Path) -> io::Result<Volume> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a plain C struct of numbers and arrays, for which zero is valid.
    let mut out: libc::statfs = unsafe { mem::zeroed() };
    // SAFETY: both pointers are valid for the length of the call.
    match unsafe { libc::statfs(path.as_ptr(), &mut out) } {
        0 => Ok(volume(&out)),
        _ => Err(io::Error::last_os_error()),
    }
}

/// All mounts. Asks no disk, so a server that is gone cannot block it.
pub(crate) fn mounted() -> io::Result<Vec<libc::statfs>> {
    // A few more than there are now, in case one is mounted in between.
    // SAFETY: a null buffer asks for the number only.
    let n = unsafe { libc::getfsstat(ptr::null_mut(), 0, libc::MNT_NOWAIT) }.max(0) as usize + 8;
    let mut list: Vec<libc::statfs> = Vec::with_capacity(n);
    let bytes = (n * mem::size_of::<libc::statfs>()) as i32;
    // SAFETY: the buffer has room for `bytes`, and the call says how many it filled.
    let got = unsafe { libc::getfsstat(list.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    if got < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `got` elements were filled, and `got` is at most `n`.
    unsafe { list.set_len((got as usize).min(n)) };
    Ok(list)
}

/// Where it is mounted.
pub(crate) fn path(m: &libc::statfs) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(text(&m.f_mntonname)))
}

fn volume(m: &libc::statfs) -> Volume {
    let root = path(m);
    // SAFETY: `fsid_t` is two 32-bit numbers in C; its first one is the device.
    let device = unsafe { *(&raw const m.f_fsid).cast::<i32>() };
    Volume {
        id: if root == Path::new(DATA) {
            "data".into()
        } else {
            "other".into()
        },
        free: m.f_bavail * u64::from(m.f_bsize),
        total: size(m),
        files: m.f_files.saturating_sub(m.f_ffree),
        device,
        root,
    }
}

fn size(m: &libc::statfs) -> u64 {
    m.f_blocks * u64::from(m.f_bsize)
}

fn text(name: &[libc::c_char]) -> &[u8] {
    // SAFETY: the system ends its names with a zero byte inside the array.
    unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_mac_has_its_data_volume_once() {
        let home = std::env::temp_dir();
        let all = watched(&home).unwrap();
        assert_eq!(all.len(), 1);
        let data = &all[0];
        assert_eq!(data.id, "data");
        assert!(data.files > 1000 && data.free > 0 && data.free < data.total);
    }
}
