//! The commands for people, except `status` and `install`. Each returns whether all is well.

use std::thread::sleep;
use std::time::Duration;

use watcher_detect::Caps;
use watcher_report::text::{local_time, size};

use crate::closer;
use crate::memory::Memory;
use crate::places::Places;
use crate::{store, tell, tick};

/// Whether all is well, or why it did not work.
pub type Done = Result<bool, String>;

pub const REPORT: [&str; 3] = ["--path", "--prompt", "--copy"];
/// The line in a report after which the prompt begins.
const PROMPT: &str = "\nPROMPT FOR A CODING AGENT\n\n";

const LONGEST_PAUSE: u64 = 24 * 3600;

pub fn caps(p: &Places, args: &[&str]) -> Done {
    let (mut caps, problems) = Caps::parse(&store::read_small(&p.settings()));
    match args {
        [] => {
            for problem in &problems {
                println!("{problem}");
            }
            show_caps(&caps);
            println!("\nChange one:  disk-watcher caps space-day 150GB");
            println!("Restore it:  disk-watcher caps space-day default");
            return Ok(problems.is_empty());
        }
        ["default"] => caps = Caps::default(),
        [_] => return Err("a value is missing, for example: caps space-day 150GB".into()),
        [name, value @ ..] => caps.set(name, &value.join(" "))?,
    }
    store::prepare(p).map_err(|e| format!("the settings folder cannot be made: {e}"))?;
    let text = caps.render();
    store::replace(&p.settings(), &text, &text)
        .map_err(|e| format!("the settings could not be saved: {e}"))?;
    show_caps(&caps);
    println!("\nThe next check uses them.");
    Ok(true)
}

pub fn show_caps(caps: &Caps) {
    for cap in caps.list() {
        let value = match &cap.changed {
            Some(value) => format!("{value}   (default: {})", cap.default),
            None => cap.default.into(),
        };
        println!("  {:<17} {}\n  {:<17} {value}", cap.name, cap.about, "");
    }
}

pub fn report(p: &Places, args: &[&str]) -> Done {
    let has = |option| args.contains(&option);
    if has("--path") {
        println!("{}", p.latest().display());
        return Ok(true);
    }
    let text = store::read_report(p);
    let text = text.trim_end();
    if text.is_empty() || text == store::NO_REPORT.trim_end() {
        return Err("there is no report yet. To make one: disk-watcher check --look".into());
    }
    if !has("--prompt") && !has("--copy") {
        println!("{text}");
        return Ok(true);
    }
    let prompt = prompt_of(text).ok_or("the latest report is a short one without a prompt")?;
    if has("--copy") {
        copy(prompt).map_err(|e| format!("the clipboard did not take it: {e}"))?;
        println!("The prompt is on the clipboard. Paste it into a coding agent.");
    } else {
        println!("{prompt}");
    }
    Ok(true)
}

/// For the button of a message. Prints nothing: whoever started the message no longer listens.
pub fn copy_prompt(p: &Places) -> bool {
    prompt_of(&store::read_report(p)).is_some_and(|text| copy(text).is_ok())
}

fn prompt_of(report: &str) -> Option<&str> {
    // No file name can hold this: line breaks in names are written as text.
    report
        .split_once(PROMPT)
        .map(|(_, prompt)| prompt.trim_end())
}

#[cfg(windows)]
fn copy(text: &str) -> std::io::Result<()> {
    crate::system::clipboard::copy(text)
}

#[cfg(target_os = "macos")]
fn copy(text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new("/usr/bin/pbcopy")
        .env("LC_CTYPE", "UTF-8")
        .stdin(Stdio::piped())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .map(|mut to| to.write_all(text.as_bytes()));
    let status = child.wait()?;
    written.unwrap_or(Ok(()))?;
    match status.success() {
        true => Ok(()),
        false => Err(std::io::Error::other("the program for it failed")),
    }
}

pub fn check(p: &Places, look: bool) -> Done {
    let Some(seen) = tick::run(p) else {
        println!("Another check is running. Try again in a moment.");
        return Ok(false);
    };
    if seen.is_empty() {
        return Err("no disk to watch was found".into());
    }
    let mut well = true;
    for s in &seen {
        println!("{}: {} free", s.volume.root.display(), size(s.volume.free));
        for finding in &s.open {
            println!("  {}", tick::text(finding, &s.reading));
        }
        if s.open.is_empty() {
            println!("  Nothing unusual.");
        }
        well &= s.open.is_empty();
    }
    if look {
        println!("Looking closer, at most 30 seconds ...");
        // This check may have started one itself. Two at once are refused.
        let running = Memory::load(p, &p.now()).waiting.filter(|w| w.id != 0);
        // The disk with the worst trouble, or else the main one.
        let s = seen.iter().max_by_key(|s| s.open.first().map(|f| f.level));
        let s = s.filter(|s| !s.open.is_empty()).unwrap_or(&seen[0]);
        let request = closer::asked(&s.volume, &s.reading, s.open.first());
        let done = match running {
            Some(w) => (0..350).any(|_| {
                sleep(Duration::from_millis(100));
                closer::finished(p) == Some(w.id)
            }),
            None => request.run().map_err(|e| e.to_string())?,
        };
        if !done {
            return Err("the closer look did not finish, or another one is running".into());
        }
        println!("Done. To read it: disk-watcher report");
    }
    Ok(well)
}

pub fn pause(p: &Places, time: &str) -> Done {
    let seconds = seconds(time)
        .filter(|s| (60..=LONGEST_PAUSE).contains(s))
        .ok_or("use a time from 1m to 24h, for example: disk-watcher pause 2h")?;
    let now = p.now();
    let until = now.time + seconds;
    store::prepare(p)
        .and_then(|()| store::overwrite(&p.paused(), &format!("until {until}\n")))
        .map_err(|e| format!("the pause could not be saved: {e}"))?;
    println!("Paused until {}.", local_time(until, now.offset));
    println!("Urgent messages still come: they mean that the disk is nearly full.");
    println!("To end the pause: disk-watcher resume");
    Ok(true)
}

pub fn resume(p: &Places) -> Done {
    if p.paused().exists() {
        store::overwrite(&p.paused(), "").map_err(|e| format!("it did not work: {e}"))?;
    }
    println!("Not paused.");
    Ok(true)
}

pub fn paused_until(p: &Places, now: u64) -> Option<u64> {
    still_paused(&store::read_small(&p.paused()), now)
}

/// The end is a time of day, so a restart does not matter. An end too far away means that the
/// clock was set back: then it does not count.
fn still_paused(text: &str, now: u64) -> Option<u64> {
    let until = text.trim().strip_prefix("until ")?.parse().ok()?;
    (now < until && until <= now + LONGEST_PAUSE).then_some(until)
}

fn seconds(text: &str) -> Option<u64> {
    let (number, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
    let unit = match unit {
        "m" => 60,
        "h" => 3600,
        _ => return None,
    };
    number.parse::<u64>().ok()?.checked_mul(unit)
}

pub fn test_message(p: &Places, urgent: bool) -> Done {
    let level = if urgent { "URGENT" } else { "Warning" };
    tell::send(
        p,
        &tell::Message {
            title: format!("disk-watcher: {level} (test)"),
            text: "This is only a test. Your disk is fine.".into(),
            incident: "test".into(),
            urgent,
            report: false,
        },
    )?;
    println!("It is on the screen now.");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use watcher_report::{Facts, Incident, Measured};

    #[test]
    fn a_pause_ends_by_itself() {
        let until = "until 1800003600\n\n\n";
        assert_eq!(still_paused(until, 1_800_000_000), Some(1_800_003_600));
        assert_eq!(still_paused(until, 1_800_003_600), None);
        assert_eq!(still_paused(until, 1_700_000_000), None);
        assert_eq!(still_paused("rubbish", 1), None);
    }

    #[test]
    fn times_are_read_and_nonsense_is_not() {
        assert_eq!(seconds("30m"), Some(1800));
        assert_eq!(seconds("24h"), Some(LONGEST_PAUSE));
        for bad in ["", "h", "2", "-1h", "2d", "99999999999999999999h", "1ü"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_prompt_in_a_report_is_exactly_the_prompt() {
        let facts = Facts::default();
        let i = Incident::new(facts, &Measured::default(), &[], "/Users/someone".into());
        let (report, prompt) = (watcher_report::report(&i), watcher_report::prompt(&i));
        assert_eq!(prompt_of(&report), Some(prompt.trim_end()));
        assert_eq!(prompt_of(&watcher_report::short_report(&i)), None);
    }
}
