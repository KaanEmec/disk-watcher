use std::collections::HashMap;
use std::ffi::{CStr, CString, OsString, c_int, c_void};
use std::fs::File;
use std::io;
use std::mem;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::{Space, Writable, tool};
use crate::limits::VOLUME;

/// This system can make a test volume without admin rights.
pub const HAS_VOLUME: bool = true;

pub fn place() -> PathBuf {
    PathBuf::from("/private/tmp/disk-watcher-test")
}

pub fn real_disk() -> PathBuf {
    PathBuf::from("/System/Volumes/Data")
}

fn statfs(path: &Path) -> io::Result<libc::statfs> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a plain C struct of numbers and arrays, for which zero is valid.
    let mut out: libc::statfs = unsafe { mem::zeroed() };
    // SAFETY: both pointers are valid for the length of the call.
    match unsafe { libc::statfs(path.as_ptr(), &mut out) } {
        0 => Ok(out),
        _ => Err(io::Error::last_os_error()),
    }
}

pub fn space(path: &Path) -> io::Result<Space> {
    let s = statfs(path)?;
    let block = u64::from(s.f_bsize);
    Ok(Space {
        free: s.f_bavail * block,
        total: s.f_blocks * block,
        used: s.f_blocks.saturating_sub(s.f_bfree) * block,
        files: Some(s.f_files.saturating_sub(s.f_ffree)),
    })
}

/// Space that a file really takes on the disk.
pub fn allocated(meta: &std::fs::Metadata) -> u64 {
    meta.blocks() * 512
}

pub fn is_mine(meta: &std::fs::Metadata) -> bool {
    // SAFETY: no arguments, cannot fail.
    meta.uid() == unsafe { libc::getuid() }
}

// --- the test volume -------------------------------------------------------

/// The image is a plain file of fixed size that starts empty: it takes space only
/// where something is written, and can never be larger. `hdiutil create` would write
/// all 256 MB each time.
pub fn make_volume(image: &Path, point: &Path, browse: bool) -> Result<(), String> {
    let fail = |e: io::Error| format!("the image of the test volume: {e}");
    let file = File::options()
        .write(true)
        .create_new(true)
        .open(image)
        .map_err(fail)?;
    file.set_len(VOLUME).map_err(fail)?;
    drop(file);
    tool(attach().arg("-nomount").arg(image), 60)?;
    // Only a device that the system itself names as this image is ever formatted.
    // Real disks belong to root, so the system would refuse them as well.
    let devices = attached(image)?;
    let [device] = devices.as_slice() else {
        return Err(format!(
            "the image has {} devices instead of one",
            devices.len()
        ));
    };
    let mut format = Command::new("/sbin/newfs_apfs");
    tool(format.args(["-v", "disk-watcher-test", device]), 60)?;
    remove_volume(image)?;
    let mut mount = attach();
    if !browse {
        mount.arg("-nobrowse");
    }
    mount.args(["-owners", "on", "-mountpoint"]).arg(point);
    tool(mount.arg(image), 60)?;
    if is_mounted(point) {
        Ok(())
    } else {
        Err("the test volume was not mounted".into())
    }
}

fn attach() -> Command {
    let mut command = Command::new("/usr/bin/hdiutil");
    command.args([
        "attach",
        "-quiet",
        "-imagekey",
        "diskimage-class=CRawDiskImage",
    ]);
    command
}

pub fn is_mounted(point: &Path) -> bool {
    statfs(point).is_ok_and(|s| {
        // SAFETY: the system ends the name with a zero byte.
        let name = unsafe { CStr::from_ptr(s.f_mntonname.as_ptr()) };
        name.to_bytes() == point.as_os_str().as_bytes()
    })
}

/// The devices on which `image` is attached, from what `hdiutil info` prints.
fn devices_of(image: &Path, info: &str) -> Vec<String> {
    let mut devices = Vec::new();
    for section in info.split("================================================") {
        let is_ours = section.lines().any(|line| {
            line.strip_prefix("image-path")
                .and_then(|rest| rest.split_once(':'))
                .is_some_and(|(_, path)| Path::new(path.trim()) == image)
        });
        let device = section.lines().find(|line| line.starts_with("/dev/disk"));
        if let (true, Some(line)) = (is_ours, device) {
            devices.extend(line.split_whitespace().next().map(str::to_owned));
        }
    }
    devices
}

pub fn attached(image: &Path) -> Result<Vec<String>, String> {
    let info = tool(Command::new("/usr/bin/hdiutil").arg("info"), 30)?;
    Ok(devices_of(image, &info))
}

/// Takes the volume away, whether or not something still uses it.
pub fn remove_volume(image: &Path) -> Result<(), String> {
    for round in 1.. {
        let devices = attached(image)?;
        if devices.is_empty() {
            return Ok(());
        }
        if round > 5 {
            return Err(format!(
                "the test volume is still attached as {}",
                devices.join(", ")
            ));
        }
        for device in devices {
            let mut detach = Command::new("/usr/bin/hdiutil");
            detach.args(["detach", "-quiet", &device]);
            if round > 1 {
                detach.arg("-force");
                thread::sleep(Duration::from_millis(300));
            }
            // The next round looks again, so a failure here is not lost.
            let _ = tool(&mut detach, 60);
        }
    }
    unreachable!()
}

/// Test jobs that were left in launchd.
pub fn left_in_system() -> Result<Vec<String>, String> {
    let list = tool(Command::new("/bin/launchctl").arg("list"), 30)?;
    Ok(list
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .filter(|label| label.contains("disk-watcher-test"))
        .map(|label| format!("the launchd job {label}"))
        .collect())
}

// --- Ctrl-C ----------------------------------------------------------------

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

pub fn watch_interrupts() {
    let handler: extern "C" fn(c_int) = on_signal;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
        // SAFETY: the handler only stores to an atomic.
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
}

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// Keeps a program out of the guard's group: it does not get the guard's Ctrl-C,
/// and does not end with the guard.
pub fn apart(command: &mut Command) -> &mut Command {
    command.process_group(0)
}

// --- processes -------------------------------------------------------------

/// A process number is used again later, so the start time belongs to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Id {
    pid: i32,
    start: u64,
}

#[derive(Clone, Copy)]
struct Process {
    id: Id,
    parent: i32,
    group: i32,
}

/// `None` when it has ended, or belongs to someone else.
fn process(pid: i32) -> Option<Process> {
    // SAFETY: a plain C struct of numbers and arrays, for which zero is valid.
    let mut info: libc::proc_bsdinfo = unsafe { mem::zeroed() };
    let size = mem::size_of::<libc::proc_bsdinfo>() as c_int;
    let out = (&raw mut info).cast::<c_void>();
    // SAFETY: `out` points to `size` bytes that may be written.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, out, size) };
    (got == size && info.pbi_status != libc::SZOMB).then(|| Process {
        id: Id {
            pid,
            start: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
        },
        parent: info.pbi_ppid as i32,
        group: info.pbi_pgid as i32,
    })
}

fn all_processes() -> Vec<Process> {
    let mut pids = vec![0i32; 16_384];
    let size = mem::size_of_val(pids.as_slice()) as c_int;
    // SAFETY: the buffer is valid for `size` bytes.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(n).unwrap_or(0));
    pids.into_iter()
        .filter(|pid| *pid > 1)
        .filter_map(process)
        .collect()
}

/// Bytes written by one process so far, to any disk.
fn written(pid: i32) -> u64 {
    // SAFETY: a plain C struct of numbers, for which zero is valid.
    let mut info: libc::rusage_info_v4 = unsafe { mem::zeroed() };
    let out = (&raw mut info).cast::<libc::rusage_info_t>();
    // SAFETY: the buffer has the layout that this flavour asks for.
    match unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, out) } {
        0 => info.ri_diskio_byteswritten.max(info.ri_logical_writes),
        _ => 0,
    }
}

fn kill(id: Id) {
    if process(id.pid).is_some_and(|p| p.id == id) {
        // SAFETY: the number was just checked to belong to a process of the test.
        unsafe { libc::kill(id.pid, libc::SIGKILL) };
    }
}

/// The test and every program it started.
pub struct Tree {
    root: Id,
    seen: HashMap<Id, u64>,
}

impl Tree {
    /// Starts the test so that the system itself refuses it to write anywhere but
    /// in `writable` (a folder with all it contains, or single paths).
    pub fn start(
        program: &[OsString],
        writable: Writable,
        prepare: impl FnOnce(&mut Command),
    ) -> Result<(Tree, Child), String> {
        let mut command = Command::new("/usr/bin/sandbox-exec");
        for (i, path) in writable.paths().iter().enumerate() {
            let mut define = OsString::from(format!("P{i}="));
            define.push(path);
            command.arg("-D").arg(define);
        }
        command.arg("-p").arg(profile(&writable)).args(program);
        prepare(&mut command);
        let most_processes = all_processes().len() as u64 + 100;
        let limits = [
            (libc::RLIMIT_FSIZE, VOLUME),
            (libc::RLIMIT_CORE, 0),
            (libc::RLIMIT_NPROC, most_processes),
        ];
        // SAFETY: only calls setrlimit, which is allowed between fork and exec.
        unsafe {
            command.process_group(0).pre_exec(move || {
                for (what, most) in limits {
                    let limit = libc::rlimit {
                        rlim_cur: most,
                        rlim_max: most,
                    };
                    if libc::setrlimit(what, &limit) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("the test did not start: {e}"))?;
        let pid = child.id() as i32;
        let Some(root) = process(pid).map(|p| p.id) else {
            // Already over: nothing to follow, but its result still counts.
            return Ok((
                Tree {
                    root: Id { pid, start: 0 },
                    seen: HashMap::new(),
                },
                child,
            ));
        };
        if root.pid != pid {
            let _ = child.kill();
            return Err("the test has no process number".into());
        }
        Ok((
            Tree {
                root,
                seen: HashMap::from([(root, 0)]),
            },
            child,
        ))
    }

    /// Looks for new helpers and adds up what was written. Gives the processes
    /// that were not known before.
    pub fn look(&mut self) -> Vec<String> {
        let mut new = Vec::new();
        let all = all_processes();
        let by_pid: HashMap<i32, Id> = all.iter().map(|p| (p.id.pid, p.id)).collect();
        loop {
            let before = self.seen.len();
            for p in &all {
                let from_test = p.group == self.root.pid
                    || by_pid
                        .get(&p.parent)
                        .is_some_and(|id| self.seen.contains_key(id));
                if from_test && !self.seen.contains_key(&p.id) {
                    self.seen.insert(p.id, 0);
                    new.push(format!("{} {}", p.id.pid, p.id.start));
                }
            }
            if self.seen.len() == before {
                break;
            }
        }
        for (id, bytes) in &mut self.seen {
            if by_pid.get(&id.pid) == Some(id) {
                *bytes = written(id.pid).max(*bytes);
            }
        }
        new
    }

    /// The exit code, once the test has ended. What it wrote is read before the
    /// system forgets it, so that a very short test is counted too.
    pub fn over(&mut self, child: &mut Child) -> io::Result<Option<i32>> {
        // SAFETY: a plain C struct of numbers, for which zero is valid.
        let mut info: libc::siginfo_t = unsafe { mem::zeroed() };
        let how = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        // SAFETY: `info` is valid for the length of the call.
        if unsafe { libc::waitid(libc::P_PID, child.id(), &mut info, how) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if info.si_pid == 0 {
            return Ok(None);
        }
        let bytes = self.seen.entry(self.root).or_default();
        *bytes = written(self.root.pid).max(*bytes);
        Ok(Some(child.wait()?.code().unwrap_or(1)))
    }

    pub fn name(&self) -> String {
        format!("{} {}", self.root.pid, self.root.start)
    }

    pub fn helpers(&self) -> u64 {
        self.seen.keys().filter(|id| **id != self.root).count() as u64
    }

    pub fn written(&self) -> u64 {
        self.seen.values().sum()
    }

    /// Ends everything that is still running. Gives the number of programs that were.
    pub fn end(&mut self) -> Result<u64, String> {
        let started = Instant::now();
        let mut ended = None;
        loop {
            self.look();
            let alive: Vec<Id> = self
                .seen
                .keys()
                .copied()
                .filter(|id| is_running(*id))
                .collect();
            let ended = *ended.get_or_insert(alive.len() as u64);
            if alive.is_empty() {
                return Ok(ended);
            }
            if started.elapsed() > Duration::from_secs(10) {
                return Err(format!("{} programs of the test do not end", alive.len()));
            }
            alive.into_iter().for_each(kill);
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn is_running(id: Id) -> bool {
    process(id.pid).is_some_and(|p| p.id == id)
}

/// Ends processes that an earlier guard wrote down, if they are still the same ones.
pub fn end_noted(notes: &[String]) -> Result<u64, String> {
    let ids: Vec<Id> = notes
        .iter()
        .filter_map(|note| {
            let (pid, start) = note.split_once(' ')?;
            Some(Id {
                pid: pid.parse().ok()?,
                start: start.parse().ok()?,
            })
        })
        .filter(|id| is_running(*id))
        .collect();
    for _ in 0..100 {
        if !ids.iter().any(|id| is_running(*id)) {
            return Ok(ids.len() as u64);
        }
        ids.iter().copied().for_each(kill);
        thread::sleep(Duration::from_millis(20));
    }
    Err("a program of an earlier test does not end".into())
}

fn profile(writable: &Writable) -> String {
    let kind = match writable {
        Writable::Folder(_) => "subpath",
        Writable::Paths(_) => "literal",
    };
    let mut out = String::from("(version 1)(allow default)(deny file-write*)(allow file-write*");
    out.push_str(r#" (literal "/dev/null") (literal "/dev/zero") (literal "/dev/tty")"#);
    for i in 0..writable.paths().len() {
        out.push_str(&format!(r#" ({kind} (param "P{i}"))"#));
    }
    out.push(')');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "framework       : 700
================================================
image-path      : /Library/Simulator.dmg
/dev/disk5\tGUID_partition_scheme\t
/dev/disk5s1\t41504653\t/Library/Volumes/iOS
================================================
image-path      : /private/tmp/disk-watcher-test/volume.dmg
image-type      : read/write disk image
/dev/disk7\tGUID_partition_scheme\t
/dev/disk7s1\t41504653\t
/dev/disk8\tEF57347C\t
";

    #[test]
    fn only_the_guards_own_image_is_found() {
        let ours = Path::new("/private/tmp/disk-watcher-test/volume.dmg");
        assert_eq!(devices_of(ours, INFO), ["/dev/disk7"]);
        assert!(devices_of(Path::new("/private/tmp/other.dmg"), INFO).is_empty());
        assert!(devices_of(ours, "").is_empty());
    }

    #[test]
    fn a_test_may_write_only_where_it_is_told() {
        let folder = profile(&Writable::Folder(Path::new("/x")));
        assert!(folder.contains("(deny file-write*)"));
        assert!(folder.ends_with(r#"(subpath (param "P0")))"#));
        let paths = [PathBuf::from("/a"), PathBuf::from("/b")];
        assert!(profile(&Writable::Paths(&paths)).ends_with(r#"(literal (param "P1")))"#));
    }

    #[test]
    fn a_process_is_known_by_number_and_start() {
        let me = process(std::process::id() as i32).unwrap();
        assert!(is_running(me.id));
        assert!(!is_running(Id {
            start: me.id.start + 1,
            ..me.id
        }));
        // Neither is a process of a test, so nothing may be ended.
        assert_eq!(end_noted(&[format!("{} 1", me.id.pid), "x".into()]), Ok(0));
    }
}
