//! J1.2: the three cheap whole-disk signals: free space, file count, change counter.
//!
//!     signals once [core|fsevents]   read once and exit (no argument: no framework)
//!     signals cost                   time of one reading, many times in one process
//!     signals bench N PROGRAM ARGS   start PROGRAM N times; CPU and memory of each, and of the parent
//!     signals volumes                size, free space and files of every local volume
//!     signals count PATH MOST        count the entries under PATH, reading only
//!     signals case NAME N            one change on the test volume (only under disk-guard)

use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

const DATA: &str = "/System/Volumes/Data";
const CORE: &CStr = c"/System/Library/Frameworks/CoreServices.framework/CoreServices";
const FSEVENTS: &CStr =
    c"/System/Library/Frameworks/CoreServices.framework/Frameworks/FSEvents.framework/FSEvents";

type EventId = unsafe extern "C" fn() -> u64;

/// Loaded only when asked for, so that a check without it pays nothing.
fn event_id_from(library: &CStr) -> EventId {
    // SAFETY: a system library, and a function with no arguments that returns a u64.
    unsafe {
        let handle = libc::dlopen(library.as_ptr(), libc::RTLD_LAZY);
        assert!(!handle.is_null(), "library not loaded");
        let symbol = libc::dlsym(handle, c"FSEventsGetCurrentEventId".as_ptr());
        assert!(!symbol.is_null(), "function not found");
        std::mem::transmute::<*mut libc::c_void, EventId>(symbol)
    }
}

fn statfs(path: &Path) -> libc::statfs {
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: a plain C struct, and both pointers are valid.
    unsafe {
        let mut out: libc::statfs = std::mem::zeroed();
        assert_eq!(libc::statfs(path.as_ptr(), &mut out), 0, "statfs");
        out
    }
}

/// Free bytes and files on the volume of `path`.
fn disk(path: &Path) -> (u64, u64) {
    let s = statfs(path);
    (s.f_bavail * u64::from(s.f_bsize), s.f_files - s.f_ffree)
}

fn cpu_us(who: libc::c_int) -> u64 {
    // SAFETY: a plain C struct that the call fills.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(who, &mut usage);
        usage
    };
    let us = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
    us(usage.ru_utime) + us(usage.ru_stime)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    let number = |i: usize| arg(i).parse::<u64>().expect("a number");
    match arg(0) {
        "once" => {
            let (free, files) = disk(Path::new(DATA));
            let id = match arg(1) {
                "core" => Some(event_id_from(CORE)),
                "fsevents" => Some(event_id_from(FSEVENTS)),
                _ => None,
            };
            // SAFETY: see `event_id_from`.
            let id = id.map_or(0, |f| unsafe { f() });
            println!("free {free} files {files} event {id}");
        }
        "cost" => cost(),
        "bench" => bench(number(1).min(100), &args[2..]),
        "volumes" => volumes(),
        "count" => count(Path::new(arg(1)), number(2).min(200_000)),
        "case" => case(arg(1), number(2)),
        _ => {
            println!("once | cost | bench N PROGRAM ARGS | volumes | count PATH MOST | case NAME N")
        }
    }
}

fn cost() {
    let each = |what: &str, mut read: Box<dyn FnMut()>| {
        let first = Instant::now();
        read();
        let first = first.elapsed();
        let (cpu, wall) = (cpu_us(libc::RUSAGE_SELF), Instant::now());
        for _ in 0..1000 {
            read();
        }
        println!(
            "{what}: first {} us, then {:.2} us of time and {:.2} us of CPU each (1000 readings)",
            first.as_micros(),
            wall.elapsed().as_secs_f64() * 1e3,
            (cpu_us(libc::RUSAGE_SELF) - cpu) as f64 / 1000.0
        );
    };
    each(
        "statfs",
        Box::new(|| {
            let _ = disk(Path::new(DATA));
        }),
    );
    let load = Instant::now();
    let cpu = cpu_us(libc::RUSAGE_SELF);
    let f = event_id_from(CORE);
    println!(
        "loading CoreServices: {} us, {} us of CPU",
        load.elapsed().as_micros(),
        cpu_us(libc::RUSAGE_SELF) - cpu
    );
    // SAFETY: see `event_id_from`.
    each(
        "event id",
        Box::new(move || {
            let _ = unsafe { f() };
        }),
    );
}

/// What a scheduler and the program pay for `n` starts.
fn bench(n: u64, command: &[String]) {
    let args: Vec<CString> = command
        .iter()
        .map(|a| CString::new(a.as_str()).unwrap())
        .collect();
    let mut argv: Vec<*mut libc::c_char> = args.iter().map(|a| a.as_ptr().cast_mut()).collect();
    argv.push(std::ptr::null_mut());
    let env = [std::ptr::null_mut()];
    let (mut cpu, mut memory) = (Vec::new(), Vec::new());
    // The program's own line is not wanted `n` times.
    // SAFETY: plain C structs and pointers that live until the end of the function.
    unsafe {
        let mut actions: libc::posix_spawn_file_actions_t = std::mem::zeroed();
        libc::posix_spawn_file_actions_init(&mut actions);
        libc::posix_spawn_file_actions_addopen(
            &mut actions,
            1,
            c"/dev/null".as_ptr(),
            libc::O_WRONLY,
            0,
        );
        let parent = cpu_us(libc::RUSAGE_SELF);
        for _ in 0..n {
            let mut pid = 0;
            let started = libc::posix_spawn(
                &mut pid,
                argv[0],
                &actions,
                std::ptr::null(),
                argv.as_ptr(),
                env.as_ptr(),
            );
            assert_eq!(started, 0, "spawn");
            let mut status = 0;
            let mut usage: libc::rusage = std::mem::zeroed();
            assert_eq!(libc::wait4(pid, &mut status, 0, &mut usage), pid);
            assert_eq!(status, 0, "the program failed");
            let us = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
            cpu.push(us(usage.ru_utime) + us(usage.ru_stime));
            memory.push(usage.ru_maxrss as u64);
        }
        let parent = cpu_us(libc::RUSAGE_SELF) - parent;
        println!("{n} starts; parent CPU per start: {} us", parent / n);
    }
    println!("CPU us, each run: {cpu:?}");
    cpu.sort_unstable();
    memory.sort_unstable();
    let mid = cpu.len() / 2;
    println!(
        "CPU us: min {} median {} max {}",
        cpu[0],
        cpu[mid],
        cpu[cpu.len() - 1]
    );
    println!(
        "max resident bytes: min {} median {} max {}",
        memory[0],
        memory[mid],
        memory[memory.len() - 1]
    );
}

fn volumes() {
    // SAFETY: the buffer holds 64 entries and its size is given.
    let list = unsafe {
        let mut list: Vec<libc::statfs> = vec![std::mem::zeroed(); 64];
        let size = std::mem::size_of_val(list.as_slice()) as libc::c_int;
        let n = libc::getfsstat(list.as_mut_ptr(), size, libc::MNT_NOWAIT);
        list.truncate(usize::try_from(n).unwrap_or(0));
        list
    };
    for s in list {
        // SAFETY: the system ends both names with a zero byte.
        let (from, on) = unsafe {
            (
                CStr::from_ptr(s.f_mntfromname.as_ptr()).to_string_lossy(),
                CStr::from_ptr(s.f_mntonname.as_ptr()).to_string_lossy(),
            )
        };
        let flags = s.f_flags;
        let has = |f: libc::c_int| flags & f as u32 != 0;
        if !has(libc::MNT_LOCAL) || !from.starts_with("/dev/") {
            continue;
        }
        let block = u64::from(s.f_bsize);
        println!(
            "{from} on {on}: total {} free {} files {}{}{}",
            s.f_blocks * block,
            s.f_bavail * block,
            s.f_files - s.f_ffree,
            if has(libc::MNT_RDONLY) {
                " read-only"
            } else {
                ""
            },
            if has(libc::MNT_DONTBROWSE) {
                " hidden"
            } else {
                ""
            },
        );
    }
}

/// Counts names only; links are not followed and no file is opened.
fn count(start: &Path, most: u64) {
    let began = Instant::now();
    let (mut files, mut folders, mut unreadable) = (0u64, 0u64, 0u64);
    let mut todo = vec![start.to_owned()];
    'walk: while let Some(folder) = todo.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            unreadable += 1;
            continue;
        };
        for entry in entries.flatten() {
            if files + folders >= most {
                break 'walk;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders += 1;
                todo.push(entry.path());
            } else {
                files += 1;
            }
        }
    }
    println!(
        "entries {} (files {files}, folders {folders}, unreadable folders {unreadable}{}) in {} ms",
        files + folders,
        if files + folders >= most {
            ", stopped at the cap"
        } else {
            ""
        },
        began.elapsed().as_millis()
    );
}

fn write_file(path: &Path, bytes: usize) {
    write_data(path, bytes).sync_all().expect("sync");
}

fn write_data(path: &Path, bytes: usize) -> File {
    let mut block = vec![0u8; 1 << 20];
    let mut x = 0x9E37_79B9_u32;
    for byte in &mut block {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *byte = x as u8;
    }
    let mut file = File::create(path).expect("create");
    let mut left = bytes;
    while left > 0 {
        let n = left.min(block.len());
        file.write_all(&block[..n]).expect("write");
        left -= n;
    }
    file
}

fn clone(from: &Path, to: &Path) {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).unwrap();
    // SAFETY: both strings are valid.
    let done = unsafe { libc::clonefile(c(from).as_ptr(), c(to).as_ptr(), 0) };
    assert_eq!(done, 0, "clonefile: {}", std::io::Error::last_os_error());
}

/// One reading of everything, as a difference from the start.
struct Start {
    free: u64,
    files: u64,
    data_free: u64,
    data_files: u64,
    id: u64,
    event: EventId,
}

impl Start {
    fn take(volume: &Path, event: EventId) -> Start {
        let (free, files) = disk(volume);
        let (data_free, data_files) = disk(Path::new(DATA));
        // SAFETY: see `event_id_from`.
        let id = unsafe { event() };
        Start {
            free,
            files,
            data_free,
            data_files,
            id,
            event,
        }
    }

    fn show(&self, volume: &Path, label: &str) {
        let now = Start::take(volume, self.event);
        let d = |a: u64, b: u64| a as i64 - b as i64;
        println!(
            "{label}: files {:+} free {:+} event {:+} | data volume files {:+} free {:+}",
            d(now.files, self.files),
            d(now.free, self.free),
            d(now.id, self.id),
            d(now.data_files, self.data_files),
            d(now.data_free, self.data_free),
        );
    }
}

fn case(name: &str, n: u64) {
    let volume = PathBuf::from(std::env::var_os("DISK_GUARD").expect("runs only under disk-guard"));
    let n = n.min(10_000);
    let work = volume.join("case");
    fs::create_dir(&work).unwrap();
    // What is copied or deleted is made before the start.
    match name {
        "clones" => write_file(&work.join("source"), 1 << 20),
        "folders" => {
            fs::create_dir(work.join("source")).unwrap();
            for i in 0..500 {
                write_file(&work.join(format!("source/{i}")), 4096);
            }
        }
        _ => {}
    }
    // SAFETY: no arguments.
    unsafe { libc::sync() };
    sleep(Duration::from_secs(2));
    let event = event_id_from(CORE);

    let idle = Start::take(&volume, event);
    sleep(Duration::from_secs(2));
    idle.show(&volume, "idle for 2 s before");

    let start = Start::take(&volume, event);
    let began = Instant::now();
    match name {
        "big" => write_file(&work.join("big"), n.min(150) as usize * 1_000_000),
        "nosync" => drop(write_data(
            &work.join("big"),
            n.min(150) as usize * 1_000_000,
        )),
        "empty" => (0..n).for_each(|i| drop(File::create(work.join(format!("{i}"))).unwrap())),
        "clones" => {
            (0..n.min(9_000)).for_each(|i| clone(&work.join("source"), &work.join(format!("{i}"))))
        }
        "folders" => {
            (0..n.min(15)).for_each(|i| clone(&work.join("source"), &work.join(format!("copy{i}"))))
        }
        "churn" => {
            (0..n).for_each(|i| drop(File::create(work.join(format!("{i}"))).unwrap()));
            start.show(&volume, "  all made, before deleting");
            (0..n).for_each(|i| fs::remove_file(work.join(format!("{i}"))).unwrap());
        }
        _ => panic!("big | nosync | empty | clones | folders | churn"),
    }
    let took = began.elapsed();
    println!("case {name} {n}: done in {} ms", took.as_millis());
    let done = Instant::now();
    for at in [0, 100, 500, 1_000, 2_000, 5_000, 10_000] {
        sleep(Duration::from_millis(at).saturating_sub(done.elapsed()));
        start.show(&volume, &format!("  {at:>5} ms after"));
    }
}
