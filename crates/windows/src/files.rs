//! What can be asked of one open file or folder: its path, its real size, what is in a folder, and
//! which processes have a file open. Files are opened for their attributes only, never for what is
//! in them.

use std::ffi::{OsString, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::mem;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Wdk::Storage::FileSystem::NtQueryInformationFile;
use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE, FILE_ATTRIBUTE_TAG_INFO,
    FILE_COMPRESSION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_INFO_BY_HANDLE_CLASS,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileAttributeTagInfo, FileCompressionInfo,
    FileIdBothDirectoryInfo, FileStandardInfo, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use crate::clock::seconds;

/// Takes away nothing from other programs: they may read, write and delete it meanwhile.
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// With it Windows takes a path as it is: any length, and names that it normally forbids.
const AS_IT_IS: &str = r"\\?\";
/// `FileProcessIdsUsingFileInformation`
const WHO_USES_IT: i32 = 47;
const IN_CLOUD: u32 =
    FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
/// Set in the tag of everything that leads elsewhere: links, junctions and mounted volumes.
const LEADS_ELSEWHERE: u32 = 0x2000_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    Folder,
    #[default]
    File,
    /// A link, a junction or a mounted volume.
    Link,
}

/// What a folder says about one thing in it. Times are in seconds since 1970, sizes in bytes.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: OsString,
    pub kind: Kind,
    pub only_in_cloud: bool,
    /// Its space may be less than the folder says.
    pub thin: bool,
    pub born: i64,
    /// The last change of what is in it, or of its name or attributes.
    pub changed: i64,
    pub number: u64,
    pub allocated: u64,
}

/// Opens a file or folder itself, never what it links to, and downloads nothing.
pub fn open(path: &Path, access: u32) -> io::Result<File> {
    let mut whole = OsString::from(AS_IT_IS);
    whole.push(path);
    OpenOptions::new()
        .access_mode(access)
        .share_mode(SHARE_ALL)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(whole)
}

/// The path that an open file or folder has now, such as `C:\Users\maya`.
pub fn path(file: &File) -> io::Result<PathBuf> {
    let mut text = [0_u16; 1024];
    let handle = file.as_raw_handle();
    let ask = |to: &mut [u16]| {
        // SAFETY: the handle is open and the buffer has the length that is given.
        unsafe { GetFinalPathNameByHandleW(handle, to.as_mut_ptr(), to.len() as u32, 0) as usize }
    };
    let length = ask(&mut text);
    let mut long = Vec::new();
    let found = if length > text.len() {
        long.resize(length, 0);
        let length = ask(&mut long);
        long.get(..length)
    } else {
        text.get(..length)
    };
    let found = found.filter(|f| !f.is_empty());
    let found = found.ok_or_else(io::Error::last_os_error)?;
    let begin: Vec<u16> = AS_IT_IS.encode_utf16().collect();
    let plain = found.strip_prefix(begin.as_slice()).unwrap_or(found);
    Ok(OsString::from_wide(plain).into())
}

/// A folder as the system writes it, with every letter in its right case and no link in it.
pub fn real(folder: &Path) -> io::Result<PathBuf> {
    path(&open_through_links(folder)?)
}

fn open_through_links(folder: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)
}

fn about<T>(file: &File, what: FILE_INFO_BY_HANDLE_CLASS) -> io::Result<T> {
    // SAFETY: used only for plain structs of numbers, for which zero is valid.
    let mut out: T = unsafe { mem::zeroed() };
    let size = mem::size_of::<T>() as u32;
    let to = (&raw mut out).cast::<c_void>();
    // SAFETY: the handle is open and the buffer has the size that is given.
    match unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), what, to, size) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(out),
    }
}

/// The space that a file takes now. What its folder says can be old while it is open.
pub fn allocated(file: &File) -> io::Result<u64> {
    let tag: FILE_ATTRIBUTE_TAG_INFO = about(file, FileAttributeTagInfo)?;
    if tag.FileAttributes & (FILE_ATTRIBUTE_SPARSE_FILE | FILE_ATTRIBUTE_COMPRESSED) != 0 {
        let thin: FILE_COMPRESSION_INFO = about(file, FileCompressionInfo)?;
        return Ok(thin.CompressedFileSize as u64);
    }
    let usual: FILE_STANDARD_INFO = about(file, FileStandardInfo)?;
    Ok(usual.AllocationSize as u64)
}

/// The numbers of the processes that have this file open now, without this one.
pub fn users(file: &File) -> Vec<u32> {
    let mut out = [0_usize; 256];
    let mut done = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open, and the buffer has the size that is given.
    let status = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut done,
            out.as_mut_ptr().cast::<c_void>(),
            mem::size_of_val(&out) as u32,
            WHO_USES_IT,
        )
    };
    if status != 0 {
        return Vec::new();
    }
    // The number of processes is 32 bits long, then each takes a whole word.
    let n = (out[0] & 0xffff_ffff).min(out.len() - 1);
    let me = std::process::id();
    let all = out[1..=n].iter().map(|pid| *pid as u32);
    all.filter(|pid| *pid != me).collect()
}

/// Why a folder was not listed.
#[derive(Debug)]
pub enum Refused {
    Link,
    InCloud,
    Error,
}

/// Reads one folder in portions of the size of `buffer`. Gives each entry to `take`, which says
/// whether to go on.
pub fn list(
    folder: &Path,
    buffer: &mut [u64],
    take: &mut dyn FnMut(Entry) -> bool,
) -> Result<(), Refused> {
    let folder = open(folder, FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES);
    let folder = folder.map_err(|_| Refused::Error)?;
    let itself: FILE_ATTRIBUTE_TAG_INFO =
        about(&folder, FileAttributeTagInfo).map_err(|_| Refused::Error)?;
    match kind(itself.FileAttributes, itself.ReparseTag) {
        Kind::Link => return Err(Refused::Link),
        Kind::File => return Err(Refused::Error),
        // Listing it might fetch the list from the cloud.
        Kind::Folder if itself.FileAttributes & IN_CLOUD != 0 => return Err(Refused::InCloud),
        Kind::Folder => {}
    }
    loop {
        let size = mem::size_of_val(buffer) as u32;
        let to = buffer.as_mut_ptr().cast::<c_void>();
        let what = FileIdBothDirectoryInfo;
        // SAFETY: the handle is open and the buffer has the size that is given.
        if unsafe { GetFileInformationByHandleEx(folder.as_raw_handle(), what, to, size) } == 0 {
            let why = io::Error::last_os_error().raw_os_error();
            return match why == Some(ERROR_NO_MORE_FILES as i32) {
                true => Ok(()),
                false => Err(Refused::Error),
            };
        }
        let mut at = 0;
        loop {
            let (entry, next) = entry(buffer, at).ok_or(Refused::Error)?;
            if entry.name != "." && entry.name != ".." && !take(entry) {
                return Ok(());
            }
            if next == 0 {
                break;
            }
            at += next;
        }
    }
}

fn kind(attributes: u32, tag: u32) -> Kind {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && tag & LEADS_ELSEWHERE != 0 {
        Kind::Link
    } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        Kind::Folder
    } else {
        Kind::File
    }
}

/// The entry that begins `at` this byte, and how far it is to the next one, or 0.
fn entry(buffer: &[u64], at: usize) -> Option<(Entry, usize)> {
    let room = mem::size_of_val(buffer).checked_sub(at)?;
    if !at.is_multiple_of(8) || room < mem::size_of::<FILE_ID_BOTH_DIR_INFO>() {
        return None;
    }
    let from = &buffer[at / 8..];
    // SAFETY: there is room for the struct, which is made of numbers only and begins at a multiple
    // of 8, as it must.
    let info = unsafe { &*from.as_ptr().cast::<FILE_ID_BOTH_DIR_INFO>() };
    let begin = mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let length = info.FileNameLength as usize;
    if begin + length > room {
        return None;
    }
    // SAFETY: the name lies inside the buffer, as was just checked.
    let name = unsafe {
        let name = from.as_ptr().cast::<u8>().add(begin).cast::<u16>();
        std::slice::from_raw_parts(name, length / 2)
    };
    let has = |bits| info.FileAttributes & bits != 0;
    let entry = Entry {
        name: OsString::from_wide(name),
        // For what is not an ordinary file, this field holds the tag.
        kind: kind(info.FileAttributes, info.EaSize),
        only_in_cloud: has(IN_CLOUD),
        thin: has(FILE_ATTRIBUTE_SPARSE_FILE | FILE_ATTRIBUTE_COMPRESSED),
        born: seconds(info.CreationTime),
        changed: seconds(info.LastWriteTime.max(info.ChangeTime)),
        number: info.FileId as u64,
        allocated: info.AllocationSize as u64,
    };
    Some((entry, info.NextEntryOffset as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads only this crate's own source.
    #[test]
    fn a_real_folder_reads_like_the_plain_way() {
        use std::os::windows::fs::MetadataExt;
        let folder = real(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(!folder.to_str().unwrap().starts_with(r"\\"), "{folder:?}");
        let mut found = Vec::new();
        // So small that several portions are needed.
        list(&folder.join("src"), &mut [0; 80], &mut |e| {
            assert!(e.kind == Kind::File && !e.only_in_cloud && e.changed >= e.born);
            let itself = open(&folder.join("src").join(&e.name), FILE_READ_ATTRIBUTES).unwrap();
            assert_eq!(path(&itself).unwrap(), folder.join("src").join(&e.name));
            assert_eq!(allocated(&itself).unwrap(), e.allocated);
            found.push((e.name, e.born));
            true
        })
        .unwrap();
        found.sort();
        let mut plain: Vec<_> = std::fs::read_dir(folder.join("src"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let born = entry.metadata().unwrap().creation_time();
                (entry.file_name(), seconds(born as i64))
            })
            .collect();
        plain.sort();
        assert_eq!(found, plain);
        let file = folder.join("Cargo.toml");
        assert!(list(&file, &mut [0; 80], &mut |_| true).is_err());
        assert!(list(&folder.join("not-there"), &mut [0; 80], &mut |_| true).is_err());
    }

    #[test]
    fn links_are_not_folders() {
        let folder = FILE_ATTRIBUTE_DIRECTORY;
        // A junction, a symbolic link, and a folder of OneDrive that is on this computer.
        assert_eq!(
            kind(folder | FILE_ATTRIBUTE_REPARSE_POINT, 0xa000_0003),
            Kind::Link
        );
        assert_eq!(kind(FILE_ATTRIBUTE_REPARSE_POINT, 0xa000_000c), Kind::Link);
        assert_eq!(
            kind(folder | FILE_ATTRIBUTE_REPARSE_POINT, 0x9000_001a),
            Kind::Folder
        );
        // Without the mark the field means something else.
        assert_eq!(kind(folder, 0xa000_0003), Kind::Folder);
    }

    #[test]
    fn an_open_file_names_who_has_it_open() {
        // The program of this test is open while it runs, but asking leaves this process out.
        let me = std::env::current_exe().unwrap();
        let me = open(&me, FILE_READ_ATTRIBUTES).unwrap();
        assert!(!users(&me).contains(&std::process::id()));
    }
}
