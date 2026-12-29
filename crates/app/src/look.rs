//! The closer look: which folders grew, and who writes. Only `closer` calls it.

use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use watcher_report::{Measured, Writer};

use crate::system::folders::Limits;
use crate::system::volumes::Volume;

/// How long it is watched what each process writes.
const APART: Duration = Duration::from_secs(5);
/// The time ends a look long before this, unless a disk is very fast.
const MOST_ENTRIES: u64 = 5_000_000;

pub struct Question<'a> {
    pub volume: &'a Volume,
    /// Only macOS protects places in it.
    #[cfg_attr(windows, expect(dead_code))]
    pub home: &'a Path,
    /// When the growth began, and the position in the change history then, if it is known.
    pub since: u64,
    pub since_changes: Option<u64>,
    /// Answer with what there is before this moment. A little later the program is ended.
    pub until: Instant,
}

/// What is known before any folder is opened.
struct Known<M> {
    /// Measures the folders that changed.
    measure: M,
    writers: Vec<Writer>,
    missing: Vec<String>,
}

pub fn closer_look(q: &Question) -> (Measured, Vec<Writer>) {
    let known = changes_and_writers(q);
    let limits = Limits {
        until: q.until,
        entries: MOST_ENTRIES,
    };
    let measure = move || (known.measure)(limits);
    let mut measured = in_time(q.until + Duration::from_secs(1), measure).unwrap_or_else(|| {
        let why = "the folders: the disk did not answer in time";
        Measured {
            folders: Vec::new(),
            missing: vec![why.into()],
        }
    });
    measured.missing.extend(known.missing);
    (measured, known.writers)
}

/// Nothing can end a call to a disk that never answers, so then its thread is left behind.
fn in_time<T: Send + 'static>(
    until: Instant,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (done, wait) = mpsc::channel();
    thread::spawn(move || done.send(work()));
    let left = until.saturating_duration_since(Instant::now());
    wait.recv_timeout(left).ok()
}

#[cfg(windows)]
fn changes_and_writers(q: &Question) -> Known<impl FnOnce(Limits) -> Measured + Send + 'static> {
    use crate::system::{folders, history::History, writers};

    /// For the journal, and the paths of the folders in it.
    const JOURNAL: Duration = Duration::from_secs(12);

    // The history of the checks has only the position on the drive of Windows.
    let since_changes = q.since_changes.filter(|_| q.volume.id == "data");
    let until = q.until.min(Instant::now() + JOURNAL);
    let mut history = History::read(&q.volume.root, since_changes, q.since, until);
    let (writers, open) = writers::watch(&mut history, APART);
    let changes = history.finish();
    let since = q.since;
    Known {
        measure: move |limits| folders::measure(&changes.folders, &open, since, limits),
        writers,
        missing: changes.missing,
    }
}

/// The two samples mostly wait, so they run beside reading the change history.
#[cfg(target_os = "macos")]
fn changes_and_writers(q: &Question) -> Known<impl FnOnce(Limits) -> Measured + Send + 'static> {
    use crate::system::events::Changes;
    use crate::system::{folders, processes};

    let writers = thread::spawn(|| processes::writers(APART));
    // The system needs a moment to write down the latest changes.
    thread::sleep(Duration::from_secs(1));
    let Changes {
        mut folders,
        mut missing,
    } = mac::changes(q);
    let writers = writers.join().unwrap_or_default();
    mac::add_open_files(&mut folders, &writers, &q.volume.root);
    let hidden = "how much the programs of macOS itself and of other users wrote";
    missing.push(hidden.into());

    let (since, disk, home) = (q.since, q.volume.root.clone(), q.home.to_path_buf());
    Known {
        measure: move |limits| folders::measure(&folders, since, &disk, &home, limits),
        writers,
        missing,
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    use watcher_report::Writer;

    use super::Question;
    use crate::system::events::{self, ChangedFolder, Changes};
    use crate::system::folders::plain;

    /// The change history knows a file that is still being written only once it is closed. So the
    /// folders of what the top writers have open come first.
    pub fn add_open_files(folders: &mut Vec<ChangedFolder>, writers: &[Writer], disk: &Path) {
        for file in writers.iter().flat_map(|w| &w.open_files) {
            let Some(path) = file.parent().filter(|p| plain(p).starts_with(plain(disk))) else {
                continue;
            };
            if !folders.iter().any(|f| plain(&f.path) == plain(path)) {
                folders.push(ChangedFolder {
                    path: path.into(),
                    events: u64::MAX,
                    below: false,
                });
            }
        }
    }

    pub fn changes(q: &Question) -> Changes {
        // Home, the shared temp folder, and the user's own one with its caches and hidden places.
        let temp = fs::canonicalize(std::env::temp_dir()).ok();
        let temp = temp.as_deref().and_then(Path::parent).map(PathBuf::from);
        let on_disk = |p: &&Path| fs::metadata(p).is_ok_and(|m| m.dev() as i32 == q.volume.device);
        let shared = Path::new("/private/tmp");
        let own: Vec<&Path> = [Some(q.home), Some(shared), temp.as_deref()]
            .into_iter()
            .flatten()
            .filter(on_disk)
            .collect();
        events::changed_since(&q.volume.root, &own, q.since_changes, q.since)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn folders_of_open_files_are_added_once() {
            let folder = |path: &str| ChangedFolder {
                path: path.into(),
                events: 1,
                below: false,
            };
            let mut folders = vec![folder("/System/Volumes/Data/known")];
            let writer = Writer {
                open_files: ["/known/a", "/new/b", "/new/c"].map(PathBuf::from).into(),
                ..Writer::default()
            };
            let writers = [writer];
            add_open_files(&mut folders, &writers, Path::new("/System/Volumes/Data"));
            assert_eq!(folders.len(), 2);
            assert_eq!(folders[1].path, Path::new("/new"));
            add_open_files(&mut folders, &writers, Path::new("/Volumes/Other"));
            assert_eq!(folders.len(), 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_that_never_answers_is_not_waited_for() {
        let until = Instant::now() + Duration::from_millis(50);
        let answer = in_time(until, || thread::sleep(Duration::from_secs(600)));
        assert!(answer.is_none() && until.elapsed() < Duration::from_secs(5));
        assert_eq!(in_time(Instant::now() + APART, || 7), Some(7));
    }
}
