//! Turns measures into incidents: when to speak, when to repeat it, and when it is over.

use crate::history::{DAY, HOUR, MINUTE};
use crate::rules::Measure;
use crate::{Finding, Kind, Level, Message, Reason, Verdict};

/// A cap must stay passed this long, and an incident must stay on the safe side this long.
const LASTING: u64 = 10 * MINUTE;
/// Urgent messages: this often in the first hour, and later.
const FIRST_HOUR: u64 = 10 * MINUTE;
const LATER: u64 = 30 * MINUTE;
/// Danger that has not become worse for this long is how the owner lives: once a day is enough.
const CALM: u64 = 4 * HOUR;
/// Checks do not come to the second. One that is a little early still counts.
const EARLY: u64 = 30;

/// What belongs together, however many limits it passes. An Urgent topic takes over from
/// the Warnings about the same trouble.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    /// Low space and soon full.
    Danger,
    Flood,
    Space,
    Files,
    Low,
}

const NAMES: [(Topic, &str); 5] = [
    (Topic::Danger, "danger"),
    (Topic::Flood, "flood"),
    (Topic::Space, "space"),
    (Topic::Files, "files"),
    (Topic::Low, "low"),
];

impl Topic {
    pub fn name(self) -> &'static str {
        NAMES[self as usize].1
    }

    pub fn from_name(name: &str) -> Option<Self> {
        NAMES.iter().find(|(_, n)| *n == name).map(|(t, _)| *t)
    }

    fn urgent(self) -> Self {
        match self {
            Topic::Danger | Topic::Space | Topic::Low => Topic::Danger,
            Topic::Flood | Topic::Files => Topic::Flood,
        }
    }
}

pub fn topic(finding: &Finding) -> Topic {
    match (finding.kind, finding.level) {
        (Kind::FullSoon, _) | (Kind::LowSpace, Level::Urgent) => Topic::Danger,
        (Kind::LowSpace, _) => Topic::Low,
        (Kind::FileFlood, _) => Topic::Flood,
        (Kind::SpaceDay | Kind::SpaceWeek, _) => Topic::Space,
        (Kind::FilesDay | Kind::FilesWeek | Kind::FilesTotal, _) => Topic::Files,
    }
}

/// All moments are those of the history, not of the wall clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incident {
    pub topic: Topic,
    /// When the limit was passed. Nothing for a peak below it.
    passed: Option<u64>,
    /// Since when it is on the safe side again.
    safe: Option<u64>,
    /// The first and the last message. Without one the user knows nothing of it yet.
    first: Option<u64>,
    told: Option<u64>,
    /// `used` when the growth began, and at the last message.
    base: u64,
    told_used: u64,
    /// The worst so far, and when it last became notably worse.
    worst: u64,
    worse_at: u64,
}

impl Incident {
    fn new(m: &Measure, at: u64) -> Self {
        Self {
            topic: m.topic,
            passed: None,
            safe: None,
            first: None,
            told: None,
            base: 0,
            told_used: 0,
            worst: m.used,
            worse_at: at,
        }
    }

    pub fn fields(&self) -> [Option<u64>; 8] {
        let told = self.told.map(|_| self.told_used);
        [
            self.passed,
            self.safe,
            self.first,
            self.told,
            Some(self.base),
            told,
            Some(self.worst),
            Some(self.worse_at),
        ]
    }

    pub fn from_fields(topic: Topic, f: [Option<u64>; 8]) -> Option<Self> {
        Some(Self {
            topic,
            passed: f[0],
            safe: f[1],
            first: f[2],
            told: f[3],
            base: f[4]?,
            told_used: f[5].unwrap_or(0),
            worst: f[6]?,
            worse_at: f[7]?,
        })
    }

    /// Follows the measure. Returns false when the incident is over.
    fn follow(&mut self, m: &Measure, at: u64) -> bool {
        if m.used > self.worst.saturating_add(m.notable) {
            (self.worst, self.worse_at) = (m.used, at);
        }
        if m.passed {
            self.passed.get_or_insert(at);
        } else if self.told.is_none() && m.safe {
            self.passed = None;
        }
        let quiet = m.safe && !m.passed && (self.told.is_some() || !m.peak);
        if !quiet {
            self.safe = None;
            return true;
        }
        if at - *self.safe.get_or_insert(at) < LASTING {
            return true;
        }
        if m.peak {
            // Still more than usual, but that was already noted.
            *self = Self::new(m, at);
        }
        m.peak
    }

    /// Whether to say something now, and why.
    fn due(&self, m: &Measure, at: u64) -> Option<Reason> {
        if !m.passed {
            return None;
        }
        let urgent = m.finding.level == Level::Urgent;
        let (Some(first), Some(told)) = (self.first, self.told) else {
            let lasted = at - self.passed? >= LASTING;
            return (urgent || lasted).then_some(Reason::New);
        };
        let doubled = m.topic != Topic::Low
            && m.used.saturating_sub(self.base) >= 2 * self.told_used.saturating_sub(self.base);
        let grows = m.used >= self.told_used.saturating_add(m.notable);
        if !urgent && grows && doubled {
            return Some(Reason::Worse);
        }
        let pause = match () {
            _ if !urgent && !grows => return None,
            _ if !urgent || at - self.worse_at >= CALM => DAY,
            _ if told - first + EARLY < HOUR => FIRST_HOUR,
            _ => LATER,
        };
        (at - told + EARLY >= pause).then_some(Reason::Repeated)
    }

    fn mark_told(&mut self, m: &Measure, at: u64) {
        if self.told.is_none() {
            self.first = Some(at);
            self.base = m.used.saturating_sub(m.finding.amount);
        }
        self.told = Some(at);
        self.told_used = m.used;
    }

    pub fn forget_message(&mut self) {
        (self.first, self.told) = (None, None);
    }
}

/// Brings the incidents of one volume up to date and picks at most one message.
pub fn update(incidents: &mut Vec<Incident>, measures: Vec<Measure>, at: u64) -> Verdict {
    let mut verdict = Verdict::default();
    for m in &measures {
        let found = incidents.iter().position(|i| i.topic == m.topic);
        let i = found.unwrap_or_else(|| {
            incidents.push(Incident::new(m, at));
            incidents.len() - 1
        });
        let goes_on = (found.is_some() || m.passed || m.peak) && incidents[i].follow(m, at);
        if !goes_on {
            incidents.remove(i);
        } else if found.is_none() && m.finding.level == Level::Warning {
            verdict.noted.push(noted(&m.finding));
        }
    }

    for m in measures {
        let mut told = incidents.iter().filter(|i| i.told.is_some());
        let urgent = m.topic.urgent();
        let warned = told.clone().any(|i| i.topic.urgent() == m.topic);
        let danger = m.topic != urgent && told.any(|i| i.topic == urgent);
        let Some(i) = incidents.iter_mut().find(|i| i.topic == m.topic) else {
            continue;
        };
        if danger {
            // The Urgent messages speak for it. It is not told again when they end.
            if i.passed.is_some() {
                i.mark_told(&m, at);
            }
        } else if verdict.message.is_none()
            && let Some(mut reason) = i.due(&m, at)
        {
            if reason == Reason::New && warned {
                reason = Reason::Worse;
            }
            i.mark_told(&m, at);
            verdict.message = Some(Message {
                reason,
                finding: m.finding.clone(),
            });
        }
        verdict.open.push(match i.told {
            Some(_) => m.finding,
            None => noted(&m.finding),
        });
    }
    verdict
}

fn noted(finding: &Finding) -> Finding {
    Finding {
        level: Level::Noted,
        ..finding.clone()
    }
}
