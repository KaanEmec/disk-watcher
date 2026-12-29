//! The quick check. `begin` and `judge` decide in memory what to do, `act` does it.
//! Nothing here lists folders or processes.

use std::path::Path;
use std::time::Duration;

use watcher_detect::{Caps, Finding, Kind, Level, Message, Reading, Reason, speak_unsaved};
use watcher_report::text::{Outside, duration, files, full_in, size};

use crate::closer::{Request, Why, finished};
use crate::memory::{Check, Memory, Waiting};
use crate::places::{Now, Places};
use crate::system::volumes::Volume;
use crate::{commands, store, tell};

/// At least this many seconds between two closer looks.
const LOOK_APART: u64 = 10 * 60;
/// A closer look that has not ended after this many seconds never will: it ends itself after 30.
const LOOK_ENDS: u64 = 40;
/// Checks that were missing for this many seconds while the Mac was awake.
const MISSED: u64 = 3600;

/// One thing to do after everything is remembered.
enum Act {
    Log(String),
    Tell(Say),
    /// Start a closer look. The message is for the user if it cannot start.
    Look(Request, Say),
}

struct Say {
    message: tell::Message,
    /// What to try again at the next check, if it cannot be shown.
    source: Source,
}

enum Source {
    Finding(String, Message),
    Waiting,
    Once,
}

pub struct Seen {
    pub volume: Volume,
    pub reading: Reading,
    pub open: Vec<Finding>,
}

/// One check. `None` when another one is running.
pub fn run(p: &Places) -> Option<Vec<Seen>> {
    let _lock = store::lock(&p.check_lock()).ok()?;
    if !p.memory(0).exists() || !p.latest().exists() {
        // A full disk may refuse it; the check goes on without.
        let _ = store::prepare(p);
    }
    let (caps, _) = Caps::parse(&store::read_small(&p.settings()));
    let mut now = p.now();
    let mut memory = Memory::load(p, &now);
    let paused = commands::paused_until(p, now.time).is_some();
    let ended = memory.waiting.as_ref().and_then(|_| finished(p));
    let mut acts = begin(&mut memory, &now, ended, paused);
    let mut seen: Vec<Seen> = Vec::new();
    // The second round, 10 seconds later, is only for volumes that need a second look.
    for round in 0..2 {
        let mut again = false;
        #[cfg_attr(target_os = "macos", expect(unused_mut))]
        for mut volume in p.volumes().unwrap_or_default() {
            #[cfg(windows)]
            memory.count_files(&mut volume, &now);
            let known = seen.iter().position(|s| s.volume.id == volume.id);
            let reading = reading(&volume, &now);
            let (more, look_again, open) =
                judge(&mut memory, &volume, &reading, &caps, paused, &now);
            acts.extend(more);
            again |= look_again;
            let one = Seen {
                volume,
                reading,
                open,
            };
            match known {
                Some(i) => seen[i] = one,
                None => seen.push(one),
            }
        }
        act(p, &mut memory, std::mem::take(&mut acts), &now);
        if round == 1 || !again {
            break;
        }
        p.wait(Duration::from_secs(10));
        now = p.now();
    }
    Some(seen)
}

/// A Mac always knows the number of files, Windows only where it could count them.
#[cfg_attr(windows, allow(clippy::useless_conversion))]
pub fn reading(v: &Volume, now: &Now) -> Reading {
    Reading {
        time: now.time,
        clock: now.clock,
        boot: now.boot,
        free: v.free,
        total: v.total,
        files: v.files.into(),
        changes: Some(now.changes),
    }
}

/// Looks after the watcher itself: missing checks, and a closer look that never ended.
fn begin(m: &mut Memory, now: &Now, ended: Option<u64>, paused: bool) -> Vec<Act> {
    let mut acts = Vec::new();
    if let Some(c) = m.check.filter(|c| c.boot == now.boot) {
        let missing = now.awake.saturating_sub(c.awake);
        if missing > MISSED {
            let text = format!(
                "The disk was not checked for {}, although this computer was awake. \
                 It is checked again now.",
                duration(missing)
            );
            acts.push(if paused {
                Act::Log(text)
            } else {
                Act::Tell(Say {
                    message: tell::Message {
                        title: "disk-watcher: checks were missing".into(),
                        text,
                        incident: "watcher".into(),
                        urgent: false,
                        report: false,
                    },
                    source: Source::Once,
                })
            });
        }
    }
    if m.check.is_some_and(|c| now.changes < c.changes) {
        m.changes_restarted = Some(now.time);
    }
    m.check = Some(Check {
        time: now.time,
        clock: now.clock,
        awake: now.awake,
        boot: now.boot,
        changes: now.changes,
    });

    let over = m.look.is_none_or(|look| look_age(look, now) >= LOOK_ENDS);
    if let Some(w) = &mut m.waiting {
        if ended == Some(w.id) {
            m.looks_failed = 0;
            m.waiting = None;
        } else if over {
            if w.id != 0 {
                m.looks_failed += 1;
                acts.push(Act::Log("The closer look did not finish.".into()));
                w.id = 0;
            }
            if w.text.is_empty() {
                m.waiting = None;
            } else {
                acts.push(Act::Tell(Say {
                    message: tell::Message {
                        title: w.title.clone(),
                        text: w.text.clone(),
                        incident: w.incident.clone(),
                        urgent: false,
                        report: false,
                    },
                    source: Source::Waiting,
                }));
            }
        }
    }
    acts
}

/// Seconds since a closer look was started, without sleep: a look that slept with the Mac is not
/// over yet. After a restart it is.
fn look_age((awake, boot): (u64, u64), now: &Now) -> u64 {
    if boot == now.boot {
        now.awake.saturating_sub(awake)
    } else {
        u64::MAX
    }
}

fn judge(
    m: &mut Memory,
    volume: &Volume,
    reading: &Reading,
    caps: &Caps,
    paused: bool,
    now: &Now,
) -> (Vec<Act>, bool, Vec<Finding>) {
    let verdict = m.state.check(&volume.id, reading, caps);
    let mut acts: Vec<Act> = verdict
        .noted
        .iter()
        .map(|f| Act::Log(format!("Noted: {}", text(f, reading))))
        .collect();
    let Some(message) = verdict.message else {
        return (acts, verdict.look_again, verdict.open);
    };
    let finding = message.finding.clone();
    let urgent = finding.level == Level::Urgent;
    if paused && !urgent {
        // It comes after the pause, if it is still true then.
        m.state.not_sent(&volume.id, &message);
        return (acts, verdict.look_again, verdict.open);
    }
    let first = message.reason == Reason::New;
    let say = || Say {
        message: tell::Message {
            title: title(&finding, volume),
            text: text(&finding, reading),
            incident: incident(&volume.id, &finding),
            urgent,
            // The first one comes before its report.
            report: !first,
        },
        source: Source::Finding(volume.id.clone(), message.clone()),
    };
    let look = m.waiting.is_none() && m.look.is_none_or(|l| look_age(l, now) >= LOOK_APART);
    // The closer look sends the Warning, with the folder in it. Danger does not wait for that.
    if urgent || !look {
        acts.push(Act::Tell(say()));
    }
    if look {
        let say = say();
        let said = &say.message;
        m.look = Some((now.awake, now.boot));
        m.waiting = Some(Waiting {
            id: now.time,
            title: said.title.clone(),
            text: if urgent {
                String::new()
            } else {
                said.text.clone()
            },
            incident: said.incident.clone(),
        });
        let request = Request {
            id: now.time,
            volume: volume.id.clone(),
            why: if first { Why::First } else { Why::Again },
            told: urgent,
            free: reading.free,
            files: reading.files,
            finding: finding.clone(),
        };
        acts.push(Act::Look(request, say));
    }
    (acts, verdict.look_again, verdict.open)
}

/// Remembers first, so that a crash cannot repeat a message for ever, then speaks.
fn act(p: &Places, m: &mut Memory, acts: Vec<Act>, now: &Now) {
    let saved = m.save(p).is_ok();
    let speak = saved || speak_unsaved(now.clock);
    let mut changed = false;
    for act in acts {
        match act {
            Act::Log(line) => store::log(p, now, &line),
            Act::Tell(say) if speak => changed |= tell_user(p, m, say, now),
            Act::Look(request, say) if speak => {
                let started = request.start().is_ok();
                if !started {
                    m.waiting = None;
                    changed = true;
                }
                // Without a memory nobody would notice that the look never ended.
                if !request.told && !(started && saved) {
                    changed |= tell_user(p, m, say, now);
                } else if !request.told {
                    store::log(p, now, &line(&say.message));
                }
            }
            _ => {}
        }
    }
    if changed {
        let _ = m.save(p);
    }
}

/// Returns whether there is something new to remember.
fn tell_user(p: &Places, m: &mut Memory, say: Say, now: &Now) -> bool {
    match tell::send(p, &say.message) {
        Ok(()) => {
            store::log(p, now, &line(&say.message));
            let waited = matches!(say.source, Source::Waiting);
            if waited {
                m.waiting = None;
            }
            m.untold.take().is_some() || waited
        }
        Err(why) => {
            if m.untold.replace(why).is_none() {
                store::log(p, now, "A message could not be shown.");
            }
            if let Source::Finding(volume, message) = &say.source {
                m.state.not_sent(volume, message);
            }
            true
        }
    }
}

fn line(m: &tell::Message) -> String {
    format!("{} [{}] {}", m.title, m.incident, m.text)
}

pub fn title(finding: &Finding, volume: &Volume) -> String {
    let level = match finding.level {
        Level::Urgent => "URGENT",
        _ => "Warning",
    };
    // Only disks that are not the main one need a name.
    if cfg!(windows) {
        return match volume.id.as_str() {
            "data" => format!("disk-watcher: {level}"),
            _ => format!("disk-watcher: {level}, drive {}", volume.root.display()),
        };
    }
    let name = volume.root.strip_prefix(Path::new("/Volumes")).ok();
    let name = name.map(Outside::name);
    match name.as_ref().and_then(|n| n.bare(40)) {
        Some(name) => format!("disk-watcher: {level}, disk {name}"),
        None => format!("disk-watcher: {level}"),
    }
}

/// What happened, how fast, and what is left, before anything is known about folders or processes:
/// at most 200 characters.
pub fn text(f: &Finding, now: &Reading) -> String {
    let time = duration(now.time.saturating_sub(f.since));
    let free = size(now.free);
    let amount = |n| match f.kind {
        Kind::SpaceDay | Kind::SpaceWeek | Kind::FullSoon => size(n),
        _ => files(n),
    };
    let grown = amount(f.amount);
    let mut text = match f.kind {
        Kind::LowSpace => format!("The disk is almost full: only {free} left."),
        Kind::FileFlood => {
            format!("{grown} were added in {time}, and it goes on. {free} free.")
        }
        Kind::FilesDay | Kind::FilesWeek | Kind::FilesTotal => {
            format!("{grown} were added in {time}. {free} free.")
        }
        _ => format!("{grown} of disk space was used in {time}. {free} free."),
    };
    if let Some(minutes) = f.minutes_left {
        text += &format!(" Full in {}.", full_in(minutes));
    }
    if let Some(usual) = f.usual {
        text += &format!(" Usually at most {} a day here.", amount(usual));
    }
    if f.level == Level::Warning {
        text += " To change this limit: disk-watcher caps";
    }
    text
}

/// Space and files are two incidents, whichever limits they pass.
pub fn incident(volume: &str, finding: &Finding) -> String {
    let what = match finding.kind {
        Kind::FilesDay | Kind::FilesWeek | Kind::FilesTotal | Kind::FileFlood => "files",
        _ => "space",
    };
    format!("{volume}-{what}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::tests::NOW;

    const GB: u64 = 1_000_000_000;

    #[cfg(target_os = "macos")]
    fn volume(free: u64) -> Volume {
        Volume {
            id: "data".into(),
            root: "/System/Volumes/Data".into(),
            free,
            total: 1000 * GB,
            files: 1_000_000,
            device: 1,
        }
    }

    #[cfg(windows)]
    fn volume(free: u64) -> Volume {
        Volume {
            id: "data".into(),
            root: r"C:\".into(),
            free,
            total: 1000 * GB,
            files: Some(1_000_000),
        }
    }

    fn later(now: &Now, seconds: u64) -> Now {
        Now {
            time: now.time + seconds,
            clock: now.clock + seconds,
            awake: now.awake + seconds,
            ..*now
        }
    }

    /// One check without a disk: (messages, closer looks, log lines).
    fn check(m: &mut Memory, free: u64, now: &Now, paused: bool) -> (Vec<String>, u32, usize) {
        let mut acts = begin(m, now, None, paused);
        let v = volume(free);
        acts.extend(judge(m, &v, &reading(&v, now), &Caps::default(), paused, now).0);
        let (mut told, mut looks, mut lines) = (Vec::new(), 0, 0);
        for act in acts {
            match act {
                Act::Tell(say) => told.push(say.message.title),
                Act::Look(..) => looks += 1,
                Act::Log(_) => lines += 1,
            }
        }
        (told, looks, lines)
    }

    #[test]
    fn a_text_says_it_all_and_stays_short() {
        let now = reading(&volume(61 * GB), &NOW);
        let finding = Finding {
            level: Level::Warning,
            kind: Kind::SpaceDay,
            amount: 38 * GB,
            limit: 25 * GB,
            since: now.time - 40 * 60,
            since_changes: None,
            usual: Some(4 * GB),
            minutes_left: Some(60),
        };
        assert_eq!(
            text(&finding, &now),
            "38 GB of disk space was used in 40 minutes. 61 GB free. Full in about 60 minutes at \
             this rate. Usually at most 4 GB a day here. To change this limit: disk-watcher caps"
        );
        for kind in [Kind::FilesTotal, Kind::FileFlood, Kind::LowSpace] {
            let longest = Finding {
                kind,
                amount: 999_949_999,
                usual: Some(999_949_999),
                since: now.time - 28 * 24 * 3600,
                ..finding.clone()
            };
            let text = text(&longest, &now);
            println!("{text}");
            assert!(text.chars().count() <= 200, "{text}");
        }
    }

    #[test]
    fn a_quiet_day_adds_no_line_and_no_message() {
        let (mut m, mut now) = (Memory::default(), NOW);
        for minute in 0..24 * 60 {
            now = later(&now, 60);
            let free = 600 * GB - minute % 60 * 50_000_000;
            assert_eq!(check(&mut m, free, &now, false), (vec![], 0, 0));
        }
    }

    #[test]
    fn a_pause_holds_back_warnings_until_it_ends_but_not_danger() {
        let (mut m, mut now) = (Memory::default(), NOW);
        check(&mut m, 600 * GB, &now, false);
        // 150 GB are lost in an hour and stay lost.
        for minute in 1..=120 {
            now = later(&now, 60);
            let free = 600 * GB - minute.min(60) * 5 * GB / 2;
            let (told, looks, _) = check(&mut m, free, &now, true);
            assert_eq!((told, looks), (vec![], 0));
        }
        now = later(&now, 60);
        let (told, looks, _) = check(&mut m, 450 * GB, &now, false);
        // The closer look sends the Warning.
        assert_eq!((told.len(), looks), (0, 1));

        now = later(&now, 60);
        let (told, _, _) = check(&mut m, 9 * GB, &now, true);
        assert!(told.contains(&"disk-watcher: URGENT".into()));
    }

    #[test]
    fn a_closer_look_that_always_crashes_loses_no_message_and_stops_no_check() {
        let (mut m, mut now) = (Memory::default(), NOW);
        check(&mut m, 600 * GB, &now, false);
        let (mut told, mut looks) = (0, 0);
        for minute in 1..=60 {
            now = later(&now, 60);
            let free = 600 * GB - minute.min(50) * 5 * GB / 2;
            let (messages, more, _) = check(&mut m, free, &now, false);
            if !messages.is_empty() {
                m.waiting = None;
            }
            told += messages.len();
            looks += more;
        }
        assert_eq!((told, looks, m.looks_failed), (1, 1, 1));
    }

    #[test]
    fn two_findings_start_one_closer_look_and_none_waits_for_it() {
        let (mut m, mut now) = (Memory::default(), NOW);
        let (mut told, mut looks) = (Vec::new(), Vec::new());
        for minute in 0..=20 {
            now = later(&now, 60);
            // 150 GB are lost at once. Danger comes 5 minutes after the Warning.
            let free = match minute {
                0 => 600 * GB,
                1..=15 => 450 * GB,
                _ => 9 * GB,
            };
            let ended = m.waiting.as_ref().map(|w| w.id);
            assert!(begin(&mut m, &now, ended, false).is_empty());
            let v = volume(free);
            let caps = Caps::default();
            for act in judge(&mut m, &v, &reading(&v, &now), &caps, false, &now).0 {
                match act {
                    Act::Tell(say) => told.push((minute, say.message.urgent)),
                    Act::Look(..) => looks.push(minute),
                    Act::Log(_) => {}
                }
            }
        }
        assert_eq!((told, looks), (vec![(16, true)], vec![11]));
    }

    #[test]
    fn a_closer_look_that_slept_with_the_mac_is_still_awaited() {
        let (mut m, mut now) = (Memory::default(), NOW);
        while m.waiting.is_none() {
            let free = if now.time == NOW.time { 600 } else { 450 };
            check(&mut m, free * GB, &now, false);
            now = later(&now, 60);
        }
        // The Mac slept for an hour just after the look was started.
        let (awake, _) = m.look.unwrap();
        let woken = Now {
            awake: awake + 20,
            ..later(&now, 3600)
        };
        assert!(begin(&mut m, &woken, None, false).is_empty());
        assert!(!begin(&mut m, &later(&woken, 60), None, false).is_empty());
    }

    #[test]
    fn missing_checks_are_told_once_and_sleep_is_not_missing() {
        let (mut m, now) = (Memory::default(), NOW);
        check(&mut m, 600 * GB, &now, false);
        let asleep = Now {
            awake: now.awake + 60,
            ..later(&now, 8 * 3600)
        };
        assert!(check(&mut m, 600 * GB, &asleep, false).0.is_empty());
        let missed = later(&asleep, 2 * 3600);
        let (told, _, _) = check(&mut m, 600 * GB, &missed, false);
        assert_eq!(told, ["disk-watcher: checks were missing"]);
        let next = later(&missed, 60);
        assert!(check(&mut m, 600 * GB, &next, false).0.is_empty());
    }
}
