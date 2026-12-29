//! `disk-watcher`: one small program that is started, does one thing and ends.

mod closer;
mod commands;
mod install;
mod look;
mod memory;
mod places;
#[cfg_attr(target_os = "macos", path = "launchd.rs")]
#[cfg_attr(windows, path = "task_scheduler.rs")]
mod starter;
mod status;
mod store;
mod tell;
mod tick;

use std::process::ExitCode;

use places::Places;
#[cfg(target_os = "macos")]
use watcher_macos as system;
#[cfg(windows)]
use watcher_windows as system;

/// For sentences about the system.
const SYSTEM: &str = if cfg!(windows) { "Windows" } else { "macOS" };

/// Something needs attention, or the command could not do its work.
pub const TROUBLE: u8 = 1;
const WRONG_USE: u8 = 2;

const HELP: &str = "\
disk-watcher warns early when something fills your disk. It only watches: it never deletes,
moves or stops anything, and never uses the network.

  disk-watcher status                    what it sees now, its caps and its problems
  disk-watcher report                    show the latest report
  disk-watcher report --path             only say where it is
  disk-watcher report --prompt           only the text for a coding agent
  disk-watcher report --copy             copy that text to the clipboard
  disk-watcher check                     check now
  disk-watcher check --look              and measure which folders grew
  disk-watcher caps                      show every cap
  disk-watcher caps space-day 150GB      change one (default: back to its default)
  disk-watcher caps default              all back to their defaults
  disk-watcher pause 2h                  no Warnings for a while, at most 24h; Urgent ones still come
  disk-watcher resume                    end the pause
  disk-watcher test-message [--urgent]   show a message, to see that they arrive
  disk-watcher install [--dry-run]       install or update; --dry-run only lists what it would do
  disk-watcher uninstall [--keep-reports] [--dry-run]

Exit codes: 0 all is well, 1 something needs attention or failed, 2 the command was not understood.
";

/// A person may cut the text short, as in `status | head`. That is no crash.
#[cfg(target_os = "macos")]
fn allow_a_cut() {
    // SAFETY: the system's own way to handle this signal, set before any thread starts.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

#[cfg(windows)]
fn allow_a_cut() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |about| {
        let text = about.payload().downcast_ref::<String>();
        if text.is_some_and(|t| t.starts_with("failed printing to stdout")) {
            std::process::exit(0);
        }
        usual(about);
    }));
}

/// The system starts no other check while this one runs, so one that hangs must end. It takes 10
/// seconds at most, and 5 more for each message.
#[cfg(target_os = "macos")]
fn end_in_time() {
    // SAFETY: only a number. The signal ends this process.
    unsafe { libc::alarm(50) };
}

#[cfg(windows)]
fn end_in_time() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(50));
        std::process::exit(TROUBLE.into());
    });
}

/// Both programs are this one.
pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let places = match Places::find() {
        Ok(places) => places,
        Err(why) => {
            eprintln!("disk-watcher: {why}");
            return ExitCode::from(TROUBLE);
        }
    };
    let p = &places;
    if !matches!(args.first(), Some(&("tick" | "look" | "message"))) {
        allow_a_cut();
    }
    let done = match args.as_slice() {
        ["tick"] => {
            end_in_time();
            tick::run(p);
            Ok(true)
        }
        ["look", rest @ ..] => Ok(closer::run(p, rest)),
        ["message", level, title, text, rest @ ..] => {
            Ok(tell::window(p, level, title, text, rest == ["--report"]))
        }
        ["status"] => Ok(status::run(p)),
        ["caps", rest @ ..] => commands::caps(p, rest),
        ["report", rest @ ..] if rest.iter().all(|a| commands::REPORT.contains(a)) => {
            commands::report(p, rest)
        }
        ["check"] => commands::check(p, false),
        ["check", "--look"] => commands::check(p, true),
        ["pause"] => commands::pause(p, "1h"),
        ["pause", time] => commands::pause(p, time),
        ["resume"] => commands::resume(p),
        ["test-message"] => commands::test_message(p, false),
        ["test-message", "--urgent"] => commands::test_message(p, true),
        ["install"] => install::install(p, false),
        ["install", "--dry-run"] => install::install(p, true),
        ["uninstall", rest @ ..]
            if rest
                .iter()
                .all(|a| ["--keep-reports", "--dry-run"].contains(a)) =>
        {
            let has = |option| rest.contains(&option);
            install::uninstall(p, has("--keep-reports"), has("--dry-run"))
        }
        ["help" | "--help" | "-h"] => {
            print!("{HELP}");
            Ok(true)
        }
        _ => {
            eprint!("{HELP}");
            return ExitCode::from(WRONG_USE);
        }
    };
    match done {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(TROUBLE),
        Err(why) => {
            eprintln!("disk-watcher: {why}");
            ExitCode::from(TROUBLE)
        }
    }
}
