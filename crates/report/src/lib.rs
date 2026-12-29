//! Turns what was found into words. Nothing here calls the system.
//!
//! The app builds an [`Incident`] once, then asks [`message`], [`report`], [`short_report`]
//! or [`prompt`] for the words.

use std::path::PathBuf;

pub mod folders;
mod message;
mod prompt;
mod report;
pub mod suspect;
pub mod text;

pub use message::message;
pub use prompt::prompt;
pub use report::{report, short_report};

/// What kind of trouble it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum What {
    /// A cap on lost space was passed.
    #[default]
    Space,
    /// A cap or limit on added files was passed.
    Files,
    LowSpace,
    FullSoon,
    /// No trouble: the user asked what grew.
    Nothing,
}

/// The plain facts of a finding. The app fills them; `None` is written as "unknown".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub what: What,
    pub urgent: bool,
    /// Bytes lost, files added, or for low space the bytes that are left.
    pub amount: u64,
    /// The cap or limit that was passed, in the same unit.
    pub limit: u64,
    /// When the growth began and when it was noticed, in seconds since 1970.
    pub since: u64,
    pub detected: u64,
    pub free_before: Option<u64>,
    pub free_now: Option<u64>,
    pub files_before: Option<u64>,
    pub files_now: Option<u64>,
    /// The most that is usual in a day here, in the unit of `amount`.
    pub usual: Option<u64>,
    pub minutes_left: Option<u64>,
    pub volume: PathBuf,
    /// One sentence that says how to change the cap. Empty for limits that cannot be changed.
    pub change_cap: String,
    /// What to add to UTC to get local time.
    pub utc_offset_minutes: i32,
    /// Free space or file count no longer moves.
    pub stopped: bool,
}

/// One incident, ready to be put into words.
#[derive(Clone, Debug)]
pub struct Incident {
    pub facts: Facts,
    pub home: PathBuf,
    /// The folders to look at, the most important first.
    pub places: Vec<folders::Place>,
    /// The likely processes, the most likely first. Empty means unknown.
    pub suspects: Vec<suspect::Suspect>,
    pub missing: Vec<String>,
}

impl Incident {
    pub fn new(facts: Facts, measured: &Measured, writers: &[Writer], home: PathBuf) -> Self {
        let places = folders::choose(&measured.folders, &home, facts.what == What::Files);
        let suspects = suspect::suspects(writers, &places, facts.stopped);
        let missing = measured.missing.clone();
        Self {
            facts,
            home,
            places,
            suspects,
            missing,
        }
    }

    /// Bytes of free space that went since the growth began.
    fn lost(&self) -> Option<u64> {
        let f = &self.facts;
        match (f.free_before, f.free_now) {
            (Some(before), Some(now)) => Some(before.saturating_sub(now)),
            _ => (f.what == What::Space).then_some(f.amount),
        }
    }
}

/// What was measured in one folder since the growth began. It counts the files directly in
/// the folder, not those in its subfolders, so that no file is counted twice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    /// Files created since then, and the space they really take.
    pub new_files: u64,
    pub new_used: u64,
    /// Older files that were changed since then: growth unknown.
    pub changed_files: u64,
    pub changed_bytes: u64,
    /// A few names: the largest and the newest.
    pub examples: Vec<PathBuf>,
}

/// The result of measuring folders. Always honest about what is missing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Measured {
    pub folders: Vec<Folder>,
    /// Why this is not everything, in plain words. Empty when it is.
    pub missing: Vec<String>,
}

/// Processes with the same name and parents that wrote while being watched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Writer {
    pub name: String,
    /// From the nearest parent upwards.
    pub parents: Vec<String>,
    pub count: u32,
    /// Bytes written during the two samples.
    pub bytes: u64,
    /// Files it has open for writing, if the system tells.
    pub open_files: Vec<PathBuf>,
    /// The bytes may have gone to pipes as well, so alone they say little.
    pub mixed: bool,
}

#[cfg(all(test, unix))]
mod tests;
#[cfg(all(test, windows))]
mod windows_tests;
