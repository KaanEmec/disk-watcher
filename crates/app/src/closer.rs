//! `disk-watcher look`: runs the closer look, writes the report and sends the message. It is a
//! process of its own, so nothing that goes wrong in it can stop the next check.

use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use watcher_detect::{Caps, Finding, Kind, Level, Reading};
use watcher_report::{Facts, Incident, What, message, report, short_report};

use crate::look::{Question, closer_look};
use crate::memory::Memory;
use crate::places::{Now, Places};
use crate::system::volumes::Volume;
#[cfg(windows)]
use crate::system::{files, journal, processes::background};
use crate::{store, tell, tick};

/// The end, whatever the work is doing, and when the work itself should stop.
const LONGEST: Duration = Duration::from_secs(30);
const WORK: Duration = Duration::from_secs(24);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The first message of an incident.
    First,
    Again,
    /// By hand: no message.
    Asked,
}

/// What a check hands over. It travels as arguments, so it needs no room on the disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The time when it was noticed.
    pub id: u64,
    pub volume: String,
    pub why: Why,
    /// The user already has a message, so another one must say more.
    pub told: bool,
    pub free: u64,
    pub files: Option<u64>,
    pub finding: Finding,
}

/// Each in the order of its type: as an argument it is a number.
const WHYS: [Why; 3] = [Why::First, Why::Again, Why::Asked];
const LEVELS: [Level; 3] = [Level::Noted, Level::Warning, Level::Urgent];
const KINDS: [Kind; 8] = [
    Kind::SpaceDay,
    Kind::SpaceWeek,
    Kind::FilesDay,
    Kind::FilesWeek,
    Kind::FilesTotal,
    Kind::LowSpace,
    Kind::FullSoon,
    Kind::FileFlood,
];

impl Request {
    fn args(&self) -> Vec<String> {
        let f = &self.finding;
        let numbers = [
            Some(self.why as u64),
            Some(f.level as u64),
            Some(f.kind as u64),
            Some(self.id),
            Some(self.told.into()),
            Some(self.free),
            self.files,
            Some(f.amount),
            Some(f.limit),
            Some(f.since),
            f.since_changes,
            f.usual,
            f.minutes_left,
        ];
        let numbers = numbers.map(|n| n.map_or("-".into(), |n| n.to_string()));
        [self.volume.clone()].into_iter().chain(numbers).collect()
    }

    fn parse(args: &[&str]) -> Option<Self> {
        let (volume, numbers) = args.split_first()?;
        let numbers: Vec<Option<u64>> = numbers.iter().map(|n| n.parse().ok()).collect();
        #[rustfmt::skip]
        let [why, level, kind, id, told, free, files, amount, limit, since, since_changes, usual,
            minutes_left] = numbers.try_into().ok()?;
        Some(Self {
            id: id?,
            volume: volume.to_string(),
            why: *WHYS.get(why? as usize)?,
            told: told? == 1,
            free: free?,
            files,
            finding: Finding {
                level: *LEVELS.get(level? as usize)?,
                kind: *KINDS.get(kind? as usize)?,
                amount: amount?,
                limit: limit?,
                since: since?,
                since_changes,
                usual,
                minutes_left,
            },
        })
    }

    /// Runs `disk-watcher look` as a process that outlives this one.
    pub fn start(&self) -> io::Result<()> {
        tell::start_apart(&mut self.command()?).map(drop)
    }

    /// Runs it and waits for its end.
    pub fn run(&self) -> io::Result<bool> {
        self.command()?.status().map(|s| s.success())
    }

    fn command(&self) -> io::Result<Command> {
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("look").args(self.args());
        command.stdin(Stdio::null()).stdout(Stdio::null());
        command.stderr(Stdio::null());
        Ok(command)
    }

    fn facts(&self, volume: &Volume, now: &Now) -> Facts {
        let f = &self.finding;
        let what = match f.kind {
            _ if quiet(f) => What::Nothing,
            Kind::SpaceDay | Kind::SpaceWeek => What::Space,
            Kind::FilesDay | Kind::FilesWeek | Kind::FilesTotal | Kind::FileFlood => What::Files,
            Kind::LowSpace => What::LowSpace,
            Kind::FullSoon => What::FullSoon,
        };
        // For low space the amount is what is left, so what was there before is not known.
        let lost = [What::Space, What::FullSoon].contains(&what);
        let added = what == What::Files;
        Facts {
            what,
            urgent: f.level == Level::Urgent,
            amount: f.amount,
            limit: f.limit,
            since: f.since,
            detected: self.id,
            free_before: lost.then(|| self.free.saturating_add(f.amount)),
            free_now: Some(volume.free),
            files_before: self
                .files
                .filter(|_| added && files_on(volume).is_some())
                .map(|n| n.saturating_sub(f.amount)),
            files_now: files_on(volume),
            usual: f.usual,
            minutes_left: f.minutes_left,
            volume: volume.root.clone(),
            change_cap: Caps::how_to_change(f).unwrap_or_default(),
            utc_offset_minutes: now.offset,
            stopped: false,
        }
    }
}

/// The number of files on a disk. Windows only knows how many came and went.
#[cfg(target_os = "macos")]
fn files_on(volume: &Volume) -> Option<u64> {
    Some(volume.files)
}

#[cfg(windows)]
fn files_on(_: &Volume) -> Option<u64> {
    None
}

/// How many files came between two readings of a disk, less those that went.
#[cfg(target_os = "macos")]
fn counting(before: &Volume) -> impl Fn(&Volume) -> i64 + use<> {
    let first = before.files;
    move |after| after.files as i64 - first as i64
}

#[cfg(windows)]
fn counting(before: &Volume) -> impl Fn(&Volume) -> i64 + use<> {
    let first = journal::position(&before.root).ok();
    move |after| {
        let added = first.and_then(|first| journal::added_since(&after.root, first).ok()?.1);
        added.unwrap_or(0)
    }
}

/// The home folder as it is written in the paths that the system gives.
fn home(p: &Places) -> std::path::PathBuf {
    #[cfg(windows)]
    if let Ok(real) = files::real(&p.home) {
        return real;
    }
    p.home.clone()
}

/// Lowest priority for processor and disk, or back to normal.
#[cfg(target_os = "macos")]
fn background(on: bool) {
    // SAFETY: only numbers, and it concerns this process alone.
    unsafe {
        libc::setpriority(
            libc::PRIO_DARWIN_PROCESS,
            0,
            if on { libc::PRIO_DARWIN_BG } else { 0 },
        );
    }
}

/// Returns true when it came to its end. If not, the next check sends the plain message.
pub fn run(p: &Places, args: &[&str]) -> bool {
    std::thread::spawn(|| {
        std::thread::sleep(LONGEST);
        std::process::exit(crate::TROUBLE.into());
    });
    let started = Instant::now();
    background(true);
    let Some(request) = Request::parse(args) else {
        return false;
    };
    let Ok(_lock) = store::lock(&p.look_lock()) else {
        return false;
    };
    let find = || {
        p.volumes()
            .ok()?
            .into_iter()
            .find(|v| v.id == request.volume)
    };
    let Some(volume) = find() else {
        return false;
    };
    let now = p.now();
    let home = home(p);
    let added = counting(&volume);
    let (mut measured, writers) = closer_look(&Question {
        volume: &volume,
        home: &home,
        // Two clocks that count whole seconds can differ by one, and a flood may take no longer.
        since: request.finding.since.saturating_sub(2),
        since_changes: request.finding.since_changes,
        until: started + WORK,
    });
    let failed = Memory::load(p, &now).looks_failed;
    if failed > 0 {
        measured.missing.push(format!(
            "The closer look did not finish {failed} times in a row before this one."
        ));
    }
    let after = find().unwrap_or_else(|| volume.clone());
    let mut facts = request.facts(&after, &now);
    // Less than this is only the computer being alive.
    facts.stopped = after.free + 1_000_000 > volume.free && added(&after) < 100;
    let stopped = facts.stopped;
    let mut incident = Incident::new(facts, &measured, &writers, home);
    if stopped {
        // Whoever writes now is most likely somebody else, unless it has a file open there.
        incident.suspects.retain(|s| s.open.is_some());
    }

    save_report(p, &request, &incident);
    let took = started.elapsed().as_secs();
    store::log(p, &now, &format!("A closer look ended after {took} s."));
    background(false);
    if request.why == Why::Asked {
        return true;
    }
    let says_more = !incident.places.is_empty() || !incident.suspects.is_empty();
    if !request.told || says_more {
        let sent = tell::send(
            p,
            &tell::Message {
                title: tick::title(&request.finding, &volume),
                text: message(&incident),
                incident: tick::incident(&volume.id, &request.finding),
                urgent: request.finding.level == Level::Urgent,
                report: true,
            },
        );
        if sent.is_err() {
            return false;
        }
    }
    store::overwrite(&p.looked(), &format!("finished {}\n", request.id)).is_ok()
}

/// The number of the last closer look that came to its end.
pub fn finished(p: &Places) -> Option<u64> {
    let text = store::read_small(&p.looked());
    text.trim().strip_prefix("finished ")?.parse().ok()
}

fn save_report(p: &Places, request: &Request, incident: &Incident) {
    let mut text = report(incident);
    if text.len() > store::REPORT {
        text = short_report(incident);
    }
    let what = match incident.facts.what {
        What::Files => "files",
        _ => "space",
    };
    let text = store::with_line_ends(&text);
    let name = store::report_name(request.id, what, request.why == Why::First);
    // Without room for a new file there is still the latest report, which already has its size.
    if std::fs::write(p.reports().join(&name), &text).is_err() {
        let _ = std::fs::remove_file(p.reports().join(&name));
    }
    let _ = store::replace(
        &p.latest(),
        &text,
        &store::with_line_ends(&short_report(incident)),
    );
    for name in store::too_many(store::report_names(p)) {
        let _ = std::fs::remove_file(p.reports().join(name));
    }
}

/// Nothing to tell about: no limit is passed and the user was told of none.
fn quiet(f: &Finding) -> bool {
    let passed = match f.kind {
        Kind::LowSpace => f.amount < f.limit,
        _ => f.amount > f.limit,
    };
    f.level == Level::Noted && !passed
}

/// A request for a look by hand: at what is open, or else at the last day.
pub fn asked(volume: &Volume, reading: &Reading, open: Option<&Finding>) -> Request {
    let nothing = Finding {
        level: Level::Noted,
        kind: Kind::LowSpace,
        amount: reading.free,
        limit: 0,
        since: reading.time.saturating_sub(24 * 3600),
        since_changes: None,
        usual: None,
        minutes_left: None,
    };
    Request {
        id: reading.time,
        volume: volume.id.clone(),
        why: Why::Asked,
        told: true,
        free: reading.free,
        files: reading.files,
        finding: open.filter(|f| !quiet(f)).cloned().unwrap_or(nothing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            id: 1_800_000_000,
            volume: "data".into(),
            why: Why::First,
            told: false,
            free: 5,
            files: None,
            finding: Finding {
                level: Level::Warning,
                kind: Kind::FilesTotal,
                amount: 7,
                limit: 6,
                since: 4,
                since_changes: None,
                usual: Some(3),
                minutes_left: None,
            },
        }
    }

    #[test]
    fn a_request_survives_its_way_through_the_arguments() {
        let mut request = request();
        for (n, kind) in KINDS.into_iter().enumerate() {
            (request.finding.kind, request.finding.level) = (kind, LEVELS[n % 3]);
            request.why = WHYS[n % 3];
            let args = request.args();
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            assert_eq!(Request::parse(&args).as_ref(), Some(&request));
            assert_eq!(Request::parse(&args[1..]), None);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "disk test, only under disk-guard: at most 60 files, 2 MB written"]
    fn two_hundred_reports_stay_within_their_share() {
        let root = std::env::var_os("DISK_GUARD").expect("run it under disk-guard");
        let p = Places::below("/Users/someone".into(), root.as_ref());
        store::prepare(&p).unwrap();
        let mut request = request();
        let first = request.id;
        for n in 0..200 {
            request.id = first + n * 600;
            request.why = if n == 0 { Why::First } else { Why::Again };
            let facts = Facts {
                what: What::Files,
                detected: request.id,
                ..Facts::default()
            };
            let incident = Incident::new(facts, &Default::default(), &[], p.home.clone());
            save_report(&p, &request, &incident);
            if n == 199 {
                let latest = store::read(&p.latest(), store::REPORT);
                assert_eq!(latest.trim_end(), report(&incident).trim_end());
            }
        }
        let names = store::report_names(&p);
        assert!(names.len() <= 50, "{}", names.len());
        assert!(names.contains(&store::report_name(first, "files", true)));
    }
}
