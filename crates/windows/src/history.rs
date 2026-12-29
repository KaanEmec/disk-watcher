//! Which folders changed since a moment, and which files are open for writing now, from the change
//! journal. The journal is only read. Its records have numbers in place of names, so each folder is
//! opened once for its path.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::Instant;

use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_JOURNAL_ENTRY_DELETED};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdType, OpenFileById,
};

use crate::files;
use crate::journal::{self, CLOSED, CREATED, DELETED, Drive, Position, Record};

const OVERWRITTEN: u32 = 0x1;
const EXTENDED: u32 = 0x2;
/// The record of the new name.
const RENAMED: u32 = 0x2000;
const REASONS: u32 = OVERWRITTEN | EXTENDED | CREATED | DELETED | RENAMED;

/// These keep the memory small: a folder takes up to 50 bytes until its path is known, and a few
/// hundred after that.
const MOST_NUMBERS: usize = 200_000;
const MOST_FOLDERS: usize = 50_000;
const MOST_OPEN: usize = 50_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFolder {
    pub path: PathBuf,
    /// Files that came, less those that went. Those with the most are measured first.
    pub events: u64,
    /// It was moved here, so everything below it is new here without a record of its own.
    pub below: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// The one with the most events comes first.
    pub folders: Vec<ChangedFolder>,
    /// Why this is not everything, in plain words. Empty when it is.
    pub missing: Vec<String>,
}

/// The journal, read up to a position. `more` reads on.
pub struct History {
    drive: Option<Drive>,
    /// Any handle of the drive will do to open its files by their number.
    root: Option<File>,
    at: Position,
    joined: Joined,
    until: Instant,
    /// Why nothing could be read at all.
    failed: Option<&'static str>,
}

impl History {
    /// Reads the journal of the drive with this root. The growth began at `since`, or at `time`
    /// (seconds since 1970) when no position is known. Stops at `until`.
    pub fn read(root: &Path, since: Option<u64>, time: u64, until: Instant) -> Self {
        let mut history = Self {
            drive: journal::open(root).ok(),
            root: files::open(root, FILE_READ_ATTRIBUTES).ok(),
            at: Position::default(),
            joined: Joined::default(),
            until,
            failed: None,
        };
        let reach = history.drive.as_ref().map(journal::reach);
        let Some(Ok((first, end))) = reach else {
            history.failed = Some("the change journal of this drive: only NTFS drives have one");
            return history;
        };
        let joined = &mut history.joined;
        joined.restarted = since.is_some_and(|s| s > end.next);
        joined.since = since.filter(|_| !joined.restarted);
        joined.time = time;
        joined.too_short = joined.since.is_some_and(|s| s < first.next);
        history.at = first;
        // From its very beginning: a file that was opened before the growth began and is still
        // being written has no later record.
        history.more();
        history
    }

    /// Reads what came since the last time. Gives the files that were opened for writing in it and
    /// not closed, the latest last.
    pub fn more(&mut self) -> Vec<u64> {
        let mut new = Vec::new();
        let Some(drive) = &self.drive else { return new };
        // In a flood Windows throws away the oldest records while they are read. Then it goes on
        // with what is left.
        for _ in 0..5 {
            let Ok((first, end)) = journal::reach(drive) else {
                break;
            };
            if end.journal != self.at.journal {
                break;
            }
            if self.at.next < first.next {
                self.joined.too_short |= self.joined.since.is_none_or(|s| s < first.next);
                self.at = first;
            }
            let (joined, until) = (&mut self.joined, self.until);
            let (mut n, mut cut) = (0_u32, false);
            let result = journal::read(drive, self.at, end, REASONS, false, &mut |r| {
                n += 1;
                cut = n.is_multiple_of(1000) && Instant::now() > until;
                joined.add(&r);
                if !r.is_folder && r.reason & CLOSED == 0 {
                    new.push(r.file);
                }
                self.at.next = r.position + 1;
                !cut
            });
            joined.cut_short |= cut;
            let lost = ERROR_JOURNAL_ENTRY_DELETED as i32;
            if !result.is_err_and(|e| e.raw_os_error() == Some(lost)) {
                self.at = end;
                break;
            }
        }
        new.retain(|file| self.joined.open.contains(file));
        // The last record of each file counts.
        let mut known = HashSet::new();
        new.reverse();
        new.retain(|file| known.insert(*file));
        new.reverse();
        new
    }

    /// Files that were opened and written, and not closed since.
    pub fn open_files(&self) -> &HashSet<u64> {
        &self.joined.open
    }

    /// Opens a file or folder by its number, for its size and its path but never for what is in it.
    pub fn open(&self, number: u64) -> io::Result<File> {
        let root = self.root.as_ref().ok_or(io::ErrorKind::NotFound)?;
        open_by_number(root, number)
    }

    /// The folders with their paths.
    pub fn finish(self) -> Changes {
        if let Some(why) = self.failed {
            return Changes {
                folders: Vec::new(),
                missing: vec![why.into()],
            };
        }
        let until = self.until;
        self.joined.finish(&mut |number| {
            if Instant::now() > until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let root = self.root.as_ref().ok_or(io::ErrorKind::NotFound)?;
            files::path(&open_by_number(root, number)?)
        })
    }
}

fn open_by_number(root: &File, number: u64) -> io::Result<File> {
    use std::os::windows::io::FromRawHandle;
    // SAFETY: a plain struct of numbers, for which zero is valid.
    let mut what: FILE_ID_DESCRIPTOR = unsafe { std::mem::zeroed() };
    what.dwSize = std::mem::size_of_val(&what) as u32;
    what.Type = FileIdType;
    what.Anonymous.FileId = number as i64;
    // SAFETY: `root` is open, `what` is complete, and a valid handle belongs to the new value alone.
    unsafe {
        let handle = OpenFileById(
            root.as_raw_handle(),
            &what,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            FILE_FLAG_BACKUP_SEMANTICS,
        );
        match handle as isize {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(File::from_raw_handle(handle)),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Counts {
    came: u32,
    went: u32,
    below: bool,
    /// Something was added or changed: a folder that only lost files did not grow.
    grew: bool,
}

/// Records joined per folder. Knows nothing of the system, so that a test can feed it.
#[derive(Default)]
struct Joined {
    /// The position when the growth began, or else the time.
    since: Option<u64>,
    time: u64,
    begun: bool,
    folders: HashMap<u64, Counts>,
    open: HashSet<u64>,
    too_short: bool,
    restarted: bool,
    cut_short: bool,
    full: bool,
}

impl Joined {
    fn add(&mut self, r: &Record) {
        if !self.begun {
            self.begun = true;
            // Without a position only the time of the oldest record tells how far back it goes.
            self.too_short |= self.since.is_none() && r.time > self.time + 60;
        }
        let has = |reason| r.reason & reason != 0;
        if has(CLOSED) || has(DELETED) {
            self.open.remove(&r.file);
        } else if !r.is_folder && self.open.len() < MOST_OPEN {
            self.open.insert(r.file);
        }
        let before = match self.since {
            Some(since) => r.position < since,
            None => r.time < self.time,
        };
        if before {
            return;
        }
        // One that was created before and is deleted now went. One that came and went did neither.
        let came = has(CREATED | RENAMED) && has(CLOSED) && !has(DELETED);
        let went = has(DELETED) && has(CLOSED) && !has(CREATED);
        if r.is_folder && has(RENAMED) && came {
            self.count(r.file, false, false, true);
        }
        self.count(r.folder, came, went, false);
    }

    fn count(&mut self, number: u64, came: bool, went: bool, below: bool) {
        if self.folders.len() >= MOST_NUMBERS && !self.folders.contains_key(&number) {
            self.full = true;
            return;
        }
        let counts = self.folders.entry(number).or_default();
        counts.came += u32::from(came);
        counts.went += u32::from(went);
        counts.below |= below;
        counts.grew |= !went;
    }

    fn finish(self, path: &mut dyn FnMut(u64) -> io::Result<PathBuf>) -> Changes {
        let mut order: Vec<(u64, Counts)> =
            self.folders.into_iter().filter(|(_, c)| c.grew).collect();
        let events = |c: &Counts| u64::from(c.came.saturating_sub(c.went));
        order.sort_unstable_by_key(|(number, c)| (std::cmp::Reverse(events(c)), *number));
        let full = self.full || order.len() > MOST_FOLDERS;
        let (mut closed, mut late) = (0_u64, false);
        let mut folders = Vec::new();
        for (number, counts) in order.into_iter().take(MOST_FOLDERS) {
            match path(number) {
                Ok(path) => folders.push(ChangedFolder {
                    path,
                    events: events(&counts),
                    below: counts.below,
                }),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                    late = true;
                    break;
                }
                // Windows says this of a number that no longer exists. What is gone did not grow.
                Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {}
                Err(_) => closed += 1,
            }
        }
        if self.too_short || self.restarted {
            add_folders_above(&mut folders);
        }
        let mut missing = Vec::new();
        for (is_so, why) in [
            (
                self.too_short,
                "the change journal does not go back to the start of the growth",
            ),
            (self.restarted, "Windows started its change journal anew"),
            (
                full,
                "too many folders changed: only the 50,000 with the most new files are known",
            ),
            (
                self.cut_short || late,
                "reading the change journal took too long: only a part of it is known",
            ),
        ] {
            missing.extend(is_so.then(|| why.to_string()));
        }
        if closed > 0 {
            let n = watcher_report::text::count(closed);
            missing.push(format!("changed, but closed to you: folders: {n}"));
        }
        Changes { folders, missing }
    }
}

/// The older records are lost, but a new folder is also seen by its date in the one above it.
fn add_folders_above(folders: &mut Vec<ChangedFolder>) {
    let known: HashSet<PathBuf> = folders.iter().map(|f| f.path.clone()).collect();
    let mut above: HashSet<&Path> = HashSet::new();
    for path in &known {
        for parent in path.ancestors().skip(1) {
            if known.contains(parent) || !above.insert(parent) {
                break;
            }
        }
    }
    folders.extend(above.into_iter().map(|path| ChangedFolder {
        path: path.to_path_buf(),
        events: 0,
        below: false,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(file: u64, folder: u64, position: u64, reason: u32) -> Record {
        Record {
            file,
            folder,
            position,
            time: 1000 + position,
            reason,
            is_folder: false,
        }
    }

    fn joined(since: u64) -> Joined {
        Joined {
            since: Some(since),
            ..Joined::default()
        }
    }

    fn path(number: u64) -> io::Result<PathBuf> {
        match number {
            // Gone, and closed to this user.
            90 => Err(io::Error::from_raw_os_error(87)),
            91 => Err(io::Error::from_raw_os_error(5)),
            n => Ok(format!(r"C:\top\{n}").into()),
        }
    }

    #[test]
    fn records_are_joined_per_folder() {
        let mut all = joined(10);
        // Opened long before, and still open.
        all.add(&record(1, 50, 2, EXTENDED));
        all.add(&record(2, 51, 3, CREATED));
        all.add(&record(2, 51, 4, CREATED | CLOSED));
        for n in 0..3 {
            all.add(&record(100 + n, 60, 10 + n, CREATED));
            all.add(&record(100 + n, 60, 10 + n, CREATED | EXTENDED | CLOSED));
        }
        // Only cleaned up, and one that came and went.
        all.add(&record(5, 61, 20, DELETED | CLOSED));
        all.add(&record(6, 62, 21, CREATED));
        all.add(&record(6, 62, 21, CREATED | DELETED | CLOSED));
        // A folder that was moved here.
        let moved = record(70, 63, 22, RENAMED | CLOSED);
        all.add(&Record {
            is_folder: true,
            ..moved
        });
        all.add(&record(7, 64, 23, OVERWRITTEN));
        for gone in [90, 91] {
            all.add(&record(8, gone, 24, CREATED | CLOSED));
        }
        assert_eq!(all.open, HashSet::from([1, 7]));
        let changes = all.finish(&mut path);
        let short: Vec<_> = changes
            .folders
            .iter()
            .map(|f| (f.path.to_str().unwrap(), f.events, f.below))
            .collect();
        assert_eq!(
            short,
            [
                (r"C:\top\60", 3, false),
                (r"C:\top\63", 1, false),
                (r"C:\top\62", 0, false),
                (r"C:\top\64", 0, false),
                (r"C:\top\70", 0, true),
            ]
        );
        assert_eq!(changes.missing, ["changed, but closed to you: folders: 1"]);
    }

    #[test]
    fn a_short_journal_is_said_and_the_folders_above_are_added() {
        let mut all = joined(10);
        all.too_short = true;
        all.add(&record(1, 60, 11, CREATED | CLOSED));
        let changes = all.finish(&mut path);
        let mut paths: Vec<_> = changes.folders.iter().map(|f| f.path.clone()).collect();
        paths.sort();
        assert_eq!(paths, [r"C:\", r"C:\top", r"C:\top\60"].map(PathBuf::from));
        assert_eq!(changes.missing.len(), 1);
    }

    #[test]
    fn without_a_position_the_time_counts() {
        let mut all = Joined {
            time: 1010,
            ..Joined::default()
        };
        all.add(&record(1, 60, 9, CREATED | CLOSED));
        all.add(&record(2, 61, 10, CREATED | CLOSED));
        let changes = all.finish(&mut path);
        assert_eq!((changes.folders.len(), changes.missing.len()), (1, 0));

        // The oldest record is much younger than that.
        let mut all = Joined {
            time: 1010,
            ..Joined::default()
        };
        all.add(&record(1, 60, 500, CREATED | CLOSED));
        assert_eq!(all.finish(&mut path).missing.len(), 1);
    }

    #[test]
    fn half_a_million_records_stay_small() {
        let mut all = joined(0);
        for i in 0..500_000 {
            all.add(&record(i, 1_000 + i % 260_000, i, CREATED));
            all.add(&record(i, 1_000 + i % 260_000, i, CREATED | CLOSED));
        }
        assert!(all.full && all.open.is_empty());
        let changes = all.finish(&mut path);
        assert_eq!(changes.folders.len(), MOST_FOLDERS);
        assert_eq!(changes.missing.len(), 1, "{:?}", changes.missing);
        let most = crate::processes::most_memory();
        assert!(most < 50_000_000, "{most} bytes of memory");
    }
}
