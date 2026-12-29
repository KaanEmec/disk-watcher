//! The one fixed place for test files, its mark, and how it is cleaned.
//!
//! Nothing here deletes by pattern, and no folder is ever deleted together with
//! what is in it. Each thing is removed by its own name; a folder goes only when
//! it is already empty. What the guard does not know stays, and is reported.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::sys;

const MARK: &str = "mark";
const HEAD: &str = "disk-guard test place 1";
const IMAGE: &str = "volume.dmg";
const VOLUME: &str = "volume";
/// Part of the name of everything that a test may make on the real disk.
pub const NAME: &str = "disk-watcher-test";

/// The place while a run has it. The mark is locked for as long as this lives.
pub struct Place {
    dir: PathBuf,
    mark: File,
}

/// What an earlier run wrote down about itself.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Notes {
    pub job: String,
    pub processes: Vec<String>,
    pub real: Vec<PathBuf>,
}

pub enum Found {
    Nothing,
    /// A guard is at work in it now.
    Busy,
    /// Left by a guard that is gone.
    Left(Place, Notes),
    /// Not the guard's: never touched.
    Foreign(String),
}

pub fn look(dir: &Path) -> Found {
    let foreign = |why: &str| Found::Foreign(format!("{} {why}", dir.display()));
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Found::Nothing,
        Err(e) => return foreign(&format!("cannot be read: {e}")),
        Ok(meta) if !meta.is_dir() => return foreign("is not a folder"),
        Ok(meta) if !sys::is_mine(&meta) => return foreign("belongs to another user"),
        Ok(_) => {}
    }
    let path = dir.join(MARK);
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && sys::is_mine(&m)) {
        return foreign("does not have the guard's mark");
    }
    let mut mark = match OpenOptions::new().read(true).append(true).open(&path) {
        Ok(file) => file,
        Err(e) => return foreign(&format!("has a mark that cannot be opened: {e}")),
    };
    match mark.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Found::Busy,
        Err(TryLockError::Error(e)) => return foreign(&format!("cannot be locked: {e}")),
    }
    let mut text = String::new();
    if let Err(e) = (&mut mark).take(1 << 20).read_to_string(&mut text) {
        return foreign(&format!("has a mark that cannot be read: {e}"));
    }
    match read_notes(&text) {
        Some(notes) => Found::Left(
            Place {
                dir: dir.to_owned(),
                mark,
            },
            notes,
        ),
        None => foreign("has a mark that is not the guard's"),
    }
}

fn read_notes(text: &str) -> Option<Notes> {
    let mut lines = text.lines();
    if lines.next() != Some(HEAD) {
        return None;
    }
    let mut notes = Notes::default();
    for line in lines {
        match line.split_once(' ') {
            Some(("job", job)) => notes.job = job.to_owned(),
            Some(("process", id)) => notes.processes.push(id.to_owned()),
            Some(("real", path)) => notes.real.push(PathBuf::from(path)),
            _ => {}
        }
    }
    Some(notes)
}

impl Place {
    /// Everything that the run may make on the real disk is written down here
    /// before anything is made.
    pub fn make(dir: &Path, job: &str, real: &[PathBuf]) -> Result<Place, String> {
        fs::create_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Place::write_mark(dir, job, real).inspect_err(|_| {
            // With half a mark, no later run would dare to remove the folder.
            let _ = remove_one(&dir.join(MARK)).and_then(|()| remove_one(dir));
        })
    }

    fn write_mark(dir: &Path, job: &str, real: &[PathBuf]) -> Result<Place, String> {
        let fail = |e: io::Error| format!("{}: {e}", dir.display());
        // Windows locks a file only for someone who may also read it.
        let mut mark = OpenOptions::new()
            .read(true)
            .append(true)
            .create_new(true)
            .open(dir.join(MARK))
            .map_err(fail)?;
        mark.try_lock()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut text = format!("{HEAD}\njob {job}\n");
        for path in real {
            let path = path.to_str().ok_or("a listed path is not readable text")?;
            text.push_str(&format!("real {path}\n"));
        }
        mark.write_all(text.as_bytes()).map_err(fail)?;
        Ok(Place {
            dir: dir.to_owned(),
            mark,
        })
    }

    pub fn note_process(&mut self, id: &str) -> Result<(), String> {
        writeln!(self.mark, "process {id}").map_err(|e| format!("the mark: {e}"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn volume(&self) -> PathBuf {
        self.dir.join(VOLUME)
    }

    pub fn make_volume(&self, browse: bool) -> Result<(), String> {
        fs::create_dir(self.volume()).map_err(|e| format!("the mount point: {e}"))?;
        sys::make_volume(&self.dir.join(IMAGE), &self.volume(), browse)
    }

    /// What the image really takes on the real disk. Straight after it is made, this
    /// is what making it has written.
    pub fn image_bytes(&self) -> u64 {
        fs::symlink_metadata(self.dir.join(IMAGE)).map_or(0, |meta| sys::allocated(&meta))
    }

    /// Takes everything away that belongs to the run. If something stays, the mark
    /// stays too, so that the next start tries again. Gives what stayed.
    pub fn clean(self, notes: &Notes) -> Vec<String> {
        let mut left = Vec::new();
        if let Err(e) = sys::end_noted(&notes.processes) {
            left.push(e);
        }
        if sys::HAS_VOLUME
            && let Err(e) = sys::remove_volume(&self.dir.join(IMAGE))
        {
            left.push(e);
        }
        let mut remove = |path: &Path| {
            if let Err(e) = remove_one(path) {
                left.push(format!("{}: {e}", path.display()));
            }
        };
        // The other way round, so that a listed folder is empty when its turn comes.
        notes
            .real
            .iter()
            .rev()
            .filter(|p| has_test_name(p))
            .for_each(|p| remove(p));
        remove(&self.dir.join(VOLUME));
        remove(&self.dir.join(IMAGE));
        match fs::read_dir(&self.dir) {
            Err(e) => left.push(format!("{}: {e}", self.dir.display())),
            Ok(entries) => {
                for entry in entries.flatten() {
                    let known = [MARK, VOLUME, IMAGE]
                        .iter()
                        .any(|n| entry.file_name() == *n);
                    if !known {
                        let path = entry.path();
                        left.push(format!("{} is not from the guard", path.display()));
                    }
                }
            }
        }
        if left.is_empty() {
            let Place { dir, mark } = self;
            // Windows does not remove a file that is open.
            drop(mark);
            if let Err(e) = remove_one(&dir.join(MARK)).and_then(|()| remove_one(&dir)) {
                left.push(format!("{}: {e}", dir.display()));
            }
        }
        left
    }
}

/// One file, one link, or one empty folder. Already gone is fine.
fn remove_one(path: &Path) -> io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Files and bytes that exist now of a list.
pub fn listed(paths: &[PathBuf]) -> (u64, u64) {
    paths
        .iter()
        .filter_map(|p| fs::symlink_metadata(p).ok())
        .fold((0, 0), |(n, bytes), meta| {
            (n + 1, bytes + meta.len().max(sys::allocated(&meta)))
        })
}

fn has_test_name(path: &Path) -> bool {
    path.components().any(|c| {
        matches!(c, Component::Normal(name)
            if name.to_str().is_some_and(|n| n.trim_start_matches('.').starts_with(NAME)))
    })
}

/// Checks one path that a test wants to use on the real disk, and gives it without
/// links. It must be new, and must carry the test name, so that a clean-up can
/// never reach a file of the user.
pub fn real_path(path: &Path) -> Result<PathBuf, String> {
    let fail = |why: &str| Err(format!("{}: {why}", path.display()));
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return fail("must be a full path without '..'");
    }
    if path
        .to_str()
        .is_none_or(|text| text.chars().any(char::is_control))
    {
        return fail("must be readable text without control characters");
    }
    if !has_test_name(path) {
        return fail("needs a file or folder in it whose name starts with disk-watcher-test");
    }
    if fs::symlink_metadata(path).is_ok() {
        return fail("exists already, and a test may use only new files");
    }
    // Folders above may be on the list too and not exist yet.
    let mut exists = path;
    while let Some(parent) = exists.parent() {
        exists = parent;
        if let Ok(real) = fs::canonicalize(exists) {
            let rest = path.strip_prefix(exists).map_err(|e| e.to_string())?;
            let whole = real.join(rest);
            let place = sys::place();
            let place = place
                .parent()
                .and_then(|p| fs::canonicalize(p).ok())
                .map_or(place.clone(), |p| p.join(NAME));
            if whole.starts_with(place) {
                return fail("is inside the guard's own place");
            }
            return Ok(whole);
        }
    }
    fail("has no folder that exists")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_read_back_and_strangers_are_not() {
        let text =
            format!("{HEAD}\njob J1.12\nreal /a b/disk-watcher-test\nprocess 12 34\nnew x\n");
        let notes = read_notes(&text).unwrap();
        assert_eq!(notes.job, "J1.12");
        assert_eq!(notes.processes, ["12 34"]);
        assert_eq!(notes.real, [PathBuf::from("/a b/disk-watcher-test")]);
        assert_eq!(read_notes(""), None);
        assert_eq!(read_notes("something else\njob J1.12\n"), None);
    }

    #[test]
    fn only_paths_with_the_test_name_can_be_removed() {
        for yes in [
            "/x/disk-watcher-test",
            "/x/.disk-watcher-test-1/a",
            "/x/disk-watcher-test-2",
        ] {
            assert!(has_test_name(Path::new(yes)), "{yes}");
        }
        for no in [
            "/x/Documents",
            "/x/disk-watcher/files",
            "/x/my-disk-watcher-test",
            "/",
        ] {
            assert!(!has_test_name(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn a_path_on_the_real_disk_must_be_new_and_named() {
        let temp = std::env::temp_dir();
        assert!(real_path(&temp.join("disk-watcher-test-a/b")).is_ok());
        assert!(real_path(&temp.join("something")).is_err());
        assert!(real_path(Path::new("disk-watcher-test")).is_err());
        assert!(real_path(&temp.join("disk-watcher-test/../x")).is_err());
        assert!(real_path(&temp.join("disk-watcher-test\nreal x")).is_err());
        assert!(real_path(&sys::place().join("x")).is_err());
        // This crate's own folder: exists, and has no test name.
        assert!(real_path(Path::new(env!("CARGO_MANIFEST_DIR"))).is_err());
    }
}
