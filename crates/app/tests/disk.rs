//! The whole program on a disk. Plain `cargo test` leaves these out. Each one runs alone under the
//! guard, in the foreground, from `code/`:
//!
//!     cargo build -p disk-guard && cargo test -p disk-watcher --no-run   # prints the path of this
//!     target/debug/disk-guard run --job J2.7 --files 100 --seconds 60 --browse -- \
//!         "$PWD/target/debug/deps/disk-<number>" --ignored --exact <name> --nocapture
//!
//! Each starts at most 10 programs, `killed_and_damaged_histories` 60 short ones in turn. The first group writes under 10 MB. In the second,
//! `disk-guard-try` makes the growth: up to 9,900 files or one filling of the volume. Nothing
//! reaches launchd or the screen.
#![cfg(target_os = "macos")]

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn volume() -> PathBuf {
    std::env::var_os("DISK_GUARD")
        .expect("run it under disk-guard")
        .into()
}

fn state() -> PathBuf {
    volume().join("home/Library/Application Support/disk-watcher")
}

fn logs() -> PathBuf {
    volume().join("home/Library/Logs/disk-watcher")
}

fn command(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_disk-watcher"));
    command
        .args(args)
        .env("DISK_WATCHER_HOME", volume().join("home"))
        .env("DISK_WATCHER_VOLUME", volume())
        .env("DISK_WATCHER_TELL", "file");
    command
}

/// Runs it to its end: whether all was well, and what it said.
fn run(args: &[&str]) -> (bool, String) {
    let out = command(args).output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text).into_owned();
    println!("$ disk-watcher {}\n{text}", args.join(" "));
    (out.status.success(), text)
}

fn wait_for_look() {
    for _ in 0..100 {
        if fs::read_to_string(state().join("look.txt")).is_ok_and(|t| t.starts_with("finished")) {
            return;
        }
        sleep(Duration::from_millis(100));
    }
    panic!("the closer look did not end");
}

fn everything_below(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        found.push(entry.path());
        if entry.path().is_dir() {
            everything_below(&entry.path(), found);
        }
    }
}

#[test]
#[ignore = "disk test"]
fn commands_change_only_what_they_say() {
    assert!(run(&["caps", "files-day", "5000"]).0);
    let (ok, text) = run(&["caps", "urgent-low-space", "1", "GB"]);
    assert!(!ok && text.contains("only be made stricter"));
    assert!(run(&["caps"]).1.contains("5000   (default: 1000000)"));
    assert!(
        run(&["pause", "2h"])
            .1
            .contains("Urgent messages still come")
    );
    assert!(run(&["status"]).1.contains("Paused until"));
    assert!(run(&["resume"]).0);
    assert!(!run(&["report"]).0);
    assert!(run(&["caps", "default"]).0);
    let settings = fs::read_to_string(state().join("settings.txt")).unwrap();
    assert!(settings.contains("# files-day = default"));
}

#[test]
#[ignore = "disk test"]
fn install_and_uninstall_twice_leave_nothing() {
    let (_, list) = run(&["install", "--dry-run"]);
    assert!(run(&["install"]).0);
    assert!(run(&["tick"]).0);
    assert!(run(&["install"]).0);
    let mut found = Vec::new();
    everything_below(&volume().join("home/Library"), &mut found);
    for path in &found {
        let path = path.to_str().unwrap();
        assert!(list.contains(path), "not in the list: {path}");
    }
    assert!(found.len() > 10);
    assert!(run(&["uninstall"]).0);
    assert!(run(&["uninstall"]).0);
    assert!(!state().exists() && !logs().exists());
}

#[test]
#[ignore = "disk test"]
fn a_second_check_ends_at_once_and_changes_nothing() {
    run(&["tick"]);
    let both = || ["a", "b"].map(|n| fs::read(state().join(format!("history-{n}.txt"))).unwrap());
    let before = both();
    let lock = File::open(state().join("check.lock")).unwrap();
    lock.lock().unwrap();
    assert!(run(&["tick"]).0);
    let (ok, text) = run(&["check"]);
    assert!(!ok && text.contains("Another check is running"));
    assert!(before == both());
    drop(lock);
    run(&["tick"]);
    assert!(before != both());
}

#[test]
#[ignore = "disk test"]
fn killed_and_damaged_histories() {
    run(&["tick"]);
    for n in 0..50 {
        let mut child = command(&["tick"]).spawn().unwrap();
        sleep(Duration::from_micros(n * 200));
        child.kill().unwrap();
        child.wait().unwrap();
    }
    assert!(!run(&["status"]).1.contains("damaged"));
    for n in ["a", "b"] {
        fs::write(state().join(format!("history-{n}.txt")), "rubbish").unwrap();
    }
    run(&["tick"]);
    let (ok, text) = run(&["status"]);
    assert!(!ok && text.contains("history was damaged"));
}

/// Starts the program that makes growth on the volume.
fn growth(args: &[&str]) -> Child {
    let program = Path::new(env!("CARGO_BIN_EXE_disk-watcher")).with_file_name("disk-guard-try");
    let mut command = Command::new(program);
    command.args(args).current_dir(volume()).spawn().unwrap()
}

/// Waits a second, which counts as `minutes`, and then checks.
fn tick_after(minutes: u32) {
    sleep(Duration::from_secs(1));
    let mut command = command(&["tick"]);
    command.env("DISK_WATCHER_FASTER", (minutes * 60).to_string());
    assert!(command.status().unwrap().success());
}

fn used_percent() -> u64 {
    let v = watcher_macos::volumes::at(&volume()).unwrap();
    100 - v.free * 100 / v.total
}

fn told() -> String {
    fs::read_to_string(logs().join("told.txt")).unwrap_or_default()
}

/// The one message after this growth, with the folder in it.
fn warned_about(args: &[&str]) -> String {
    tick_after(3);
    assert!(growth(args).wait().unwrap().success());
    for _ in 0..5 {
        tick_after(3);
    }
    wait_for_look();
    let told = told();
    println!("used: {}%\n{told}", used_percent());
    assert_eq!(told.lines().count(), 1);
    assert!(told.starts_with("warning\t") && told.contains("/private/tmp/disk-watcher-test/"));
    told
}

#[test]
#[ignore = "disk test"]
fn a_large_file() {
    assert!(warned_about(&["fill", "100"]).contains("/volume grew 10"));
    let (ok, prompt) = run(&["report", "--prompt"]);
    assert!(ok && prompt.starts_with("Please find out why the disk"));
}

#[test]
#[ignore = "disk test"]
fn many_tiny_files() {
    assert!(run(&["caps", "files-day", "5000"]).0);
    assert!(warned_about(&["files", "9800"]).contains("gained 9,8"));
    assert!(used_percent() < 10);
}

#[test]
#[ignore = "disk test"]
fn many_clones() {
    assert!(run(&["caps", "files-day", "1000"]).0);
    assert!(warned_about(&["clones", "1100"]).contains("/clones gained 1,100 files"));
    assert!(used_percent() < 10);
}

#[test]
#[ignore = "disk test"]
fn a_steady_fill() {
    tick_after(1);
    let mut fill = growth(&["grow", "250", "24"]);
    let mut warned = None;
    for _ in 0..9 {
        tick_after(1);
        println!("used: {}%", used_percent());
        if warned.is_none() && told().contains("urgent\t") {
            warned = Some(used_percent());
        }
    }
    fill.wait().unwrap();
    wait_for_look();
    let log = fs::read_to_string(logs().join("disk-watcher.log")).unwrap();
    println!("{log}{}", told());
    // The second one is from the closer look, with the folder.
    assert_eq!(told().lines().count(), 2);
    assert!(warned.unwrap() < 90);
}

#[test]
#[ignore = "disk test"]
fn peaks_that_stay_quiet() {
    tick_after(3);
    // A copy below the cap of about 60 MB, then a temporary file that passes it for a while.
    assert!(growth(&["fill", "40"]).wait().unwrap().success());
    tick_after(3);
    fs::write(volume().join("temporary"), vec![7; 50_000_000]).unwrap();
    tick_after(3);
    tick_after(3);
    fs::remove_file(volume().join("temporary")).unwrap();
    assert!(growth(&["churn", "3000"]).wait().unwrap().success());
    for _ in 0..3 {
        tick_after(3);
    }
    let log = fs::read_to_string(logs().join("disk-watcher.log")).unwrap();
    println!("{log}");
    assert!(told().is_empty() && log.contains("Noted: "));
}

/// The three patterns that led to this tool, scaled down, with a cap to match. `DISK_CASE` is
/// `temp`, `cache` or `apps`. Each starts at most 10 programs, checks included.
#[test]
#[ignore = "disk test"]
fn the_three_patterns_in_small() {
    let case = std::env::var("DISK_CASE").expect("DISK_CASE=temp, cache or apps");
    fs::create_dir_all(state()).unwrap();
    fs::write(state().join("settings.txt"), "files-day = 5000\n").unwrap();
    let (checks, right) = match case.as_str() {
        "temp" => {
            tick_after(5);
            assert!(growth(&["temp", "9000"]).wait().unwrap().success());
            (
                6,
                "folders like test-* in /private/tmp/disk-watcher-test/volume/temp gained 9,0",
            )
        }
        "cache" => {
            tick_after(5);
            (7, "/volume/caches/go-build grew ")
        }
        "apps" => {
            // The app itself is older than the growth.
            for i in 0..1500 {
                let folder = volume().join(format!("App.app/part-{}", i / 500));
                fs::create_dir_all(&folder).unwrap();
                fs::write(folder.join(i.to_string()), [7; 8000]).unwrap();
            }
            sleep(Duration::from_secs(4));
            tick_after(5);
            for n in 1..=5 {
                let copied = growth(&["app-copy", &n.to_string()]).wait().unwrap();
                assert!(copied.success());
                sleep(Duration::from_millis(500));
            }
            (
                3,
                "folders like copy.* in /private/tmp/disk-watcher-test/volume/temp/hidden gained 7,5",
            )
        }
        other => panic!("no case {other}"),
    };
    let mut cache = (case == "cache").then(|| growth(&["cache", "140", "14"]));
    let started = Instant::now();
    for check in 1..=checks {
        tick_after(5);
        let v = watcher_macos::volumes::at(&volume()).unwrap();
        let (free, files) = (v.free / 1_000_000, v.files);
        let seconds = started.elapsed().as_secs_f32();
        println!("check {check}, {seconds:.1} s: {free} MB free, {files} files");
    }
    wait_for_look();
    if let Some(cache) = &mut cache {
        assert!(cache.wait().unwrap().success());
    }
    let told = told();
    let log = fs::read_to_string(logs().join("disk-watcher.log")).unwrap();
    let report = fs::read_to_string(logs().join("latest.txt")).unwrap();
    println!("{told}\n{log}\n{report}");
    assert_eq!(told.lines().count(), 1);
    assert!(told.starts_with("warning\t") && told.contains(right));
}

/// `DISK_CASE` is what `disk-guard-try` should do. A person reads the report.
#[test]
#[ignore = "disk test"]
fn a_hard_case() {
    let case = std::env::var("DISK_CASE").expect("such as DISK_CASE='clones 1100'");
    let case: Vec<&str> = case.split(' ').collect();
    run(&["caps", "files-day", "1000"]);
    run(&["tick"]);
    let mut growth = growth(&case);
    if case[0] == "grow" {
        sleep(Duration::from_secs(4));
    } else {
        growth.wait().unwrap();
    }
    let started = Instant::now();
    run(&["check", "--look"]);
    let took = started.elapsed();
    // SAFETY: a plain C struct that the call fills.
    let used = unsafe {
        let mut used: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_CHILDREN, &mut used);
        used
    };
    let (ok, report) = run(&["report"]);
    println!(
        "{case:?}: {:.1} s, most memory {} KB",
        took.as_secs_f32(),
        used.ru_maxrss / 1024
    );
    growth.kill().unwrap();
    growth.wait().unwrap();
    assert!(ok && report.contains("disk-watcher report"));
    assert!(took < Duration::from_secs(31) && used.ru_maxrss < 50_000_000);
}

#[test]
#[ignore = "disk test"]
fn a_full_disk() {
    // A full volume of this size still reports 6 to 16 MB free, and the default limit is 13 MB.
    assert!(run(&["caps", "urgent-low-space", "10%"]).0);
    run(&["tick"]);
    let mut big = File::create(volume().join("big")).unwrap();
    for size in [1_000_000, 65_536, 4096] {
        let part = vec![7; size];
        // The volume is smaller than this, so it always ends with a refusal.
        let refused = (0..300).any(|_| big.write_all(&part).and_then(|()| big.sync_all()).is_err());
        assert!(refused);
    }
    let tick = || {
        let mut command = command(&["tick"]);
        command.env("DISK_WATCHER_TELL", "print");
        let out = command.stderr(Stdio::inherit()).output().unwrap();
        let told = String::from_utf8_lossy(&out.stdout).into_owned();
        println!("told: {told}");
        assert!(out.status.success() && told.starts_with("urgent\t"));
    };
    tick();
    wait_for_look();
    let latest = fs::read_to_string(logs().join("latest.txt")).unwrap();
    assert!(latest.starts_with("disk-watcher report"), "{latest}");
    let (_, status) = run(&["status"]);
    assert!(status.contains("URGENT") && !status.contains("damaged"));
    assert!(run(&["pause", "1h"]).0);
    // Without a history, and with no room for a new one, the fixed limits still speak.
    for n in ["a", "b"] {
        fs::remove_file(state().join(format!("history-{n}.txt"))).unwrap();
    }
    tick();
}
