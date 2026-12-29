//! J1.6: how much grew since a moment, told from file dates alone, and how fast folders can be listed.
//!
//!     growth changes       make changes on the test volume and compare three numbers (under disk-guard)
//!     growth list N        make N empty files and list them 10 times each way (under disk-guard)
//!     growth speed PATH    list what is under PATH 10 times each way, reading only

use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MB: usize = 1_000_000;
/// From `sys/attr.h`; `libc` does not have it.
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
/// Listing never goes further than this.
const MOST: usize = 200_000;

#[derive(Default)]
struct Entry {
    path: PathBuf,
    folder: bool,
    id: u64,
    links: u32,
    born: Duration,
    modified: Duration,
    added: Duration,
    length: u64,
    allocated: u64,
    private: u64,
    /// The same for a file and all its clones.
    family: u64,
}

/// One folder with `getattrlistbulk`: names, dates and sizes in few calls.
fn bulk(folder: &Path, private: bool, buffer: &mut [u8], out: &mut Vec<Entry>) {
    let Ok(dir) = File::open(folder) else { return };
    let mut wanted = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | ATTR_CMN_ERROR
            | libc::ATTR_CMN_NAME
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_CRTIME
            | libc::ATTR_CMN_MODTIME
            | libc::ATTR_CMN_FILEID
            | libc::ATTR_CMN_ADDEDTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: libc::ATTR_FILE_LINKCOUNT
            | libc::ATTR_FILE_ALLOCSIZE
            | libc::ATTR_FILE_DATALENGTH,
        forkattr: if private {
            libc::ATTR_CMNEXT_PRIVATESIZE | libc::ATTR_CMNEXT_CLONEID
        } else {
            0
        },
    };
    let options = if private {
        u64::from(libc::FSOPT_ATTR_CMN_EXTENDED)
    } else {
        0
    };
    for _ in 0..MOST {
        // SAFETY: the list and the buffer are valid, and the size is that of the buffer.
        let n = unsafe {
            libc::getattrlistbulk(
                dir.as_raw_fd(),
                (&raw mut wanted).cast(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                options,
            )
        };
        if n <= 0 {
            assert!(
                n == 0,
                "getattrlistbulk: {}",
                std::io::Error::last_os_error()
            );
            return;
        }
        let mut start = 0;
        for _ in 0..n {
            let mut at = start;
            let mut take = |len: usize| {
                let bytes = &buffer[at..at + len];
                at += len;
                bytes
            };
            let u32_of = |b: &[u8]| u32::from_ne_bytes(b.try_into().unwrap());
            let u64_of = |b: &[u8]| u64::from_ne_bytes(b.try_into().unwrap());
            let time = |b: &[u8]| Duration::new(u64_of(&b[..8]), u64_of(&b[8..]) as u32);
            let length = u32_of(take(4)) as usize;
            let returned: Vec<u32> = (0..5).map(|_| u32_of(take(4))).collect();
            let (common, file, fork) = (returned[0], returned[3], returned[4]);
            let mut entry = Entry::default();
            if common & ATTR_CMN_ERROR != 0 {
                take(4);
            }
            let name_at = start + 24 + if common & ATTR_CMN_ERROR != 0 { 4 } else { 0 };
            let name = take(8);
            let offset = u32_of(&name[..4]) as usize;
            let name_len = u32_of(&name[4..]) as usize;
            entry.folder = u32_of(take(4)) == 2;
            entry.born = time(take(16));
            entry.modified = time(take(16));
            entry.id = u64_of(take(8));
            entry.added = time(take(16));
            if file & libc::ATTR_FILE_LINKCOUNT != 0 {
                entry.links = u32_of(take(4));
            }
            if file & libc::ATTR_FILE_ALLOCSIZE != 0 {
                entry.allocated = u64_of(take(8));
            }
            if file & libc::ATTR_FILE_DATALENGTH != 0 {
                entry.length = u64_of(take(8));
            }
            if fork & libc::ATTR_CMNEXT_PRIVATESIZE != 0 {
                entry.private = u64_of(take(8));
            }
            if fork & libc::ATTR_CMNEXT_CLONEID != 0 {
                entry.family = u64_of(take(8));
            }
            let name = &buffer[name_at + offset..name_at + offset + name_len - 1];
            entry.path = folder.join(std::ffi::OsStr::from_bytes(name));
            out.push(entry);
            start += length;
        }
    }
}

/// The plain way: `readdir`, then `lstat` of every entry.
fn plain(folder: &Path, out: &mut Vec<Entry>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(m) = entry.metadata() else { continue };
        let since = |t: std::io::Result<SystemTime>| {
            t.ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .unwrap_or_default()
        };
        out.push(Entry {
            path: entry.path(),
            folder: m.is_dir(),
            id: m.ino(),
            links: m.nlink() as u32,
            born: since(m.created()),
            modified: since(m.modified()),
            length: m.len(),
            allocated: m.blocks() * 512,
            ..Entry::default()
        });
    }
}

#[derive(Clone, Copy)]
enum How {
    Plain,
    Bulk,
    BulkPrivate,
}

/// Everything under `start`; links to folders are not followed.
fn walk(start: &Path, how: How) -> Vec<Entry> {
    let mut all: Vec<Entry> = Vec::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut folder = start.to_owned();
    let mut next = 0;
    loop {
        match how {
            How::Plain => plain(&folder, &mut all),
            How::Bulk => bulk(&folder, false, &mut buffer, &mut all),
            How::BulkPrivate => bulk(&folder, true, &mut buffer, &mut all),
        }
        while next < all.len() && !all[next].folder {
            next += 1;
        }
        if next == all.len() || all.len() >= MOST {
            return all;
        }
        folder = all[next].path.clone();
        next += 1;
    }
}

fn speed(start: &Path) {
    for (name, how) in [
        ("readdir + lstat", How::Plain),
        ("getattrlistbulk", How::Bulk),
        ("getattrlistbulk with private size", How::BulkPrivate),
    ] {
        let mut times = Vec::new();
        let mut entries = 0;
        for _ in 0..10 {
            let began = Instant::now();
            entries = walk(start, how).len();
            times.push(began.elapsed().as_micros());
        }
        let first = times[0];
        let raw = format!("{times:?}");
        times.sort_unstable();
        let median = times[5];
        println!(
            "{name}: {entries} entries, first {first} us, median {median} us = {:.0} entries/s | {raw}",
            entries as f64 / (median as f64 / 1e6)
        );
    }
}

fn noise(n: usize) -> Vec<u8> {
    let mut x = 0x9E37_79B9_u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

fn make(path: &Path, bytes: usize) {
    fs::write(path, noise(bytes)).expect("write");
}

fn make_old(path: &Path, bytes: usize) {
    make(path, bytes);
    let month_ago = SystemTime::now() - Duration::from_secs(30 * 86_400);
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(month_ago)
        .unwrap();
}

fn run(program: &str, args: &[&str], folder: &Path) {
    let status = Command::new(program)
        .args(args)
        .current_dir(folder)
        .status()
        .expect("start");
    assert!(status.success(), "{program} failed");
}

fn free(volume: &Path) -> u64 {
    // SAFETY: no arguments for sync; a plain C struct and valid pointers for statfs.
    unsafe {
        libc::sync();
        // Freed blocks show up after a moment.
        std::thread::sleep(Duration::from_secs(2));
        let mut s: libc::statfs = std::mem::zeroed();
        let path = CString::new(volume.as_os_str().as_bytes()).unwrap();
        assert_eq!(libc::statfs(path.as_ptr(), &mut s), 0);
        s.f_bavail * u64::from(s.f_bsize)
    }
}

fn clone(from: &Path, to: &Path) {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).unwrap();
    // SAFETY: both strings are valid.
    let done = unsafe { libc::clonefile(c(from).as_ptr(), c(to).as_ptr(), 0) };
    assert_eq!(done, 0, "clonefile");
}

/// Makes one change and prints what each method says about it.
fn change(work: &Path, label: &str, make_it: impl FnOnce()) {
    let apparent = |all: &[Entry]| {
        all.iter()
            .filter(|e| !e.folder)
            .map(|e| e.length as i64)
            .sum::<i64>()
    };
    let before = apparent(&walk(work, How::Bulk));
    let free_before = free(work);
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    make_it();
    let drop = free_before as i64 - free(work) as i64;
    let all = walk(work, How::BulkPrivate);
    // Each file once, however many names it has.
    let sum = |wanted: &dyn Fn(&Entry) -> bool| {
        let mut seen = HashSet::new();
        let (mut n, mut allocated, mut private) = (0, 0, 0);
        for e in all
            .iter()
            .filter(|e| !e.folder && wanted(e) && seen.insert(e.id))
        {
            n += 1;
            allocated += e.allocated;
            private += e.private;
        }
        (n, allocated, private)
    };
    let new = |e: &Entry| e.born >= since || (e.added >= since && e.links == 1);
    let born = sum(&|e| e.born >= since);
    let added = sum(&new);
    let older = sum(&|e| e.born < since && e.modified >= since);
    // Private sizes, plus once what each family of clones shares, if all of it is new.
    let files = || all.iter().filter(|e| !e.folder);
    let old: HashSet<u64> = files().filter(|e| !new(e)).map(|e| e.family).collect();
    let mut counted = HashSet::new();
    let shared: u64 = files()
        .filter(|e| new(e) && !old.contains(&e.family) && counted.insert(e.family))
        .map(|e| e.allocated.saturating_sub(e.private))
        .sum();
    println!("{label}: private + new families {}", added.2 + shared);
    println!(
        "{label}: apparent {} | real drop {drop} | born since: {} files {} (private {}) | born or added since: {} files {} (private {}) | older, modified: {} files {}",
        apparent(&all) - before,
        born.0,
        born.1,
        born.2,
        added.0,
        added.1,
        added.2,
        older.0,
        older.1,
    );
}

fn changes(volume: &Path) {
    let work = volume.join("work");
    let at = |name: &str| work.join(name);
    for folder in ["", "there", "source", "archived", "tar", "zip"] {
        fs::create_dir(at(folder)).unwrap();
    }
    make(&at("older"), MB);
    make(&at("replaced"), MB);
    make(&at("clone-source"), 2 * MB);
    make(&at("link-source"), MB);
    for i in 0..10 {
        make(&at(&format!("source/{i}")), 100_000);
    }
    make(&at("lone"), MB);
    make_old(&at("copy-source"), MB);
    for i in 0..4 {
        make_old(&at(&format!("archived/{i}")), MB / 2);
    }
    run("/usr/bin/tar", &["-cf", "old.tar", "archived"], &work);
    run(
        "/usr/bin/ditto",
        &["-c", "-k", "archived", "old.zip"],
        &work,
    );
    std::thread::sleep(Duration::from_secs(2));

    change(&work, "10 new files of 1 MB", || {
        (0..10).for_each(|i| make(&at(&format!("new{i}")), MB))
    });
    change(&work, "older 1 MB file grows by 3 MB", || {
        let mut file = OpenOptions::new().append(true).open(at("older")).unwrap();
        file.write_all(&noise(3 * MB)).unwrap();
    });
    change(&work, "1 MB file replaced by a 2 MB one (rename)", || {
        make(&at("replaced.tmp"), 2 * MB);
        fs::rename(at("replaced.tmp"), at("replaced")).unwrap();
    });
    change(&work, "folder of 10 x 100 KB moved", || {
        fs::rename(at("source"), at("there/source")).unwrap()
    });
    change(&work, "one 1 MB file moved", || {
        fs::rename(at("lone"), at("there/lone")).unwrap()
    });
    change(&work, "5 clones of a 2 MB file", || {
        (0..5).for_each(|i| clone(&at("clone-source"), &at(&format!("clone{i}"))))
    });
    change(&work, "a new 2 MB file and 3 clones of it", || {
        make(&at("fresh"), 2 * MB);
        (0..3).for_each(|i| clone(&at("fresh"), &at(&format!("fresh{i}"))));
    });
    change(&work, "sparse file: 20 MB long, 1 MB written", || {
        let file = File::create(at("sparse")).unwrap();
        file.set_len(20 * MB as u64).unwrap();
        file.write_all_at(&noise(MB), 10 * MB as u64).unwrap();
    });
    change(&work, "5 hard links to a 1 MB file", || {
        (0..5).for_each(|i| fs::hard_link(at("link-source"), at(&format!("link{i}"))).unwrap())
    });
    change(&work, "cp -p of a 1 MB file dated a month ago", || {
        run("/bin/cp", &["-p", "copy-source", "copy"], &work)
    });
    change(&work, "tar unpack, 4 x 500 KB dated a month ago", || {
        run("/usr/bin/tar", &["-xf", "old.tar", "-C", "tar"], &work)
    });
    change(&work, "zip unpack (ditto), the same", || {
        run("/usr/bin/ditto", &["-x", "-k", "old.zip", "zip"], &work)
    });
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let volume =
        || PathBuf::from(std::env::var_os("DISK_GUARD").expect("runs only under disk-guard"));
    match args.first().map(String::as_str) {
        Some("changes") => changes(&volume()),
        Some("list") => {
            let n: usize = args[1].parse::<usize>().unwrap().min(9_900);
            let work = volume().join("list");
            for i in 0..n {
                let folder = work.join(format!("f{}", i / 1000));
                if i % 1000 == 0 {
                    fs::create_dir_all(&folder).unwrap();
                }
                File::create(folder.join(format!("file-number-{i}.txt"))).unwrap();
            }
            speed(&work);
        }
        Some("speed") => speed(Path::new(&args[1])),
        _ => println!("changes | list N | speed PATH"),
    }
}
