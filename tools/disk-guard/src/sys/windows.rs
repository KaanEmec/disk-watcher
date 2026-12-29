//! Windows has no test volume before J8.1: making one needs admin rights once. Until
//! then only runs with a list of files on the real disk work here.
//!
//! A job object holds the test and all its helpers. Windows ends them by itself
//! when the guard is gone, because the guard has the only handle.

use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::mem;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAndIoAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

use super::{Space, Writable, tool};
use crate::limits::HELPERS;

pub const HAS_VOLUME: bool = false;

pub fn place() -> PathBuf {
    std::env::temp_dir().join("disk-watcher-test")
}

pub fn real_disk() -> PathBuf {
    std::env::temp_dir()
}

pub fn space(path: &Path) -> io::Result<Space> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut total, mut all_free) = (0, 0, 0);
    // SAFETY: the path ends with zero, and the three numbers are valid for the call.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut all_free) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Space {
        free,
        total,
        used: total.saturating_sub(all_free),
        files: None,
    })
}

pub fn allocated(meta: &std::fs::Metadata) -> u64 {
    meta.len()
}

/// The place is in the user's own Temp folder, which others cannot write to.
pub fn is_mine(_: &std::fs::Metadata) -> bool {
    true
}

const NO_VOLUME: &str = "there is no test volume on Windows yet";

pub fn make_volume(_: &Path, _: &Path, _: bool) -> Result<(), String> {
    Err(NO_VOLUME.into())
}

pub fn is_mounted(_: &Path) -> bool {
    false
}

pub fn attached(_: &Path) -> Result<Vec<String>, String> {
    Err(NO_VOLUME.into())
}

pub fn remove_volume(_: &Path) -> Result<(), String> {
    Err(NO_VOLUME.into())
}

/// Test tasks that were left in Task Scheduler.
pub fn left_in_system() -> Result<Vec<String>, String> {
    let list = tool(
        Command::new("schtasks").args(["/query", "/fo", "csv", "/nh"]),
        30,
    )?;
    Ok(list
        .lines()
        .filter_map(|line| line.split(',').next())
        .filter(|name| name.contains("disk-watcher-test"))
        .map(|name| format!("the scheduled task {name}"))
        .collect())
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_event(_: u32) -> i32 {
    INTERRUPTED.store(true, Ordering::Relaxed);
    1
}

pub fn watch_interrupts() {
    // SAFETY: the handler only stores to an atomic.
    unsafe { SetConsoleCtrlHandler(Some(on_event), 1) };
}

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

pub fn apart(command: &mut Command) -> &mut Command {
    command.creation_flags(CREATE_NEW_PROCESS_GROUP)
}

struct Job(HANDLE);

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by this value alone.
        unsafe { CloseHandle(self.0) };
    }
}

impl Job {
    fn new() -> io::Result<Job> {
        // SAFETY: both arguments may be null: no name, usual rights, not inherited.
        let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Job(handle);
        // SAFETY: a plain C struct of numbers, for which zero is valid.
        let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
        limit.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        // The starter, the test, its helpers, and one more that shows it is too many.
        limit.BasicLimitInformation.ActiveProcessLimit = HELPERS as u32 + 3;
        // SAFETY: the pointer and the size belong to `limit`.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limit).cast(),
                mem::size_of_val(&limit) as u32,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(job)
        }
    }

    fn numbers(&self) -> JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION {
        // SAFETY: a plain C struct of numbers, for which zero is valid.
        let mut out: JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION = unsafe { mem::zeroed() };
        // SAFETY: the pointer and the size belong to `out`; the length may be null.
        unsafe {
            QueryInformationJobObject(
                self.0,
                JobObjectBasicAndIoAccountingInformation,
                (&raw mut out).cast(),
                mem::size_of_val(&out) as u32,
                ptr::null_mut(),
            );
        }
        out
    }
}

pub struct Tree(Job);

impl Tree {
    /// The test is started by a second guard process, `enter`, which waits until it
    /// is in the job. So the test cannot start a helper outside of it.
    pub fn start(
        program: &[OsString],
        _writable: Writable,
        prepare: impl FnOnce(&mut Command),
    ) -> Result<(Tree, Child), String> {
        let fail = |e: io::Error| format!("the test did not start: {e}");
        let job = Job::new().map_err(fail)?;
        let me = std::env::current_exe().map_err(fail)?;
        let mut command = Command::new(me);
        command.arg("enter").args(program);
        prepare(&mut command);
        let mut child = apart(command.stdin(Stdio::piped())).spawn().map_err(fail)?;
        // SAFETY: both handles are open.
        if unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle()) } == 0 {
            let e = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(fail(e));
        }
        if let Some(mut pipe) = child.stdin.take() {
            pipe.write_all(b"go\n").map_err(fail)?;
        }
        Ok((Tree(job), child))
    }

    /// Nothing to write down: Windows ends the job together with the guard.
    pub fn look(&mut self) -> Vec<String> {
        Vec::new()
    }

    pub fn over(&mut self, child: &mut Child) -> io::Result<Option<i32>> {
        Ok(child.try_wait()?.map(|status| status.code().unwrap_or(1)))
    }

    pub fn name(&self) -> String {
        "in a job object".into()
    }

    pub fn helpers(&self) -> u64 {
        u64::from(self.0.numbers().BasicInfo.TotalProcesses).saturating_sub(2)
    }

    /// Counts everything that is written, also to pipes and the network.
    pub fn written(&self) -> u64 {
        self.0.numbers().IoInfo.WriteTransferCount
    }

    pub fn end(&mut self) -> Result<u64, String> {
        let running = || u64::from(self.0.numbers().BasicInfo.ActiveProcesses);
        let first = running();
        // SAFETY: the handle is open.
        unsafe { TerminateJobObject(self.0.0, 1) };
        let started = Instant::now();
        while running() > 0 {
            if started.elapsed() > Duration::from_secs(10) {
                return Err(format!("{} programs of the test do not end", running()));
            }
            thread::sleep(Duration::from_millis(20));
        }
        Ok(first)
    }
}

pub fn end_noted(_: &[String]) -> Result<u64, String> {
    Ok(0)
}

/// The process between the guard and the test. See [`Tree::start`].
pub fn enter(args: Vec<OsString>) -> u8 {
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
    let Some((program, args)) = args.split_first().filter(|_| line.trim() == "go") else {
        return 1;
    };
    match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .status()
    {
        Ok(status) => u8::from(!status.success()),
        Err(e) => {
            println!("the test did not start: {e}");
            1
        }
    }
}
