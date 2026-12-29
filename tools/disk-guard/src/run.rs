//! One run: look, start, watch, end, clean, look again.

use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::ledger::{self, Entry};
use crate::limits::{self, Limits, Wish};
use crate::place::{self, Found, Notes, Place};
use crate::rules::{self, Before, Reading};
use crate::say;
use crate::sys::{self, Tree, Writable};
use crate::text::{change, count, size};

const LOOK_EVERY: Duration = Duration::from_millis(50);
const TELL_EVERY: Duration = Duration::from_secs(2);
/// What a test may print. The rest is dropped: printed text can fill a disk too.
const MOST_OUTPUT: u64 = limits::MIB;
/// Folders that macOS makes on a volume by itself, and the guard's own.
const NOT_FROM_TEST: [&str; 6] = [
    ".fseventsd",
    ".Spotlight-V100",
    ".Trashes",
    ".TemporaryItems",
    ".DocumentRevisions-V100",
    "tmp",
];

pub struct Order {
    pub job: String,
    pub files: Option<u64>,
    pub seconds: Option<u64>,
    pub real: Vec<PathBuf>,
    /// Do not hide the test volume. macOS keeps no change history of hidden ones.
    pub browse: bool,
    /// Added to what the real disk seems to lose or gain, to try the stop limits
    /// without touching a disk. It can only end a run sooner.
    pub pretend_lost: u64,
    pub pretend_gained: u64,
    pub program: Vec<OsString>,
}

pub enum Ending {
    /// The test ended by itself, with this exit code.
    Itself(i32),
    Stopped,
    /// Something is left behind. Worse than anything else.
    NotClean,
}

/// `Err` when nothing was started.
pub fn run(order: &Order) -> Result<Ending, String> {
    let wish = Wish {
        files: order.files,
        seconds: order.seconds,
        real: !order.real.is_empty(),
    };
    let limits = limits::limits(&order.job, wish)?;
    if order.program.is_empty() {
        return Err("no program was given after `--`".into());
    }
    if order.real.is_empty() && !sys::HAS_VOLUME {
        return Err(
            "there is no test volume on this system yet; name the files with --real".into(),
        );
    }
    if order.real.len() as u64 > limits.real_files {
        return Err(format!(
            "{} may list at most {} files",
            order.job, limits.real_files
        ));
    }
    let real: Vec<PathBuf> = order
        .real
        .iter()
        .map(|p| place::real_path(p))
        .collect::<Result<_, _>>()?;
    sys::watch_interrupts();
    clean_earlier()?;

    let disk = sys::real_disk();
    let first = sys::space(&disk).map_err(|e| format!("{}: {e}", disk.display()))?;
    let entries = ledger::entries().map_err(|e| format!("the list of runs: {e}"))?;
    let job_written: u64 = entries
        .iter()
        .filter(|e| e.job == order.job)
        .map(|e| e.bytes)
        .sum();
    let job_left = limits::job_bytes(&order.job).saturating_sub(job_written);
    let build = build_size();
    rules::may_start(first.free, first.total, build, job_left)?;
    ledger::note_real(&real).map_err(|e| format!("the list of real files: {e}"))?;
    say!(
        "disk-guard: {}, at most {} files, {}, {} s | real disk: {} free, {} files",
        order.job,
        count(if real.is_empty() {
            limits.files
        } else {
            limits.real_files
        }),
        size(limits.run_bytes),
        limits.seconds,
        size(first.free),
        first.files.map_or("no count of".into(), count),
    );

    let place = Place::make(&sys::place(), &order.job, &real)?;
    let mut watchdog = Watchdog::start();
    let mut notes = Notes {
        job: order.job.clone(),
        processes: Vec::new(),
        real: real.clone(),
    };
    let before = Before {
        free: first.free,
        files: first.files,
    };
    let mut place = place;
    let seen = match &watchdog {
        Ok(_) => watch(&mut place, &mut notes, order, &limits, &before),
        Err(e) => Err(e.clone()),
    };
    let left = place.clean(&notes);
    if let Ok(dog) = &mut watchdog {
        dog.dismiss();
    }

    // A refusal by the system before the test started: cleaned, and nothing to report.
    let seen = match (seen, left.is_empty()) {
        (Err(e), true) => return Err(e),
        (Err(e), false) => {
            say!("disk-guard: {e}");
            Seen {
                result: "not started".into(),
                ..Seen::default()
            }
        }
        (Ok(seen), _) => seen,
    };
    let after = sys::space(&disk).unwrap_or(first);
    say!(
        "disk-guard: {} after {} s | most files {}, written {}, most helpers {}, the real disk was at most {} lower",
        seen.result,
        seen.seconds,
        count(seen.files),
        size(seen.bytes),
        seen.helpers,
        size(seen.lost)
    );
    say!(
        "disk-guard: real disk before {} free{}, after {} free{} ({})",
        size(first.free),
        first
            .files
            .map_or(String::new(), |n| format!(" and {} files", count(n))),
        size(after.free),
        after
            .files
            .map_or(String::new(), |n| format!(" and {} files", count(n))),
        change(first.free, after.free, size),
    );
    let clean = if left.is_empty() {
        "nothing left"
    } else {
        "NOT CLEAN"
    };
    let entry = Entry {
        job: order.job.clone(),
        files: seen.files,
        bytes: seen.bytes,
        seconds: seen.seconds,
        result: format!("{}; {clean}", seen.result),
    };
    if let Err(e) = ledger::add(&entry) {
        say!("disk-guard: the run could not be added to the list of runs: {e}");
    }
    if left.is_empty() {
        say!("disk-guard: nothing is left behind");
        Ok(match seen.code {
            Some(code) => Ending::Itself(code),
            None => Ending::Stopped,
        })
    } else {
        say!("disk-guard: LEFT BEHIND. Do not run another test. Tell the owner:");
        left.iter().for_each(|l| say!("  - {l}"));
        Ok(Ending::NotClean)
    }
}

/// Removes what a guard left that is gone. `Err` when the place cannot be used.
pub fn clean_earlier() -> Result<bool, String> {
    match place::look(&sys::place()) {
        Found::Nothing => Ok(false),
        Found::Busy => Err("another disk test is running, or is being cleaned up".into()),
        Found::Foreign(what) => Err(format!("{what}; nothing was touched")),
        Found::Left(place, notes) => {
            say!(
                "disk-guard: an earlier run of {} was cut off; cleaning up first",
                notes.job
            );
            let left = place.clean(&notes);
            // How much it wrote is unknown, so it counts as a full run.
            let entry = Entry {
                job: notes.job,
                bytes: limits::RUN_BYTES,
                result: format!("cut off; {} left", left.len()),
                ..Entry::default()
            };
            ledger::add(&entry).map_err(|e| format!("the list of runs: {e}"))?;
            if left.is_empty() {
                say!("disk-guard: nothing of it is left");
                Ok(true)
            } else {
                Err(format!(
                    "an earlier run could not be cleaned up: {}",
                    left.join("; ")
                ))
            }
        }
    }
}

#[derive(Default)]
struct Seen {
    files: u64,
    bytes: u64,
    helpers: u64,
    /// The most that the real disk lost at any moment of the run.
    lost: u64,
    seconds: u64,
    /// `None` when the guard ended it.
    code: Option<i32>,
    result: String,
}

fn watch(
    place: &mut Place,
    notes: &mut Notes,
    order: &Order,
    limits: &Limits,
    before: &Before,
) -> Result<Seen, String> {
    let on_volume = notes.real.is_empty();
    let volume = place.volume();
    let mut baseline = sys::Space::default();
    let mut making = 0;
    if on_volume {
        place.make_volume(order.browse)?;
        fs::create_dir(volume.join("tmp")).map_err(|e| format!("the test volume: {e}"))?;
        baseline = sys::space(&volume).map_err(|e| format!("the test volume: {e}"))?;
        making = place.image_bytes();
    }
    if sys::interrupted() {
        return Err("interrupted before the test started".into());
    }
    let folder = if on_volume {
        volume.clone()
    } else {
        place.dir().to_owned()
    };
    let writable = if on_volume {
        Writable::Folder(&volume)
    } else {
        Writable::Paths(&notes.real)
    };
    let (mut tree, mut child) = Tree::start(&order.program, writable, |command| {
        command.current_dir(&folder).env("DISK_GUARD", &folder);
        if on_volume {
            command.env("TMPDIR", volume.join("tmp"));
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    })?;
    let started = Instant::now();
    let root = tree.name();
    let noted = place.note_process(&root);
    notes.processes.push(root);
    forward_output(&mut child);

    let mut seen = Seen::default();
    let mut told = Instant::now();
    let mut looked = noted;
    let stop = loop {
        // Asked before looking, so that the last look comes after the end.
        let over = tree.over(&mut child).map_err(|e| e.to_string());
        for id in tree.look() {
            looked = looked.and_then(|()| place.note_process(&id));
            notes.processes.push(id);
        }
        let mut now = Reading {
            elapsed: started.elapsed(),
            // Making the volume counts too, and the image shows what no counter saw.
            written: (making + tree.written()).max(place.image_bytes()),
            helpers: tree.helpers(),
            interrupted: sys::interrupted(),
            ..Reading::default()
        };
        match sys::space(&sys::real_disk()) {
            Ok(real) => {
                now.real_free = real.free.saturating_sub(order.pretend_lost);
                now.real_files = real.files.map(|n| n + order.pretend_gained);
            }
            Err(e) => looked = Err(format!("the real disk could not be read: {e}")),
        }
        if on_volume {
            now.volume_gone = !sys::is_mounted(&volume);
            if let Ok(space) = sys::space(&volume) {
                now.volume_used = space.used.saturating_sub(baseline.used);
                let used = space
                    .files
                    .unwrap_or(0)
                    .saturating_sub(baseline.files.unwrap_or(0));
                // The quick number has the system's own files in it: count when it matters.
                now.volume_files = used;
                if used > limits.files {
                    let most = limits.files * 2;
                    let counted = count_files(&volume, most);
                    now.volume_files = if counted < most { counted } else { used };
                }
            }
        } else {
            (now.listed_files, now.listed_bytes) = place::listed(&notes.real);
        }
        seen.files = seen.files.max(now.volume_files).max(now.listed_files);
        seen.bytes = seen
            .bytes
            .max(now.written)
            .max(now.volume_used)
            .max(now.listed_bytes);
        seen.helpers = seen.helpers.max(now.helpers);
        seen.lost = seen.lost.max(before.free.saturating_sub(now.real_free));
        seen.seconds = now.elapsed.as_secs();

        if let Some(stop) = rules::judge(limits, before, &now) {
            break Some(stop.to_string());
        }
        // Something that cannot be watched does not go on.
        if let Err(e) = looked.and(over.as_ref().map(|_| ()).map_err(Clone::clone)) {
            break Some(e);
        }
        if let Ok(Some(code)) = over {
            seen.code = Some(code);
            break None;
        }
        looked = Ok(());
        if told.elapsed() >= TELL_EVERY {
            told = Instant::now();
            tell(limits, before, &now);
        }
        thread::sleep(LOOK_EVERY);
    };
    let ended = tree.end();
    let _ = child.wait();
    match &stop {
        Some(why) => {
            say!("disk-guard: STOPPED: {why}");
            seen.result = format!("stopped because {why}");
        }
        None => seen.result = format!("ended by itself with code {}", seen.code.unwrap_or(1)),
    }
    match ended {
        Ok(n) if n > 0 && stop.is_none() => {
            say!("disk-guard: the test left {n} programs running; they were ended");
        }
        Ok(_) => {}
        Err(e) => say!("disk-guard: {e}"),
    }
    Ok(seen)
}

fn tell(limits: &Limits, before: &Before, now: &Reading) {
    let where_and_what = if limits.real_files > 0 {
        format!(
            "listed: {} files, {}",
            now.listed_files,
            size(now.listed_bytes)
        )
    } else {
        format!(
            "test volume: {} files, {}",
            count(now.volume_files),
            size(now.volume_used)
        )
    };
    let files = match (before.files, now.real_files) {
        (Some(was), Some(is)) => format!(", {} files ({})", count(is), change(was, is, count)),
        _ => String::new(),
    };
    say!(
        "disk-guard: {} s left | {where_and_what}, written {}, {} helpers | real disk: {} free ({}){files}",
        limits.seconds.saturating_sub(now.elapsed.as_secs()),
        size(now.written),
        now.helpers,
        size(now.real_free),
        change(before.free, now.real_free, size),
    );
}

/// Everything on the test volume that is not the system's, up to `most`.
fn count_files(volume: &Path, most: u64) -> u64 {
    let mut found = 0;
    let mut folders = vec![volume.to_owned()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let is_system =
                folder == volume && NOT_FROM_TEST.iter().any(|n| entry.file_name() == *n);
            found += u64::from(!is_system);
            if found >= most {
                return found;
            }
            let own_temp = folder == volume && entry.file_name() == "tmp";
            if (!is_system || own_temp) && entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push(entry.path());
            }
        }
    }
    found
}

/// Size of the build folder, by walking it. Stops when it is clearly too much.
pub fn build_size() -> u64 {
    let mut bytes = 0;
    let mut folders = vec![ledger::code_dir().join("target")];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                folders.push(entry.path());
            } else {
                bytes += sys::allocated(&meta);
            }
        }
        if bytes > limits::BUILD * 2 {
            break;
        }
    }
    bytes
}

/// Shows what the test prints, up to [`MOST_OUTPUT`] in all.
fn forward_output(child: &mut Child) {
    let shown = Arc::new(AtomicU64::new(0));
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|p| Box::new(p) as _),
        child.stderr.take().map(|p| Box::new(p) as _),
    ];
    for mut pipe in pipes.into_iter().flatten() {
        let shown = Arc::clone(&shown);
        thread::spawn(move || {
            let mut buffer = [0; 8192];
            while let Ok(n @ 1..) = pipe.read(&mut buffer) {
                let before = shown.fetch_add(n as u64, Ordering::Relaxed);
                if before < MOST_OUTPUT {
                    let _ = std::io::stdout().write_all(&buffer[..n]);
                    if before + n as u64 >= MOST_OUTPUT {
                        say!("\ndisk-guard: the test prints too much; the rest is not shown");
                    }
                }
            }
        });
    }
}

/// A second, tiny process that cleans up if the guard itself is killed. It waits
/// on a pipe, which the system closes when the guard is gone.
struct Watchdog(Child);

impl Watchdog {
    fn start() -> Result<Watchdog, String> {
        let me = std::env::current_exe().map_err(|e| format!("the guard's own path: {e}"))?;
        let mut command = Command::new(me);
        command
            .arg("watchdog")
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        sys::apart(&mut command)
            .spawn()
            .map(Watchdog)
            .map_err(|e| format!("the watchdog did not start: {e}"))
    }

    fn dismiss(&mut self) {
        if let Some(mut pipe) = self.0.stdin.take() {
            let _ = pipe.write_all(b"done\n");
        }
        let _ = self.0.wait();
    }
}

pub fn be_watchdog() {
    let mut line = String::new();
    let _ = BufReader::new(std::io::stdin()).read_line(&mut line);
    if line.trim() == "done" {
        return;
    }
    // The lock of a guard that was just killed can take a moment to go.
    for _ in 0..100 {
        if !matches!(place::look(&sys::place()), Found::Busy) {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if let Err(e) = clean_earlier() {
        say!("disk-guard: {e}");
    }
}
