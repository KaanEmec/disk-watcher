//! The closer look while something really grows: a log that stays open, small files in new folders,
//! and a path of 1,000 characters. At most 38 files and folders and 20 MB on the real disk, so it
//! runs only under the guard, which now allows only the small run on a real disk. `list` prints what the guard must be told; see the project's wiki.
//! Without `GROWING=full` it makes 8 of them and 1 MB.
#![cfg(windows)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use watcher_report::{Facts, Incident, What, message, suspect::Confidence};
use watcher_windows::{clock, files, folders, history::History, journal, volumes, writers};

const PIECE: usize = 50_000;

fn full() -> bool {
    std::env::var("GROWING").is_ok_and(|v| v == "full")
}

fn log_size() -> usize {
    if full() { 20_000_000 } else { 1_000_000 }
}

fn base() -> PathBuf {
    let name = if full() { "full" } else { "small" };
    std::env::temp_dir().join(format!("disk-watcher-test-growing-{name}"))
}

/// Folders with one small file each. The last one is deep, if there is one.
fn small_ones() -> Vec<PathBuf> {
    let few = if full() { 15 } else { 3 };
    let mut all: Vec<_> = (0..few).map(|n| base().join(format!("f{n:02}"))).collect();
    if full() {
        all.push((0..5).fold(base(), |path, _| path.join("d".repeat(190))));
    }
    all
}

#[test]
#[ignore = "prints the list for the guard"]
fn list() {
    println!("make {}", base().display());
    println!("make {}", base().join("log.txt").display());
    for folder in small_ones() {
        let above = folder.ancestors().take_while(|p| *p != base());
        let above: Vec<_> = above.collect();
        for path in above.iter().rev() {
            println!("make {}", path.display());
        }
        println!("make {}", folder.join("small.txt").display());
    }
}

/// The program that writes: started by the test below, in a process of its own.
#[test]
#[ignore = "disk test"]
fn writes() {
    assert!(std::env::var_os("DISK_GUARD").is_some());
    let mut log = File::create_new(base().join("log.txt")).unwrap();
    let mut folders = small_ones().into_iter();
    // 4 seconds in all, whatever the size.
    let pieces = log_size() / PIECE;
    let pause = Duration::from_secs(4) / pieces as u32;
    let started = Instant::now();
    for n in 0..pieces {
        log.write_all(&[b'x'; PIECE]).unwrap();
        if let Some(folder) = folders.next() {
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("small.txt"), "small").unwrap();
        }
        sleep((pause * (n as u32 + 1)).saturating_sub(started.elapsed()));
    }
    // The log stays open until the other side has seen enough.
    let _ = std::io::stdin().read(&mut [0]);
}

#[test]
#[ignore = "disk test"]
fn what_grows_is_found_measured_and_named() {
    assert!(
        std::env::var_os("DISK_GUARD").is_some(),
        "run it under disk-guard"
    );
    let root = volumes::system_root().unwrap();
    let (since, position) = (clock::time(), journal::position(&root).unwrap());
    fs::create_dir(base()).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "writes"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    sleep(Duration::from_millis(500));

    // In the order of the app.
    let started = Instant::now();
    let until = started + Duration::from_secs(20);
    let mut history = History::read(&root, Some(position.next), since, until);
    let (writers, open) = writers::watch(&mut history, Duration::from_secs(5));
    let changes = history.finish();
    let limits = folders::Limits {
        until,
        entries: 5_000_000,
    };
    let measured = folders::measure(&changes.folders, &open, since, limits);
    println!(
        "looked for {:?}; missing: {:?}",
        started.elapsed(),
        measured.missing
    );

    let base = files::real(&base()).unwrap();
    // What a plain listing of the folder says while the log is open.
    let listed = fs::read_dir(&base).unwrap().flatten();
    let listed = listed.filter(|e| e.file_name() == "log.txt");
    let listed: u64 = listed.map(|e| e.metadata().unwrap().file_size()).sum();
    let of = |path: &Path| measured.folders.iter().find(|f| f.path == path);
    let log = of(&base).map_or(0, |f| f.new_used);
    println!(
        "log: {} written, {log} measured, {listed} in the listing",
        log_size()
    );

    let facts = Facts {
        what: What::Space,
        amount: log_size() as u64,
        since,
        detected: clock::time(),
        volume: root,
        ..Facts::default()
    };
    let home = files::real(Path::new(&std::env::var_os("USERPROFILE").unwrap())).unwrap();
    let incident = Incident::new(facts, &measured, &writers, home);
    let text = message(&incident);
    println!("{text}");
    for one in &incident.suspects {
        println!(
            "{:?} from {:?}: {} bytes, open {:?}",
            one.confidence, one.starter, one.bytes, one.open
        );
    }

    // Let the writer end before anything can fail.
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());

    let mut lost = 0;
    for folder in small_ones() {
        let path = files::real(&folder).unwrap();
        let files = of(&path).map(|f| f.new_files);
        if files != Some(1) {
            lost += 1;
            println!("{files:?} files in a path of {}", path.as_os_str().len());
        }
    }
    println!(
        "{} of {} folders right",
        small_ones().len() - lost,
        small_ones().len()
    );
    assert_eq!(lost, 0);
    // Windows takes some room in advance for an open file: 0.3 MB for the small one.
    assert!(log.abs_diff(log_size() as u64) < log_size() as u64 / 10 || !full());
    let first = &incident.suspects[0];
    assert!(text.contains("Likely: growing-"));
    assert_eq!(first.confidence, Confidence::High);
}
