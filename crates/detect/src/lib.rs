//! Decides when something is wrong. Numbers in, verdict out: nothing here calls the
//! system, so made-up histories can test all of it.
//!
//! One check: [`State::parse`] the saved file, [`State::check`] each volume, save
//! [`State::render`], then send the message. If saving fails, send it only when
//! [`speak_unsaved`] says so. If sending fails, call [`State::not_sent`] and save again.

mod caps;
mod history;
mod incidents;
mod rules;

pub use caps::{Cap, CapText, Caps};
use history::{Signal, Volume};

/// One look at one volume. What a system cannot tell is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    /// Seconds since 1970. For people only: it can jump.
    pub time: u64,
    /// Seconds on a clock that counts sleep and cannot be set. Starts again at each boot.
    pub clock: u64,
    /// Changes with every start of the computer.
    pub boot: u64,
    pub free: u64,
    pub total: u64,
    pub files: Option<u64>,
    /// Position in the system's change history (FSEvents, USN journal).
    pub changes: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Noted,
    Warning,
    Urgent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    SpaceDay,
    SpaceWeek,
    FilesDay,
    FilesWeek,
    FilesTotal,
    LowSpace,
    FullSoon,
    FileFlood,
}

/// What is wrong, with everything that a message or report says about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub kind: Kind,
    /// Bytes lost, files added, or for low space the bytes that are left.
    pub amount: u64,
    /// The cap or limit that was passed, in the same unit. Zero for `FullSoon`, where the
    /// limit is a time.
    pub limit: u64,
    /// When the growth began, and the position in the change history at that time.
    pub since: u64,
    pub since_changes: Option<u64>,
    /// The third-highest day of the last 28, once there are enough days.
    pub usual: Option<u64>,
    pub minutes_left: Option<u64>,
}

/// Everything the tool remembers between two checks: history and incidents of all volumes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    volumes: Vec<Volume>,
}

/// The result of one look at one volume.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Everything that goes on, the most urgent first. `Noted` means the user was not told.
    pub open: Vec<Finding>,
    /// Peaks that began with this check, for one line each in the log.
    pub noted: Vec<Finding>,
    /// What to tell the user now.
    pub message: Option<Message>,
    /// Send the message, wait 10 seconds, read again and call `check` with the new reading.
    pub look_again: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub reason: Reason,
    pub finding: Finding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    New,
    /// It goes on as before.
    Repeated,
    /// The growth doubled since the last message, or a Warning became Urgent.
    Worse,
}

/// A volume that was not seen for this long is forgotten.
const FORGET: u64 = 35 * history::DAY;

impl State {
    /// Judges a new reading. `volume` is a short name such as "data", never a path.
    /// A message counts as sent from here on.
    pub fn check(&mut self, volume: &str, reading: &Reading, caps: &Caps) -> Verdict {
        // The name is a word in a line of the file.
        let name = volume.replace(char::is_control, "_");
        self.volumes
            .retain(|v| v.name == name || !v.unseen(reading.time, FORGET));
        let (v, before) = match self.volumes.iter().position(|v| v.name == name) {
            Some(i) => {
                let before = self.volumes[i].add(reading);
                (&mut self.volumes[i], before)
            }
            None => {
                self.volumes.push(Volume::new(&name, reading));
                let v = self.volumes.last_mut().expect("just added");
                let before = v.now;
                (v, before)
            }
        };
        let (measures, look_again) = rules::judge(v, &before, reading.total, caps);
        let mut verdict = incidents::update(&mut v.incidents, measures, v.now.at);
        verdict.look_again = look_again;
        verdict
    }

    /// What is usual in a day on this volume: bytes lost and files added, once there are enough days.
    pub fn usual(&self, volume: &str) -> (Option<u64>, Option<u64>) {
        let volume = self.volumes.iter().find(|v| v.name == volume);
        volume.map_or((None, None), |v| {
            (v.usual(Signal::Space), v.usual(Signal::Files))
        })
    }

    /// The message of the last check could not be sent: the next check tries again.
    pub fn not_sent(&mut self, volume: &str, message: &Message) {
        let topic = incidents::topic(&message.finding);
        for v in self.volumes.iter_mut().filter(|v| v.name == volume) {
            for i in v.incidents.iter_mut().filter(|i| i.topic == topic) {
                i.forget_message();
            }
        }
    }
}

/// Whether a message may be sent although the state could not be saved. Nothing remembers the
/// last one, so the wall clock decides: in the first minute of every ten.
pub fn speak_unsaved(time: u64) -> bool {
    time % 600 < 60
}

#[cfg(test)]
mod tests;
