//! When a run may start, and when it must end. Numbers in, verdict out:
//! nothing here touches a disk, so every case can be tried with made-up ones.

use std::fmt;
use std::time::Duration;

use crate::limits::{self, Limits};
use crate::text::{count, size};

/// The real disk before the run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Before {
    pub free: u64,
    /// `None` where the system has no cheap file count (Windows).
    pub files: Option<u64>,
}

/// One look at everything during a run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reading {
    pub elapsed: Duration,
    pub real_free: u64,
    pub real_files: Option<u64>,
    /// Files and folders on the test volume, without those of the system.
    pub volume_files: u64,
    pub volume_used: u64,
    /// Bytes written for the run: making the volume, the test and its helpers.
    pub written: u64,
    /// Helper programs seen so far, without the test itself.
    pub helpers: u64,
    /// What the test made on the real disk, in the mode that allows it.
    pub listed_files: u64,
    pub listed_bytes: u64,
    /// The test volume is no longer where it was.
    pub volume_gone: bool,
    /// Ctrl-C, or the system asked the guard to end.
    pub interrupted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Interrupted,
    VolumeGone,
    Time(u64),
    Files(u64),
    Written(u64),
    Helpers(u64),
    ListedFiles(u64),
    ListedBytes(u64),
    RealLost(u64),
    RealGained(u64),
}

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stop::Interrupted => write!(f, "it was interrupted"),
            Stop::VolumeGone => write!(f, "the test volume disappeared"),
            Stop::Time(s) => write!(f, "it ran longer than {s} seconds"),
            Stop::Files(n) => write!(f, "it had {} files on the test volume", count(*n)),
            Stop::Written(b) => write!(f, "it wrote {}", size(*b)),
            Stop::Helpers(n) => write!(f, "it started {n} helper programs"),
            Stop::ListedFiles(n) => write!(f, "it had {n} files on the real disk"),
            Stop::ListedBytes(b) => write!(f, "it had {} on the real disk", size(*b)),
            Stop::RealLost(b) => write!(f, "the real disk lost {}, whatever the cause", size(*b)),
            Stop::RealGained(n) => {
                write!(
                    f,
                    "the real disk gained {} files, whatever the cause",
                    count(*n)
                )
            }
        }
    }
}

/// The first reason to end the run now, if there is one.
pub fn judge(limits: &Limits, before: &Before, now: &Reading) -> Option<Stop> {
    let lost = before.free.saturating_sub(now.real_free);
    let gained = match (before.files, now.real_files) {
        (Some(was), Some(is)) => is.saturating_sub(was),
        _ => 0,
    };
    let bytes = now.written.max(now.volume_used);
    if now.interrupted {
        Some(Stop::Interrupted)
    } else if now.volume_gone {
        Some(Stop::VolumeGone)
    } else if lost > limits::STOP_LOST {
        Some(Stop::RealLost(lost))
    } else if gained > limits::STOP_GAINED {
        Some(Stop::RealGained(gained))
    } else if now.volume_files > limits.files {
        Some(Stop::Files(now.volume_files))
    } else if bytes > limits.run_bytes {
        Some(Stop::Written(bytes))
    } else if now.listed_files > limits.real_files {
        Some(Stop::ListedFiles(now.listed_files))
    } else if now.listed_bytes > limits.real_bytes {
        Some(Stop::ListedBytes(now.listed_bytes))
    } else if now.helpers > limits.helpers {
        Some(Stop::Helpers(now.helpers))
    } else if now.elapsed > Duration::from_secs(limits.seconds) {
        Some(Stop::Time(limits.seconds))
    } else {
        None
    }
}

/// Whether a run may start at all.
pub fn may_start(free: u64, total: u64, build: u64, job_left: u64) -> Result<(), String> {
    if free < limits::START_FREE {
        return Err(format!(
            "only {} are free, and a disk test needs 50 GB",
            size(free)
        ));
    }
    if u128::from(free) * 100 < u128::from(total) * u128::from(limits::START_FREE_PERCENT) {
        return Err(format!(
            "only {} of {} are free, less than 10%",
            size(free),
            size(total)
        ));
    }
    if build > limits::BUILD {
        return Err(format!(
            "the build folder has {}: run `cargo clean` first",
            size(build)
        ));
    }
    if job_left < limits::RUN_BYTES {
        return Err(format!(
            "this job may write only {} more, and one run may need {}",
            size(job_left),
            size(limits::RUN_BYTES)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{GB, MIB, Wish, limits};

    fn case(change: impl Fn(&mut Reading)) -> Option<Stop> {
        let limits = limits("J1.12", Wish::default()).unwrap();
        let before = Before {
            free: 600 * GB,
            files: Some(3_000_000),
        };
        let mut now = Reading {
            real_free: 600 * GB,
            real_files: Some(3_000_000),
            ..Reading::default()
        };
        change(&mut now);
        judge(&limits, &before, &now)
    }

    #[test]
    fn a_quiet_run_goes_on() {
        assert_eq!(case(|_| ()), None);
        assert_eq!(case(|r| r.volume_files = 10_000), None);
        assert_eq!(case(|r| r.elapsed = Duration::from_secs(300)), None);
        assert_eq!(case(|r| r.helpers = 10), None);
        assert_eq!(case(|r| r.written = 512 * MIB), None);
    }

    #[test]
    fn every_limit_ends_the_run() {
        assert_eq!(case(|r| r.volume_files = 10_001), Some(Stop::Files(10_001)));
        assert_eq!(
            case(|r| r.written = 512 * MIB + 1),
            Some(Stop::Written(512 * MIB + 1))
        );
        assert_eq!(
            case(|r| r.volume_used = 513 * MIB),
            Some(Stop::Written(513 * MIB))
        );
        assert_eq!(case(|r| r.helpers = 11), Some(Stop::Helpers(11)));
        assert_eq!(
            case(|r| r.elapsed = Duration::from_millis(300_001)),
            Some(Stop::Time(300))
        );
        assert_eq!(case(|r| r.listed_files = 11), Some(Stop::ListedFiles(11)));
        assert_eq!(
            case(|r| r.listed_bytes = MIB + 1),
            Some(Stop::ListedBytes(MIB + 1))
        );
        assert_eq!(case(|r| r.volume_gone = true), Some(Stop::VolumeGone));
        assert_eq!(case(|r| r.interrupted = true), Some(Stop::Interrupted));
    }

    #[test]
    fn a_change_of_the_real_disk_ends_the_run_whatever_the_cause() {
        assert_eq!(case(|r| r.real_free = 598 * GB), None);
        assert_eq!(
            case(|r| r.real_free = 598 * GB - 1),
            Some(Stop::RealLost(2 * GB + 1))
        );
        assert_eq!(case(|r| r.real_files = Some(3_100_000)), None);
        assert_eq!(
            case(|r| r.real_files = Some(3_100_001)),
            Some(Stop::RealGained(100_001))
        );
    }

    #[test]
    fn a_clean_up_elsewhere_or_a_missing_count_does_not_end_it() {
        assert_eq!(case(|r| r.real_free = 700 * GB), None);
        assert_eq!(case(|r| r.real_files = Some(10)), None);
        assert_eq!(case(|r| r.real_files = None), None);
    }

    #[test]
    fn a_run_starts_only_with_room() {
        assert!(may_start(600 * GB, 1000 * GB, 0, 5 * GB).is_ok());
        assert!(may_start(50 * GB, 500 * GB, 0, 5 * GB).is_ok());
        assert!(may_start(50 * GB - 1, 256 * GB, 0, 5 * GB).is_err());
        assert!(may_start(99 * GB, 1000 * GB, 0, 5 * GB).is_err());
        assert!(may_start(600 * GB, 1000 * GB, 3 * GB + 1, 5 * GB).is_err());
        assert!(may_start(600 * GB, 1000 * GB, 0, 512 * MIB).is_ok());
        assert!(may_start(600 * GB, 1000 * GB, 0, 512 * MIB - 1).is_err());
    }
}
