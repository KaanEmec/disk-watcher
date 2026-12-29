//! J1.3: which processes write, and who started them.
//!   writers SECONDS               two samples so far apart
//! Only under disk-guard: a child writes in between, and says what it really wrote.
//!   writers try file MB | tiny FILES | clones N

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;
use watcher_macos::processes::writers;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["try" | "make", ..] if std::env::var_os("DISK_GUARD").is_none() => {
            eprintln!("runs only under disk-guard");
        }
        ["make", what, n] => make(what, n.parse().unwrap()),
        ["try", what, n] => {
            let me = std::env::current_exe().unwrap();
            let mut child = Command::new(me).args(["make", what, n]).spawn().unwrap();
            show(5);
            child.wait().unwrap();
        }
        [seconds] => show(seconds.parse().unwrap()),
        _ => eprintln!("SECONDS | try file MB | try tiny FILES | try clones N"),
    }
}

/// Waits, writes, says what the system counted, and stays until the second sample is taken.
fn make(what: &str, n: u64) {
    sleep(Duration::from_secs(1));
    let mut file = File::create("written").unwrap();
    let truth = match what {
        "file" => {
            let block: Vec<u8> = (0..1_000_000_u32)
                .map(|i| (i.wrapping_mul(i) >> 7) as u8)
                .collect();
            (0..n.min(100)).for_each(|_| file.write_all(&block).unwrap());
            n.min(100) * 1_000_000
        }
        "tiny" => {
            (0..n.min(5_000)).for_each(|i| fs::write(format!("t{i}"), [1; 100]).unwrap());
            n.min(5_000) * 100
        }
        _ => {
            file.write_all(&[1; 1_000_000]).unwrap();
            for i in 0..n.min(100) {
                // On APFS this makes a clone.
                fs::copy(Path::new("written"), format!("c{i}")).unwrap();
            }
            1_000_000
        }
    };
    count("written", truth);
    sleep(Duration::from_secs(2));
    count("2 s later", truth);
    file.sync_all().unwrap();
    count("after sync", truth);
    sleep(Duration::from_secs(4));
}

fn count(when: &str, truth: u64) {
    let mut used: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let out = (&raw mut used).cast::<libc::rusage_info_t>();
    let me = std::process::id() as i32;
    unsafe { libc::proc_pid_rusage(me, libc::RUSAGE_INFO_V4, out) };
    println!(
        "{when}: truth {truth}, counted on disk {}, counted as asked for {}",
        used.ri_diskio_byteswritten, used.ri_logical_writes
    );
}

fn show(seconds: u64) {
    let found = writers(Duration::from_secs(seconds));
    let mut used: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut used) };
    let ms = |t: libc::timeval| t.tv_sec as f64 * 1000.0 + f64::from(t.tv_usec) / 1000.0;
    for w in &found {
        println!(
            "{:>12} bytes {:>3}x {} < {}",
            w.bytes,
            w.count,
            w.name,
            w.parents.join(" < ")
        );
        for file in &w.open_files {
            println!("{:16}{}", "", file.display());
        }
    }
    println!(
        "CPU {:.1} ms, {:.1} MB",
        ms(used.ru_utime) + ms(used.ru_stime),
        used.ru_maxrss as f64 / 1e6
    );
}
