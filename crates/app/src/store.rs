//! Small files that must survive a crash and a full disk, and never grow beyond their share.
//!
//! On a completely full APFS volume only overwriting works: new files, renames, appending and
//! shrinking are refused, as an experiment showed. So files that matter exist in advance.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use watcher_report::text::local_time;

use crate::places::{Kind, Now, Places, store_old};

/// The shares of the 20 MB, in bytes: 2 histories, 2 logs, the reports and the latest one
/// with its new copy. Together under 10 MB.
pub const MEMORY: usize = 512 * 1024;
const LOG: u64 = 1024 * 1024;
pub const REPORT: usize = 128 * 1024;
const REPORTS: usize = 50;
/// For the settings and other small files, which people may have written in.
const SMALL: usize = 64 * 1024;

/// Room taken in advance: enough for the full history of two volumes.
const MEMORY_AT_FIRST: usize = 64 * 1024;
const BLOCK: usize = 4096;

pub const NO_REPORT: &str = "There is no report yet.\n";

/// Creates what is missing, at full size, while there is still room.
pub fn prepare(p: &Places) -> io::Result<()> {
    for folder in [&p.state, &p.logs, &p.reports()] {
        fs::create_dir_all(folder)?;
    }
    let make = |path: PathBuf, text: &str, size: usize| {
        if path.exists() {
            return Ok(());
        }
        write_at_start(&path, &padded(text, size))
    };
    make(p.memory(0), "", MEMORY_AT_FIRST)?;
    make(p.memory(1), "", MEMORY_AT_FIRST)?;
    make(p.paused(), "", BLOCK)?;
    make(p.looked(), "", BLOCK)?;
    make(p.window(false), "", BLOCK)?;
    make(p.window(true), "", BLOCK)?;
    make(p.latest(), NO_REPORT, BLOCK)?;
    make(p.check_lock(), "", 0)?;
    make(p.look_lock(), "", 0)
}

fn padded(text: &str, size: usize) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.resize(size.max(bytes.len()), b'\n');
    bytes
}

/// Overwrites in place and leaves whatever was behind it.
pub fn write_at_start(path: &Path, bytes: &[u8]) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?
        .write_all(bytes)
}

/// Overwrites in place and blanks the rest: works on a full disk.
pub fn overwrite(path: &Path, text: &str) -> io::Result<()> {
    let size = fs::metadata(path).map_or(0, |m| m.len() as usize);
    write_at_start(path, &padded(text, size.min(REPORT)))
}

/// Replaces a file, so that nobody ever sees half of it. On a full disk it is overwritten
/// with the shorter text instead.
pub fn replace(path: &Path, text: &str, short: &str) -> io::Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let new = PathBuf::from(new);
    let replaced = fs::write(&new, padded(text, BLOCK)).and_then(|()| fs::rename(&new, path));
    replaced.or_else(|_| {
        let _ = fs::remove_file(&new);
        overwrite(path, short)
    })
}

/// Reads a text file up to its limit. Missing is empty.
pub fn read(path: &Path, limit: usize) -> String {
    let mut bytes = Vec::new();
    if let Ok(file) = File::open(path) {
        let _ = file.take(limit as u64).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The latest report, with the line ends that this program works with.
pub fn read_report(p: &Places) -> String {
    read(&p.latest(), REPORT).replace("\r\n", "\n")
}

/// Text for a file that people open with programs of the system.
pub fn with_line_ends(text: &str) -> String {
    match cfg!(windows) {
        true => text.replace('\n', "\r\n"),
        false => text.into(),
    }
}

pub fn read_small(path: &Path) -> String {
    read(path, SMALL)
}

/// Adds one line. A log that is full becomes the old one, and the older one goes.
pub fn log(p: &Places, now: &Now, line: &str) {
    let path = p.log();
    let line = format!("{}  {line}\n", local_time(now.time, now.offset));
    if fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > LOG)
        && fs::rename(&path, store_old(&path)).is_err()
    {
        return;
    }
    // On a full disk the line is lost; the message does not depend on it.
    let _ = append(&path, &line);
}

pub fn append(path: &Path, line: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    file.write_all(line.as_bytes())
}

/// Held until the value is dropped. `Err` means that another one has it. Without a lock file,
/// on a full disk, the work is more important than the lock.
pub fn lock(path: &Path) -> Result<Option<File>, ()> {
    let Ok(file) = File::open(path) else {
        return Ok(None);
    };
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => Err(()),
        _ => Ok(Some(file)),
    }
}

/// `<moment>-<what>.txt`, or `-first.txt` for the first report of an incident.
pub fn report_name(moment: u64, what: &str, first: bool) -> String {
    format!("{moment}-{what}{}.txt", if first { "-first" } else { "" })
}

fn is_report(name: &str) -> bool {
    let number = name.split('-').next().unwrap_or("");
    number.len() == 10 && number.bytes().all(|b| b.is_ascii_digit()) && name.ends_with(".txt")
}

pub fn report_names(p: &Places) -> Vec<String> {
    let entries = fs::read_dir(p.reports()).into_iter().flatten().flatten();
    entries
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| is_report(name))
        .collect()
}

/// Which reports have to go: the oldest, but never the first of the newest incident of a kind.
pub fn too_many(mut names: Vec<String>) -> Vec<String> {
    names.sort_unstable_by(|a, b| b.cmp(a));
    let mut kinds = Vec::new();
    let (first, mut others): (Vec<_>, Vec<_>) = names.into_iter().partition(|name| {
        let kind = name
            .split_once('-')
            .map_or("", |(_, kind)| kind)
            .to_string();
        let keep = kind.ends_with("-first.txt") && !kinds.contains(&kind);
        if keep {
            kinds.push(kind);
        }
        keep
    });
    let room = REPORTS.saturating_sub(first.len());
    others.split_off(room.min(others.len()))
}

/// Windows keeps a program that runs, and the window of a message needs a moment to end.
fn remove_file(path: &Path) -> io::Result<()> {
    let tries = if cfg!(windows) { 20 } else { 0 };
    for _ in 0..tries {
        match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && !is_this_program(path) => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            done => return done,
        }
    }
    fs::remove_file(path)
}

pub fn is_this_program(path: &Path) -> bool {
    let me = std::env::current_exe().and_then(fs::canonicalize).ok();
    me.is_some() && me == fs::canonicalize(path).ok()
}

/// Removes what is in the list and nothing else. Returns what is still there.
pub fn remove(list: Vec<(PathBuf, Kind, &str)>, p: &Places) -> Vec<PathBuf> {
    let mut left = Vec::new();
    for (path, kind, _) in list.into_iter().rev() {
        let removed = match kind {
            Kind::File => {
                let mut new = path.clone().into_os_string();
                new.push(".new");
                let _ = fs::remove_file(new);
                remove_file(&path)
            }
            Kind::Folder => fs::remove_dir(&path),
            Kind::Reports => {
                for name in report_names(p) {
                    let _ = fs::remove_file(path.join(name));
                }
                fs::remove_dir(&path)
            }
        };
        if removed.is_err_and(|e| e.kind() != io::ErrorKind::NotFound) {
            left.push(path);
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_thousand_incidents_stay_below_20_mb() {
        let mut names: Vec<String> = Vec::new();
        let first = report_name(1_700_000_000, "files", true);
        names.push(first.clone());
        for n in 1..10_000 {
            // Many incidents about space, while the one about files goes on.
            names.push(report_name(1_700_000_000 + n * 600, "space", n % 7 == 0));
            for gone in too_many(names.clone()) {
                names.retain(|name| *name != gone);
            }
            assert!(names.len() <= REPORTS && names.contains(&first));
        }
        assert!(names.contains(&report_name(1_700_000_000 + 9_999 * 600, "space", false)));
        let newest_first = 1_700_000_000 + 9_996 * 600;
        assert!(names.contains(&report_name(newest_first, "space", true)));
        let all = 2 * MEMORY + 2 * LOG as usize + (REPORTS + 1 + 2) * REPORT + 3 * SMALL;
        assert!(all < 20_000_000, "{all}");
    }

    #[test]
    fn only_our_own_reports_are_removed() {
        assert!(is_report(&report_name(1_798_550_700, "space", true)));
        assert!(!is_report("notes.txt"));
        assert!(!is_report("2026-12-29.txt"));
    }
}
