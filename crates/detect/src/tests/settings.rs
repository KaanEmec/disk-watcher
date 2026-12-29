use super::*;

#[test]
fn the_table_of_the_specification() {
    let caps = Caps::default();
    println!("total, free: day, week, low space Warning, low space Urgent (GB)");
    for (total, free, expected) in [
        (256, 60, [15, 24, 20, 10]),
        (512, 150, [38, 60, 26, 10]),
        (1000, 640, [100, 200, 50, 20]),
        (2000, 1200, [100, 200, 60, 30]),
    ] {
        let all = [
            Cap::SpaceDay,
            Cap::SpaceWeek,
            Cap::LowSpace,
            Cap::UrgentLowSpace,
        ];
        let gb =
            all.map(|cap| (caps.limit(cap, free * GB, total * GB) as f64 / 1e9).round() as u64);
        println!("{total}, {free}: {gb:?}");
        assert_eq!(gb, expected);
    }
}

#[test]
fn a_changed_cap_counts_at_the_next_check() {
    let mut state = State::default();
    let mut check = |t: u64, caps: &Caps| {
        let r = reading(t, 300 * GB, 1000 * GB, 1_000_000 + t * 10);
        state.check("data", &r, caps).open.len()
    };
    let mut caps = Caps::default();
    for t in (0..HOUR).step_by(60) {
        assert_eq!(check(t, &caps), 0);
    }
    caps.set("files-day", "20000").unwrap();
    assert_eq!(check(HOUR, &caps), 1);
    caps.set("files-day", "default").unwrap();
    assert_eq!(caps, Caps::default());
}

#[test]
fn senseless_values_leave_the_default() {
    for (name, value) in [
        ("space-day", "0 GB"),
        ("space-day", "-5 GB"),
        ("space-day", "50"),
        ("space-day", "1,5 TB"),
        ("space-day", "120%"),
        ("space-day", "nan GB"),
        ("files-day", "0"),
        ("files-day", "-1"),
        ("files-day", "many"),
        ("files-day", "30%"),
        ("urgent-low-space", "9 GB"),
        ("urgent-low-space", "1%"),
        ("urgent-files", "3000001"),
        ("no-such-cap", "1 GB"),
    ] {
        let (caps, problems) = Caps::parse(&format!("{name} = {value}\nfiles-week = 5000\n"));
        assert_eq!(problems.len(), 1, "{name} = {value}");
        assert_eq!(caps, Caps::parse("files-week = 5000").0);
    }
    let (caps, problems) = Caps::parse(&"\u{fffd}\0rubbish\n".repeat(10_000));
    assert!(caps == Caps::default() && problems.len() < 10);
}

#[test]
fn settings_survive_the_file() {
    let mut caps = Caps::default();
    for (name, value) in [
        ("space-day", "1.5TB"),
        ("space-week", "12.5%"),
        ("low-space", "15 gb"),
        ("urgent-low-space", "25 GB"),
        ("files-day", "2000000"),
    ] {
        caps.set(name, value).unwrap();
    }
    assert_eq!(Caps::parse(&caps.render()), (caps.clone(), vec![]));
    assert_eq!(
        Caps::parse(&Caps::default().render()),
        (Caps::default(), vec![])
    );
    // Stricter on a small volume, but never looser than the default of a large one.
    let urgent = |total| caps.limit(Cap::UrgentLowSpace, 0, total * GB) / GB;
    assert_eq!((urgent(500), urgent(4000)), (25, 30));
}
