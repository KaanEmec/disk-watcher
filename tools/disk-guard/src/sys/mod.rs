//! Everything that asks the operating system. One file per system, with the
//! same names in both.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(not(any(target_os = "macos", windows)))]
compile_error!("disk-guard works on macOS and Windows only");

/// What a disk or volume says about itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Space {
    pub free: u64,
    pub total: u64,
    pub used: u64,
    pub files: Option<u64>,
}

/// Where a test may write. macOS itself refuses everything else; Windows does not,
/// and there only the list, the counters and the free space are watched.
#[cfg_attr(windows, allow(dead_code))]
pub enum Writable<'a> {
    Folder(&'a Path),
    Paths(&'a [PathBuf]),
}

impl Writable<'_> {
    #[cfg(target_os = "macos")]
    fn paths(&self) -> Vec<&Path> {
        match self {
            Writable::Folder(f) => vec![f],
            Writable::Paths(p) => p.iter().map(PathBuf::as_path).collect(),
        }
    }
}

/// Runs one of the system's own programs, for at most `seconds`, and gives its output.
/// It gets its own process group, so that Ctrl-C does not cut off a clean-up.
fn tool(command: &mut Command, seconds: u64) -> Result<String, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = apart(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.take(1 << 20).read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let out = read(child.stdout.take().map(|p| Box::new(p) as _));
    let err = read(child.stderr.take().map(|p| Box::new(p) as _));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < Duration::from_secs(seconds) => {
                thread::sleep(Duration::from_millis(20));
            }
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match other {
                    Err(e) => format!("{name}: {e}"),
                    _ => format!("{name} did not end within {seconds} seconds"),
                });
            }
        }
    };
    if status.success() {
        Ok(out.join().unwrap_or_default())
    } else {
        Err(format!("{name}: {}", err.join().unwrap_or_default().trim()))
    }
}
