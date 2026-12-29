//! The limits of the disk safety rules.
//!
//! They are written here as plain numbers on purpose: no option, file or
//! environment variable can raise them. An option can only ask for less.

pub const MIB: u64 = 1024 * 1024;
pub const GB: u64 = 1_000_000_000;

/// Size of the one test volume. It is a fixed-size image and cannot grow.
pub const VOLUME: u64 = 256 * MIB;
/// Files in one run, unless the job is allowed more.
pub const FILES: u64 = 10_000;
/// Empty files in one run, for the few jobs in [`MANY_FILES`].
pub const FILES_MANY: u64 = 50_000;
/// Bytes written in one run, and in all runs of one job.
pub const RUN_BYTES: u64 = 2 * VOLUME;
pub const JOB_BYTES: u64 = 5 * GB;
pub const SECONDS: u64 = 300;
/// Helper programs that a test may start in one run.
pub const HELPERS: u64 = 10;

/// The real disk needs this much free space before a run may start.
pub const START_FREE: u64 = 50 * GB;
pub const START_FREE_PERCENT: u64 = 10;
/// A run ends when the real disk changes more than this, whatever the cause.
pub const STOP_LOST: u64 = 2 * GB;
pub const STOP_GAINED: u64 = 100_000;

/// Size of the build folder above which no test starts.
pub const BUILD: u64 = 3 * GB;

/// Jobs that may make [`FILES_MANY`] empty files in a run.
const MANY_FILES: [&str; 7] = ["J1.8", "J1.12", "J3.2", "J3.6", "J7.3", "J9.2", "J9.5"];
/// Jobs that may touch the real disk: files and bytes in all.
const REAL_DISK: [(&str, u64, u64); 5] = [
    ("J1.1", 51, 11 * MIB),
    ("J1.9", 100, 50 * MIB),
    ("J1.10", 10, 50 * MIB),
    ("J1.12", 10, MIB),
    // The owner allowed 100 files and 50 MB for all its runs together. This is what is left.
    ("J9.2", 16, 9_000_000),
];

/// Jobs for which the owner raised [`JOB_BYTES`], each with its decision in `wiki/decisions.md`.
const RAISED: [(&str, u64); 1] = [("J1.12", 12_500_000_000)]; // D-10

/// What all runs of one job together may write.
pub fn job_bytes(job: &str) -> u64 {
    RAISED
        .iter()
        .find(|(j, _)| *j == job)
        .map_or(JOB_BYTES, |(_, bytes)| *bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub files: u64,
    pub seconds: u64,
    pub run_bytes: u64,
    pub helpers: u64,
    pub real_files: u64,
    pub real_bytes: u64,
}

/// What an option asks for. Nothing asked for means the usual limit.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wish {
    pub files: Option<u64>,
    pub seconds: Option<u64>,
    /// The test works with a list of files on the real disk, not on a test volume.
    pub real: bool,
}

/// `J` and two numbers, as in the roadmap.
pub fn is_job(job: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit());
    job.strip_prefix('J')
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(epic, n)| number(epic) && number(n))
}

pub fn limits(job: &str, wish: Wish) -> Result<Limits, String> {
    if !is_job(job) {
        return Err(format!(
            "'{job}' is not a job of the roadmap, such as J1.12"
        ));
    }
    let most_files = if MANY_FILES.contains(&job) {
        FILES_MANY
    } else {
        FILES
    };
    let real = match (wish.real, REAL_DISK.iter().find(|(j, ..)| *j == job)) {
        (false, _) => None,
        (true, Some(r)) => Some(r),
        (true, None) => return Err(format!("{job} may not make files on the real disk")),
    };
    Ok(Limits {
        files: at_most("files", wish.files, FILES.min(most_files), most_files)?,
        seconds: at_most("seconds", wish.seconds, SECONDS, SECONDS)?,
        run_bytes: real.map_or(RUN_BYTES, |r| RUN_BYTES.min(r.2 * 4)),
        helpers: HELPERS,
        real_files: real.map_or(0, |r| r.1),
        real_bytes: real.map_or(0, |r| r.2),
    })
}

fn at_most(what: &str, wish: Option<u64>, usual: u64, most: u64) -> Result<u64, String> {
    match wish {
        None => Ok(usual),
        Some(0) => Err(format!("--{what} must be at least 1")),
        Some(n) if n > most => Err(format!(
            "--{what} {n} is above the limit of {most} for this job"
        )),
        Some(n) => Ok(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wish_can_only_ask_for_less() {
        let ask = |job, files, seconds| {
            limits(
                job,
                Wish {
                    files,
                    seconds,
                    real: false,
                },
            )
        };
        assert_eq!(ask("J2.9", None, None).unwrap().files, 10_000);
        assert_eq!(ask("J2.9", Some(10), Some(5)).unwrap().files, 10);
        assert!(ask("J2.9", Some(10_001), None).is_err());
        assert!(ask("J2.9", None, Some(301)).is_err());
        assert!(ask("J2.9", Some(0), None).is_err());
        assert!(ask("J2.9", None, Some(0)).is_err());
    }

    #[test]
    fn only_named_jobs_get_many_files_and_only_when_asked() {
        assert_eq!(limits("J1.12", Wish::default()).unwrap().files, 10_000);
        let many = Wish {
            files: Some(50_000),
            ..Wish::default()
        };
        assert_eq!(limits("J1.12", many).unwrap().files, 50_000);
        assert!(limits("J1.2", many).is_err());
        let more = Wish {
            files: Some(50_001),
            ..Wish::default()
        };
        assert!(limits("J1.12", more).is_err());
    }

    #[test]
    fn the_real_disk_is_closed_for_most_jobs() {
        let real = Wish {
            real: true,
            ..Wish::default()
        };
        assert!(limits("J2.9", real).is_err());
        assert_eq!(limits("J1.9", Wish::default()).unwrap().real_files, 0);
        assert_eq!(limits("J1.9", real).unwrap().real_files, 100);
        assert_eq!(limits("J1.12", real).unwrap().run_bytes, 4 * MIB);
        for (_, files, bytes) in REAL_DISK {
            assert!(files <= 100 && bytes <= 50 * MIB);
        }
    }

    #[test]
    fn only_one_job_may_write_more() {
        assert_eq!(job_bytes("J1.12"), 12_500_000_000);
        assert_eq!(job_bytes("J1.1"), JOB_BYTES);
        assert_eq!(job_bytes("J2.9"), JOB_BYTES);
    }

    #[test]
    fn a_job_must_look_like_one() {
        for good in ["J1.12", "J10.3"] {
            assert!(is_job(good));
        }
        for bad in [
            "", "J1", "J.1", "J1.", "1.12", "J1.x", "J1.1.1", "J1.1 ", "J1.9999",
        ] {
            assert!(!is_job(bad), "{bad}");
        }
    }
}
