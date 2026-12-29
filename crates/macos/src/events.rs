//! Which folders changed since a position in the system's change history (FSEvents).
//! Only the history is read. No folder is opened, so nothing can cause a privacy prompt.

use std::collections::HashMap;
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::fs;
use std::mem;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, Instant};

use crate::cf::{CFRelease, with_string};

/// Together 5 seconds. The system spends about as much CPU time on it as this takes.
const OWN_TIME: Duration = Duration::from_secs(3);
const DISK_TIME: Duration = Duration::from_secs(2);
/// Keeps the memory small: a folder takes a few hundred bytes.
const MOST_FOLDERS: usize = 50_000;

/// One event for each file. The system reads its whole history either way, so this costs it
/// nothing more, and only this way the number of files in a folder is known.
const FILE_EVENTS: u32 = 0x10;

const DETAILS_LOST: u32 = 0x1;
const NUMBERS_RESTARTED: u32 = 0x8;
const HISTORY_DONE: u32 = 0x10;
const MOUNT_OR_UNMOUNT: u32 = 0x40 | 0x80;
const RENAMED: u32 = 0x800;
const IS_FOLDER: u32 = 0x2_0000;
const CLONED: u32 = 0x40_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFolder {
    pub path: PathBuf,
    /// Changes of files directly in it. Changes of one file that come close together count once.
    pub events: u64,
    /// Everything below it may have changed too, without an event of its own.
    pub below: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// The one with the most events comes first.
    pub folders: Vec<ChangedFolder>,
    /// Why this is not everything, in plain words. Empty when it is.
    pub missing: Vec<String>,
}

/// The position in the change history now.
pub fn position() -> u64 {
    // SAFETY: takes nothing and returns a number.
    unsafe { FSEventsGetCurrentEventId() }
}

/// The folders on a disk that changed after the position `since`, which was read at `time`
/// (seconds since 1970). Without a position the system finds one for the time, a little too
/// early. The oldest changes are read first.
///
/// `own` are folders on this disk that belong to the user: home and temp. They are asked for
/// separately, because below a root that belongs to others the system silently leaves out folders
/// that are protected or gone, and after a flood of changes it is far slower.
pub fn changed_since(disk: &Path, own: &[&Path], since: Option<u64>, time: u64) -> Changes {
    let nothing = |why: &str| Changes {
        folders: Vec::new(),
        missing: vec![why.to_string()],
    };
    let Ok(device) = fs::metadata(disk).map(|m| m.dev() as i32) else {
        return nothing("the disk cannot be read");
    };
    let mut joined = Joined {
        until: position(),
        ..Joined::default()
    };
    // SAFETY: takes numbers and returns a number.
    let reachable = unsafe { FSEventsGetLastEventIdForDeviceBeforeTime(device, time as f64) };
    joined.too_short = reachable == 0;
    joined.restarted = since.is_some_and(|s| s > joined.until);
    let since = since.filter(|_| !joined.restarted).unwrap_or(reachable);

    // The history has real paths, without links.
    let own: Vec<PathBuf> = own
        .iter()
        .filter_map(|p| fs::canonicalize(p).ok())
        .collect();
    let mut read_all = own.is_empty() || read(&own, since, OWN_TIME, &mut joined);
    joined.known = own;
    if !joined.full {
        read_all &= read(&[disk.to_path_buf()], since, DISK_TIME, &mut joined);
    }
    if !read_all && joined.folders.is_empty() {
        return nothing("the change history gave nothing in time");
    }
    joined.cut_short = !read_all;
    joined.finish()
}

/// Events joined per folder. Knows nothing of the system, so that a test can feed it.
#[derive(Default)]
struct Joined {
    folders: HashMap<PathBuf, ChangedFolder>,
    /// Later events are not history. They come while it is still being read.
    until: u64,
    /// Paths below these were read before.
    known: Vec<PathBuf>,
    done: bool,
    cut_short: bool,
    full: bool,
    lost: bool,
    restarted: bool,
    too_short: bool,
}

impl Joined {
    fn add(&mut self, path: &Path, flags: u32, id: u64) {
        if flags & HISTORY_DONE != 0 {
            self.done = true;
        }
        if flags & (HISTORY_DONE | MOUNT_OR_UNMOUNT) != 0 || id > self.until {
            return;
        }
        if self.known.iter().any(|root| path.starts_with(root)) {
            return;
        }
        self.restarted |= flags & NUMBERS_RESTARTED != 0;
        self.lost |= flags & DETAILS_LOST != 0;
        // A folder that was cloned or moved here is one event, however much is in it.
        let arrived = flags & IS_FOLDER != 0 && flags & (RENAMED | CLONED) != 0;
        if flags & DETAILS_LOST != 0 || arrived {
            self.count(path, true);
        }
        if flags & DETAILS_LOST == 0 {
            self.count(path.parent().unwrap_or(path), false);
        }
    }

    fn count(&mut self, path: &Path, below: bool) {
        if let Some(folder) = self.folders.get_mut(path) {
            folder.events += 1;
            folder.below |= below;
        } else if self.folders.len() < MOST_FOLDERS {
            let folder = ChangedFolder {
                path: path.to_path_buf(),
                events: 1,
                below,
            };
            self.folders.insert(folder.path.clone(), folder);
        } else {
            self.full = true;
        }
    }

    fn finish(self) -> Changes {
        let reasons = [
            (
                self.too_short,
                "the change history does not go back to the start of the growth",
            ),
            (self.restarted, "the system started its change history anew"),
            (
                self.lost,
                "the system lost some details of its change history",
            ),
            (
                self.full,
                "too many folders changed: only the first 50,000 are known",
            ),
            (
                self.cut_short && !self.full,
                "reading the change history took too long: only its older part is known",
            ),
        ];
        let mut folders: Vec<ChangedFolder> = self.folders.into_values().collect();
        folders.sort_unstable_by(|a, b| b.events.cmp(&a.events).then_with(|| a.path.cmp(&b.path)));
        Changes {
            folders,
            missing: reasons
                .iter()
                .filter(|(is_so, _)| *is_so)
                .map(|(_, why)| (*why).to_string())
                .collect(),
        }
    }
}

/// Feeds the history below `roots` to `joined`. True if its end was reached.
fn read(roots: &[PathBuf], since: u64, most: Duration, joined: &mut Joined) -> bool {
    let end = Instant::now() + most;
    joined.done = false;
    let joined: *mut Joined = joined;
    // SAFETY: every object is checked before use and released once. The system calls `on_events`
    // only inside `CFRunLoopRunInMode` on this thread, so `joined` is never used twice at once,
    // and never after the stream is invalidated.
    unsafe {
        let paths = CFArrayCreateMutable(ptr::null(), 0, &raw const kCFTypeArrayCallBacks);
        for root in roots {
            // APFS has only names in UTF-8.
            with_string(root.as_os_str().as_bytes(), |path| {
                CFArrayAppendValue(paths, path);
            });
        }
        let mut context: Context = mem::zeroed();
        context.info = joined.cast();
        let stream = FSEventStreamCreate(
            ptr::null(),
            on_events,
            &context,
            paths,
            since,
            0.0,
            FILE_EVENTS,
        );
        CFRelease(paths);
        if stream.is_null() {
            return false;
        }
        FSEventStreamScheduleWithRunLoop(stream, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
        let started = FSEventStreamStart(stream) != 0;
        while started && !(*joined).done && !(*joined).full && Instant::now() < end {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.1, 1);
        }
        if started {
            FSEventStreamStop(stream);
        }
        FSEventStreamInvalidate(stream);
        FSEventStreamRelease(stream);
        (*joined).done
    }
}

unsafe extern "C" fn on_events(
    _stream: *const c_void,
    joined: *mut c_void,
    count: usize,
    paths: *const *const c_char,
    flags: *const u32,
    ids: *const u64,
) {
    // SAFETY: `read` passed a `Joined` that outlives the stream, and the system passes three
    // lists of `count` elements.
    unsafe {
        let joined = &mut *joined.cast::<Joined>();
        for i in 0..count {
            let path = CStr::from_ptr(*paths.add(i)).to_bytes();
            joined.add(
                Path::new(OsStr::from_bytes(path)),
                *flags.add(i),
                *ids.add(i),
            );
        }
    }
}

/// `FSEventStreamContext`. The functions are not needed and stay null.
#[repr(C)]
struct Context {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    describe: *const c_void,
}

type Callback = unsafe extern "C" fn(
    *const c_void,
    *mut c_void,
    usize,
    *const *const c_char,
    *const u32,
    *const u64,
);

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventsGetCurrentEventId() -> u64;
    /// 0 if the history does not go back that far. The time is in seconds since 1970.
    fn FSEventsGetLastEventIdForDeviceBeforeTime(device: i32, time: f64) -> u64;
    fn FSEventStreamCreate(
        allocator: *const c_void,
        callback: Callback,
        context: *const Context,
        paths: *const c_void,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> *mut c_void;
    fn FSEventStreamScheduleWithRunLoop(
        stream: *mut c_void,
        run_loop: *const c_void,
        mode: *const c_void,
    );
    fn FSEventStreamStart(stream: *mut c_void) -> u8;
    fn FSEventStreamStop(stream: *mut c_void);
    fn FSEventStreamInvalidate(stream: *mut c_void);
    fn FSEventStreamRelease(stream: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFArrayCreateMutable(
        allocator: *const c_void,
        most: isize,
        callbacks: *const c_void,
    ) -> *mut c_void;
    fn CFArrayAppendValue(array: *mut c_void, value: *const c_void);
    fn CFRunLoopGetCurrent() -> *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, one: u8) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    const CREATED_FILE: u32 = 0x1_0100;

    fn joined(until: u64) -> Joined {
        Joined {
            until,
            ..Joined::default()
        }
    }

    #[test]
    fn half_a_million_events_stay_small() {
        let mut all = joined(500_000);
        for i in 0..500_000_u64 {
            let path = format!("/Users/someone/project/build/part-{}/{i}.tmp", i % 60_000);
            all.add(Path::new(&path), CREATED_FILE, i + 1);
        }
        all.add(Path::new("/"), HISTORY_DONE, 0);
        let changes = all.finish();

        assert_eq!(changes.folders.len(), MOST_FOLDERS);
        assert_eq!(changes.missing.len(), 1, "{:?}", changes.missing);
        // SAFETY: a plain C struct that the call fills.
        let most = unsafe {
            let mut used: libc::rusage = mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut used);
            used.ru_maxrss
        };
        assert!(most < 50_000_000, "{most} bytes of memory");
    }

    #[test]
    fn events_are_joined_per_folder() {
        let mut all = joined(100);
        all.add(Path::new("/a/one"), CREATED_FILE, 7);
        all.add(Path::new("/a/two"), CREATED_FILE, 5);
        all.add(Path::new("/b/app"), IS_FOLDER | CLONED, 8);
        all.add(Path::new("/late/x"), CREATED_FILE, 101);
        all.add(Path::new("/late"), DETAILS_LOST, 102);
        all.known = vec!["/home".into()];
        all.add(Path::new("/home/read/before"), CREATED_FILE, 9);
        all.add(Path::new("/"), HISTORY_DONE, 0);
        let changes = all.finish();

        let short: Vec<_> = changes
            .folders
            .iter()
            .map(|f| (f.path.to_str().unwrap(), f.events, f.below))
            .collect();
        assert_eq!(
            short,
            [("/a", 2, false), ("/b", 1, false), ("/b/app", 1, true),]
        );
        assert!(changes.missing.is_empty());
    }

    #[test]
    fn what_is_missing_is_said() {
        let mut all = joined(100);
        all.too_short = true;
        all.cut_short = true;
        all.add(Path::new("/a"), DETAILS_LOST, 5);
        let changes = all.finish();
        assert!(changes.folders[0].below);
        // Too short, details lost, and no time for the rest.
        assert_eq!(changes.missing.len(), 3);
    }
}
