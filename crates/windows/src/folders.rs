//! How much the changed folders grew, told from the dates of their files. Reads only names, sizes
//! and dates, never file contents, and always stops at its limits with what it has.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Instant;

use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;

use watcher_report::text::count;
use watcher_report::{Folder, Measured};

use crate::files::{self, Entry, Kind, Refused};
use crate::history::ChangedFolder;

/// These keep the memory small, together about 25 MB at worst.
const MOST_FOLDERS: usize = 10_000;
const MOST_WAITING: usize = 20_000;
const MOST_NUMBERS: usize = 400_000;
/// A folder is read in portions of this size, about 900 entries.
const PORTION: usize = 128 * 1024;
/// A file that may take less space than its folder says is asked itself from this size on.
const LARGE: u64 = 1_000_000;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub until: Instant,
    /// Files and folders to read, in all folders together.
    pub entries: u64,
}

/// Measures the folders that changed since `since` (seconds since 1970), the one with the most
/// events first. Each result counts only the files directly in that folder. `open` are the files
/// that are being written, by number, with the space they really take.
pub fn measure(
    changed: &[ChangedFolder],
    open: &HashMap<u64, u64>,
    since: u64,
    limits: Limits,
) -> Measured {
    let mut buffer = vec![0; PORTION / 8];
    let ask = |path: &Path| files::allocated(&files::open(path, FILE_READ_ATTRIBUTES).ok()?).ok();
    let work = Work::new(since, open, &ask, limits);
    work.run(changed, &mut |path, take| {
        files::list(path, &mut buffer, take)
    })
}

/// Gets each entry, and says whether to go on.
type Take<'a> = &'a mut dyn FnMut(Entry) -> bool;
/// Reads one folder. A test can pretend.
type Reader<'a> = &'a mut dyn FnMut(&Path, Take) -> Result<(), Refused>;

struct Work<'a> {
    since: i64,
    open: &'a HashMap<u64, u64>,
    /// Asks one file for the space it takes.
    ask: &'a dyn Fn(&Path) -> Option<u64>,
    limits: Limits,
    folders: Vec<Folder>,
    /// Folders to go down into, and whether that is so for all folders below them.
    waiting: Vec<(PathBuf, bool)>,
    /// They get their own turn.
    changed: HashSet<&'a Path>,
    /// Files that were counted: one file can have several names.
    seen: HashSet<u64>,
    entries: u64,
    ended: Option<&'static str>,
    not_read: usize,
    unread: u64,
    links: u64,
    in_cloud: u64,
}

impl<'a> Work<'a> {
    fn new(
        since: u64,
        open: &'a HashMap<u64, u64>,
        ask: &'a dyn Fn(&Path) -> Option<u64>,
        limits: Limits,
    ) -> Self {
        Self {
            since: since as i64,
            open,
            ask,
            limits,
            folders: Vec::new(),
            waiting: Vec::new(),
            changed: HashSet::new(),
            seen: HashSet::new(),
            entries: 0,
            ended: None,
            not_read: 0,
            unread: 0,
            links: 0,
            in_cloud: 0,
        }
    }

    fn run(mut self, changed: &'a [ChangedFolder], read: Reader) -> Measured {
        self.changed = changed.iter().map(|c| c.path.as_path()).collect();
        let whole: HashSet<&Path> = changed
            .iter()
            .filter(|c| c.below)
            .map(|c| c.path.as_path())
            .collect();
        let mut order: Vec<&ChangedFolder> = changed.iter().collect();
        order.sort_by_key(|c| std::cmp::Reverse(c.events));

        for (done, c) in order.iter().enumerate() {
            if self.is_over() {
                self.not_read += order.len() - done;
                break;
            }
            let below = c.path.ancestors().any(|a| whole.contains(a));
            self.folder(&c.path, below, read);
        }
        while !self.is_over()
            && let Some((path, below)) = self.waiting.pop()
        {
            self.folder(&path, below, read);
        }
        self.finish()
    }

    fn is_over(&mut self) -> bool {
        if self.ended.is_none() {
            self.ended = if Instant::now() >= self.limits.until {
                Some("the time was up")
            } else if self.entries >= self.limits.entries {
                Some("the limit was reached")
            } else if self.folders.len() >= MOST_FOLDERS {
                Some("too many folders grew")
            } else {
                None
            };
        }
        self.ended.is_some()
    }

    fn folder(&mut self, path: &Path, below: bool, read: Reader) {
        let mut found = Found::default();
        let result = read(path, &mut |entry| {
            !self.is_over() && {
                self.entry(path, below, entry, &mut found);
                true
            }
        });
        match result {
            Ok(()) => {}
            Err(Refused::Link) => self.links += 1,
            Err(Refused::InCloud) => self.in_cloud += 1,
            Err(Refused::Error) => self.unread += 1,
        }
        if found.sums.new_files + found.sums.changed_files > 0 {
            self.folders.push(found.folder(path));
        }
    }

    fn entry(&mut self, path: &Path, below: bool, e: Entry, found: &mut Found) {
        self.entries += 1;
        // NTFS does not keep when something was added to its folder. What was moved here, or copied
        // together with its old dates, counts as changed: its last change is the move.
        let new = e.born >= self.since;
        match e.kind {
            Kind::Folder if below || new => {
                let child = path.join(&e.name);
                if self.changed.contains(child.as_path()) {
                } else if e.only_in_cloud {
                    self.in_cloud += 1;
                } else if self.waiting.len() < MOST_WAITING {
                    self.waiting.push((child, below));
                } else {
                    self.not_read += 1;
                }
            }
            Kind::Folder => {}
            _ if e.only_in_cloud => self.in_cloud += 1,
            Kind::Link => self.links += u64::from(new),
            Kind::File => self.file(path, new, e, found),
        }
    }

    fn file(&mut self, path: &Path, new: bool, e: Entry, found: &mut Found) {
        let open = self.open.get(&e.number);
        if !new && e.changed < self.since && open.is_none() {
            return;
        }
        if self.seen.len() < MOST_NUMBERS {
            if !self.seen.insert(e.number) {
                return;
            }
        } else if self.seen.contains(&e.number) {
            return;
        }
        let used = match open {
            Some(real) => *real,
            None if e.thin && e.allocated >= LARGE => {
                (self.ask)(&path.join(&e.name)).unwrap_or(e.allocated)
            }
            None => e.allocated,
        };
        if new {
            found.sums.new_files += 1;
            found.sums.new_used += used;
            keep(&mut found.largest, used, &e.name);
            keep(&mut found.newest, e.born, &e.name);
        } else {
            found.sums.changed_files += 1;
            found.sums.changed_bytes += used;
            keep(&mut found.changed, used, &e.name);
        }
    }

    fn finish(mut self) -> Measured {
        self.not_read += self.waiting.len();
        let mut missing = Vec::new();
        if self.ended.is_some() || self.not_read > 0 {
            missing.push(format!(
                "incomplete: {} after reading {} files and folders; folders not read: {}",
                self.ended.unwrap_or("too many folders were found"),
                count(self.entries),
                count(self.not_read as u64)
            ));
        }
        if self.seen.len() >= MOST_NUMBERS {
            missing.push("a file with several names may have been counted more than once".into());
        }
        let others = [
            (self.unread, "gone, or could not be read"),
            (self.links, "new links, not followed"),
            (self.in_cloud, "only in the cloud, not downloaded"),
        ];
        missing.extend(
            others
                .iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, what)| format!("{what}: {}", count(*n))),
        );
        Measured {
            folders: self.folders,
            missing,
        }
    }
}

/// The sums of one folder, and a few names instead of all of them.
#[derive(Default)]
struct Found {
    sums: Folder,
    largest: Option<(u64, OsString)>,
    newest: Option<(i64, OsString)>,
    /// The largest of the older ones, named when there is nothing new.
    changed: Option<(u64, OsString)>,
}

impl Found {
    fn folder(self, path: &Path) -> Folder {
        let new = [self.largest.map(|l| l.1), self.newest.map(|n| n.1)];
        let mut names: Vec<OsString> = new.into_iter().flatten().collect();
        names.dedup();
        if names.is_empty() {
            names.extend(self.changed.map(|c| c.1));
        }
        Folder {
            path: path.to_path_buf(),
            examples: names.iter().map(|name| path.join(name)).collect(),
            ..self.sums
        }
    }
}

fn keep<T: PartialOrd>(best: &mut Option<(T, OsString)>, value: T, name: &OsStr) {
    if best.as_ref().is_none_or(|(b, _)| value > *b) {
        *best = Some((value, name.to_os_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const SINCE: u64 = 1000;

    fn changed(path: &str, events: u64, below: bool) -> ChangedFolder {
        ChangedFolder {
            path: path.into(),
            events,
            below,
        }
    }

    fn limits(entries: u64) -> Limits {
        Limits {
            until: Instant::now() + Duration::from_secs(60),
            entries,
        }
    }

    fn new(name: &str, number: u64) -> Entry {
        Entry {
            name: name.into(),
            number,
            born: 1005,
            changed: 1005,
            allocated: 100,
            ..Entry::default()
        }
    }

    fn old(name: &str, number: u64) -> Entry {
        Entry {
            born: 5,
            changed: 5,
            ..new(name, number)
        }
    }

    fn folder(entry: Entry) -> Entry {
        Entry {
            kind: Kind::Folder,
            ..entry
        }
    }

    /// Measures a pretend disk and notes which folders were opened.
    fn run(
        disk: &[(&str, Vec<Entry>)],
        changed: &[ChangedFolder],
        open: &[(u64, u64)],
    ) -> (Measured, Vec<String>) {
        let open = open.iter().copied().collect();
        // Every thin file really takes 7 bytes.
        let work = Work::new(SINCE, &open, &|_| Some(7), limits(100));
        let mut opened = Vec::new();
        let measured = work.run(changed, &mut |path, take| {
            opened.push(path.to_str().unwrap().to_string());
            let entries = disk.iter().find(|(p, _)| Path::new(p) == path);
            let (_, entries) = entries.ok_or(Refused::Error)?;
            for e in entries {
                // This stands for a folder that fails in the middle.
                if e.name == "FAILS" {
                    return Err(Refused::Error);
                }
                if !take(e.clone()) {
                    break;
                }
            }
            Ok(())
        });
        (measured, opened)
    }

    #[test]
    fn a_huge_folder_stops_at_the_limit() {
        let read = |limits| {
            let open = HashMap::new();
            let work = Work::new(SINCE, &open, &|_| None, limits);
            let mut given = 0;
            let huge = [changed(r"C:\Temp\huge", 9, false)];
            let measured = work.run(&huge, &mut |_, take| {
                for i in 0..2_000_000 {
                    given += 1;
                    if !take(new(&format!("left-over-{i}.tmp"), i)) {
                        break;
                    }
                }
                Ok(())
            });
            (measured, given)
        };
        let (measured, given) = read(limits(1_900_000));
        assert_eq!(given, 1_900_001);
        assert_eq!(measured.folders[0].new_files, 1_900_000);
        assert_eq!(measured.folders[0].new_used, 190_000_000);
        assert_eq!(measured.missing.len(), 2);
        assert_eq!(
            measured.missing[0],
            "incomplete: the limit was reached after reading 1.9 million files and folders; \
             folders not read: 0"
        );
        let most = crate::processes::most_memory();
        assert!(most < 50_000_000, "{most} bytes of memory");

        let short = Limits {
            until: Instant::now() + Duration::from_millis(20),
            entries: u64::MAX,
        };
        let (measured, given) = read(short);
        assert!(given < 2_000_000);
        assert!(measured.missing[0].starts_with("incomplete: the time was up"));
    }

    #[test]
    fn only_growth_is_counted() {
        let entries = vec![
            new("fresh", 1),
            old("untouched", 2),
            Entry {
                changed: 1005,
                allocated: 700,
                ..old("log", 3)
            },
            // One new file with two names.
            new("name", 4),
            new("other-name", 4),
            // Its folder still shows the size and the date from before it was opened.
            old("being-written", 5),
            Entry {
                allocated: 0,
                ..new("just-begun", 6)
            },
            Entry {
                thin: true,
                allocated: 9_000_000,
                ..new("disk-image", 7)
            },
            Entry {
                only_in_cloud: true,
                ..new("far-away", 8)
            },
            Entry {
                kind: Kind::Link,
                ..new("link", 9)
            },
        ];
        let disk = [(r"C:\data", entries)];
        let open = [(5, 40_000), (6, 5_000)];
        let (measured, _) = run(&disk, &[changed(r"C:\data", 1, false)], &open);
        assert_eq!(
            measured.folders,
            [Folder {
                path: r"C:\data".into(),
                // fresh, name, just-begun, disk-image.
                new_files: 4,
                new_used: 100 + 100 + 5_000 + 7,
                changed_files: 2,
                changed_bytes: 700 + 40_000,
                examples: vec![r"C:\data\just-begun".into(), r"C:\data\fresh".into()],
            }]
        );
        assert_eq!(
            measured.missing,
            [
                "new links, not followed: 1",
                "only in the cloud, not downloaded: 1"
            ]
        );
    }

    #[test]
    fn goes_down_only_where_it_must_and_never_twice() {
        let disk = [
            (
                r"C:\tmp",
                vec![folder(old("before", 1)), folder(new("copy", 2))],
            ),
            (r"C:\tmp\copy", vec![new("x", 3), folder(new("in", 4))]),
            (r"C:\tmp\copy\in", vec![new("y", 5)]),
            (r"C:\moved", vec![folder(old("a", 6)), folder(old("b", 7))]),
            (r"C:\moved\a", vec![folder(old("c", 8))]),
            (r"C:\moved\a\c", vec![new("z", 9)]),
            (r"C:\moved\b", vec![new("w", 10), old("FAILS", 11)]),
        ];
        let list = [
            changed(r"C:\moved\a", 1, false),
            changed(r"C:\gone", 3, false),
            changed(r"C:\moved", 2, true),
            changed(r"C:\tmp", 9, false),
        ];
        let (measured, opened) = run(&disk, &list, &[]);
        assert_eq!(
            opened[..4],
            [r"C:\tmp", r"C:\gone", r"C:\moved", r"C:\moved\a"]
        );
        let mut rest = opened[4..].to_vec();
        rest.sort();
        assert_eq!(
            rest,
            [
                r"C:\moved\a\c",
                r"C:\moved\b",
                r"C:\tmp\copy",
                r"C:\tmp\copy\in"
            ]
        );
        let new_files: u64 = measured.folders.iter().map(|f| f.new_files).sum();
        assert_eq!(new_files, 4);
        assert_eq!(measured.missing, ["gone, or could not be read: 2"]);
    }
}
