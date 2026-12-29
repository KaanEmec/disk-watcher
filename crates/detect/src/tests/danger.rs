use super::*;

/// Every cap as loose as it can be. The Urgent limits do not move with them.
fn loosest() -> Caps {
    let text = "space-day = 100 TB\nspace-week = 100 TB\nfiles-day = 1000000000\n\
                files-week = 1000000000\nfiles-total = 1000000000\nlow-space = 1 GB";
    let (caps, problems) = Caps::parse(text);
    assert_eq!(problems, Vec::<String>::new());
    caps
}

/// When the first Urgent message comes: seconds after the start of the growth, and how long
/// before the disk is full. The result is the same with the loosest caps.
fn urgent(computer: &Computer, every: u64, end: u64) -> Option<(u64, Option<u64>)> {
    let first = |caps: &Caps| {
        let told = play(computer, caps, every, end);
        told.iter().find(|m| m.urgent()).map(|m| m.t)
    };
    let t = first(&Caps::default());
    assert_eq!(t, first(&loosest()), "caps moved an Urgent message");
    t.map(|t| (t, computer.full_after(t)))
}

const BEGIN: u64 = 20 * MINUTE;

/// Steady growth in GB per minute that starts `phase` seconds after a check and stops at `gb`.
fn steady(total: u64, free: f64, speed: f64, gb: f64, phase: u64) -> Computer {
    let seconds = (gb / speed * 60.0) as u64;
    Computer::new("", total, free).with(change(BEGIN + phase, seconds, gb, 0.0))
}

#[test]
fn steady_growth_is_urgent_in_time() {
    println!(
        "free, GB/min: least time left at the Urgent message, for any start between two checks"
    );
    for (free, speed, at_least) in [
        (100.0, 1.0, 10),
        (100.0, 3.0, 10),
        (100.0, 5.0, 10),
        (640.0, 60.0, 8),
    ] {
        let left = (0..60)
            .map(|phase| {
                let computer = steady(1000, free, speed, free, phase);
                let end = BEGIN + (free / speed * 60.0) as u64;
                urgent(&computer, 60, end).unwrap().1.unwrap()
            })
            .min()
            .unwrap();
        println!("{free}, {speed}: {} min {} s", left / 60, left % 60);
        assert!(left >= at_least * MINUTE);
    }
}

#[test]
fn copies_and_downloads_that_end_are_not_urgent() {
    for phase in 0..60 {
        for (free, speed, gb) in [
            (400.0, 5.0, 30.0),
            (100.0, 4.0, 20.0),
            (100.0, 32.0, 16.0),
            (100.0, 16.0, 16.0),
            (100.0, 8.0, 16.0),
        ] {
            let computer = steady(1000, free, speed, gb, phase);
            let found = urgent(&computer, 60, 2 * HOUR);
            assert_eq!(found, None, "{free} {speed} {gb} {phase}");
        }
    }
}

#[test]
fn low_space_needs_no_history() {
    let check = |total: u64, free: u64| {
        let mut state = State::default();
        let r = reading(0, free * GB / 10, total * GB, 1);
        state.check("data", &r, &loosest()).message
    };
    for (total, limit) in [(128, 64), (256, 100), (1000, 200), (4000, 300)] {
        let message = check(total, limit - 1).unwrap();
        assert_eq!(message.finding.kind, Kind::LowSpace);
        assert_eq!(message.finding.level, Level::Urgent);
        assert_eq!(check(total, limit), None);
    }
}

#[test]
fn a_flood_of_files_is_urgent_while_it_goes_on() {
    let flood = Computer::new("", 1000, 500.0).with(change(HOUR, 10 * HOUR, 0.0, 3_300_000.0));
    let (t, _) = urgent(&flood, 60, 12 * HOUR).unwrap();
    assert!((3_000_000..3_030_000).contains(&(flood.at(t).files.unwrap() - 2_000_000)));

    // The same number came while the computer was not checked, and nothing follows.
    let told = play_with(&loosest(), 60, 5 * HOUR, |t| {
        let slept = if t > HOUR { 8 * HOUR } else { 0 };
        flood.at(t.min(HOUR) + 2 * slept).clone_at(t + slept)
    });
    assert!(told.is_empty());
}

impl Reading {
    fn clone_at(mut self, t: u64) -> Self {
        (self.time, self.clock) = (START + t, 1000 + t);
        self
    }
}

#[test]
fn table_of_histories_and_messages() {
    println!("disk    history                     first Warning   first Urgent    time left then");
    for (total, free) in [(128, 40.0), (256, 60.0), (1000, 640.0), (4000, 1500.0)] {
        let one = |gb: f64, minutes: u64| change(BEGIN, minutes * 60, gb, 0.0);
        let rows = [
            (
                "one huge file, 30 GB/min",
                one(free, (free / 30.0) as u64 + 1),
                60,
            ),
            ("steady, 5 GB/min", one(free, (free / 5.0) as u64), 60),
            ("steady, 1 GB/min", one(free, free as u64), 60),
            ("slow, full in 5 days", one(free, 5 * 1440), 300),
            ("download of a fifth, 1 h", one(free / 5.0, 60), 60),
            ("build of 8 GB, 10 min", one(8.0, 10), 60),
        ];
        for (name, growth, every) in rows {
            let computer = Computer::new(name, total, free).with(growth);
            let end = growth.start + growth.seconds;
            let row = |restart: bool| {
                let told = play_with(&Caps::default(), every, end, |t| {
                    let mut r = computer.at(t);
                    let middle = growth.start + growth.seconds / 2;
                    if restart && t > middle {
                        (r.boot, r.clock) = (8, t - middle);
                    }
                    r
                });
                let warning = told.iter().find(|m| !m.urgent()).map(|m| m.t);
                (warning, told.iter().find(|m| m.urgent()).map(|m| m.t))
            };
            let (warning, urgent) = row(false);
            assert_eq!((warning, urgent), row(true), "a restart changed {name}");
            let after = |t: Option<u64>| t.map_or("-".into(), |t| text(t - BEGIN));
            let left = urgent.and_then(|t| computer.full_after(t)).map(text);
            println!(
                "{total:>4} GB {name:<27} {:<15} {:<15} {}",
                after(warning),
                after(urgent),
                left.unwrap_or("-".into())
            );
            let harmless = name.starts_with("build") || name.starts_with("download");
            assert_eq!(urgent.is_none(), harmless, "{name}");
        }
    }
}

fn text(seconds: u64) -> String {
    format!("{} h {:02} min", seconds / HOUR, seconds % HOUR / MINUTE)
}
