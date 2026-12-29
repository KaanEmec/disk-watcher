//! Every limit in one place, with its default and its reason, and the settings that change them.

use crate::{Finding, Kind, Level};

const MB: u64 = 1_000_000;
pub const GB: u64 = 1000 * MB;
const TB: u64 = 1000 * GB;

/// The disk is full within this many seconds at the current rate. No setting changes these.
/// 5 minutes: hardly time to act, so one check that looks twice is enough.
pub const FULL_AT_ONCE: u64 = 5 * 60;
/// 15 minutes: seen by two checks in a row, with 20 GB or a fifth of the free space already gone,
/// so that a single copy that ends is no alarm.
pub const FULL_SOON: u64 = 15 * 60;
/// 30 minutes: slower growth, so it must also have taken a quarter of the free space, in three checks.
pub const FULL_LATER: u64 = 30 * 60;
/// A flood of files is only urgent while it goes on: more than this many in 10 minutes.
pub const FLOOD_NOW: u64 = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    SpaceDay,
    SpaceWeek,
    FilesDay,
    FilesWeek,
    FilesTotal,
    LowSpace,
    UrgentLowSpace,
    UrgentFiles,
}

struct Rule {
    name: &'static str,
    about: &'static str,
    default: &'static str,
    /// Allowed fixed amounts, and shares in hundredths of a percent.
    fixed: (u64, u64),
    share: Option<(u64, u64)>,
    range: &'static str,
}

/// In the order of `Cap`.
const RULES: [Rule; 8] = [
    Rule {
        name: "space-day",
        about: "free space lost within 24 hours",
        // 30 GB matters with 100 GB free, not with 600. 100 GB in a day is huge on any computer.
        default: "25% of the free space, at least 10 GB, at most 100 GB",
        fixed: (GB, 100 * TB),
        share: Some((100, 9000)),
        range: "1 GB to 100 TB, or 1% to 90% of the free space",
    },
    Rule {
        name: "space-week",
        about: "free space lost within 7 days",
        // Catches growth that stays below the daily cap every day.
        default: "40% of the free space, at least 20 GB, at most 200 GB",
        fixed: (GB, 100 * TB),
        share: Some((100, 9000)),
        range: "1 GB to 100 TB, or 1% to 90% of the free space",
    },
    Rule {
        name: "files-day",
        about: "files added within 24 hours",
        // Far above installing programs, updating the system or setting up a software project.
        default: "1000000",
        fixed: (1000, 1_000_000_000),
        share: None,
        range: "1000 to 1000000000",
    },
    Rule {
        name: "files-week",
        about: "files added within 7 days",
        default: "2000000",
        fixed: (1000, 1_000_000_000),
        share: None,
        range: "1000 to 1000000000",
    },
    Rule {
        name: "files-total",
        about: "files added since the lowest count of the last 28 days",
        // Slow, steady growth passes this in the end.
        default: "3000000",
        fixed: (1000, 1_000_000_000),
        share: None,
        range: "1000 to 1000000000",
    },
    Rule {
        name: "low-space",
        about: "free space left, Warning",
        default: "20 GB or 5% of the volume, whichever is larger, at most 60 GB",
        fixed: (GB, 10 * TB),
        share: Some((100, 5000)),
        range: "1 GB to 10 TB, or 1% to 50% of the volume",
    },
    Rule {
        name: "urgent-low-space",
        about: "free space left, Urgent",
        // Swap space, updates and login need room, and no official safe minimum was found.
        default: "10 GB or 2% of the volume, whichever is larger, at most 30 GB",
        fixed: (10 * GB, 10 * TB),
        share: Some((200, 5000)),
        range: "10 GB to 10 TB, or 2% to 50% of the volume: it can only be made stricter",
    },
    Rule {
        name: "urgent-files",
        about: "files added within 24 hours and still growing, Urgent",
        // Close to the 3.9 million of the case that led to this tool. Nothing proves that less is safe.
        default: "3000000",
        fixed: (100_000, 3_000_000),
        share: None,
        range: "100000 to 3000000: it can only be made stricter",
    },
];

/// A cap that was changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Fixed(u64),
    /// Hundredths of a percent.
    Share(u64),
}

impl Value {
    fn of(self, whole: u64) -> u64 {
        match self {
            Value::Fixed(n) => n,
            Value::Share(s) => (u128::from(whole) * u128::from(s) / 10_000) as u64,
        }
    }

    /// As the user would write it in the settings.
    fn text(self, rule: &Rule) -> String {
        match self {
            Value::Share(s) => format!("{}%", s as f64 / 100.0),
            Value::Fixed(n) if rule.share.is_none() => n.to_string(),
            Value::Fixed(n) if n % GB == 0 => format!("{} GB", n / GB),
            Value::Fixed(n) => format!("{} MB", n / MB),
        }
    }
}

/// What the user changed. Everything else keeps its default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Caps([Option<Value>; RULES.len()]);

/// One cap in words, for `status` and `caps`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapText {
    pub name: &'static str,
    pub about: &'static str,
    pub default: &'static str,
    /// The value set by the user, if there is one.
    pub changed: Option<String>,
}

impl Caps {
    /// Reads the settings file: one `name = value` per line. A line that makes no sense leaves
    /// its default in place and is reported; the others still count.
    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let mut caps = Self::default();
        let mut problems = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let result = match line.split_once('=') {
                Some((name, value)) => caps.set(name, value),
                None => Err("it is not of the form: name = value".into()),
            };
            if let Err(why) = result {
                problems.push(format!("Settings line {} ignored: {why}", number + 1));
            }
        }
        // A file full of rubbish is one problem, not thousands.
        problems.truncate(RULES.len());
        (caps, problems)
    }

    /// The settings file, with every cap explained in it.
    pub fn render(&self) -> String {
        let mut out = String::from("# Caps of disk-watcher. A line without # changes one.\n");
        for cap in self.list() {
            out += &format!("\n# {}. Default: {}\n", cap.about, cap.default);
            out += &match cap.changed {
                Some(value) => format!("{} = {value}\n", cap.name),
                None => format!("# {} = default\n", cap.name),
            };
        }
        out
    }

    /// Changes one cap, or restores it with the value `default`. A refused value changes nothing.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        let (name, value) = (name.trim(), value.trim());
        let Some(i) = RULES.iter().position(|r| r.name == name) else {
            let names: Vec<_> = RULES.iter().map(|r| r.name).collect();
            return Err(format!(
                "there is no cap with this name. The names are {}",
                names.join(", ")
            ));
        };
        self.0[i] = match value {
            "default" => None,
            _ => Some(read(&RULES[i], value).ok_or_else(|| {
                format!(
                    "this value for {name} is not allowed. Use {}",
                    RULES[i].range
                )
            })?),
        };
        Ok(())
    }

    pub fn list(&self) -> Vec<CapText> {
        let text = |(rule, value): (&Rule, &Option<Value>)| CapText {
            name: rule.name,
            about: rule.about,
            default: rule.default,
            changed: value.map(|v| v.text(rule)),
        };
        RULES.iter().zip(&self.0).map(text).collect()
    }

    /// One sentence on how to change the cap that a Warning passed. An Urgent limit has none.
    pub fn how_to_change(finding: &Finding) -> Option<String> {
        if finding.level == Level::Urgent {
            return None;
        }
        let (cap, example) = match finding.kind {
            Kind::SpaceDay => (Cap::SpaceDay, "150GB"),
            Kind::SpaceWeek => (Cap::SpaceWeek, "300GB"),
            Kind::FilesDay => (Cap::FilesDay, "2000000"),
            Kind::FilesWeek => (Cap::FilesWeek, "4000000"),
            Kind::FilesTotal => (Cap::FilesTotal, "6000000"),
            Kind::LowSpace => (Cap::LowSpace, "15GB"),
            Kind::FullSoon | Kind::FileFlood => return None,
        };
        let name = RULES[cap as usize].name;
        Some(format!(
            "If this is normal on this computer, change the cap, for example: disk-watcher caps {name} {example}"
        ))
    }

    /// The cap in bytes or files. `free` is the free space before the loss.
    pub fn limit(&self, cap: Cap, free: u64, total: u64) -> u64 {
        // On a volume under 200 GB the fixed amounts would be a large part of it, so there
        // they are a share of its size.
        let default = match cap {
            Cap::SpaceDay => (free / 4).clamp((10 * GB).min(total / 20), 100 * GB),
            Cap::SpaceWeek => (free / 5 * 2).clamp((20 * GB).min(total / 10), 200 * GB),
            Cap::FilesDay => 1_000_000,
            Cap::FilesWeek => 2_000_000,
            Cap::FilesTotal | Cap::UrgentFiles => 3_000_000,
            Cap::LowSpace => (total / 20).clamp(20 * GB, 60 * GB).min(total / 10),
            Cap::UrgentLowSpace => (total / 50).clamp(10 * GB, 30 * GB).min(total / 20),
        };
        let Some(set) = self.0[cap as usize] else {
            return default.max(1);
        };
        let limit = match cap {
            Cap::SpaceDay | Cap::SpaceWeek => set.of(free),
            // Above half of the volume it would never be quiet.
            Cap::LowSpace => set.of(total).min(total / 2),
            Cap::UrgentLowSpace => set.of(total).min(total / 2).max(default),
            _ => set.of(0),
        };
        limit.max(1)
    }
}

/// Reads "50 GB", "2.5%" or "2000000". `None` for anything outside the allowed range.
fn read(rule: &Rule, text: &str) -> Option<Value> {
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let number: f64 = text[..end].parse().ok()?;
    let within = |n: f64, (low, high): (u64, u64)| {
        let n = n.round();
        (n >= low as f64 && n <= high as f64).then_some(n as u64)
    };
    let space = rule.share.is_some();
    let unit = match text[end..].trim().to_ascii_uppercase().as_str() {
        "%" => return within(number * 100.0, rule.share?).map(Value::Share),
        "MB" if space => MB,
        "GB" if space => GB,
        "TB" if space => TB,
        "" if !space => 1,
        _ => return None,
    };
    // Whole megabytes, so that the file says exactly what counts.
    let n = if space {
        (number * unit as f64 / MB as f64).round() * MB as f64
    } else {
        number
    };
    within(n, rule.fixed).map(Value::Fixed)
}
