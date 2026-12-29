use super::*;

const DAYS: u64 = 28;

/// Something that happens every day at about this hour, and what is left of it at night.
fn daily(c: &mut Computer, dice: &mut Dice, hour: u64, hours: u64, gb: f64, files: f64, kept: f64) {
    for day in 0..DAYS + 3 {
        let (gb, files) = (gb * dice.about(), files * dice.about());
        let start = day * DAY + hour * HOUR + dice.next() % HOUR;
        c.changes.push(change(start, hours * HOUR, gb, files));
        let night = day * DAY + 22 * HOUR + dice.next() % HOUR;
        let gone = kept - 1.0;
        c.changes.push(change(night, 600, gb * gone, files * gone));
    }
}

/// Seven computers with an ordinary life, and an anomaly for each that starts on day 28.
fn computers() -> Vec<(Computer, Change)> {
    let mut dice = Dice(2026);
    let dice = &mut dice;
    let on = |day: u64, hour: u64| day * DAY + hour * HOUR;
    let bad = |hours: u64, gb: f64, files: f64| change(on(DAYS, 1), hours * HOUR, gb, files);

    let mut office = Computer::new("office laptop, 256 GB", 256, 70.0);
    daily(&mut office, dice, 9, 8, 1.0, 5e3, 0.1);
    let mut office =
        office
            .with(change(on(9, 12), HOUR, 12.0, 8e4))
            .with(change(on(9, 14), HOUR, -9.0, -6e4));
    office.changes.push(change(on(20, 10), 600, 3.0, 2e4));

    let mut family = Computer::new("family PC, nearly full", 500, 14.0);
    daily(&mut family, dice, 17, 4, 0.8, 4e3, 0.0);

    let mut gamer = Computer::new("gamer, 2 TB", 2000, 700.0);
    daily(&mut gamer, dice, 19, 2, 4.0, 2e3, 0.1);
    let gamer = gamer
        .with(change(on(3, 18), 2 * HOUR, 85.0, 6e4))
        .with(change(on(10, 18), HOUR, -80.0, -5e4))
        .with(change(on(10, 20), HOUR, 60.0, 9e4))
        .with(change(on(18, 18), 3 * HOUR, 125.0, 1e5));

    let mut editor = Computer::new("video editor, 4 TB", 4000, 2000.0);
    daily(&mut editor, dice, 10, 7, 15.0, 3e3, 0.1);
    for week in 0..5 {
        for (day, gb) in [(0, 70.0), (3, 80.0), (5, -165.0)] {
            let start = on(week * 7 + day, 9);
            editor.changes.push(change(start, 1200, gb, gb * 10.0));
        }
    }

    let mut developer = Computer::new("developer, many agents", 1000, 400.0);
    daily(&mut developer, dice, 8, 14, 35.0, 3e5, 0.03);
    daily(&mut developer, dice, 11, 1, 12.0, 1.5e5, 0.0);

    let mut new = Computer::new("new computer, set up", 512, 440.0);
    daily(&mut new, dice, 9, 8, 2.0, 1e4, 0.2);
    let new = new
        .with(change(on(0, 9), 4 * HOUR, 55.0, 4.5e5))
        .with(change(on(1, 9), 10 * HOUR, 60.0, 1.2e5))
        .with(change(on(2, 9), 3 * HOUR, 25.0, 2e5));

    let mut synced = Computer::new("sync and backup", 1000, 350.0);
    daily(&mut synced, dice, 6, 15, 40.0, 5e4, 0.02);
    daily(&mut synced, dice, 12, 2, 10.0, 3e4, 0.05);

    vec![
        (office, bad(12, 30.0, 0.0)),
        (family, bad(20, 1.0, 1.5e6)),
        (gamer, bad(10, 250.0, 0.0)),
        (editor, bad(8, 480.0, 0.0)),
        (developer, bad(9, 5.0, 2.7e6)),
        (new, bad(10, 120.0, 0.0)),
        (synced, bad(12, 150.0, 0.0)),
    ]
}

#[test]
fn ordinary_months_are_quiet_and_anomalies_are_not() {
    println!("computer                    28 normal days          anomaly told");
    for (computer, bad) in computers() {
        let told = play(&computer, &Caps::default(), 300, DAYS * DAY);
        let (urgent, warnings): (Vec<_>, Vec<_>) = told.iter().partition(|m| m.urgent());
        let name = computer.name;
        // The one computer where low space is the normal state.
        let expected =
            |m: &Told| name.starts_with("family") && m.message.finding.kind == Kind::LowSpace;
        let after = play(
            &computer.clone().with(bad),
            &Caps::default(),
            300,
            bad.start + 2 * DAY,
        );
        let warned = after.iter().find(|m| {
            m.t > bad.start && matches!(m.message.finding.kind, Kind::SpaceDay | Kind::FilesDay)
        });
        let warned = warned.unwrap_or_else(|| panic!("nothing for {name}"));
        println!(
            "{name:<27} {} Warnings, {} Urgent    after {} h: {}",
            warnings.len(),
            urgent.len(),
            (warned.t - bad.start) / HOUR,
            warned.line()
        );
        warnings.iter().for_each(|m| println!("    {}", m.line()));
        let needless = warnings.iter().filter(|m| !expected(m)).count();
        assert!(needless <= 1 && urgent.is_empty(), "{name}");
    }
}

#[test]
fn a_nightly_runaway_never_becomes_normal() {
    let every_night = |cleaned: bool| {
        let mut computer = Computer::new("", 1000, 500.0);
        for night in 0..DAYS {
            let start = night * DAY + 23 * HOUR;
            computer
                .changes
                .push(change(start, 7 * HOUR, 1.0, 1_100_000.0));
            if cleaned {
                computer
                    .changes
                    .push(change(start + 10 * HOUR, HOUR, -1.0, -1_100_000.0));
            }
        }
        play(&computer, &Caps::default(), 300, DAYS * DAY + 12 * HOUR)
    };
    for cleaned in [true, false] {
        let told = every_night(cleaned);
        println!(
            "1,100,000 files a night, cleaned up by day: {cleaned}: {} messages",
            told.len()
        );
        for night in [0, DAYS - 1] {
            let start = night * DAY + 23 * HOUR;
            let warned = told.iter().any(|m| (start..start + DAY).contains(&m.t));
            assert!(warned, "night {night}");
        }
    }
}

fn first_warning(computer: &Computer, every: u64, end: u64) -> Option<Told> {
    let told = play(computer, &Caps::default(), every, end);
    told.into_iter().find(|m| !m.urgent())
}

#[test]
fn slow_growth_and_the_three_patterns() {
    let files =
        |hours: u64, n: f64| Computer::new("", 1000, 500.0).with(change(0, hours * HOUR, 0.0, n));
    let space =
        |hours: u64| Computer::new("", 1000, 110.0).with(change(0, hours * HOUR, 103.0, 0.0));
    let mut rows = vec![(
        "110,000 files a day".to_string(),
        files(28 * 24, 110_000.0 * 28.0),
        28 * 24,
    )];
    for hours in [1, 6, 24, 7 * 24, 28 * 24] {
        rows.push((
            format!("3.9 million files in {hours} h"),
            files(hours, 3.9e6),
            hours,
        ));
    }
    for hours in [1, 6, 24, 5 * 24, 14 * 24] {
        rows.push((
            format!("103 GB in {hours} h, 110 GB free"),
            space(hours),
            hours,
        ));
    }
    for used in [0.0, 20.0] {
        let mut copies = files(20, 274.0 * 1900.0 * 20.0);
        copies.changes[0].gb = used;
        rows.push((format!("274 app copies an hour, {used} GB"), copies, 20));
    }
    for (name, computer, hours) in rows {
        let every = if hours > 48 { 300 } else { 60 };
        let told = first_warning(&computer, every, (hours + 1) * HOUR);
        let told = told.unwrap_or_else(|| panic!("no Warning: {name}"));
        assert!(told.t <= hours * HOUR + 15 * MINUTE, "{name}");
        println!("{name:<36} {} with {} GB free", told.line(), told.free / GB);
    }
}

#[test]
fn what_is_gone_again_gives_no_message() {
    let (caps, _) = Caps::parse("space-day = 20 GB");
    for (name, computer) in [
        (
            "30 GB and 2 million files for 9 minutes, cap 20 GB",
            Computer::new("", 1000, 400.0)
                .with(change(HOUR, 240, 30.0, 2e6))
                .with(change(HOUR + 480, 60, -30.0, -2e6)),
        ),
        (
            "6 million files deleted",
            Computer {
                files: 9e6,
                ..Computer::new("", 1000, 100.0).with(change(HOUR, HOUR, -40.0, -6e6))
            },
        ),
        (
            "500,000 files made and deleted within an hour",
            Computer::new("", 1000, 100.0)
                .with(change(HOUR, 1800, 1.0, 5e5))
                .with(change(HOUR + 1800, 1800, -1.0, -5e5)),
        ),
    ] {
        let told = play(&computer, &caps, 60, 5 * HOUR);
        assert!(told.is_empty(), "{name}: {}", told[0].line());
    }
}

#[test]
fn peaks_are_noted_once_and_compared_with_what_is_usual() {
    let mut computer = Computer::new("", 1000, 400.0);
    daily(&mut computer, &mut Dice(5), 9, 8, 4.0, 1e4, 0.0);
    computer.changes.push(change(20 * DAY, HOUR, 25.0, 0.0));
    let mut state = State::default();
    let mut noted = Vec::new();
    for t in (0..21 * DAY).step_by(300) {
        let verdict = state.check("data", &computer.at(t), &Caps::default());
        assert!(verdict.message.is_none());
        noted.extend(verdict.noted.into_iter().map(|f| (t, f)));
    }
    let [(t, f)] = &noted[..] else {
        panic!("{noted:?}");
    };
    assert!((20 * DAY..20 * DAY + HOUR).contains(t));
    assert_eq!((f.level, f.kind), (Level::Noted, Kind::SpaceDay));
    let usual = f.usual.unwrap();
    assert!((4 * GB..6 * GB).contains(&usual), "{usual}");
}
