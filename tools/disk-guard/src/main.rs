//! Runs one disk test at a time, inside fixed limits, and leaves nothing behind.
//! The rules are in `wiki/procedures/disk-safety.md` of the project.

mod ledger;
mod limits;
mod place;
mod rules;
mod run;
mod sys;
mod text;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use place::Found;
use run::{Ending, Order};
use text::{count, size};

/// Like `println!`, but a reader that has gone away does not stop a clean-up.
#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, $($arg)*);
        let _ = out.flush();
    }};
}

const HELP: &str = "\
disk-guard run --job J1.2 [--files N] [--seconds N] [--real PATH]... -- PROGRAM [ARGUMENTS]
    Runs one test on a new test volume of 256 MB, then removes everything.
    --files, --seconds   lower the limits; they cannot be raised
    --real PATH          no volume: the test may make exactly these new files on the
                         real disk (only the jobs that are allowed to)
    --browse             do not hide the volume, so that macOS keeps a change history of it
disk-guard check         Lists anything left behind, the build folder, and all runs by job
disk-guard clean         Removes what a run left that was cut off

The program runs in the test volume; its path is in DISK_GUARD. Nothing else can be written.
Ends with 0 (test fine), 1 (test failed), 2 (refused), 3 (stopped by the guard), 4 (not clean).";

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let result = match args.next().as_ref().and_then(|a| a.to_str()) {
        Some("run") => order(args)
            .and_then(|order| run::run(&order))
            .map(|ending| match ending {
                Ending::Itself(0) => 0,
                Ending::Itself(_) => 1,
                Ending::Stopped => 3,
                Ending::NotClean => 4,
            }),
        Some("check") => check(),
        Some("clean") => run::clean_earlier().map(|cleaned| {
            if !cleaned {
                say!("disk-guard: there was nothing to clean");
            }
            0
        }),
        Some("watchdog") => {
            run::be_watchdog();
            Ok(0)
        }
        #[cfg(windows)]
        Some("enter") => Ok(sys::enter(args.collect())),
        _ => {
            say!("{HELP}");
            Ok(2)
        }
    };
    ExitCode::from(result.unwrap_or_else(|e| {
        say!("disk-guard: refused: {e}");
        2
    }))
}

fn order(mut args: impl Iterator<Item = OsString>) -> Result<Order, String> {
    let mut order = Order {
        job: String::new(),
        files: None,
        seconds: None,
        real: Vec::new(),
        browse: false,
        pretend_lost: 0,
        pretend_gained: 0,
        program: Vec::new(),
    };
    while let Some(arg) = args.next() {
        let name = arg.to_string_lossy().into_owned();
        if name == "--" {
            order.program = args.collect();
            break;
        }
        if name == "--browse" {
            order.browse = true;
            continue;
        }
        let value = args.next().ok_or(format!("{name} needs a value"))?;
        let text = value
            .to_str()
            .ok_or(format!("the value of {name} is not readable text"))?;
        let number = || {
            text.parse::<u64>()
                .map_err(|_| format!("{name} needs a whole number"))
        };
        match name.as_str() {
            "--job" => order.job = text.to_owned(),
            "--files" => order.files = Some(number()?),
            "--seconds" => order.seconds = Some(number()?),
            "--real" => order.real.push(PathBuf::from(&value)),
            "--pretend-lost" => order.pretend_lost = number()?,
            "--pretend-gained" => order.pretend_gained = number()?,
            _ => return Err(format!("{name} is not an option; see `disk-guard help`")),
        }
    }
    Ok(order)
}

fn check() -> Result<u8, String> {
    let mut left = Vec::new();
    match place::look(&sys::place()) {
        Found::Nothing => {}
        Found::Busy => return Err("a disk test is running now; check again after it".into()),
        Found::Foreign(what) => left.push(format!("{what} (not the guard's; look at it yourself)")),
        Found::Left(place, notes) => left.push(format!(
            "{} from a run of {} that was cut off (`disk-guard clean` removes it)",
            place.dir().display(),
            notes.job
        )),
    }
    if sys::HAS_VOLUME {
        let devices = sys::attached(&sys::place().join("volume.dmg"))?;
        left.extend(
            devices
                .into_iter()
                .map(|d| format!("a test volume, attached as {d}")),
        );
    }
    let real = ledger::real().map_err(|e| format!("the list of real files: {e}"))?;
    left.extend(
        real.iter()
            .filter(|p| std::fs::symlink_metadata(p).is_ok())
            .map(|p| format!("{} on the real disk", p.display())),
    );
    left.extend(sys::left_in_system()?);

    let disk = sys::real_disk();
    let space = sys::space(&disk).map_err(|e| format!("{}: {e}", disk.display()))?;
    let files = space
        .files
        .map_or(String::new(), |n| format!(", {} files", count(n)));
    say!(
        "real disk: {} free of {}{files}",
        size(space.free),
        size(space.total)
    );
    let build = run::build_size();
    let verdict = if build > limits::BUILD {
        "TOO MUCH, run `cargo clean`"
    } else {
        "fine"
    };
    say!(
        "build folder: {} of at most {}: {verdict}",
        size(build),
        size(limits::BUILD)
    );
    let entries = ledger::entries().map_err(|e| format!("the list of runs: {e}"))?;
    let mut jobs: Vec<&str> = entries.iter().map(|e| e.job.as_str()).collect();
    jobs.sort_unstable();
    jobs.dedup();
    for job in jobs {
        let runs = entries.iter().filter(|e| e.job == job);
        let (n, files, bytes) = runs.fold((0, 0, 0), |(n, f, b), e| {
            (n + 1, e.files.max(f), e.bytes + b)
        });
        say!(
            "{job}: {n} runs, most files {}, written {} of at most {}",
            count(files),
            size(bytes),
            size(limits::job_bytes(job))
        );
    }
    if left.is_empty() {
        say!("nothing is left behind");
        Ok(0)
    } else {
        say!("LEFT BEHIND:");
        left.iter().for_each(|l| say!("  - {l}"));
        Ok(4)
    }
}
