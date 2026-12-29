//! J1.8: what still works on a full APFS volume. Only under disk-guard, only on its test volume.
//!
//!     full smoke   fill 1 MB only and try everything (the small first run)
//!     full data    fill the volume with data, then try everything
//!     full empty   make empty files, fill, fill the rest with empty files, try everything
//!     full hold    fill the volume and wait 60 s, to be interrupted

use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const KB: usize = 1024;
/// Empty files in one run, under the guard's 50,000 with room for the other files.
const MOST_EMPTY: u32 = 49_800;

fn c_path(path: &Path) -> CString {
    CString::new(path.as_os_str().as_bytes()).unwrap()
}

/// Free bytes (for a normal program) and files of the volume.
fn disk(path: &Path) -> (u64, u64) {
    // SAFETY: a plain C struct, and both pointers are valid.
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        assert_eq!(libc::statfs(c_path(path).as_ptr(), &mut s), 0);
        (s.f_bavail * u64::from(s.f_bsize), s.f_files - s.f_ffree)
    }
}

/// Bytes that do not compress to nothing.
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

fn make(path: &Path, bytes: usize) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(&noise(bytes))?;
    file.sync_all()
}

fn overwrite(path: &Path, bytes: usize) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    let mut data = noise(bytes);
    data[0] ^= 0xff;
    file.write_all_at(&data, 0)?;
    file.sync_all()
}

/// Appends chunks, smaller and smaller, until nothing more fits or `most` bytes are written.
fn fill(path: &Path, most: usize) {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    let mut written = 0;
    for chunk in [1024 * KB, 64 * KB, 4 * KB] {
        let data = noise(chunk);
        let mut end = String::from("its limit");
        let before = written;
        for _ in 0..2000 {
            if written + chunk > most {
                break;
            }
            if let Err(e) = file.write_all(&data) {
                end = format!("write: {e}");
                break;
            }
            written += chunk;
            if let Err(e) = file.sync_data() {
                end = format!("sync: {e}");
                break;
            }
        }
        let (free, _) = disk(path);
        println!(
            "  chunks of {chunk}: {} bytes, ended by {end}; statfs free {free}",
            written - before
        );
    }
    let (free, files) = disk(path);
    println!("filled {written} bytes; statfs free {free}, files {files}");
}

/// One large file is refused while there is still room for small ones: fill that too.
fn fill_with_files(folder: &Path) {
    fs::create_dir(folder).unwrap();
    let mut n = 0;
    for bytes in [64 * KB, 4 * KB] {
        let mut made = 0;
        let mut end = String::from("its limit");
        for _ in 0..3000 {
            if let Err(e) = make(&folder.join(format!("{n}")), bytes) {
                end = e.to_string();
                // What was begun is kept: it takes a name, and perhaps blocks.
                n += 1;
                break;
            }
            n += 1;
            made += 1;
        }
        let (free, _) = disk(folder);
        println!("  files of {bytes}: {made} made, ended by {end}; statfs free {free}");
    }
}

/// Runs one operation up to 20 times and says how often it worked and how it failed.
fn tried(label: &str, mut op: impl FnMut(u32) -> io::Result<()>) {
    let (mut ok, mut error) = (0, String::new());
    for i in 0..20 {
        match op(i) {
            Ok(()) => ok += 1,
            Err(e) if error.is_empty() => error = format!(" | first failure at try {i}: {e}"),
            Err(_) => {}
        }
    }
    println!("{label}: {ok}/20{error}");
}

fn xattr(path: &Path, value: &[u8]) -> io::Result<()> {
    // SAFETY: valid strings and a buffer of the given length.
    let done = unsafe {
        libc::setxattr(
            c_path(path).as_ptr(),
            c"disk-watcher.told".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// What is there before the volume fills up: the tool's own files.
fn prepare(own: &Path) {
    fs::create_dir(own).unwrap();
    make(&own.join("tiny"), 100).unwrap();
    make(&own.join("block"), 4 * KB).unwrap();
    make(&own.join("slot"), 64 * KB).unwrap();
    make(&own.join("reserve-shrink"), 1024 * KB).unwrap();
    make(&own.join("reserve-delete"), 1024 * KB).unwrap();
    for i in 0..20 {
        make(&own.join(format!("old{i}")), 4 * KB).unwrap();
    }
}

fn state(own: &Path, label: &str) {
    let (free, files) = disk(own);
    println!("{label}: statfs free {free}, files {files}");
}

fn try_all(own: &Path) {
    let p = |name: String| own.join(name);
    state(own, "before the operations");
    tried("overwrite 100 B in place", |_| {
        overwrite(&own.join("tiny"), 100)
    });
    tried("overwrite 4 KB in place", |_| {
        overwrite(&own.join("block"), 4 * KB)
    });
    tried("overwrite 64 KB preallocated file in place", |_| {
        overwrite(&own.join("slot"), 64 * KB)
    });
    tried("set the modification time", |_| {
        OpenOptions::new()
            .write(true)
            .open(own.join("tiny"))?
            .set_modified(SystemTime::now())
    });
    tried("set a 100 B extended attribute", |i| {
        xattr(&own.join("tiny"), &noise(100 + i as usize))
    });
    tried("append 4 KB", |_| {
        let mut file = OpenOptions::new().append(true).open(own.join("block"))?;
        file.write_all(&noise(4 * KB))?;
        file.sync_all()
    });
    tried("replace by rename (new 4 KB file over old)", |_| {
        let new = own.join("block.new");
        let done = make(&new, 4 * KB).and_then(|()| fs::rename(&new, own.join("block")));
        if done.is_err() {
            let _ = fs::remove_file(&new);
        }
        done
    });
    tried("create an empty file", |i| {
        File::create(p(format!("new-empty{i}"))).map(drop)
    });
    tried("create a 100 B file", |i| {
        make(&p(format!("new-small{i}")), 100)
    });
    tried("create a 4 KB file", |i| {
        make(&p(format!("new-block{i}")), 4 * KB)
    });
    tried("create a symbolic link", |i| {
        std::os::unix::fs::symlink("told", p(format!("link{i}")))
    });
    tried("create a folder", |i| fs::create_dir(p(format!("dir{i}"))));
    tried("rename a file", |i| {
        fs::rename(p(format!("old{i}")), p(format!("moved{i}")))
    });
    tried("overwrite the 64 KB file, 10 more times", |_| {
        (0..10).try_for_each(|_| overwrite(&own.join("slot"), 64 * KB))
    });
    tried("overwrite a 1 MB file in place", |_| {
        overwrite(&own.join("reserve-shrink"), 1024 * KB)
    });
    tried("delete a 4 KB file", |i| {
        let moved = p(format!("moved{i}"));
        fs::remove_file(if moved.exists() {
            moved
        } else {
            p(format!("old{i}"))
        })
    });
    state(own, "after the operations");
}

/// Does giving back a reserve of the tool's own make room for a report?
fn reserve(own: &Path, label: &str, give_back: impl FnOnce() -> io::Result<()>) {
    state(own, &format!("{label}: before"));
    let done = give_back();
    println!("{label}: {done:?}");
    let began = Instant::now();
    for wait in [0, 1000] {
        std::thread::sleep(Duration::from_millis(wait));
        state(
            own,
            &format!("{label}: {} ms after", began.elapsed().as_millis()),
        );
        let report = own.join(format!("report-{}-{wait}", label.len()));
        let written = make(&report, 16 * KB);
        println!(
            "{label}: a 16 KB report: {}",
            written.map_or_else(|e| e.to_string(), |()| "written".into())
        );
    }
}

fn reserves(own: &Path) {
    reserve(own, "shrink the 1 MB reserve", || {
        OpenOptions::new()
            .write(true)
            .open(own.join("reserve-shrink"))?
            .set_len(0)
    });
    reserve(own, "delete the other 1 MB reserve", || {
        fs::remove_file(own.join("reserve-delete"))
    });
}

/// Makes empty files until nothing more fits, and gives how many there are now.
fn empties(folder: &Path, from: u32, to: u32) -> u32 {
    for i in from..to {
        if i % 1000 == 0 || i == from {
            let _ = fs::create_dir(folder.join(format!("e{}", i / 1000)));
        }
        if let Err(e) = File::create(folder.join(format!("e{}/{i}", i / 1000))) {
            println!("empty file {i} failed: {e}");
            return i;
        }
    }
    to
}

fn main() {
    let volume = PathBuf::from(std::env::var_os("DISK_GUARD").expect("runs only under disk-guard"));
    let case = std::env::args().nth(1).unwrap_or_default();
    let own = volume.join("own");
    prepare(&own);
    state(&own, "start");
    match case.as_str() {
        "smoke" => {
            fill(&volume.join("fill"), 1024 * KB);
            try_all(&own);
            reserves(&own);
        }
        "data" => {
            fill(&volume.join("fill"), usize::MAX);
            fill_with_files(&volume.join("more"));
            try_all(&own);
            reserves(&own);
        }
        "empty" => {
            let (free, _) = disk(&own);
            let n = empties(&volume, 0, 10_000);
            let (after, _) = disk(&own);
            println!("{n} empty files took {} bytes", free.saturating_sub(after));
            // Leave a little, so that empty files are what fills the volume.
            fill(
                &volume.join("fill"),
                after.saturating_sub(6 * 1024 * 1024) as usize,
            );
            let n = empties(&volume, n, MOST_EMPTY);
            println!("{n} empty files in all");
            state(&own, "after the empty files");
            try_all(&own);
            reserves(&own);
        }
        "hold" => {
            fill(&volume.join("fill"), usize::MAX);
            std::thread::sleep(Duration::from_secs(60));
        }
        _ => println!("smoke | data | empty | hold"),
    }
}
