//! Disk tests of the guard itself. They are ignored by plain `cargo test`. Run them
//! one at a time, in the foreground, and read what they print:
//!
//!     cargo test -p disk-guard --test disk -- --ignored --test-threads=1 --nocapture a1_ a2_
//!
//! The names are matched anywhere: `a` alone would run nearly all of them.
//! All together they count as about 2 GB of the 5 GB that J1.12 may write.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

const GUARD: &str = env!("CARGO_BIN_EXE_disk-guard");
const TRY: &str = env!("CARGO_BIN_EXE_disk-guard-try");

fn place() -> PathBuf {
    if cfg!(windows) {
        std::env::temp_dir().join("disk-watcher-test")
    } else {
        PathBuf::from("/private/tmp/disk-watcher-test")
    }
}

/// A path that a test may use on the real disk.
fn on_real_disk(name: &str) -> String {
    let path = place().with_file_name(format!("disk-watcher-test-{name}"));
    path.to_str().unwrap().to_owned()
}

fn guard(options: &[&str], test: &[&str]) -> Command {
    let mut command = Command::new(GUARD);
    command
        .args(["run", "--job", "J1.12"])
        .args(options)
        .args(["--", TRY])
        .args(test);
    command
}

/// Runs to the end, and gives the exit code and what was printed.
fn run(options: &[&str], test: &[&str]) -> (i32, String) {
    let out = guard(options, test).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let shown: String = text.chars().take(4000).collect();
    println!("{shown}");
    (out.status.code().unwrap_or(-1), text)
}

fn try_programs() -> usize {
    if cfg!(windows) {
        let out = Command::new("tasklist").output().unwrap().stdout;
        String::from_utf8_lossy(&out)
            .matches("disk-guard-try")
            .count()
    } else {
        let out = Command::new("pgrep")
            .args(["-x", "disk-guard-try"])
            .output()
            .unwrap()
            .stdout;
        String::from_utf8_lossy(&out).lines().count()
    }
}

/// The guard says so, and so does a look without the guard.
fn assert_clean() {
    let check = Command::new(GUARD).arg("check").output().unwrap();
    let text = String::from_utf8_lossy(&check.stdout);
    assert_eq!(check.status.code(), Some(0), "{text}");
    assert!(!place().exists());
    assert_eq!(try_programs(), 0);
    println!("clean\n");
}

#[test]
#[ignore = "writes to a disk"]
fn a1_a_folder_without_the_mark_is_not_touched() {
    assert!(!place().exists());
    fs::create_dir(place()).unwrap();
    let empty = run(&[], &["files", "1"]);
    fs::write(place().join("notes.txt"), "not from the guard").unwrap();
    let full = run(&[], &["files", "1"]);
    let clean = Command::new(GUARD).arg("clean").status().unwrap();
    let check = Command::new(GUARD).arg("check").status().unwrap();
    let kept = fs::read_to_string(place().join("notes.txt")).unwrap();
    fs::remove_file(place().join("notes.txt")).unwrap();
    fs::remove_dir(place()).unwrap();
    assert_eq!((empty.0, full.0), (2, 2));
    assert_eq!((clean.code(), check.code()), (Some(2), Some(4)));
    assert_eq!(kept, "not from the guard");
    assert_clean();
}

#[test]
#[ignore = "writes to a disk"]
fn a2_what_is_not_allowed_does_not_start() {
    let exists = on_real_disk("exists");
    fs::write(&exists, "x").unwrap();
    let refused = [
        run(&["--files", "50001"], &["files", "1"]),
        run(&["--seconds", "301"], &["files", "1"]),
        run(&["--real", &exists], &["write", &exists]),
        run(&["--real", "/etc/hosts"], &["write", "/etc/hosts"]),
    ];
    let kept = fs::read_to_string(&exists).unwrap();
    fs::remove_file(&exists).unwrap();
    assert!(refused.iter().all(|(code, _)| *code == 2));
    assert_eq!(kept, "x");
    assert_clean();
}

#[test]
#[ignore = "writes to a disk"]
fn a3_listed_files_are_made_and_removed() {
    let (one, two) = (on_real_disk("one"), on_real_disk("two"));
    let (code, text) = run(&["--real", &one, "--real", &two], &["write", &one, &two]);
    assert_eq!(code, 0);
    assert!(text.contains("most files 2"));
    assert!(!PathBuf::from(one).exists() && !PathBuf::from(two).exists());
    assert_clean();
}

#[test]
#[ignore = "writes to a disk"]
fn a4_a_long_test_is_ended_with_its_helpers() {
    let one = on_real_disk("one");
    let options = if cfg!(windows) {
        vec!["--real", one.as_str()]
    } else {
        vec![]
    };
    let (code, text) = run(
        &[options, vec!["--seconds", "5"]].concat(),
        &["helpers", "5", "60"],
    );
    assert_eq!(code, 3);
    assert!(text.contains("longer than 5 seconds") && text.contains("most helpers 5"));
    assert_clean();
}

#[test]
#[ignore = "writes to a disk"]
fn a5_a_change_of_the_real_disk_ends_the_run() {
    let one = on_real_disk("one");
    let options = if cfg!(windows) {
        vec!["--real", one.as_str()]
    } else {
        vec![]
    };
    // The volume itself takes 0.3 GB on top of what is pretended.
    for (pretend, why) in [
        (["--pretend-lost", "2500000000"], "the real disk lost 2."),
        (["--pretend-gained", "150000"], "the real disk gained 150,"),
    ] {
        if cfg!(windows) && pretend[0] == "--pretend-gained" {
            continue; // Windows has no cheap file count.
        }
        let (code, text) = run(
            &[options.clone(), pretend.to_vec()].concat(),
            &["sleep", "30"],
        );
        assert_eq!(code, 3);
        assert!(text.contains(why));
        assert_clean();
    }
}

/// Windows ends the test by itself when the guard is gone; the watchdog removes the files.
#[cfg(windows)]
#[test]
#[ignore = "writes to a disk"]
fn a6_a_killed_guard_is_cleaned_up_at_once() {
    use std::time::{Duration, Instant};
    let one = on_real_disk("one");
    // The same file 19 times, with a pause after each: about two seconds.
    let again = vec![one.as_str(); 19];
    let mut running = guard(&["--real", &one], &[vec!["write"], again].concat())
        .spawn()
        .unwrap();
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(15), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let file = PathBuf::from(&one);
    wait_for("the test makes its file", &|| file.exists());
    running.kill().unwrap();
    running.wait().unwrap();
    wait_for("everything is removed", &|| {
        !file.exists() && !place().exists()
    });
    assert_clean();
}

#[cfg(target_os = "macos")]
mod with_a_volume {
    use std::process::{Child, Stdio};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use super::*;

    fn wait_for(what: &str, seconds: u64, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(
                started.elapsed() < Duration::from_secs(seconds),
                "waited too long for {what}"
            );
            sleep(Duration::from_millis(50));
        }
    }

    /// Ends the guard at the latest when the test function is over.
    struct Running(Child);

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn signal(name: &str, pid: u32) {
        let status = Command::new("kill")
            .args([name, &pid.to_string()])
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn start_sleeping() -> Running {
        let mut command = guard(&["--seconds", "60"], &["helpers", "2", "50"]);
        let running = Running(command.stdout(Stdio::null()).spawn().unwrap());
        wait_for("the test and its helpers", 20, || try_programs() == 3);
        sleep(Duration::from_millis(500));
        running
    }

    fn watchdog_of(guard: u32) -> u32 {
        let mut find = Command::new("pgrep");
        find.args(["-P", &guard.to_string(), "-f", "guard watchdog"]);
        let out = find.output().unwrap().stdout;
        String::from_utf8_lossy(&out).trim().parse().unwrap()
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn b1_nothing_else_can_be_written() {
        let home = std::env::var("HOME").unwrap();
        for path in [
            on_real_disk("outside"),
            format!("{home}/disk-watcher-test-outside"),
        ] {
            let (code, text) = run(&[], &["write", &path]);
            let made = PathBuf::from(&path).exists();
            assert!(!made, "{path} was made: remove it by hand");
            assert_eq!(code, 1);
            assert!(text.contains("not permitted"));
        }
        // With a list, everything that is not on it is refused, and the list is cleaned.
        let (one, two) = (on_real_disk("one"), on_real_disk("two"));
        let (code, _) = run(&["--real", &one], &["write", &one, &two]);
        assert_eq!(code, 1);
        assert!(!PathBuf::from(one).exists() && !PathBuf::from(two).exists());
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn b2_too_many_helpers_end_the_run() {
        let (code, text) = run(&[], &["helpers", "15", "50"]);
        assert_eq!(code, 3);
        assert!(text.contains("helper programs"));
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn b3_a_helper_that_stays_behind_is_ended() {
        let (code, text) = run(&[], &["detach", "50"]);
        assert_eq!(code, 0);
        assert!(text.contains("left 1 programs running"));
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn b4_endless_printing_is_cut() {
        let (code, text) = run(&[], &["print", "5"]);
        assert_eq!(code, 0);
        assert!(text.len() < 1_200_000 && text.contains("prints too much"));
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn c1_ctrl_c_cleans_up() {
        let mut running = start_sleeping();
        signal("-INT", running.0.id());
        assert_eq!(running.0.wait().unwrap().code(), Some(3));
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn c2_only_one_test_at_a_time() {
        let mut running = start_sleeping();
        let (code, text) = run(&[], &["files", "1"]);
        let check = Command::new(GUARD).arg("check").status().unwrap();
        assert!(place().exists());
        signal("-TERM", running.0.id());
        assert_eq!(running.0.wait().unwrap().code(), Some(3));
        assert_eq!((code, check.code()), (2, Some(2)));
        assert!(text.contains("another disk test is running"));
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn c3_a_killed_guard_is_cleaned_up_at_once() {
        let mut running = start_sleeping();
        signal("-KILL", running.0.id());
        running.0.wait().unwrap();
        wait_for("the watchdog", 20, || !place().exists());
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn c4_after_everything_was_killed_the_next_start_cleans_up_first() {
        let mut running = start_sleeping();
        signal("-KILL", watchdog_of(running.0.id()));
        signal("-KILL", running.0.id());
        running.0.wait().unwrap();
        sleep(Duration::from_secs(1));
        // The volume, the test and its helpers are all still there, and `check` says so.
        assert!(place().join("volume/tmp").exists());
        assert_eq!(try_programs(), 3);
        assert_eq!(
            Command::new(GUARD).arg("check").status().unwrap().code(),
            Some(4)
        );
        let (code, text) = run(&["--files", "10"], &["files", "5"]);
        assert_eq!(code, 0);
        assert!(text.find("cleaning up first") < text.find("at most 10 files"));
        assert!(text.contains("nothing of it is left"));
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn d1_a_full_volume_is_only_the_volume() {
        let (code, text) = run(&["--seconds", "60"], &["fill", "600"]);
        assert_eq!(code, 1);
        assert!(
            text.contains("try: after 2"),
            "it should end after 200 to 256 MB"
        );
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn d2_writing_without_end_is_stopped() {
        let (code, text) = run(&["--seconds", "60"], &["overwrite", "1200"]);
        assert_eq!(code, 3);
        assert!(text.contains("STOPPED: it wrote"));
        assert_clean();
    }

    #[test]
    #[ignore = "writes to a disk"]
    fn d3_one_file_too_many_ends_the_run() {
        let (code, text) = run(&["--files", "1000", "--seconds", "60"], &["files", "5000"]);
        assert_eq!(code, 3);
        assert!(text.contains("files on the test volume"));
        assert_clean();
    }

    /// The largest one: run it only after all others.
    #[test]
    #[ignore = "writes to a disk"]
    fn e1_fifty_thousand_files_are_one_too_many() {
        let options = ["--files", "49999", "--seconds", "120"];
        let (code, text) = run(&options, &["files", "50000"]);
        assert_eq!(code, 3);
        assert!(text.contains("files on the test volume"));
        assert_clean();
    }
}
