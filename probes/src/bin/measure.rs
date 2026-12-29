//! J3.2: do the measured folders agree with the disk? Runs only under disk-guard, and makes its
//! files itself, on the test volume.
//!
//!     measure many N      N empty files in one folder (at most 49,900): read to the end, then half
//!     measure sizes MB    three folders with MB megabytes each (at most 20), in 4 files
//!     measure clones N    N clones of one file (at most 1,000)
//!     measure odd         cloned, moved, deleted and closed folders, links, another disk

use std::ffi::CString;
use std::fs::{self, File, Permissions};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use watcher_macos::events::ChangedFolder;
use watcher_macos::folders::{Limits, measure};
use watcher_macos::volumes;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let volume = std::env::var_os("DISK_GUARD").expect("runs only under disk-guard");
    let volume = fs::canonicalize(volume).unwrap();
    let number = |text: &str, most: usize| text.parse::<usize>().unwrap().min(most);
    match args[..] {
        ["many", n] => many(&volume, number(n, 49_900)),
        ["sizes", mb] => sizes(&volume, number(mb, 20)),
        ["clones", n] => clones(&volume, number(n, 1_000)),
        ["odd"] => odd(&volume),
        _ => eprintln!("many N | sizes MB | clones N | odd"),
    }
}

/// Waits first, so that what was made before is older than the answer.
fn now() -> u64 {
    sleep(Duration::from_secs(2));
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn free(volume: &Path) -> u64 {
    // SAFETY: takes nothing. Freed and used blocks show up after a moment.
    unsafe { libc::sync() };
    sleep(Duration::from_secs(2));
    volumes::at(volume).unwrap().free
}

fn make(path: &Path, bytes: usize) {
    let mut x = 0x9E37_79B9_u32;
    let noise: Vec<u8> = (0..bytes)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect();
    fs::write(path, noise).unwrap();
}

fn clone(from: &Path, to: &Path) {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).unwrap();
    // SAFETY: both strings are valid.
    let failed = unsafe { libc::clonefile(c(from).as_ptr(), c(to).as_ptr(), 0) } != 0;
    assert!(!failed, "{}", std::io::Error::last_os_error());
}

/// Files, bytes and used bytes of each folder, and what is missing.
type Found = (Vec<[u64; 2]>, Vec<String>);

/// Measures the folders and prints what was found. `true` is for all below it too.
fn look(volume: &Path, since: u64, folders: &[(&Path, bool)], entries: u64) -> Found {
    let changed: Vec<ChangedFolder> = folders
        .iter()
        .map(|(path, below)| ChangedFolder {
            path: path.to_path_buf(),
            events: 1,
            below: *below,
        })
        .collect();
    let start = Instant::now();
    let limits = Limits {
        until: start + Duration::from_secs(20),
        entries,
    };
    let home = Path::new("/Users/someone");
    let measured = measure(&changed, since, volume, home, limits);
    let took = start.elapsed();
    // SAFETY: a plain C struct that the call fills.
    let memory = unsafe {
        let mut used: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut used);
        used.ru_maxrss as f64 / 1e6
    };
    println!("read in {took:?}, {memory:.1} MB of memory at most");
    for f in &measured.folders {
        let names: Vec<_> = f.examples.iter().filter_map(|e| e.file_name()).collect();
        println!(
            "  {}: new {} files, {} bytes used | changed {} files, {} bytes | {names:?}",
            f.path.strip_prefix(volume).unwrap().display(),
            f.new_files,
            f.new_used,
            f.changed_files,
            f.changed_bytes
        );
    }
    for why in &measured.missing {
        println!("  missing: {why}");
    }
    let sums = measured.folders.iter();
    let sums = sums.map(|f| [f.new_files, f.new_used]);
    (sums.collect(), measured.missing)
}

fn many(volume: &Path, n: usize) {
    let since = now();
    let folder = volume.join("many");
    fs::create_dir(&folder).unwrap();
    for i in 0..n {
        File::create(folder.join(format!("left-over-{i}.tmp"))).unwrap();
    }
    let (all, missing) = look(volume, since, &[(&folder, false)], u64::MAX);
    assert_eq!(all[0][0], n as u64);
    assert!(missing.is_empty());
    let (half, missing) = look(volume, since, &[(&folder, false)], n as u64 / 2);
    assert_eq!(half[0][0], n as u64 / 2);
    assert!(missing[0].starts_with("incomplete"));
}

fn sizes(volume: &Path, mb: usize) {
    let since = now();
    let before = free(volume);
    let folders: Vec<PathBuf> = (0..3).map(|i| volume.join(format!("size-{i}"))).collect();
    for folder in &folders {
        fs::create_dir(folder).unwrap();
        for i in 0..4 {
            make(&folder.join(format!("part-{i}")), mb * 250_000);
        }
    }
    println!(
        "free space fell by {} bytes",
        before as i64 - free(volume) as i64
    );
    let list: Vec<(&Path, bool)> = folders.iter().map(|f| (f.as_path(), false)).collect();
    let (found, _) = look(volume, since, &list, u64::MAX);
    assert_eq!(found.len(), 3);
    for [_, used] in found {
        assert!(used.abs_diff(mb as u64 * 1_000_000) <= mb as u64 * 100_000);
    }
}

fn clones(volume: &Path, n: usize) {
    let source = volume.join("source");
    make(&source, 100_000);
    let since = now();
    let before = free(volume);
    let folder = volume.join("clones");
    fs::create_dir(&folder).unwrap();
    for i in 0..n {
        clone(&source, &folder.join(format!("copy-{i}")));
    }
    println!(
        "free space fell by {} bytes",
        before as i64 - free(volume) as i64
    );
    let (found, _) = look(volume, since, &[(&folder, false)], u64::MAX);
    let [files, used] = found[0];
    assert_eq!(files, n as u64);
    assert!(used < 1_000_000, "{used} bytes used");
}

fn odd(volume: &Path) {
    let at = |name: &str| volume.join(name);
    for folder in ["app/inside", "move-me", "closed", "deleted"] {
        fs::create_dir_all(at(folder)).unwrap();
        for i in 0..3 {
            make(&at(folder).join(format!("file-{i}")), 10_000);
        }
    }
    let since = now();
    clone(&at("app"), &at("app-copy"));
    fs::rename(at("move-me"), at("moved")).unwrap();
    symlink(at("app"), at("link")).unwrap();
    fs::remove_dir_all(at("deleted")).unwrap();
    fs::set_permissions(at("closed"), Permissions::from_mode(0o000)).unwrap();
    println!("expected: 3 files in app-copy/inside, nothing in moved, 1 link, 2 not read,");
    println!("1 on another disk; the last line says whether the volume itself finds app-copy");
    let list = [
        (at("app-copy"), true),
        (at("moved"), true),
        (at("deleted"), false),
        (at("closed"), false),
        (at("link"), false),
        ("/System/Volumes/VM".into(), false),
    ];
    let list: Vec<(&Path, bool)> = list.iter().map(|(p, b)| (p.as_path(), *b)).collect();
    look(volume, since, &list, u64::MAX);
    look(volume, since, &[(volume, false)], u64::MAX);
    fs::set_permissions(at("closed"), Permissions::from_mode(0o700)).unwrap();
}
