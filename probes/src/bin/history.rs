//! J1.1: what FSEvents remembers. Reads only.
//!   history now                      the position and the time, for the next call
//!   history ages PATH                how far back the history of that disk goes
//! PATHS are the disk and the user's own folders, joined with a colon.
//!   history since PATHS ID TIME [N]  the N folders that changed most since then
//! Only under disk-guard, on its test volume or on the files that it was given:
//!   history try kinds [FOLDER]       every kind of change, each in its own folder
//!                                    (`history list FOLDER` prints what it makes)
//!   history try many FILES FOLDERS   creates and renames so many empty files
//!   history try open SECONDS [FILE]  is a file seen while it is open and growing?
//!   history try real FILE...         one empty file in each place: is its folder seen?

use std::ffi::CString;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use watcher_macos::events;

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventsGetLastEventIdForDeviceBeforeTime(device: i32, time: f64) -> u64;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    match args[..] {
        ["now"] => println!("{} {now}", events::position()),
        ["ages", path] => {
            let device = std::fs::metadata(path).unwrap().dev() as i32;
            let mut last = u64::MAX;
            for minutes in (0..=60 * 24 * 14).step_by(5) {
                let time = (now - minutes * 60) as f64;
                let id = unsafe { FSEventsGetLastEventIdForDeviceBeforeTime(device, time) };
                if id != last {
                    println!("{:7.2} hours ago: {id}", minutes as f64 / 60.0);
                }
                last = id;
                if id == 0 {
                    break;
                }
            }
        }
        ["since", paths, id, time, ref rest @ ..] => {
            let roots: Vec<&Path> = paths.split(':').map(Path::new).collect();
            let start = Instant::now();
            let (id, time) = (id.parse().unwrap(), time.parse().unwrap());
            let found = events::changed_since(roots[0], &roots[1..], Some(id), time);
            let took = start.elapsed().as_millis();
            let mut used: libc::rusage = unsafe { std::mem::zeroed() };
            unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut used) };
            let ms = |t: libc::timeval| t.tv_sec * 1000 + i64::from(t.tv_usec) / 1000;
            println!(
                "{} events, {} folders, {took} ms, CPU {} ms, {:.1} MB, missing: {:?}",
                found.folders.iter().map(|f| f.events).sum::<u64>(),
                found.folders.len(),
                ms(used.ru_utime) + ms(used.ru_stime),
                used.ru_maxrss as f64 / 1e6,
                found.missing
            );
            let n = rest.first().map_or(0, |n| n.parse().unwrap());
            for f in found.folders.iter().take(n) {
                let below = if f.below { " and all below" } else { "" };
                println!("{:7} {}{below}", f.events, f.path.display());
            }
        }
        ["list", base] => KINDS.iter().for_each(|k| println!("{base}/{k}")),
        ["try", ..] if std::env::var_os("DISK_GUARD").is_none() => {
            eprintln!("runs only under disk-guard");
        }
        ["try", "kinds"] => kinds(&volume().join("kinds")),
        ["try", "kinds", base] => kinds(Path::new(base)),
        ["try", "many", files, folders] => many(
            files.parse::<u64>().unwrap().min(5_000),
            folders.parse::<u64>().unwrap().min(100),
        ),
        ["try", "open", seconds, ref file @ ..] => {
            let file = file
                .first()
                .map_or(volume().join("open/file"), PathBuf::from);
            open(&file, seconds.parse::<u64>().unwrap().min(180));
        }
        ["try", "real", ref files @ ..] => real(files),
        _ => eprintln!("now | ages PATH | since PATHS ID TIME [N] | try ..."),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn volume() -> PathBuf {
    let path = std::env::var_os("DISK_GUARD").expect("runs only under disk-guard");
    fs::canonicalize(path).unwrap()
}

/// Runs `change` while nobody listens, then reads the history.
fn after(disk: &Path, own: &[&Path], change: impl FnOnce()) -> events::Changes {
    sleep(Duration::from_secs(1));
    let (since, time) = (events::position(), now());
    change();
    sleep(Duration::from_secs(1));
    let start = Instant::now();
    let found = events::changed_since(disk, own, Some(since), time);
    println!(
        "read in {} ms, missing: {:?}",
        start.elapsed().as_millis(),
        found.missing
    );
    found
}

fn seen(found: &events::Changes, folder: &Path) -> String {
    let Some(f) = found.folders.iter().find(|f| f.path == folder) else {
        return "NOT SEEN".into();
    };
    format!(
        "{} events{}",
        f.events,
        if f.below { ", all below" } else { "" }
    )
}

fn clone(from: &Path, to: &Path) {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).unwrap();
    let failed = unsafe { libc::clonefile(c(from).as_ptr(), c(to).as_ptr(), 0) } != 0;
    assert!(!failed, "{}", std::io::Error::last_os_error());
}

/// Every folder and file that `kinds` makes, folders with a slash at the end.
const KINDS: [&str; 41] = [
    "",
    "create/",
    "create/new",
    "delete/",
    "delete/old",
    "rename/",
    "rename/old",
    "rename/new",
    "leave/",
    "leave/old",
    "arrive/",
    "arrive/new",
    "link/",
    "link/old",
    "link/new",
    "rights/",
    "rights/old",
    "date/",
    "date/old",
    "clone/",
    "clone/old",
    "clone/new",
    "clone-folder/",
    "clone-folder/old/",
    "clone-folder/old/in",
    "clone-folder/new/",
    "clone-folder/new/in",
    "folder/",
    "folder/new/",
    "remove-folder/",
    "remove-folder/old/",
    "remove-folder/old/in",
    "move-folder/",
    "move-folder/old/",
    "move-folder/old/in",
    "move-folder/new/",
    "move-folder/new/in",
    ".hidden/",
    ".hidden/new",
    "short-life/",
    "short-life/new",
];

/// All files are empty.
fn kinds(base: &Path) {
    let at = |path: &str| base.join(path);
    fs::create_dir_all(base).unwrap();
    for path in KINDS.iter().filter(|p| !p.contains("new")) {
        if path.ends_with('/') {
            fs::create_dir(at(path)).unwrap();
        } else if !path.is_empty() {
            File::create_new(at(path)).unwrap();
        }
    }
    let change = || {
        File::create_new(at("create/new")).unwrap();
        fs::remove_file(at("delete/old")).unwrap();
        fs::rename(at("rename/old"), at("rename/new")).unwrap();
        fs::rename(at("leave/old"), at("arrive/new")).unwrap();
        fs::hard_link(at("link/old"), at("link/new")).unwrap();
        let rights = std::os::unix::fs::PermissionsExt::from_mode(0o600);
        fs::set_permissions(at("rights/old"), rights).unwrap();
        let old = File::options().write(true).open(at("date/old")).unwrap();
        old.set_modified(UNIX_EPOCH).unwrap();
        clone(&at("clone/old"), &at("clone/new"));
        clone(&at("clone-folder/old"), &at("clone-folder/new"));
        fs::create_dir(at("folder/new")).unwrap();
        fs::remove_dir_all(at("remove-folder/old")).unwrap();
        fs::rename(at("move-folder/old"), at("move-folder/new")).unwrap();
        File::create_new(at(".hidden/new")).unwrap();
        File::create_new(at("short-life/new")).unwrap();
        fs::remove_file(at("short-life/new")).unwrap();
    };
    let (disk, own) = place(base);
    let found = after(
        &disk,
        &own.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
        change,
    );
    for path in KINDS.iter().filter(|p| p.ends_with('/')) {
        println!("{path:20} {}", seen(&found, &at(path)));
    }
}

/// The disk and the user's own folder for a path on the test volume or on the real disk.
fn place(path: &Path) -> (PathBuf, Vec<PathBuf>) {
    if path.starts_with(volume()) {
        (volume(), Vec::new())
    } else {
        ("/System/Volumes/Data".into(), vec![path.to_path_buf()])
    }
}

fn many(files: u64, folders: u64) {
    let home = volume();
    let folder = |i: u64| home.join(format!("f{}", i % folders));
    (0..folders).for_each(|i| fs::create_dir(folder(i)).unwrap());
    for what in ["create", "rename"] {
        let found = after(&home, &[], || {
            for i in 0..files {
                let (old, new) = (
                    folder(i).join(format!("{i}")),
                    folder(i).join(format!("n{i}")),
                );
                match what {
                    "create" => drop(File::create(old).unwrap()),
                    _ => fs::rename(old, new).unwrap(),
                }
            }
        });
        let known: Vec<_> = (0..folders)
            .filter_map(|i| found.folders.iter().find(|f| f.path == folder(i)))
            .collect();
        println!(
            "{what} {files} files in {folders} folders: {} folders seen, {} events, {} marked 'all below'",
            known.len(),
            known.iter().map(|f| f.events).sum::<u64>(),
            found.folders.iter().filter(|f| f.below).count()
        );
    }
}

/// Grows by 50 KB a second, so by 9 MB at most. Then the other changes of content.
fn open(path: &Path, seconds: u64) {
    let folder = path.parent().unwrap().to_path_buf();
    fs::create_dir_all(&folder).unwrap();
    let mut file = File::create(path).unwrap();
    file.write_all(b"x").unwrap();
    let (disk, own) = place(&folder);
    let own: Vec<&Path> = own.iter().map(PathBuf::as_path).collect();
    sleep(Duration::from_secs(2));
    let (since, time) = (events::position(), now());
    let look = |when: &str| {
        let found = events::changed_since(&disk, &own, Some(since), time);
        println!("{when}: {}", seen(&found, &folder));
    };
    for second in 1..=seconds {
        file.write_all(&[second as u8; 50_000]).unwrap();
        sleep(Duration::from_secs(1));
        if second % 20 == 0 || second == 5 {
            look(&format!("open for {second} s"));
        }
    }
    file.sync_all().unwrap();
    sleep(Duration::from_secs(1));
    look("synced, still open");
    drop(file);
    sleep(Duration::from_secs(2));
    look("closed");

    let options = || File::options().write(true).open(path).unwrap();
    let found = after(&disk, &own, || options().write_all(&[0; 50_000]).unwrap());
    println!("overwritten with the same size: {}", seen(&found, &folder));
    let found = after(&disk, &own, || options().set_len(1000).unwrap());
    println!("shortened: {}", seen(&found, &folder));
}

fn real(files: &[&str]) {
    let folders: Vec<&Path> = files
        .iter()
        .map(|f| Path::new(f).parent().unwrap())
        .collect();
    let disk = Path::new("/System/Volumes/Data");
    let make = || {
        files
            .iter()
            .take(50)
            .for_each(|f| drop(File::create_new(f).unwrap()))
    };
    let found = after(disk, &folders, make);
    for (file, folder) in files.iter().zip(&folders) {
        println!(
            "{file}: {}",
            seen(&found, &fs::canonicalize(folder).unwrap())
        );
    }
}
