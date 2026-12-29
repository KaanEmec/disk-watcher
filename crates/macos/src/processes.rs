//! Which processes write, and who started them. Reads only names, start times and counters,
//! and the open files of the few that write most. Never arguments or the environment: they can
//! hold secrets.

use std::collections::HashMap;
use std::ffi::{CStr, OsStr, OsString, c_int, c_void};
use std::mem;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use watcher_report::Writer;

/// Only for this many of the top writers the open files are listed.
const LOOK_INTO: usize = 3;
const MOST_OPEN_FILES: usize = 5;
const MOST_PARENTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Process {
    parent: i32,
    /// On the clock of the processor. With the number it names a process for good.
    /// 0 for the processes of others: not readable.
    start: u64,
    /// `None` for the processes of others.
    written: Option<Written>,
}

/// Bytes since the start of the process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Written {
    /// Handed to the file system. Counts at once, but misses files changed through memory.
    asked: u64,
    /// Really sent to the disk, often seconds later.
    sent: u64,
}

type Sample = HashMap<i32, Process>;

/// Takes two samples `apart` from each other and compares them. The one that wrote most comes
/// first. The counters of the system's processes and of other users stay hidden.
pub fn writers(apart: Duration) -> Vec<Writer> {
    let before = sample();
    thread::sleep(apart);
    let after = sample();
    let mut groups = join(&before, &after, name);
    for (writer, pids) in groups.iter_mut().take(LOOK_INTO) {
        let mut files: Vec<(i64, PathBuf)> = pids.iter().flat_map(|pid| open_files(*pid)).collect();
        // The one that was changed last is the most likely one.
        files.sort_unstable_by(|a, b| b.cmp(a));
        files.dedup();
        writer.open_files = files
            .into_iter()
            .take(MOST_OPEN_FILES)
            .map(|f| f.1)
            .collect();
    }
    groups.into_iter().map(|(writer, _)| writer).collect()
}

/// Joins what was written in between by name and parents, so that a hundred short helpers of
/// one program are one line. Knows nothing of the system, so that a test can feed it.
fn join(before: &Sample, after: &Sample, name: impl Fn(i32) -> String) -> Vec<(Writer, Vec<i32>)> {
    let mut groups: HashMap<(String, Vec<String>), (Writer, Vec<i32>)> = HashMap::new();
    for (pid, process) in after {
        // One that was not there before has written everything since.
        let old = before.get(pid).filter(|old| old.start == process.start);
        let old = old.and_then(|old| old.written).unwrap_or_default();
        let new = process.written.unwrap_or_default();
        // Neither counter sees everything, so the larger one counts.
        let bytes = new
            .asked
            .saturating_sub(old.asked)
            .max(new.sent.saturating_sub(old.sent));
        if bytes == 0 {
            continue;
        }
        let key = (
            name(*pid),
            parents(after, *pid).into_iter().map(&name).collect(),
        );
        let (writer, pids) = groups.entry(key).or_default();
        writer.count += 1;
        writer.bytes += bytes;
        pids.push(*pid);
    }
    let mut groups: Vec<_> = groups
        .into_iter()
        .map(|((name, parents), (writer, pids))| {
            let writer = Writer {
                name,
                parents,
                ..writer
            };
            (writer, pids)
        })
        .collect();
    groups
        .sort_unstable_by(|(a, _), (b, _)| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    groups
}

/// From the nearest parent upwards, without `launchd`, which is above everything.
fn parents(all: &Sample, pid: i32) -> Vec<i32> {
    let mut chain = Vec::new();
    let mut child = all[&pid];
    while child.parent > 1 && chain.len() < MOST_PARENTS {
        // A parent that is younger than its child is another process with a number used again.
        let Some(parent) = all
            .get(&child.parent)
            .filter(|p| child.start == 0 || p.start <= child.start)
        else {
            break;
        };
        chain.push(child.parent);
        child = *parent;
    }
    chain
}

fn sample() -> Sample {
    // SAFETY: a null buffer asks for the number only.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) }.max(0) as usize + 100;
    let mut pids = vec![0_i32; n];
    let size = (n * mem::size_of::<i32>()) as c_int;
    // SAFETY: the buffer is as large as `size` says.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) }.max(0) as usize;
    pids.truncate(n);
    pids.into_iter()
        .filter_map(|pid| Some((pid, look(pid)?)))
        .collect()
}

fn look(pid: i32) -> Option<Process> {
    // The short form works for the processes of all users.
    let short: libc::proc_bsdshortinfo = info(pid, libc::PROC_PIDT_SHORTBSDINFO, 0)?;
    // SAFETY: a plain C struct of numbers, for which zero is valid.
    let mut used: libc::rusage_info_v4 = unsafe { mem::zeroed() };
    let out = (&raw mut used).cast::<libc::rusage_info_t>();
    // SAFETY: `used` is the struct that this version asks for.
    let readable = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, out) } == 0;
    Some(Process {
        parent: short.pbsi_ppid as i32,
        start: used.ri_proc_start_abstime,
        written: readable.then_some(Written {
            asked: used.ri_logical_writes,
            sent: used.ri_diskio_byteswritten,
        }),
    })
}

fn info<T>(pid: i32, what: c_int, arg: u64) -> Option<T> {
    // SAFETY: used only for plain C structs of numbers and arrays, for which zero is valid.
    let mut out: T = unsafe { mem::zeroed() };
    let size = mem::size_of::<T>() as c_int;
    // SAFETY: the buffer is as large as `size` says.
    let got = unsafe { libc::proc_pidinfo(pid, what, arg, (&raw mut out).cast(), size) };
    (got == size).then_some(out)
}

/// The name of the program file. A process may give itself any other name.
fn name(pid: i32) -> String {
    name_of(&program(pid)).unwrap_or_else(|| "a program that has ended".into())
}

/// Empty when there is no such process.
fn program(pid: i32) -> PathBuf {
    let mut path = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let size = path.len() as u32;
    // SAFETY: the buffer is as large as `size` says.
    let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), size) }.max(0) as usize;
    PathBuf::from(OsStr::from_bytes(&path[..n]))
}

/// Whether it is another process of this program. By name: the installed one and a newer one that
/// removes or replaces it are not the same file.
pub fn is_another_of_this_program(pid: i32) -> bool {
    let name = |pid| {
        let short: Option<libc::proc_bsdshortinfo> = info(pid, libc::PROC_PIDT_SHORTBSDINFO, 0);
        short.map(|s| s.pbsi_comm)
    };
    let own = std::process::id() as i32;
    pid != own && name(pid).is_some_and(|other| Some(other) == name(own))
}

/// Some programs are called by their version, as in `claude/versions/2.1.0`: then the first
/// folder above with a real name counts.
fn name_of(program: &Path) -> Option<String> {
    let is_version = |s: &str| s.starts_with(|c: char| c.is_ascii_digit()) && s.contains('.');
    let names = program
        .ancestors()
        .filter_map(|p| Some(p.file_name()?.to_string_lossy()));
    let mut names = names.skip_while(|s| is_version(s) || s == "versions" || s == "bin");
    names.next().map(|s| s.into_owned())
}

/// The files that a process has open for writing, with the time of their last change.
fn open_files(pid: i32) -> Vec<(i64, PathBuf)> {
    const MOST: usize = 4096;
    // SAFETY: a plain C struct of two numbers, for which zero is valid.
    let mut list: Vec<libc::proc_fdinfo> = vec![unsafe { mem::zeroed() }; MOST];
    let one = mem::size_of::<libc::proc_fdinfo>();
    let size = (MOST * one) as c_int;
    // SAFETY: the buffer is as large as `size` says.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            list.as_mut_ptr().cast(),
            size,
        )
    };
    list.truncate(got.max(0) as usize / one);
    list.iter()
        .filter(|open| open.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
        .filter_map(|open| open_file(pid, open.proc_fd))
        .collect()
}

fn open_file(pid: i32, number: i32) -> Option<(i64, PathBuf)> {
    const WITH_PATH: c_int = 2;
    const FOR_WRITING: u32 = 2;
    const PLAIN_FILE: c_int = 1;
    // SAFETY: a plain C struct of numbers and arrays, for which zero is valid.
    let mut file: OpenFile = unsafe { mem::zeroed() };
    let size = mem::size_of::<OpenFile>() as c_int;
    // SAFETY: the buffer is as large as `size` says.
    let got = unsafe { proc_pidfdinfo(pid, number, WITH_PATH, (&raw mut file).cast(), size) };
    let about = &file.file.vip_vi;
    if got != size || file.flags & FOR_WRITING == 0 || about.vi_type != PLAIN_FILE {
        return None;
    }
    // SAFETY: the system ends the path with a zero, inside the 1024 bytes of the array.
    let path = unsafe { CStr::from_ptr(file.file.vip_path.as_ptr().cast()) };
    let path = PathBuf::from(OsString::from_vec(path.to_bytes().to_vec()));
    Some((about.vi_stat.vst_mtime, path))
}

/// `struct vnode_fdinfowithpath` of `sys/proc_info.h`.
#[repr(C)]
struct OpenFile {
    flags: u32,
    status: u32,
    offset: i64,
    kind: i32,
    guard: u32,
    file: libc::vnode_info_path,
}

unsafe extern "C" {
    fn proc_pidfdinfo(
        pid: c_int,
        number: c_int,
        what: c_int,
        out: *mut c_void,
        size: c_int,
    ) -> c_int;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(parent: i32, start: u64, written: u64) -> Process {
        Process {
            parent,
            start,
            written: Some(Written {
                asked: written,
                sent: 0,
            }),
        }
    }

    fn name(pid: i32) -> String {
        match pid {
            2 => "Terminal",
            3 => "login",
            4 => "agent",
            10..30 => "compile",
            _ => "other",
        }
        .into()
    }

    #[test]
    fn helpers_with_the_same_parents_are_one_line() {
        let mut before = Sample::from([
            (2, process(1, 10, 500)),
            // Belongs to root: no start, no counter.
            (
                3,
                Process {
                    parent: 2,
                    start: 0,
                    written: None,
                },
            ),
            (4, process(3, 30, 1_000)),
        ]);
        let mut after = before.clone();
        after.insert(4, process(3, 30, 1_050));
        for pid in 10..30 {
            after.insert(pid, process(4, 40, 100));
        }
        // Its number was used before by another process, which had written more.
        before.insert(10, process(1, 5, 9_000));

        let found: Vec<Writer> = join(&before, &after, name)
            .into_iter()
            .map(|g| g.0)
            .collect();
        let parents = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(
            found,
            [
                Writer {
                    name: "compile".into(),
                    parents: parents(&["agent", "login", "Terminal"]),
                    count: 20,
                    bytes: 2_000,
                    ..Writer::default()
                },
                Writer {
                    name: "agent".into(),
                    parents: parents(&["login", "Terminal"]),
                    count: 1,
                    bytes: 50,
                    ..Writer::default()
                },
            ]
        );
    }

    #[test]
    fn only_other_processes_of_this_program_may_be_ended() {
        let own = std::process::id() as i32;
        for pid in [own, 1, 0, -1, i32::MAX] {
            assert!(!is_another_of_this_program(pid), "{pid}");
        }
    }

    #[test]
    fn a_reused_number_is_not_a_parent() {
        let all = Sample::from([(4, process(1, 50, 0)), (10, process(4, 40, 0))]);
        assert_eq!(parents(&all, 10), []);
    }

    #[test]
    fn a_version_is_not_a_name() {
        let of = |path: &str| name_of(Path::new(path)).unwrap();
        assert_eq!(of("/opt/share/claude/versions/2.1.0"), "claude");
        assert_eq!(of("/usr/local/bin/python3.12"), "python3.12");
    }
}
