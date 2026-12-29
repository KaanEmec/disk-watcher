//! Compares the newest reading with every limit. What to say about it is decided in `incidents`.

use crate::caps::{Cap, Caps, FLOOD_NOW, FULL_AT_ONCE, FULL_LATER, FULL_SOON, GB};
use crate::history::{APART, DAY, Growth, MINUTE, Signal, Step, Volume};
use crate::incidents::Topic;
use crate::{Finding, Kind, Level};

/// What one topic looks like right now.
pub struct Measure {
    pub topic: Topic,
    pub finding: Finding,
    /// Beyond its limit.
    pub passed: bool,
    /// At least 10% on the safe side of it.
    pub safe: bool,
    /// More than usual, worth a note even below the limit.
    pub peak: bool,
    /// Grows as things get worse: files, or bytes used.
    pub used: u64,
    /// A change of `used` that is more than ordinary back and forth.
    pub notable: u64,
}

/// `before` is the reading before the newest one. Returns the measures, the most urgent first,
/// and whether a second look after 10 seconds is wanted.
pub fn judge(v: &mut Volume, before: &Step, total: u64, caps: &Caps) -> (Vec<Measure>, bool) {
    let soon_after = v.now.at - before.at < APART;
    let left = seconds_left(v, v.pace(before));
    let within = |limit: u64| left.is_some_and(|l| l < limit);

    let day = v.growth(Signal::Space, DAY);
    let free_before = v.now.free + day.amount;
    let quarter = (free_before / 4).max((10 * GB).min(total / 20));
    let fifth = (free_before / 5).min(20 * GB);

    // A second look never counts as a check of its own, and neither does a check by hand.
    let check = !soon_after;
    let mut at_once = false;
    if check {
        count(&mut v.within_15, within(FULL_SOON) && day.amount >= fifth);
        count(
            &mut v.within_30,
            within(FULL_LATER) && day.amount >= quarter,
        );
    } else {
        // Both over the last minute and in the seconds since the first look.
        let still = seconds_left(v, v.pace_since(before)).is_some_and(|l| l < FULL_AT_ONCE);
        at_once = still && within(FULL_AT_ONCE);
    }
    let full_soon = v.within_15 >= 2 || v.within_30 >= 3 || at_once;
    // The first sign: look again in 10 seconds. It confirms the fastest growth, and it keeps a
    // copy that has just ended from being counted by two checks.
    let look_again = check && !full_soon && (v.within_15 == 1 || within(FULL_AT_ONCE));

    let mut measures = Vec::new();
    let used = total.saturating_sub(v.now.free);
    let minutes_left = left.map(|l| l / 60).filter(|m| *m <= 60);

    let low = |cap, level| {
        let limit = caps.limit(cap, 0, total);
        let finding = Finding {
            level,
            kind: Kind::LowSpace,
            amount: v.now.free,
            limit,
            since: v.wall(day.start.at),
            since_changes: day.start.changes,
            usual: None,
            minutes_left,
        };
        Measure {
            passed: v.now.free < limit,
            safe: v.now.free > limit + limit / 10,
            topic: Topic::Low,
            finding,
            peak: false,
            used,
            notable: limit / 33,
        }
    };
    let mut danger = low(Cap::UrgentLowSpace, Level::Urgent);
    danger.topic = Topic::Danger;
    if full_soon {
        danger.passed = true;
        danger.finding.kind = Kind::FullSoon;
        danger.finding.amount = day.amount;
        danger.finding.limit = 0;
    }
    danger.safe &= v.within_15 == 0 && v.within_30 == 0;
    let low = low(Cap::LowSpace, Level::Warning);

    if let Some(files) = v.now.files {
        let grown = v.growth(Signal::Files, DAY);
        let limit = caps.limit(Cap::UrgentFiles, 0, total);
        let now = v.growth(Signal::Files, 10 * MINUTE).amount;
        if check {
            count(&mut v.flood, grown.amount >= limit && now > FLOOD_NOW);
        }
        measures.push(Measure {
            passed: v.flood >= 2,
            safe: v.flood == 0,
            topic: Topic::Flood,
            finding: finding(v, Kind::FileFlood, Level::Urgent, &grown, limit),
            peak: false,
            used: files,
            notable: limit / 33,
        });
    }
    measures.insert(0, danger);

    let space = |kind, cap, window| {
        let g = v.growth(Signal::Space, window);
        let limit = caps.limit(cap, v.now.free + g.amount, total);
        finding(v, kind, Level::Warning, &g, limit)
    };
    measures.push(growth(
        Topic::Space,
        used,
        [
            space(Kind::SpaceDay, Cap::SpaceDay, DAY),
            space(Kind::SpaceWeek, Cap::SpaceWeek, 7 * DAY),
        ],
    ));
    if let Some(files) = v.now.files {
        let added = |kind, cap, window| {
            let g = v.growth(Signal::Files, window);
            finding(v, kind, Level::Warning, &g, caps.limit(cap, 0, total))
        };
        measures.push(growth(
            Topic::Files,
            files,
            [
                added(Kind::FilesDay, Cap::FilesDay, DAY),
                added(Kind::FilesWeek, Cap::FilesWeek, 7 * DAY),
                added(Kind::FilesTotal, Cap::FilesTotal, 28 * DAY),
            ],
        ));
    }
    measures.push(low);
    (measures, look_again)
}

/// Until the volume is full, if it goes on like this.
fn seconds_left(v: &Volume, pace: Option<(u64, u64)>) -> Option<u64> {
    let (lost, seconds) = pace.filter(|(lost, _)| *lost > 0)?;
    Some((u128::from(v.now.free) * u128::from(seconds) / u128::from(lost)) as u64)
}

fn count(in_a_row: &mut u64, again: bool) {
    *in_a_row = if again { *in_a_row + 1 } else { 0 };
}

fn finding(v: &Volume, kind: Kind, level: Level, g: &Growth, limit: u64) -> Finding {
    let signal = match kind {
        Kind::SpaceDay | Kind::SpaceWeek => Signal::Space,
        _ => Signal::Files,
    };
    Finding {
        level,
        kind,
        amount: g.amount,
        limit,
        since: v.wall(g.start.at),
        since_changes: g.start.changes,
        usual: v.usual(signal),
        minutes_left: None,
    }
}

/// Joins the caps of one kind of growth. The first one that is passed speaks for all, or else
/// the one that is closest.
fn growth<const N: usize>(topic: Topic, used: u64, all: [Finding; N]) -> Measure {
    let share = |f: &Finding| u128::from(f.amount) * 100 / u128::from(f.limit);
    let highest = all.iter().map(share).max().unwrap_or(0);
    // Three times what is usual, but not three times nearly nothing.
    let day = &all[0];
    let unusual = day.usual.is_some_and(|u| day.amount >= u * 3) && share(day) >= 10;
    let chosen = all
        .iter()
        .find(|f| f.amount > f.limit)
        .or_else(|| all.iter().find(|f| share(f) == highest))
        .unwrap_or(day)
        .clone();
    Measure {
        topic,
        passed: chosen.amount > chosen.limit,
        safe: highest < 90,
        peak: highest >= 50 || unusual,
        used,
        notable: chosen.limit / 33,
        finding: chosen,
    }
}
