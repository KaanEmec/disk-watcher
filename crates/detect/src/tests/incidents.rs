use super::*;

fn warnings(told: &[Told]) -> usize {
    told.iter().filter(|m| !m.urgent()).count()
}

#[test]
fn one_warning_for_one_growth() {
    // 100 GB in 2 hours, then 60 GB more in 3 hours.
    let computer = Computer::new("", 4000, 1500.0)
        .with(change(HOUR, 2 * HOUR, 100.0, 0.0))
        .with(change(3 * HOUR, 3 * HOUR, 60.0, 0.0));
    let told = play(&computer, &Caps::default(), 60, 12 * HOUR);
    assert_eq!(told.len(), 1, "{:?}", told[0].line());
    // Passed for 10 minutes first.
    assert!(told[0].t >= 3 * HOUR + 10 * MINUTE);
}

#[test]
fn a_long_growth_is_told_once_a_day_and_at_each_doubling() {
    let computer = Computer::new("", 4000, 3000.0).with(change(0, 5 * DAY, 750.0, 0.0));
    let told = play(&computer, &Caps::default(), 60, 5 * DAY);
    told.iter().for_each(|m| println!("{}", m.line()));
    let doubled = told.iter().filter(|m| m.message.reason == Reason::Worse);
    let doublings = doubled.count();
    // 100 and 200 GB. By 400 GB the daily message has said more in between.
    assert_eq!(doublings, 1);
    assert!(told.windows(2).all(|m| m[1].t - m[0].t <= DAY));
    assert!((5..=5 + doublings).contains(&told.len()));
}

#[test]
fn urgent_is_repeated_while_space_falls() {
    // 9 GB left, and every hour 1 GB less.
    let computer = Computer::new("", 256, 9.0).with(change(0, 4 * HOUR, 4.0, 0.0));
    let told = play(&computer, &Caps::default(), 60, 3 * HOUR);
    assert!(told.iter().all(Told::urgent));
    let minutes: Vec<u64> = told.iter().map(|m| m.t / 60).collect();
    assert_eq!(minutes, [0, 10, 20, 30, 40, 50, 60, 90, 120, 150, 180]);
}

#[test]
fn a_disk_that_is_always_full_is_told_once_a_day() {
    // Free space moves up and down by 200 MB for a week.
    let world = |t: u64| reading(t, 8 * GB + (t / 600 % 3) * 100_000_000, 500 * GB, 1);
    let told = play_with(&Caps::default(), 60, 7 * DAY, world);
    let later: Vec<u64> = told.iter().map(|m| m.t).filter(|t| *t > 4 * HOUR).collect();
    println!(
        "first 4 hours: {}, later: {}",
        told.len() - later.len(),
        later.len()
    );
    assert!(later.windows(2).all(|t| t[1] - t[0] >= DAY - MINUTE));
    assert_eq!(later.len(), 6);
}

#[test]
fn swinging_around_a_limit_is_one_incident() {
    let swing = |t: u64| ((t as f64 / 7.0 / 60.0).sin() * 0.05 + 1.0) * GB as f64;
    let count = |total: u64, limit: f64| {
        let world = |t: u64| {
            let free = if t < 2 * HOUR {
                swing(t) * limit
            } else {
                limit * 1.3 * GB as f64
            };
            reading(t, free as u64, total * GB, 1)
        };
        play_with(&Caps::default(), 60, 3 * HOUR, world)
    };
    let low = count(500, 25.0);
    assert_eq!((low.len(), warnings(&low)), (1, 1));
    // Around an Urgent limit it is still Urgent: the same few repeats, not one per crossing.
    let urgent = count(500, 10.0);
    println!(
        "swinging 5% around an Urgent limit for 2 hours: {} messages",
        urgent.len()
    );
    assert!(urgent.len() <= 9 && urgent.windows(2).all(|m| m[1].t - m[0].t >= 10 * MINUTE));
}

#[test]
fn a_state_that_is_never_saved_still_speaks_at_a_measured_pace() {
    let mut sent = Vec::new();
    for t in (7..DAY).step_by(60) {
        let r = reading(t, 5 * GB, 500 * GB, 1);
        let verdict = State::default().check("data", &r, &Caps::default());
        if verdict.message.is_some() && speak_unsaved(r.time) {
            sent.push(t);
        }
    }
    assert_eq!(sent.len(), 24 * 6);
    assert!(sent.windows(2).all(|t| t[1] - t[0] == 600));
}

#[test]
fn incidents_do_not_hide_each_other() {
    // Space and files grow at once on one volume, another volume is full.
    let computer = Computer::new("", 1000, 300.0).with(change(0, 5 * HOUR, 90.0, 1_500_000.0));
    let mut state = State::default();
    let mut kinds = Vec::new();
    for t in (0..=6 * HOUR).step_by(60) {
        for (name, r) in [
            ("data", computer.at(t)),
            ("backup", reading(t, 5 * GB, 500 * GB, 1)),
        ] {
            let message = state.check(name, &r, &Caps::default()).message;
            kinds.extend(message.map(|m| (name, m.finding.kind)));
        }
    }
    let count = |name, kind| kinds.iter().filter(|k| **k == (name, kind)).count();
    assert_eq!(count("data", Kind::SpaceDay), 1);
    assert_eq!(count("data", Kind::FilesDay), 1);
    assert!(count("backup", Kind::LowSpace) > 7);
}

#[test]
fn a_message_that_failed_is_tried_again() {
    let mut state = State::default();
    let mut check = |t, sent: bool| {
        let r = reading(t, 5 * GB, 500 * GB, 1);
        let message = state.check("data", &r, &Caps::default()).message;
        if let Some(m) = message.as_ref().filter(|_| !sent) {
            state.not_sent("data", m);
        }
        message.is_some()
    };
    assert!(check(0, false) && check(60, true) && !check(120, true));
}
