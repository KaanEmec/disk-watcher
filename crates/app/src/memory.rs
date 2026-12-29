//! What is remembered between two checks, in two files that are overwritten in turn: when one
//! is damaged halfway, the other still has the check before. Works on a full disk too.

use std::fmt::Write;
use std::io;

use watcher_detect::State;

use crate::places::{Now, Places};
use crate::store;
#[cfg(windows)]
use crate::system::{journal, volumes::Volume};

const HEADER: &str = "disk-watcher memory";
const ABOUT: &str =
    "# What comes after the line \"checksum\" is old and no longer counts.\n# Times are seconds.\n";
/// Where the part of `watcher_detect` begins.
const HISTORY: &str = "disk-watcher history";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// Counts the saves; the higher of the two files is the newer one.
    pub number: u64,
    pub state: State,
    /// When this history was started.
    pub began: u64,
    pub check: Option<Check>,
    /// When the last closer look was started, on the clock without sleep, and its boot.
    pub look: Option<(u64, u64)>,
    /// How many closer looks in a row did not come to their end.
    pub looks_failed: u64,
    pub waiting: Option<Waiting>,
    /// Why the last message could not be shown.
    pub untold: Option<String>,
    /// When a damaged history was replaced, and what was wrong.
    pub damaged: Option<(u64, String)>,
    /// When the change history of the system began anew, so that older positions mean nothing.
    pub changes_restarted: Option<u64>,
    /// Where counting new files has come to on each volume. Only on Windows.
    pub counted: Vec<Counted>,
}

/// Windows has no number of files, so they are counted: created minus deleted since the first check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Counted {
    pub volume: String,
    /// The change journal, and the position up to which it was counted.
    pub journal: u64,
    pub next: u64,
    pub files: u64,
}

/// Counting begins here, so that deleting old files does not end below zero.
#[cfg(windows)]
const FIRST_COUNT: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Check {
    pub time: u64,
    pub clock: u64,
    pub awake: u64,
    pub boot: u64,
    pub changes: u64,
}

/// A closer look that was started and has not been seen to end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// Its number, or 0 when it was given up and only the message is left to send.
    pub id: u64,
    /// The message it was to send. Empty when the user was already told.
    pub title: String,
    pub text: String,
    pub incident: String,
}

impl Memory {
    pub fn load(p: &Places, now: &Now) -> Self {
        Self::newest(
            [0, 1].map(|n| store::read(&p.memory(n), store::MEMORY)),
            now,
        )
    }

    fn newest(files: [String; 2], now: &Now) -> Self {
        let mut files: Vec<(u64, &str)> = files
            .iter()
            .filter(|text| !text.trim().is_empty())
            .map(|text| (number(text), text.as_str()))
            .collect();
        files.sort_by_key(|(number, _)| std::cmp::Reverse(*number));
        let mut new = Self {
            began: now.time,
            ..Self::default()
        };
        for (number, text) in files {
            match Self::parse(text) {
                Ok(memory) => return Self { number, ..memory },
                Err(why) => {
                    new.number = new.number.max(number);
                    new.damaged.get_or_insert((now.time, why));
                }
            }
        }
        new
    }

    fn parse(text: &str) -> Result<Self, String> {
        let history = text.find(HISTORY).unwrap_or(0);
        let (own, history) = text.split_at(history);
        // The checksum is the last line that counts.
        let end = history.find("\nchecksum ").map_or(0, |i| i + 1);
        let end = history[end..]
            .find('\n')
            .map_or(history.len(), |i| end + i + 1);
        let (state, problem) = State::parse(&history[..end]);
        if let Some(why) = problem {
            return Err(why);
        }
        let mut memory = Self {
            state,
            ..Self::default()
        };
        // A line that makes no sense is left out: none of them is worth losing the history.
        for line in own.lines() {
            let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
            let numbers: Vec<u64> = rest.split(' ').map_while(|w| w.parse().ok()).collect();
            match (name, numbers.as_slice()) {
                ("began", [time]) => memory.began = *time,
                ("check", [time, clock, awake, boot, changes]) => {
                    memory.check = Some(Check {
                        time: *time,
                        clock: *clock,
                        awake: *awake,
                        boot: *boot,
                        changes: *changes,
                    });
                }
                ("look", [clock, boot]) => memory.look = Some((*clock, *boot)),
                ("looks-failed", [n]) => memory.looks_failed = *n,
                ("waiting", [id, ..]) => {
                    let mut parts = rest.split('\t').skip(1).map(String::from);
                    if let (Some(incident), Some(title), Some(text)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        memory.waiting = Some(Waiting {
                            id: *id,
                            title,
                            text,
                            incident,
                        });
                    }
                }
                ("untold", _) => memory.untold = Some(rest.into()),
                ("damaged", [time, ..]) => {
                    let why = rest.split_once(' ').map_or("", |(_, why)| why);
                    memory.damaged = Some((*time, why.into()));
                }
                ("changes-restarted", [time]) => memory.changes_restarted = Some(*time),
                ("counted", [journal, next, files]) => {
                    // The name comes last: it is not a number.
                    let volume = rest.rsplit(' ').next().unwrap_or("").to_string();
                    memory.counted.push(Counted {
                        volume,
                        journal: *journal,
                        next: *next,
                        files: *files,
                    });
                }
                _ => {}
            }
        }
        Ok(memory)
    }

    fn render(&self) -> String {
        let mut out = format!("{HEADER} {}\n{ABOUT}", self.number);
        let _ = writeln!(out, "began {}", self.began);
        if let Some(c) = &self.check {
            let _ = writeln!(
                out,
                "check {} {} {} {} {}",
                c.time, c.clock, c.awake, c.boot, c.changes
            );
        }
        if let Some((clock, boot)) = self.look {
            let _ = writeln!(out, "look {clock} {boot}");
        }
        if self.looks_failed > 0 {
            let _ = writeln!(out, "looks-failed {}", self.looks_failed);
        }
        if let Some(w) = &self.waiting {
            // The number ends with a space, so that it is read as a word of its own.
            let texts = [&w.incident, &w.title, &w.text].map(|t| one_line(t));
            let _ = writeln!(out, "waiting {} \t{}", w.id, texts.join("\t"));
        }
        if let Some(why) = &self.untold {
            let _ = writeln!(out, "untold {}", one_line(why));
        }
        if let Some((time, why)) = &self.damaged {
            let _ = writeln!(out, "damaged {time} {}", one_line(why));
        }
        if let Some(time) = self.changes_restarted {
            let _ = writeln!(out, "changes-restarted {time}");
        }
        for c in &self.counted {
            let _ = writeln!(
                out,
                "counted {} {} {} {}",
                c.journal, c.next, c.files, c.volume
            );
        }
        out + &self.state.render()
    }

    /// Gives the volume its number of files: what came since the last check, less what went.
    #[cfg(windows)]
    pub fn count_files(&mut self, volume: &mut Volume, now: &Now) {
        let last = self.counted.iter().position(|c| c.volume == volume.id);
        let from = last.map(|i| journal::Position {
            journal: self.counted[i].journal,
            next: self.counted[i].next,
        });
        let found = match from {
            Some(from) => journal::added_since(&volume.root, from),
            None => journal::position(&volume.root).map(|end| (end, Some(0))),
        };
        // A drive without a journal: its files are not counted.
        let Ok((end, added)) = found else { return };
        if added.is_none() {
            self.changes_restarted = Some(now.time);
        }
        let i = last.unwrap_or_else(|| {
            self.counted.push(Counted {
                volume: volume.id.clone(),
                journal: 0,
                next: 0,
                files: FIRST_COUNT,
            });
            self.counted.len() - 1
        });
        let c = &mut self.counted[i];
        (c.journal, c.next) = (end.journal, end.next);
        c.files = c.files.saturating_add_signed(added.unwrap_or(0));
        volume.files = Some(c.files);
    }

    /// Writes the file that was not written last.
    pub fn save(&mut self, p: &Places) -> io::Result<()> {
        self.number += 1;
        let mut text = self.render();
        if text.len() > store::MEMORY {
            // Only with dozens of volumes. A new history is better than none that is saved.
            self.state = State::default();
            text = self.render();
        }
        store::write_at_start(&p.memory(self.number), text.as_bytes())
    }
}

fn number(text: &str) -> u64 {
    let first = text.lines().next().and_then(|l| l.strip_prefix(HEADER));
    first.and_then(|n| n.trim().parse().ok()).unwrap_or(0)
}

/// Such a text is a part of one line, and never looks like the start of the history.
fn one_line(text: &str) -> String {
    let text = text
        .replace(char::is_control, " ")
        .replace(HISTORY, "history");
    text.chars().take(500).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use watcher_detect::{Caps, Reading};

    pub const NOW: Now = Now {
        time: 1_800_000_000,
        clock: 500_000,
        awake: 300_000,
        boot: 7,
        changes: 9_000,
        offset: 60,
    };

    /// 35 days as they are kept: a check every 15 minutes, and every minute in the last 4 hours.
    pub fn full_history(id: &str) -> State {
        const END: u64 = 35 * 24 * 60;
        const FINE: u64 = END - 4 * 60;
        let mut state = State::default();
        for minute in (0..FINE).step_by(15).chain(FINE..END) {
            let reading = Reading {
                time: NOW.time - (END - minute) * 60,
                clock: 1000 + minute * 60,
                boot: 3,
                free: 612_345_678_901 - minute % 977 * 4_194_304,
                total: 994_662_584_320,
                files: Some(3_076_857 + minute % 991),
                changes: Some(98_765_432_109 + minute * 5000),
            };
            state.check(id, &reading, &Caps::default());
        }
        state
    }

    fn memory(number: u64) -> Memory {
        Memory {
            number,
            state: full_history("data"),
            began: 5,
            check: Some(Check {
                time: 1,
                clock: 2,
                awake: 3,
                boot: 4,
                changes: 5,
            }),
            look: Some((8, 9)),
            looks_failed: 2,
            waiting: Some(Waiting {
                id: 12,
                title: "a title".into(),
                text: "a text of words".into(),
                incident: "data-space".into(),
            }),
            untold: Some("osascript failed".into()),
            damaged: Some((3, "The history was damaged.".into())),
            changes_restarted: Some(77),
            counted: vec![Counted {
                volume: "data".into(),
                journal: 133_000_000_000_000_000,
                next: 99_000_000_000,
                files: 1_000_000_123,
            }],
        }
    }

    #[test]
    fn everything_comes_back_and_older_text_behind_it_does_not_matter() {
        let full = memory(4);
        let text = full.render();
        println!("a full history of one volume: {} bytes", text.len());
        assert!(text.len() < 32 * 1024);
        let short = Memory {
            number: 5,
            state: State::default(),
            ..full.clone()
        };
        let mut file = short.render();
        file += &text[file.len()..];
        assert_eq!(Memory::newest([text.clone(), file], &NOW), short);
        assert_eq!(Memory::newest([text, String::new()], &NOW), full);
    }

    #[test]
    fn a_crash_at_any_moment_loses_one_check_at_most() {
        let (old, new) = (memory(3).render(), memory(5).render());
        let before = memory(4);
        for part in 0..50 {
            let cut = new.len() * part / 50;
            // Only the first part of the new text has replaced the old one.
            let file = format!("{}{}", &new[..cut], &old[cut..]);
            let found = Memory::newest([before.render(), file], &NOW);
            assert!(
                found.damaged == before.damaged && found.number >= 4,
                "{cut}"
            );
            assert_eq!(found.state, before.state);
        }
    }

    #[test]
    fn a_new_start_is_no_damage_but_rubbish_is() {
        let blank = || "\n".repeat(100);
        let new = Memory::newest([blank(), String::new()], &NOW);
        assert_eq!((new.began, &new.damaged), (NOW.time, &None));
        let new = Memory::newest(["rubbish".into(), blank()], &NOW);
        assert!(new.damaged.unwrap().1.contains("damaged"));
    }

    /// For `measure.sh`: the largest history that one volume can have.
    #[test]
    #[ignore = "writes 64 KB to DISK_WATCHER_HOME"]
    fn write_a_full_history() {
        assert!(std::env::var_os("DISK_WATCHER_HOME").is_some());
        let p = Places::find().unwrap();
        let mut memory = memory(1000);
        memory.waiting = None;
        memory.save(&p).unwrap();
    }

    /// A history in which `GB` more were free until eleven minutes ago, so that the next check tells
    /// of a loss that never happened. For trying the messages without filling a disk.
    #[test]
    #[ignore = "writes 64 KB to DISK_WATCHER_HOME"]
    fn write_a_history_with_a_loss() {
        assert!(std::env::var_os("DISK_WATCHER_HOME").is_some());
        let gb: u64 = std::env::var("GB").unwrap().parse().unwrap();
        let p = Places::find().unwrap();
        crate::store::prepare(&p).unwrap();
        let (now, volume) = (p.now(), p.volumes().unwrap().remove(0));
        let mut memory = Memory::load(&p, &now);
        memory.state = State::default();
        for minutes in [12 * 60, 11, 9, 7, 5, 3, 2] {
            let ago = minutes * 60;
            let before = if minutes > 30 { gb * 1_000_000_000 } else { 0 };
            let reading = Reading {
                time: now.time - ago,
                clock: now.clock.saturating_sub(ago),
                boot: now.boot,
                free: volume.free + before,
                total: volume.total + before,
                files: None,
                changes: None,
            };
            memory.state.check(&volume.id, &reading, &Caps::default());
        }
        memory.save(&p).unwrap();
    }
}
