//! The three patterns that led to this tool, at full size, which exists only here in memory: many
//! small temporary files, copies of an app, and a build cache.

use super::*;

const BEGIN: u64 = 20 * MINUTE;
/// The Mac of the example: 1 TB, of which this much is free when the growth begins.
const FREE: f64 = 110.0;

/// The first message for growth that begins `phase` seconds after a check. Afterwards an hour
/// is still played, for a cap that must stay passed.
fn first(gb: f64, files: f64, seconds: u64, phase: u64) -> Option<(Told, Reading)> {
    let growth = change(BEGIN + phase, seconds, gb, files);
    let computer = Computer::new("", 1000, FREE).with(growth);
    let end = growth.start + seconds + HOUR;
    let mut state = State::default();
    // Slow growth needs no check every minute, and the test would take long.
    let every = if seconds > 2 * DAY {
        5 * MINUTE
    } else {
        MINUTE
    };
    for t in (0..=end).step_by(every as usize) {
        let mut look = |t| {
            let r = computer.at(t);
            let verdict = state.check("data", &r, &Caps::default());
            let told = verdict.message.map(|message| Told {
                t: t.saturating_sub(growth.start),
                message,
                free: r.free,
            });
            (told, r, verdict.look_again)
        };
        let (told, r, again) = look(t);
        if let Some(told) = told {
            return Some((told, r));
        }
        if again && let (Some(told), r, _) = look(t + 10) {
            return Some((told, r));
        }
    }
    None
}

/// The one with the least free space, or else the latest, of growths that begin at different
/// moments between two checks, where that matters. `None` when one of them brings no message.
fn worst(gb: f64, files: f64, seconds: u64) -> Option<(Told, Reading)> {
    let phases = if seconds > DAY { 1 } else { 60 };
    let all: Option<Vec<_>> = (0..phases)
        .step_by(10)
        .map(|phase| first(gb, files, seconds, phase))
        .collect();
    all?.into_iter()
        .min_by_key(|(told, _)| (told.free, std::cmp::Reverse(told.t)))
}

fn row(speed: &str, gb: f64, files: f64, seconds: u64) -> Option<(Told, Reading)> {
    let found = worst(gb, files, seconds);
    match &found {
        Some((told, r)) => {
            let f = &told.message.finding;
            println!(
                "| {speed} | {} | {:?}, {:?} | {:.1} GB | {:.2} million |",
                long(told.t),
                f.level,
                f.kind,
                told.free as f64 / GB as f64,
                (r.files.unwrap() - 2_000_000) as f64 / 1e6
            );
        }
        None => println!("| {speed} | no message | | | |"),
    }
    found
}

fn long(seconds: u64) -> String {
    match seconds {
        0..HOUR => format!("{} min", seconds.div_ceil(MINUTE)),
        HOUR..DAY => format!("{:.1} h", seconds as f64 / HOUR as f64),
        _ => format!("{:.1} days", seconds as f64 / DAY as f64),
    }
}

const OVER: [(&str, u64); 6] = [
    ("1 hour", HOUR),
    ("8 hours", 8 * HOUR),
    ("1 day", DAY),
    ("2 days", 2 * DAY),
    ("7 days", 7 * DAY),
    ("27 days", 27 * DAY),
];

/// 3.9 million files. Assumed: 4 KB each.
#[test]
fn many_small_temp_files() {
    println!("\n| all within | first message after | which | free then | files added by then |");
    for (name, seconds) in OVER {
        assert!(row(name, 16.0, 3.9e6, seconds).is_some(), "{name}");
    }
}

/// 1,112 copies of 1,900 files that share their space. Assumed: 2 MB each for the names.
#[test]
fn copies_of_an_app() {
    println!("\n| all within | first message after | which | free then | files added by then |");
    // The highest count of one hour, 274, all the time.
    row("4 hours", 2.2, 1112.0 * 1900.0, 1112 * HOUR / 274);
    for (name, seconds) in &OVER[2..] {
        row(name, 2.2, 1112.0 * 1900.0, *seconds);
    }
}

/// 103 GB. Assumed: files of 60 KB.
#[test]
fn a_build_cache() {
    println!("\n| GB per minute | first message after | which | free then | files added by then |");
    for speed in [
        0.002, 0.003, 0.004, 0.005, 0.01, 0.02, 0.05, 0.1, 0.5, 1.0, 2.0, 3.0, 4.0, 5.0, 10.0,
    ] {
        row(&speed.to_string(), 103.0, 1.7e6, minutes(speed)).expect("a message");
    }
}

fn minutes(speed: f64) -> u64 {
    (103.0 / speed * 60.0) as u64
}

/// The criterion of J6.1: at least 60 GB free at every speed up to 5 GB per minute. This
/// prints the speeds at which it is not so.
#[test]
fn speeds_at_which_the_cache_is_noticed_late() {
    let slow = (0..110).map(|n| 0.002 * 1.05_f64.powi(n));
    let fast = (40..=500).map(|n| f64::from(n) / 100.0);
    let (mut late, mut least) = (0, FREE);
    for speed in slow.chain(fast) {
        let (told, _) = worst(103.0, 1.7e6, minutes(speed)).expect("a message");
        let free = told.free as f64 / GB as f64;
        least = least.min(free);
        if free < 60.0 {
            let after = long(told.t);
            let kind = told.message.finding.kind;
            println!("late: {speed:.4} GB per minute, {free:.1} GB free after {after}, {kind:?}");
            late += 1;
        }
    }
    println!("late at {late} of 571 speeds, the least is {least:.1} GB free");
    // The Warning for low space is the last one that can come.
    assert!(least > 49.0);
}
