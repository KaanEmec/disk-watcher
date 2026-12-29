use super::*;
use std::time::Instant;

fn long_history(days: u64) -> State {
    let caps = Caps::default();
    let mut state = State::default();
    let mut dice = Dice(42);
    let last_days = (days - 3) * DAY;
    let times = (0..last_days)
        .step_by(300)
        .chain((last_days..days * DAY).step_by(60));
    for t in times {
        for (name, gb) in [("data", 900), ("work", 3000), ("photos", 12000)] {
            let free = gb * GB - dice.next() % (4 * GB);
            let mut r = reading(t, free, 16_000 * GB, 30_000_000 + dice.next() % 90_000);
            r.changes = Some(1_000_000_000_000 + t * 999);
            state.check(name, &r, &caps);
        }
    }
    state
}

#[test]
fn sixty_days_of_three_volumes_stay_small_and_fast() {
    let state = long_history(60);
    let text = state.render();
    let start = Instant::now();
    let rounds = 100;
    for _ in 0..rounds {
        let mut state = State::parse(&text).0;
        for name in ["data", "work", "photos"] {
            let r = reading(60 * DAY, 900 * GB, 16_000 * GB, 30_000_000);
            state.check(name, &r, &Caps::default());
        }
        assert!(state.render().len() > 1000);
    }
    println!(
        "60 days, 3 volumes: {} bytes in {} lines; load, check and save: {:?}",
        text.len(),
        text.lines().count(),
        start.elapsed() / rounds
    );
    assert!(text.len() < 256 * 1024);
}

#[test]
fn a_damaged_history_is_read_or_replaced() {
    let good = long_history(10).render();
    let mut dice = Dice(99);
    let mut replaced = 0;
    for round in 0..1000 {
        let mut bytes = good.clone().into_bytes();
        let place = dice.next() as usize % bytes.len();
        match round % 4 {
            0 => bytes.truncate(place),
            1 => bytes[place] = dice.next() as u8,
            2 => {
                let end = (place + dice.next() as usize % 5000).min(bytes.len());
                bytes[place..end].fill_with(|| dice.next() as u8);
            }
            _ => bytes = (0..place / 50).map(|_| dice.next() as u8).collect(),
        }
        let text = String::from_utf8_lossy(&bytes);
        let (mut state, problem) = State::parse(&text);
        assert!(problem.is_some() == (state == State::default()) || text == good);
        replaced += u32::from(problem.is_some());
        let verdict = state.check("data", &reading(0, 5 * GB, 500 * GB, 1), &Caps::default());
        assert!(verdict.message.is_some(), "low space still counts");
    }
    println!("1000 damaged histories: {replaced} replaced by a new one");

    let newer = good.replacen("history 1", "history 2", 1);
    assert!(State::parse(&newer).1.unwrap().contains("another version"));
    assert!(State::parse("").1.unwrap().contains("missing"));
}

/// 100 GB free, 1 GB lost per hour, and something odd in the middle.
fn with_a_jump(odd: impl Fn(u64, &mut Reading)) -> Vec<Told> {
    play_with(&Caps::default(), 60, 12 * HOUR, |t| {
        let mut r = reading(t, 100 * GB - t * GB / HOUR, 500 * GB, 1_000_000 + t);
        odd(t, &mut r);
        r
    })
}

#[test]
fn gaps_restarts_and_clock_changes_are_no_jump() {
    let after = 3 * HOUR;
    let slept = with_a_jump(|t, r| {
        if t > after {
            r.time += 8 * HOUR;
            r.clock += 8 * HOUR;
            r.free -= 8 * GB;
        }
    });
    let set_back = with_a_jump(|t, r| {
        if t > after {
            r.time -= DAY;
        }
    });
    let restarted = with_a_jump(|t, r| {
        if t > after {
            (r.boot, r.clock) = (8, t - after);
            r.time -= DAY;
        }
    });
    for told in [slept, set_back, restarted] {
        let lines: Vec<_> = told.iter().map(Told::line).collect();
        assert!(lines.is_empty(), "{lines:?}");
    }
}

#[test]
fn the_beginning_of_a_growth_is_found() {
    // Quiet for 5 hours, then 20 GB in 40 minutes. The clock is set back in between.
    let computer = Computer::new("", 500, 70.0).with(change(5 * HOUR, 40 * MINUTE, 20.0, 0.0));
    let told = play_with(&Caps::default(), 60, 7 * HOUR, |t| {
        let mut r = computer.at(t);
        if t > 5 * HOUR + 10 * MINUTE {
            r.time -= 3 * DAY;
        }
        r
    });
    let first = &told[0].message.finding;
    assert_eq!(first.kind, Kind::SpaceDay);
    let changes = first.since_changes.unwrap() / 10;
    assert!(changes.abs_diff(5 * HOUR) <= 3 * MINUTE, "{changes}");
    let since = first.since + 3 * DAY - START;
    assert!(since.abs_diff(5 * HOUR) <= 3 * MINUTE, "{since}");
}
