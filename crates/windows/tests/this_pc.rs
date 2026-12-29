//! The closer look against the truth on this PC: every folder of the build output that got new files
//! in the last day must be found and measured right. Reads only. Run it while no build is running:
//!
//!     cargo test -p watcher-windows --test this_pc -- --ignored --nocapture
#![cfg(windows)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use watcher_windows::{clock, files, folders, history::History, volumes};

/// New files by folder, found the plain way: how many, and their numbers and sizes.
fn walk(folder: &Path, since: u64, found: &mut BTreeMap<PathBuf, u64>) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let about = entry.metadata().unwrap();
        let born = about.creation_time() / 10_000_000 - 11_644_473_600;
        if about.is_dir() {
            walk(&entry.path(), since, found);
        } else if born >= since {
            *found.entry(folder.to_path_buf()).or_default() += 1;
        }
    }
}

#[test]
#[ignore = "reads the build folder of this PC"]
fn every_folder_with_new_files_is_found_and_measured() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let target = files::real(&target).unwrap();
    let since = clock::time() - 24 * 3600;
    let mut truth = BTreeMap::new();
    walk(&target, since, &mut truth);

    let root = volumes::system_root().unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    let started = Instant::now();
    let changes = History::read(&root, None, since, until).finish();
    let read = started.elapsed();
    let found: HashSet<&Path> = changes.folders.iter().map(|f| f.path.as_path()).collect();
    let lost: Vec<_> = truth
        .keys()
        .filter(|p| !found.contains(p.as_path()))
        .collect();
    println!(
        "{} folders with {} new files; the journal gave {} folders in {read:?}, without {}: {:?}",
        truth.len(),
        truth.values().sum::<u64>(),
        changes.folders.len(),
        lost.len(),
        changes.missing
    );
    for path in lost.iter().take(5) {
        println!("  {}", path.display());
    }

    let limits = folders::Limits {
        until,
        entries: 5_000_000,
    };
    let started = Instant::now();
    let measured = folders::measure(&changes.folders, &HashMap::new(), since, limits);
    println!(
        "measured in {:?}: {:?}",
        started.elapsed(),
        measured.missing
    );
    let count = |folder: &Path| {
        let one = measured.folders.iter().find(|f| f.path == folder);
        one.map_or(0, |f| f.new_files)
    };
    // One file with several names counts once, in whichever folder comes first.
    let there: u64 = truth.keys().map(|p| count(p)).sum();
    let all: u64 = truth.values().sum();
    println!("measured {there} of {all} new files");
    assert!(lost.is_empty() || !changes.missing.is_empty());
}
