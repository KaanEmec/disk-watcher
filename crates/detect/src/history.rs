//! The past of one volume, thinned out with age, and the file that holds it.

use std::fmt::Write;

use crate::incidents::{Incident, Topic};
use crate::{Reading, State};

const HEADER: &str = "disk-watcher history";
const VERSION: &str = "1";

pub const MINUTE: u64 = 60;
pub const HOUR: u64 = 3600;
pub const DAY: u64 = 24 * HOUR;

/// How long readings are kept, and in what steps.
const FINE: (u64, u64) = (3 * HOUR, 15 * MINUTE);
const MIDDLE: (u64, u64) = (2 * DAY, 6 * HOUR);
const KEEP: u64 = 35 * DAY;
/// Days whose highest change is kept, and how many it takes to call something usual.
const DAYS: u64 = 28;
const ENOUGH_DAYS: usize = 7;

/// Two readings closer than this are one check looking twice.
pub const APART: u64 = 45;
/// Across a longer gap no rate is calculated: waking up would look like a sudden jump.
const GAP: u64 = 5 * MINUTE;

/// A reading in the history. `at` begins as the time of the first reading and then only counts
/// what really passed, so a changed clock or a restart cannot disturb it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub at: u64,
    pub free: u64,
    pub files: Option<u64>,
    pub changes: Option<u64>,
}

/// The highest growth within one day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Day {
    day: u64,
    space: u64,
    files: u64,
}

/// How much went or came since the worst moment of a window.
pub struct Growth {
    pub amount: u64,
    /// Where it began: the last reading before nearly all of it.
    pub start: Step,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Space,
    Files,
}

impl Signal {
    fn grown(self, from: &Step, to: &Step) -> u64 {
        match self {
            Signal::Space => from.free.saturating_sub(to.free),
            Signal::Files => match (from.files, to.files) {
                (Some(from), Some(to)) => to.saturating_sub(from),
                _ => 0,
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    /// The newest reading, also when it came too soon to be kept as a step.
    pub now: Step,
    time: u64,
    clock: u64,
    boot: u64,
    /// Checks in a row that saw the disk full within 15 and 30 minutes, and a flood of files.
    pub within_15: u64,
    pub within_30: u64,
    pub flood: u64,
    /// The oldest first.
    steps: Vec<Step>,
    days: Vec<Day>,
    pub incidents: Vec<Incident>,
}

impl Volume {
    pub fn new(name: &str, r: &Reading) -> Self {
        let mut new = Self {
            name: name.into(),
            now: step(r.time, r),
            time: r.time,
            clock: r.clock,
            boot: r.boot,
            ..Self::default()
        };
        new.keep();
        new
    }

    /// Takes in a reading and returns the one before it.
    pub fn add(&mut self, r: &Reading) -> Step {
        let passed = if r.boot == self.boot && r.clock >= self.clock {
            r.clock - self.clock
        } else {
            // After a restart only the wall clock knows, but it was off for no less than it is on.
            r.time.saturating_sub(self.time).max(r.clock).min(KEEP)
        };
        let before = self.now;
        self.now = step(before.at.saturating_add(passed), r);
        (self.time, self.clock, self.boot) = (r.time, r.clock, r.boot);
        self.keep();
        before
    }

    fn keep(&mut self) {
        let now = self.now;
        let day = now.at / DAY;
        let today = Day {
            day,
            space: self.growth(Signal::Space, now.at % DAY).amount,
            files: self.growth(Signal::Files, now.at % DAY).amount,
        };
        match self.days.last_mut().filter(|d| d.day == day) {
            Some(d) => {
                d.space = d.space.max(today.space);
                d.files = d.files.max(today.files);
            }
            None => {
                self.days.push(today);
                self.days.retain(|d| d.day + DAYS >= day);
            }
        }

        if self.steps.last().is_some_and(|s| now.at - s.at < APART) {
            return;
        }
        self.steps.push(now);
        // The first step of each stretch stays, so the oldest reading is never lost early.
        let mut kept = None;
        self.steps.retain(|s| {
            let age = now.at - s.at;
            let stretch = match age {
                _ if age > KEEP => return false,
                _ if age > MIDDLE.0 => (MIDDLE.1, s.at / MIDDLE.1),
                _ if age > FINE.0 => (FINE.1, s.at / FINE.1),
                _ => return true,
            };
            kept.replace(stretch) != Some(stretch)
        });
    }

    /// The growth up to now within the last `window` seconds.
    pub fn growth(&self, signal: Signal, window: u64) -> Growth {
        let from = self.now.at.saturating_sub(window);
        let first = self.steps.partition_point(|s| s.at < from);
        let steps = &self.steps[first..];
        let grown = |s: &Step| signal.grown(s, &self.now);
        let amount = steps.iter().map(grown).max().unwrap_or(0);
        // Ignore the last 5%, or a small loss long ago would count as the beginning.
        let start = steps.iter().rfind(|s| grown(s) >= amount - amount / 20);
        Growth {
            amount,
            start: *start.unwrap_or(&self.now),
        }
    }

    /// Bytes lost over about the last minute, and in how many seconds. Nothing across a gap.
    pub fn pace(&self, before: &Step) -> Option<(u64, u64)> {
        let apart = |s: &&Step| self.now.at - s.at >= APART;
        // `before` may be a second look, which is not among the steps.
        let from = Some(before)
            .filter(apart)
            .or_else(|| self.steps.iter().rfind(apart))?;
        self.pace_since(from)
    }

    pub fn pace_since(&self, from: &Step) -> Option<(u64, u64)> {
        let seconds = self.now.at - from.at;
        (1..=GAP)
            .contains(&seconds)
            .then(|| (Signal::Space.grown(from, &self.now), seconds))
    }

    /// The third-highest day before today, so that two bad days do not count as usual.
    pub fn usual(&self, signal: Signal) -> Option<u64> {
        let today = self.now.at / DAY;
        let mut days: Vec<u64> = self
            .days
            .iter()
            .filter(|d| d.day < today)
            .map(|d| match signal {
                Signal::Space => d.space,
                Signal::Files => d.files,
            })
            .collect();
        days.sort_unstable();
        (days.len() >= ENOUGH_DAYS).then(|| days[days.len() - 3])
    }

    pub fn unseen(&self, time: u64, seconds: u64) -> bool {
        time.saturating_sub(self.time) > seconds
    }

    /// Turns a moment of the history into a time for people.
    pub fn wall(&self, at: u64) -> u64 {
        self.time.saturating_sub(self.now.at.saturating_sub(at))
    }
}

fn step(at: u64, r: &Reading) -> Step {
    Step {
        at,
        free: r.free,
        files: r.files,
        changes: r.changes,
    }
}

impl State {
    /// Reads the file. A damaged one is replaced by a new history, and the text says why.
    pub fn parse(text: &str) -> (Self, Option<String>) {
        match read(text) {
            Ok(state) => (state, None),
            Err(why) => (
                Self::default(),
                Some(format!("The history {why}. A new one was started.")),
            ),
        }
    }

    /// The whole file: a few lines that say what they are, then one line per reading with
    /// moment, free bytes, files and position in the change history.
    pub fn render(&self) -> String {
        let mut out = format!("{HEADER} {VERSION}\n");
        for v in &self.volumes {
            let _ = writeln!(out, "volume {}", v.name);
            line(&mut out, "clock", &[v.time, v.clock, v.boot].map(Some));
            line(&mut out, "now", &fields(&v.now));
            let streaks = [v.within_15, v.within_30, v.flood].map(Some);
            line(&mut out, "in-a-row", &streaks);
            for i in &v.incidents {
                line(&mut out, i.topic.name(), &i.fields());
            }
            for d in &v.days {
                line(&mut out, "day", &[d.day, d.space, d.files].map(Some));
            }
            for s in &v.steps {
                line(&mut out, "", &fields(s));
            }
        }
        let sum = checksum(&out);
        let _ = writeln!(out, "checksum {sum:016x}");
        out
    }
}

fn fields(s: &Step) -> [Option<u64>; 4] {
    [Some(s.at), Some(s.free), s.files, s.changes]
}

fn line(out: &mut String, name: &str, values: &[Option<u64>]) {
    out.push_str(name);
    for value in values {
        if !out.ends_with('\n') {
            out.push(' ');
        }
        let _ = match value {
            Some(n) => write!(out, "{n}"),
            None => write!(out, "-"),
        };
    }
    out.push('\n');
}

fn read(text: &str) -> Result<State, &'static str> {
    const DAMAGED: &str = "was damaged";
    if text.is_empty() {
        return Err("was missing or empty");
    }
    let (first, _) = text.split_once('\n').ok_or(DAMAGED)?;
    let version = first.strip_prefix(HEADER).ok_or(DAMAGED)?.trim();
    if version != VERSION {
        return Err("was written by another version");
    }
    let end = text.rfind("checksum ").ok_or(DAMAGED)?;
    let (body, sum) = text.split_at(end);
    if sum != format!("checksum {:016x}\n", checksum(body)) {
        return Err(DAMAGED);
    }
    let mut state = State::default();
    for line in body.lines().skip(1) {
        read_line(&mut state, line).ok_or(DAMAGED)?;
    }
    Ok(state)
}

fn read_line(state: &mut State, line: &str) -> Option<()> {
    if let Some(name) = line.strip_prefix("volume ") {
        let volume = Volume {
            name: name.into(),
            ..Volume::default()
        };
        state.volumes.push(volume);
        return Some(());
    }
    let volume = state.volumes.last_mut()?;
    let mut words = line.split(' ');
    let name = match line.starts_with(|c: char| c.is_ascii_digit()) {
        true => "",
        false => words.next()?,
    };
    let mut values = [None; 8];
    for (i, word) in words.enumerate() {
        *values.get_mut(i)? = match word {
            "-" => None,
            number => Some(number.parse().ok()?),
        };
    }
    let [a, b, c, ..] = values;
    match name {
        "" => volume.steps.push(read_step(values)?),
        "now" => volume.now = read_step(values)?,
        "clock" => (volume.time, volume.clock, volume.boot) = (a?, b?, c?),
        "in-a-row" => (volume.within_15, volume.within_30, volume.flood) = (a?, b?, c?),
        "day" => volume.days.push(Day {
            day: a?,
            space: b?,
            files: c?,
        }),
        name => {
            let incident = Incident::from_fields(Topic::from_name(name)?, values)?;
            volume.incidents.push(incident);
        }
    }
    Some(())
}

fn read_step([at, free, files, changes, ..]: [Option<u64>; 8]) -> Option<Step> {
    Some(Step {
        at: at?,
        free: free?,
        files,
        changes,
    })
}

/// FNV-1a: finds damage, nothing more.
fn checksum(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}
