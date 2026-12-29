//! `disk-watcher status`: what it sees, and whether the watcher itself is well. Writes nothing.

use watcher_detect::{Caps, Level};
use watcher_report::text::{count, duration, local_time, size};

use crate::memory::Memory;
use crate::places::{Now, Places};
use crate::{SYSTEM, commands, starter, store, tick};

/// Two checks may fall out while the Mac is busy.
const LATE: u64 = 3 * 60;
/// How long something that is over is still worth telling.
const RECENT: u64 = 24 * 3600;

/// What can be wrong with the watcher itself.
#[derive(Default)]
struct Health {
    installed: bool,
    running: bool,
    /// Seconds awake since the last check.
    since_check: Option<u64>,
    settings: Vec<String>,
}

fn problems(h: &Health, m: &Memory, now: &Now) -> Vec<String> {
    let recent = |time: u64| now.time.saturating_sub(time) < RECENT;
    let mut list = Vec::new();
    if !h.installed {
        list.push("It is not installed, so nothing is checked. Run: disk-watcher install".into());
    } else if !h.running {
        list.push(format!(
            "{SYSTEM} does not start the checks: its job is missing. Run: disk-watcher install"
        ));
    }
    match h.since_check {
        Some(late) if late > LATE => {
            list.push(format!("The last check was {} ago.", duration(late)));
        }
        None if h.installed => list.push("There was no check yet.".into()),
        _ => {}
    }
    if let Some(why) = &m.untold {
        list.push(format!("Messages cannot be shown: {why}"));
    }
    if let Some((time, why)) = m.damaged.as_ref().filter(|(time, _)| recent(*time)) {
        list.push(format!("{why} ({})", local_time(*time, now.offset)));
    }
    if m.changes_restarted.is_some_and(recent) {
        list.push(if cfg!(windows) {
            "The change history of Windows has a gap, so some new files were not counted.".into()
        } else {
            "The change history of macOS began anew, so a closer look may miss folders for a day."
                .into()
        });
    }
    if m.looks_failed > 0 {
        list.push(format!(
            "The closer look did not finish {} times in a row. Warnings come without a folder.",
            m.looks_failed
        ));
    }
    list.extend(h.settings.iter().cloned());
    list
}

pub fn run(p: &Places) -> bool {
    let now = p.now();
    let mut memory = Memory::load(p, &now);
    let settings = store::read_small(&p.settings());
    let (caps, bad_settings) = Caps::parse(&settings);
    let mut health = Health {
        installed: p.job.exists(),
        running: starter::running(p),
        since_check: memory.check.map(|c| match c.boot == now.boot {
            true => now.awake.saturating_sub(c.awake),
            false => now.awake,
        }),
        settings: bad_settings,
    };

    match memory.check {
        Some(c) => println!("Last check: {}", local_time(c.time, now.offset)),
        None => println!("Last check: never"),
    }
    println!("History since: {}", local_time(memory.began, now.offset));
    if let Some(until) = commands::paused_until(p, now.time) {
        let until = local_time(until, now.offset);
        println!("Paused until {until}. Urgent messages still come.");
    }

    println!("\nNOW");
    let volumes = p.volumes().unwrap_or_default();
    if volumes.is_empty() {
        health.settings.push("No disk to watch was found.".into());
    }
    #[cfg_attr(target_os = "macos", expect(unused_mut))]
    for mut v in volumes {
        #[cfg(windows)]
        memory.count_files(&mut v, &now);
        #[cfg(target_os = "macos")]
        let files = format!("{} files", count(v.files));
        #[cfg(windows)]
        let files = match v.files {
            Some(_) => "new files are counted",
            None => "new files cannot be counted here",
        };
        println!(
            "{}: {} free of {}, {files}",
            v.root.display(),
            size(v.free),
            size(v.total)
        );
        if let (Some(space), Some(files)) = memory.state.usual(&v.id) {
            let (space, files) = (size(space), count(files));
            println!("  Usually at most {space} lost and {files} files added in a day.");
        }
        // Judged in memory only: a look at the status changes nothing.
        let reading = tick::reading(&v, &now);
        let open = memory.state.check(&v.id, &reading, &caps).open;
        for finding in &open {
            let level = match finding.level {
                Level::Noted => "Noted",
                Level::Warning => "Warning",
                Level::Urgent => "URGENT",
            };
            println!("  {level}: {}", tick::text(finding, &reading));
        }
        if open.is_empty() {
            println!("  Nothing unusual.");
        }
    }

    let log = store::read(&p.log(), usize::MAX);
    let lines: Vec<&str> = log.lines().collect();
    if !lines.is_empty() {
        println!("\nLATELY");
        for line in &lines[lines.len().saturating_sub(3)..] {
            println!("{line}");
        }
    }
    println!("\nCAPS");
    if settings.is_empty() {
        println!("There is no settings file, so the defaults apply.");
    }
    commands::show_caps(&caps);

    let problems = problems(&health, &memory, &now);
    if !problems.is_empty() {
        println!("\nPROBLEMS");
        for problem in &problems {
            println!("- {problem}");
        }
    }
    problems.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::tests::NOW;

    #[test]
    fn each_problem_is_named() {
        let well = Health {
            installed: true,
            running: true,
            since_check: Some(60),
            ..Health::default()
        };
        assert!(problems(&well, &Memory::default(), &NOW).is_empty());

        let ill = Health {
            running: false,
            since_check: Some(2 * 3600),
            ..well
        };
        let memory = Memory {
            damaged: Some((NOW.time, "The history was damaged.".into())),
            changes_restarted: Some(NOW.time),
            looks_failed: 3,
            untold: Some("macOS did not show the message".into()),
            ..Memory::default()
        };
        let text = problems(&ill, &memory, &NOW).join("\n");
        for part in [
            "job is missing",
            "2 hours ago",
            "did not show",
            "history was damaged",
            if cfg!(windows) {
                "has a gap"
            } else {
                "change history of macOS"
            },
            "3 times in a row",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }
}
