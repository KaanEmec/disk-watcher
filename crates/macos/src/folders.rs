//! How much the changed folders grew, told from the dates of their files. Reads only names, sizes
//! and dates, never file contents, and always stops at its limits with what it has.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString, c_int};
use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use watcher_report::text::{Outside, count};
use watcher_report::{Folder, Measured};

use crate::events::ChangedFolder;
use crate::volumes::{self, mounted};

/// These keep the memory small, together about 20 MB at worst.
const MOST_FOLDERS: usize = 10_000;
const MOST_WAITING: usize = 20_000;
const MOST_IDS: usize = 200_000;
/// A folder is read in portions of this size, about 900 entries.
const PORTION: usize = 128 * 1024;

const DATA: &[u8] = b"/System/Volumes/Data";

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub until: Instant,
    /// Files and folders to read, in all folders together.
    pub entries: u64,
}

/// Measures the folders that changed on `disk` since `since` (seconds since 1970), the one with
/// the most events first. Each result counts only the files directly in that folder.
pub fn measure(
    changed: &[ChangedFolder],
    since: u64,
    disk: &Path,
    home: &Path,
    limits: Limits,
) -> Measured {
    // Else opening a folder that is only in the cloud would download its list.
    // SAFETY: takes three numbers.
    if unsafe { setiopolicy_np(MATERIALIZE_DATALESS_FILES, THIS_THREAD, OFF) } != 0 {
        return Measured {
            folders: Vec::new(),
            missing: vec!["nothing was measured: cloud files might have been downloaded".into()],
        };
    }
    let mut buffer = vec![0; PORTION];
    let work = Work::new(since, home, other_disks(disk), limits);
    work.run(changed, &mut |path, take| list(path, &mut buffer, take))
}

/// Places that make macOS ask the user for permission, or that might. Only the path is looked at.
/// This list is meant to be too long rather than too short.
pub fn is_protected(path: &Path, home: &Path) -> bool {
    // Names on a Mac are the same in upper and lower case.
    let lower = |p: &Path| PathBuf::from(plain(p).as_os_str().to_ascii_lowercase());
    let (path, home) = (lower(path), lower(home));
    let is_library = |name: &OsStr| {
        let endings = [
            ".photoslibrary",
            ".photolibrary",
            ".aplibrary",
            ".musiclibrary",
            ".tvlibrary",
            ".imovielibrary",
        ];
        let name = name.as_bytes();
        endings.iter().any(|end| name.ends_with(end.as_bytes()))
    };
    let anywhere = [".trash", ".trashes", "mobile documents", "cloudstorage"];
    if path
        .iter()
        .any(|name| is_library(name) || anywhere.iter().any(|a| name == *a))
    {
        return true;
    }
    // Removable and network volumes.
    let outside = ["/volumes", "/network", "/net", "/home"];
    if outside.iter().any(|place| path.starts_with(place)) {
        return true;
    }
    if let Ok(rest) = path.strip_prefix("/users")
        && rest.iter().next().is_some_and(|user| user != "shared")
        && !path.starts_with(&home)
    {
        return true;
    }
    let in_home = path.strip_prefix(&home).ok();
    if let Some(name) = in_home.and_then(|rest| rest.iter().next()) {
        let own = [
            "desktop",
            "documents",
            "downloads",
            "pictures",
            "movies",
            "music",
        ];
        // Older versions of these keep their folder here, with the account in its name.
        let clouds = ["dropbox", "onedrive", "google drive", "icloud", "box"];
        if own.iter().any(|o| name == *o)
            || clouds
                .iter()
                .any(|c| name.as_bytes().starts_with(c.as_bytes()))
        {
            return true;
        }
    }
    let library = in_home
        .and_then(|rest| rest.strip_prefix("library").ok())
        .or_else(|| path.strip_prefix("/library").ok());
    library.is_some_and(|rest| {
        IN_LIBRARY.iter().any(|place| rest.starts_with(place))
            || rest
                .iter()
                .take(2)
                .any(|name| name.as_bytes().starts_with(b"com.apple."))
    })
}

/// Below `~/Library`, in lower case. Everything called `com.apple.*` there is protected too.
const IN_LIBRARY: &[&str] = &[
    "accounts",
    "application scripts",
    "application support/addressbook",
    "application support/callhistorydb",
    "application support/callhistorytransactions",
    "application support/clouddocs",
    "application support/facetime",
    "application support/fileprovider",
    "application support/knowledge",
    "application support/mobilesync",
    "assistant",
    "autosave information",
    "biome",
    "caches/cloudkit",
    "caches/familycircle",
    "calendars",
    "contacts",
    "containers",
    "cookies",
    "corefollowup",
    "daemon containers",
    "donotdisturb",
    "duetexpertcenter",
    "group containers",
    "homekit",
    "httpstorages",
    "identityservices",
    "intelligenceplatform",
    "mail",
    "messages",
    "metadata",
    "passes",
    "personalizationportrait",
    "photos",
    "reminders",
    "safari",
    "safarisafebrowsing",
    "saved application state",
    "sharing",
    "shortcuts",
    "statuskit",
    "suggestions",
    "trial",
    "weather",
    "webkit",
];

/// The data volume shows the same folders under two paths. This is the short one.
pub fn plain(path: &Path) -> &Path {
    match path.as_os_str().as_bytes().strip_prefix(DATA) {
        Some(b"") => Path::new("/"),
        Some(rest) if rest[0] == b'/' => Path::new(OsStr::from_bytes(rest)),
        _ => path,
    }
}

/// Where other disks are mounted.
fn other_disks(disk: &Path) -> Vec<PathBuf> {
    let mounts = mounted().unwrap_or_default();
    mounts
        .iter()
        .map(|m| plain(&volumes::path(m)).to_path_buf())
        .filter(|mount| !plain(disk).starts_with(mount))
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Kind {
    Folder,
    #[default]
    File,
    Link,
    /// The system gave an error instead of its details.
    Unread,
}

/// What a folder says about one thing in it. Times are in seconds since 1970, sizes in bytes.
#[derive(Clone, Copy, Debug, Default)]
struct Entry<'a> {
    name: &'a OsStr,
    kind: Kind,
    only_in_cloud: bool,
    born: i64,
    modified: i64,
    /// To its folder.
    added: i64,
    id: u64,
    links: u32,
    allocated: u64,
    /// The part of `allocated` that no clone shares.
    private: u64,
    /// The same for a file and all its clones.
    family: u64,
}

/// Gets each entry, and says whether to go on.
type Take<'a> = &'a mut dyn FnMut(&Entry) -> bool;
/// Reads one folder. A test can pretend.
type Reader<'a> = &'a mut dyn FnMut(&Path, Take) -> io::Result<()>;

/// Files that share space.
struct Family {
    /// Index of the folder where a new one was found.
    folder: Option<usize>,
    shared: u64,
    /// The space was used before, so clones took nothing.
    old: bool,
}

struct Work<'a> {
    since: i64,
    home: &'a Path,
    other_disks: Vec<PathBuf>,
    limits: Limits,
    folders: Vec<Folder>,
    /// Folders to go down into, and whether that is so for all folders below them.
    waiting: Vec<(PathBuf, bool)>,
    /// They get their own turn.
    changed: HashSet<&'a Path>,
    families: HashMap<u64, Family>,
    /// Files with several names that were counted.
    seen: HashSet<u64>,
    entries: u64,
    ended: Option<&'static str>,
    not_read: usize,
    protected: usize,
    /// The first few places they are in, such as Documents.
    protected_names: Vec<PathBuf>,
    unread: u64,
    links: u64,
    elsewhere: u64,
    in_cloud: u64,
    too_many: u64,
}

impl<'a> Work<'a> {
    fn new(since: u64, home: &'a Path, other_disks: Vec<PathBuf>, limits: Limits) -> Self {
        Self {
            since: since as i64,
            home,
            other_disks,
            limits,
            folders: Vec::new(),
            waiting: Vec::new(),
            changed: HashSet::new(),
            families: HashMap::new(),
            seen: HashSet::new(),
            entries: 0,
            ended: None,
            not_read: 0,
            protected: 0,
            protected_names: Vec::new(),
            unread: 0,
            links: 0,
            elsewhere: 0,
            in_cloud: 0,
            too_many: 0,
        }
    }

    fn run(mut self, changed: &'a [ChangedFolder], read: Reader) -> Measured {
        self.changed = changed.iter().map(|c| plain(&c.path)).collect();
        let whole: HashSet<&Path> = changed
            .iter()
            .filter(|c| c.below)
            .map(|c| plain(&c.path))
            .collect();
        let mut order: Vec<&ChangedFolder> = changed.iter().collect();
        order.sort_by_key(|c| std::cmp::Reverse(c.events));

        for (done, c) in order.iter().enumerate() {
            if self.is_over() {
                self.not_read += order.len() - done;
                break;
            }
            let below = plain(&c.path).ancestors().any(|a| whole.contains(a));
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
        let protected = path
            .ancestors()
            .take_while(|p| is_protected(p, self.home))
            .last();
        if let Some(place) = protected {
            self.protected += 1;
            let names = &mut self.protected_names;
            if names.len() < 5 && !names.iter().any(|n| n == place) {
                names.push(place.to_path_buf());
            }
            return;
        }
        if self.other_disks.iter().any(|d| plain(path).starts_with(d)) {
            self.elsewhere += 1;
            return;
        }
        let mut found = Found::default();
        let result = read(path, &mut |entry| {
            !self.is_over() && {
                self.entry(path, below, entry, &mut found);
                true
            }
        });
        match result.map_err(|e| e.raw_os_error()) {
            Ok(()) => {}
            Err(Some(libc::ELOOP)) => self.links += 1,
            Err(Some(libc::EDEADLK)) => self.in_cloud += 1,
            Err(_) => self.unread += 1,
        }
        if found.sums.new_files + found.sums.changed_files > 0 {
            self.folders.push(found.folder(path));
        }
    }

    fn entry(&mut self, path: &Path, below: bool, e: &Entry, found: &mut Found) {
        self.entries += 1;
        // Unpacked archives and some copies keep an old date, but not the date of being added.
        // Another name for an old file is no new file.
        let new = e.born >= self.since || (e.added >= self.since && e.links <= 1);
        match e.kind {
            Kind::Unread => self.unread += 1,
            // The system itself never grows, and the data volume shows up in it again.
            Kind::Folder if path == Path::new("/") && e.name == "System" => {}
            Kind::Folder if below || new => {
                let child = path.join(e.name);
                if self.changed.contains(plain(&child)) {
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
            Kind::Link | Kind::File => {
                self.links += u64::from(new && e.kind == Kind::Link);
                self.file(new, e, found);
            }
        }
    }

    fn file(&mut self, new: bool, e: &Entry, found: &mut Found) {
        let changed = !new && e.modified >= self.since;
        // A file with several names counts once.
        if (new || changed) && e.links > 1 {
            if self.seen.len() >= MOST_IDS {
                self.too_many += 1;
                return;
            }
            if !self.seen.insert(e.id) {
                return;
            }
        }
        let shared = e.allocated.saturating_sub(e.private);
        if shared > 0 && e.family != 0 {
            if self.families.len() < MOST_IDS || self.families.contains_key(&e.family) {
                let family = self.families.entry(e.family).or_insert(Family {
                    folder: None,
                    shared: 0,
                    old: false,
                });
                family.shared = family.shared.max(shared);
                // A clone keeps the creation date of the first one.
                family.old |= e.born < self.since;
                if new {
                    family.folder.get_or_insert(self.folders.len());
                }
            } else if new {
                self.too_many += 1;
            }
        }
        if new {
            found.sums.new_files += 1;
            found.sums.new_used += e.private;
            keep(&mut found.largest, e.allocated, e.name);
            keep(&mut found.newest, e.born.max(e.added), e.name);
        } else if changed {
            found.sums.changed_files += 1;
            found.sums.changed_bytes += e.allocated;
            keep(&mut found.changed, e.allocated, e.name);
        }
    }

    fn finish(mut self) -> Measured {
        for family in self.families.values().filter(|f| !f.old) {
            if let Some(folder) = family.folder {
                self.folders[folder].new_used += family.shared;
            }
        }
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
        if self.protected > 0 {
            let names = self.protected_names.iter();
            let names: Vec<String> = names
                .map(|p| Outside::path(p, self.home).to_string())
                .collect();
            missing.push(format!(
                "changed, size not measured because macOS would ask you: {} (folders: {})",
                names.join(", "),
                count(self.protected as u64)
            ));
        }
        let others = [
            (self.unread, "gone, or could not be read"),
            (self.links, "new links, not followed"),
            (self.elsewhere, "folders on other disks, not opened"),
            (self.in_cloud, "only in the cloud, not downloaded"),
            (
                self.too_many,
                "files with several names or clones, too many to tell apart",
            ),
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

/// Reads one folder in portions. Never goes through a link, not even in the middle of the path.
fn list(path: &Path, buffer: &mut [u8], take: Take) -> io::Result<()> {
    let folder = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)?;
    let mut wanted = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | ATTR_CMN_ERROR
            | libc::ATTR_CMN_NAME
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_CRTIME
            | libc::ATTR_CMN_MODTIME
            | libc::ATTR_CMN_FLAGS
            | libc::ATTR_CMN_FILEID
            | libc::ATTR_CMN_ADDEDTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE,
        forkattr: libc::ATTR_CMNEXT_PRIVATESIZE | libc::ATTR_CMNEXT_CLONEID,
    };
    loop {
        // SAFETY: the list and the buffer are valid, and the size is that of the buffer.
        let n = unsafe {
            libc::getattrlistbulk(
                folder.as_raw_fd(),
                (&raw mut wanted).cast(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                u64::from(libc::FSOPT_ATTR_CMN_EXTENDED),
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Ok(());
        }
        let mut rest = &buffer[..];
        for _ in 0..n {
            let length = u32::from_ne_bytes(rest[..4].try_into().unwrap()) as usize;
            if !take(&entry(&rest[..length])) {
                return Ok(());
            }
            rest = &rest[length..];
        }
    }
}

/// One record: its length, what it has, and then only that, in the order of the numbers in
/// `sys/attr.h`.
fn entry(record: &[u8]) -> Entry<'_> {
    let mut at = 4;
    let mut bytes = |n: usize| {
        at += n;
        &record[at - n..at]
    };
    let mut has = [0; 5];
    for group in &mut has {
        *group = u32::from_ne_bytes(bytes(4).try_into().unwrap());
    }
    let [common, _, _, file, fork] = has;
    let mut field = |group: u32, bit: u32, n: usize| (group & bit != 0).then(|| bytes(n));
    let small = |b: &[u8]| u32::from_ne_bytes(b[..4].try_into().unwrap());
    let large = |b: &[u8]| u64::from_ne_bytes(b[..8].try_into().unwrap());

    let mut e = Entry::default();
    let error = field(common, ATTR_CMN_ERROR, 4).is_some();
    if let Some(name) = field(common, libc::ATTR_CMN_NAME, 8) {
        // Where the name begins, counted from this field, and its length with the zero.
        let begin = 24 + if error { 4 } else { 0 } + small(name) as usize;
        let end = begin + small(&name[4..]) as usize - 1;
        e.name = OsStr::from_bytes(&record[begin..end]);
    }
    e.kind = match field(common, libc::ATTR_CMN_OBJTYPE, 4).map(small) {
        _ if error => Kind::Unread,
        Some(VDIR) => Kind::Folder,
        Some(VLNK) => Kind::Link,
        _ => Kind::File,
    };
    let time = |b: Option<&[u8]>| b.map_or(0, large) as i64;
    e.born = time(field(common, libc::ATTR_CMN_CRTIME, 16));
    e.modified = time(field(common, libc::ATTR_CMN_MODTIME, 16));
    let flags = field(common, libc::ATTR_CMN_FLAGS, 4).map_or(0, small);
    e.only_in_cloud = flags & SF_DATALESS != 0;
    e.id = field(common, libc::ATTR_CMN_FILEID, 8).map_or(0, large);
    e.added = time(field(common, libc::ATTR_CMN_ADDEDTIME, 16));
    e.links = field(file, libc::ATTR_FILE_LINKCOUNT, 4).map_or(1, small);
    e.allocated = field(file, libc::ATTR_FILE_ALLOCSIZE, 8).map_or(0, large);
    // Only APFS has the last two.
    e.private = field(fork, libc::ATTR_CMNEXT_PRIVATESIZE, 8).map_or(e.allocated, large);
    e.family = field(fork, libc::ATTR_CMNEXT_CLONEID, 8).map_or(0, large);
    e
}

// From `sys/attr.h`, `sys/vnode.h`, `sys/stat.h` and `sys/resource.h`; `libc` does not have them.
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const VDIR: u32 = 2;
const VLNK: u32 = 5;
const SF_DATALESS: u32 = 0x4000_0000;
const MATERIALIZE_DATALESS_FILES: c_int = 3;
const THIS_THREAD: c_int = 1;
const OFF: c_int = 1;

unsafe extern "C" {
    fn setiopolicy_np(what: c_int, scope: c_int, policy: c_int) -> c_int;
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

    /// A new file of its own.
    fn new(name: &str, id: u64) -> Entry<'_> {
        Entry {
            name: OsStr::new(name),
            id,
            links: 1,
            born: 1005,
            modified: 1005,
            added: 1005,
            allocated: 100,
            private: 100,
            family: id,
            ..Entry::default()
        }
    }

    fn old(name: &str, id: u64) -> Entry<'_> {
        Entry {
            born: 5,
            modified: 5,
            added: 5,
            ..new(name, id)
        }
    }

    fn folder(entry: Entry<'_>) -> Entry<'_> {
        Entry {
            kind: Kind::Folder,
            ..entry
        }
    }

    /// Measures a pretend disk and notes which folders were opened.
    fn run(
        disk: &[(&str, Vec<Entry>)],
        changed: &[ChangedFolder],
        limits: Limits,
    ) -> (Measured, Vec<String>) {
        let home = Path::new("/Users/someone");
        let work = Work::new(SINCE, home, vec!["/Users/someone/mounted".into()], limits);
        let mut opened = Vec::new();
        let measured = work.run(changed, &mut |path, take| {
            opened.push(path.to_str().unwrap().to_string());
            let entries = disk.iter().find(|(p, _)| Path::new(p) == path);
            let (_, entries) = entries.ok_or(io::Error::from_raw_os_error(libc::ENOENT))?;
            for e in entries {
                // This stands for a folder that fails in the middle.
                if e.name == "FAILS" {
                    return Err(io::Error::from_raw_os_error(libc::EACCES));
                }
                if !take(e) {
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
            let work = Work::new(SINCE, Path::new("/Users/someone"), Vec::new(), limits);
            let mut given = 0;
            let huge = [changed("/private/tmp/huge", 9, false)];
            let measured = work.run(&huge, &mut |_, take| {
                for i in 0..2_000_000 {
                    given += 1;
                    if !take(&new(&format!("left-over-{i}.tmp"), i)) {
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
        assert_eq!(
            measured.missing,
            [
                "incomplete: the limit was reached after reading 1.9 million files and folders; \
                 folders not read: 0"
            ]
        );
        // SAFETY: a plain C struct that the call fills.
        let most = unsafe {
            let mut used: libc::rusage = std::mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut used);
            used.ru_maxrss
        };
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
        let clone = |name, id, family, born| Entry {
            private: 0,
            family,
            born,
            ..new(name, id)
        };
        let entries = vec![
            new("fresh", 1),
            old("untouched", 2),
            Entry {
                modified: 1005,
                allocated: 700,
                ..old("log", 3)
            },
            // Unpacked from an archive.
            Entry {
                added: 1005,
                allocated: 1000,
                private: 1000,
                ..old("unpacked", 4)
            },
            // One new file with two names, and one more name of an old file.
            Entry {
                links: 2,
                ..new("name", 5)
            },
            Entry {
                links: 2,
                ..new("other-name", 5)
            },
            Entry {
                links: 2,
                added: 1005,
                ..old("old-name", 6)
            },
            // Three new files that share 100 bytes, and two clones of an old one.
            clone("a", 7, 7, 1005),
            clone("b", 8, 7, 1005),
            clone("c", 9, 7, 1005),
            clone("d", 10, 77, 5),
            clone("e", 11, 77, 5),
            Entry {
                only_in_cloud: true,
                ..new("far-away", 12)
            },
            Entry {
                kind: Kind::Link,
                allocated: 0,
                private: 0,
                born: 1009,
                ..new("link", 13)
            },
        ];
        let disk = [("/data", entries)];
        let (measured, _) = run(&disk, &[changed("/data", 1, false)], limits(100));
        assert_eq!(
            measured.folders,
            [Folder {
                path: "/data".into(),
                // fresh, unpacked, name, five clones and the link itself.
                new_files: 9,
                new_used: 100 + 1000 + 100 + 100,
                changed_files: 1,
                changed_bytes: 700,
                examples: vec!["/data/unpacked".into(), "/data/link".into()],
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
                "/tmp",
                vec![folder(old("before", 1)), folder(new("copy", 2))],
            ),
            ("/tmp/copy", vec![new("x", 3), folder(new("in", 4))]),
            ("/tmp/copy/in", vec![new("y", 5)]),
            ("/lost", vec![folder(old("a", 6)), folder(old("b", 7))]),
            ("/lost/a", vec![folder(old("c", 8))]),
            ("/lost/a/c", vec![new("z", 9)]),
            ("/lost/b", vec![new("w", 10), old("FAILS", 11)]),
        ];
        let list = [
            changed("/lost/a", 1, false),
            changed("/gone", 3, false),
            changed("/Users/someone/Documents/letters", 5, false),
            changed("/Users/someone/mounted/x", 4, false),
            changed("/lost", 2, true),
            changed("/tmp", 9, false),
        ];
        let (measured, opened) = run(&disk, &list, limits(100));
        assert_eq!(opened[..4], ["/tmp", "/gone", "/lost", "/lost/a"]);
        let mut rest = opened[4..].to_vec();
        rest.sort();
        assert_eq!(rest, ["/lost/a/c", "/lost/b", "/tmp/copy", "/tmp/copy/in"]);
        let new_files: u64 = measured.folders.iter().map(|f| f.new_files).sum();
        assert_eq!(new_files, 4);
        assert_eq!(
            measured.missing,
            [
                "changed, size not measured because macOS would ask you: \
                 \"~/Documents\" (folders: 1)",
                "gone, or could not be read: 2",
                "folders on other disks, not opened: 1",
            ]
        );
    }

    /// Reads only this crate's own source.
    #[test]
    fn a_real_folder_reads_like_the_plain_way() {
        use std::os::unix::fs::MetadataExt;
        let path = std::fs::canonicalize(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut found = Vec::new();
        // So small that several portions are needed.
        list(&path.join("src"), &mut [0; 600], &mut |e| {
            assert!(e.kind == Kind::File && !e.only_in_cloud && e.private <= e.allocated);
            assert!(e.added > 0 && e.family != 0);
            let name = e.name.to_os_string();
            found.push((name, e.id, e.allocated, e.born, e.modified));
            true
        })
        .unwrap();
        found.sort();
        let mut plain: Vec<_> = std::fs::read_dir(path.join("src"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let m = entry.metadata().unwrap();
                let born = m.created().unwrap();
                let born = born.duration_since(std::time::UNIX_EPOCH).unwrap();
                let (born, used) = (born.as_secs() as i64, m.blocks() * 512);
                (entry.file_name(), m.ino(), used, born, m.mtime())
            })
            .collect();
        plain.sort();
        assert_eq!(found, plain);
        assert!(list(&path.join("Cargo.toml"), &mut [0; 600], &mut |_| true).is_err());
    }

    #[test]
    fn protected_places_are_known() {
        let is = |path: &str| is_protected(Path::new(path), Path::new("/Users/someone"));
        for path in [
            "/Users/someone/Desktop",
            "/Users/someone/documents/work/x",
            "/System/Volumes/Data/Users/someone/Downloads",
            "/Users/someone/Pictures/Photos Library.photoslibrary/originals",
            "/Users/someone/work/Old.photoslibrary",
            "/Users/someone/Library/Mail/V10",
            "/Users/someone/Library/Containers/com.example.app/Data",
            "/Users/someone/Library/Group Containers/x",
            "/Users/someone/Library/Mobile Documents/a",
            "/Users/someone/Library/CloudStorage/Dropbox",
            "/Users/someone/Library/Application Support/AddressBook",
            "/Users/someone/Library/Caches/com.apple.Safari",
            "/Users/someone/OneDrive - Example",
            "/Users/someone/.Trash/old",
            "/Users/else",
            "/Users/someone2/code",
            "/Volumes/Stick/a",
        ] {
            assert!(is(path), "{path}");
        }
        for path in [
            "/",
            "/Users",
            "/Users/Shared/x",
            "/Users/someone",
            "/Users/someone/code/documents",
            "/Users/someone/Library",
            "/Users/someone/Library/Caches/go-build/00",
            "/Users/someone/Library/Application Support/Example",
            "/private/tmp/a",
            "/private/var/folders/ab/cd/T/x",
            "/private/var/folders/ab/cd/X/com.example.code_sign_clone",
        ] {
            assert!(!is(path), "{path}");
        }
    }
}
