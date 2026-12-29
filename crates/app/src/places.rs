//! Where everything is, and the developer options that move it elsewhere.

use std::env;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::starter;
use crate::system::clock;
use crate::system::volumes::{self, Volume};

/// Developer options, only for tests:
/// - `DISK_WATCHER_HOME`: use this folder in place of the home folder. What starts the checks,
///   launchd or Task Scheduler, is left alone.
/// - `DISK_WATCHER_VOLUME`: watch only the volume with this path, of any size.
/// - `DISK_WATCHER_TELL`: `file` writes messages to `told.txt` beside the log, `print` prints them.
/// - `DISK_WATCHER_FASTER=60`: a second counts as a minute, but not for closer looks: they take
///   as long as ever.
pub struct Places {
    /// The real home folder, written as `~` in reports.
    pub home: PathBuf,
    pub state: PathBuf,
    pub logs: PathBuf,
    pub job: PathBuf,
    pub testing: bool,
    pub tell: Option<OsString>,
    volume: Option<OsString>,
    faster: u64,
}

pub enum Kind {
    Folder,
    File,
    /// The folder of dated reports: its files are removed by name, one by one.
    Reports,
}

impl Places {
    pub fn find() -> Result<Self, String> {
        let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let home = home.map(PathBuf::from);
        let home = home
            .filter(|h| h.is_absolute())
            .ok_or("the home folder is unknown")?;
        let other = env::var_os("DISK_WATCHER_HOME").map(PathBuf::from);
        if other.as_ref().is_some_and(|h| !h.is_absolute()) {
            return Err("DISK_WATCHER_HOME must be a full path".into());
        }
        let number = |s: String| s.parse().ok().filter(|n| (1..=100_000).contains(n));
        let testing = other.is_some();
        Ok(Self {
            testing,
            tell: env::var_os("DISK_WATCHER_TELL"),
            volume: env::var_os("DISK_WATCHER_VOLUME"),
            faster: env::var("DISK_WATCHER_FASTER")
                .ok()
                .and_then(number)
                .unwrap_or(1),
            ..Self::below(home.clone(), &other.unwrap_or(home))
        })
    }

    pub fn below(home: PathBuf, root: &Path) -> Self {
        #[cfg(target_os = "macos")]
        let (state, logs, job) = {
            let library = root.join("Library");
            (
                library.join("Application Support/disk-watcher"),
                library.join("Logs/disk-watcher"),
                library.join(format!("LaunchAgents/{}.plist", starter::NAME)),
            )
        };
        #[cfg(windows)]
        let (state, logs, job) = {
            let state = root.join(r"AppData\Local\disk-watcher");
            let job = state.join("task.xml");
            (state.clone(), state.join("reports"), job)
        };
        Self {
            home,
            state,
            logs,
            job,
            testing: false,
            tell: None,
            volume: None,
            faster: 1,
        }
    }

    /// The program for people.
    pub fn program(&self) -> PathBuf {
        self.state.join(starter::PROGRAMS[0])
    }
    /// The one for the checks. On a Mac it is the same.
    pub fn checker(&self) -> PathBuf {
        self.state
            .join(starter::PROGRAMS[starter::PROGRAMS.len() - 1])
    }
    /// Two files that are written in turn.
    pub fn memory(&self, number: u64) -> PathBuf {
        self.state
            .join(["history-a.txt", "history-b.txt"][(number % 2) as usize])
    }
    pub fn settings(&self) -> PathBuf {
        self.state.join("settings.txt")
    }
    pub fn paused(&self) -> PathBuf {
        self.state.join("pause.txt")
    }
    /// The last closer look that came to its end.
    pub fn looked(&self) -> PathBuf {
        self.state.join("look.txt")
    }
    pub fn check_lock(&self) -> PathBuf {
        self.state.join("check.lock")
    }
    pub fn look_lock(&self) -> PathBuf {
        self.state.join("look.lock")
    }
    /// Which process holds the window of a message.
    pub fn window(&self, urgent: bool) -> PathBuf {
        self.state.join(if urgent {
            "message-urgent.txt"
        } else {
            "message-warning.txt"
        })
    }
    pub fn log(&self) -> PathBuf {
        self.logs.join("disk-watcher.log")
    }
    pub fn latest(&self) -> PathBuf {
        self.logs.join("latest.txt")
    }
    pub fn reports(&self) -> PathBuf {
        self.logs
            .join(if cfg!(windows) { "earlier" } else { "reports" })
    }

    /// Everything this program ever creates, folders before what is in them. Install, uninstall
    /// and the tests use this list: what is not in it must not be created.
    pub fn created(&self) -> Vec<(PathBuf, Kind, &'static str)> {
        use Kind::{File, Folder, Reports};
        let mut all = vec![
            (self.state.clone(), Folder, "folder"),
            (self.program(), File, "this program"),
            (self.memory(0), File, "history"),
            (
                self.memory(1),
                File,
                "history, written in turn with the other",
            ),
            (self.settings(), File, "your caps"),
            (self.paused(), File, "until when it is paused"),
            (self.looked(), File, "the last closer look"),
            (self.window(false), File, "which Warning is on the screen"),
            (
                self.window(true),
                File,
                "which Urgent message is on the screen",
            ),
            (self.check_lock(), File, "keeps two checks apart"),
            (self.look_lock(), File, "keeps two closer looks apart"),
            (self.logs.clone(), Folder, "folder"),
            (self.log(), File, "log"),
            (store_old(&self.log()), File, "older log"),
            (self.latest(), File, "the latest report"),
            (self.reports(), Reports, "folder with the last reports"),
            (
                self.job.clone(),
                File,
                "tells the system to start a check every minute",
            ),
        ];
        if self.checker() != self.program() {
            let about = "the same program, for checks without a window";
            all.insert(2, (self.checker(), File, about));
        }
        all
    }

    pub fn volumes(&self) -> io::Result<Vec<Volume>> {
        match &self.volume {
            Some(path) => volumes::at(Path::new(path)).map(|v| vec![v]),
            None => volumes::watched(&self.home),
        }
    }

    pub fn now(&self) -> Now {
        let time = clock::time();
        Now {
            time,
            clock: clock::with_sleep() * self.faster,
            awake: clock::awake(),
            boot: clock::boot(),
            changes: changes(),
            offset: clock::offset(time) / 60,
        }
    }

    /// Waits this long, or shorter in a faster test.
    pub fn wait(&self, time: Duration) {
        std::thread::sleep(time / self.faster as u32);
    }
}

/// The position in the change history of the main disk.
#[cfg(target_os = "macos")]
fn changes() -> u64 {
    crate::system::events::position()
}

#[cfg(windows)]
fn changes() -> u64 {
    let end = volumes::system_root().and_then(|root| crate::system::journal::position(&root));
    end.map_or(0, |end| end.next)
}

pub fn store_old(log: &Path) -> PathBuf {
    log.with_extension("old.log")
}

/// All clocks at one moment.
#[derive(Clone, Copy, Debug, Default)]
pub struct Now {
    /// Seconds since 1970, for people.
    pub time: u64,
    pub clock: u64,
    pub awake: u64,
    pub boot: u64,
    /// Position in the change history of the system.
    pub changes: u64,
    /// Minutes that local time is ahead of UTC.
    pub offset: i32,
}
