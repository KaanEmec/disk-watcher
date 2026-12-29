//! Made-up computers. All numbers live in memory; no test writes a file.

mod danger;
mod history;
mod incidents;
mod normal_life;
mod settings;
mod three_patterns;

use crate::*;

const GB: u64 = 1_000_000_000;
const MINUTE: u64 = 60;
const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;
/// A Monday at midnight, UTC.
const START: u64 = 1_767_571_200;

fn reading(t: u64, free: u64, total: u64, files: u64) -> Reading {
    Reading {
        time: START + t,
        clock: 1000 + t,
        boot: 7,
        free,
        total,
        files: Some(files),
        changes: Some(t * 10),
    }
}

/// Something that takes or gives back space and files evenly over a while.
#[derive(Clone, Copy)]
struct Change {
    start: u64,
    seconds: u64,
    gb: f64,
    files: f64,
}

fn change(start: u64, seconds: u64, gb: f64, files: f64) -> Change {
    Change {
        start,
        seconds,
        gb,
        files,
    }
}

#[derive(Clone)]
struct Computer {
    name: &'static str,
    total_gb: u64,
    free_gb: f64,
    files: f64,
    changes: Vec<Change>,
}

impl Computer {
    fn new(name: &'static str, total_gb: u64, free_gb: f64) -> Self {
        Self {
            name,
            total_gb,
            free_gb,
            files: 2e6,
            changes: Vec::new(),
        }
    }

    fn with(mut self, change: Change) -> Self {
        self.changes.push(change);
        self
    }

    fn at(&self, t: u64) -> Reading {
        let (mut free, mut files) = (self.free_gb, self.files);
        for c in self.changes.iter().filter(|c| c.start < t) {
            let part = ((t - c.start) as f64 / c.seconds as f64).min(1.0);
            free -= c.gb * part;
            files += c.files * part;
        }
        let free = (free.max(0.0) * GB as f64) as u64;
        reading(t, free, self.total_gb * GB, files.max(0.0) as u64)
    }

    /// Seconds from `t` until the disk is full, if it goes on like this for a day.
    fn full_after(&self, t: u64) -> Option<u64> {
        (0..DAY).find(|s| self.at(t + s).free == 0)
    }
}

struct Told {
    t: u64,
    message: Message,
    free: u64,
}

impl Told {
    fn urgent(&self) -> bool {
        self.message.finding.level == Level::Urgent
    }

    fn line(&self) -> String {
        let f = &self.message.finding;
        format!(
            "day {} {:02}:{:02} {:?} {:?} {:?}",
            self.t / DAY,
            self.t % DAY / HOUR,
            self.t % HOUR / MINUTE,
            f.level,
            f.kind,
            self.message.reason
        )
    }
}

/// Checks `computer` from 0 to `end` like the real program: with the second look, and with the
/// state saved and loaded now and then.
fn play(computer: &Computer, caps: &Caps, every: u64, end: u64) -> Vec<Told> {
    play_with(caps, every, end, |t| computer.at(t))
}

fn play_with(caps: &Caps, every: u64, end: u64, world: impl Fn(u64) -> Reading) -> Vec<Told> {
    let mut state = State::default();
    let mut told = Vec::new();
    for (n, t) in (0..=end).step_by(every as usize).enumerate() {
        if n % 500 == 0 {
            let (again, problem) = State::parse(&state.render());
            assert!(problem.is_none() && again == state);
            state = again;
        }
        let mut look = |t| {
            let r = world(t);
            let verdict = state.check("data", &r, caps);
            if let Some(message) = verdict.message {
                let free = r.free;
                told.push(Told { t, message, free });
            }
            verdict.look_again
        };
        if look(t) {
            look(t + 10);
        }
    }
    told
}

/// Small, repeatable, good enough to be irregular.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Around 1, from 0.7 to 1.3.
    fn about(&mut self) -> f64 {
        0.7 + (self.next() % 601) as f64 / 1000.0
    }
}
