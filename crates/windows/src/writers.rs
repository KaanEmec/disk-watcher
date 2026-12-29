//! Which processes write, and who started them. Reads only names, start times and counters. Never
//! arguments or the environment: they can hold secrets.
//!
//! The counter of Windows counts what goes to pipes too, and misses what is written through memory.
//! So files are asked as well: whoever has a file open that is being written is the one.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs::File;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;

use watcher_report::Writer;

use crate::files;
use crate::history::History;

/// Time between two looks at the journal, and how many files are asked after each.
const PAUSE: Duration = Duration::from_millis(100);
const ASK_EACH_TIME: usize = 3;
/// A list of all processes is taken this often, so that a short one is seen too.
const PAUSES_PER_LIST: u32 = 10;
/// Extra lists for a process that is not in the last one.
const MOST_EXTRA_LISTS: u32 = 20;
/// Open files whose size is asked, and those that grew most whose users are asked.
const MOST_SIZES: usize = 5_000;
const MOST_GROWN: usize = 200;
/// Folders that are remembered for one writer.
const MOST_FOLDERS: usize = 50;
const MOST_PARENTS: usize = 16;

/// Programs that open the files of everyone else.
const READERS: [&str; 4] = [
    "System",
    "MsMpEng.exe",
    "SearchIndexer.exe",
    "SearchProtocolHost.exe",
];

/// A file that somebody was writing while it was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    path: PathBuf,
    /// Bytes that it grew while it was watched, if that is known.
    grew: u64,
    users: Vec<u32>,
}

/// Watches for this long who writes. Gives the one that wrote most first, and the space that the
/// files take that are open for writing, by number.
pub fn watch(history: &mut History, time: Duration) -> (Vec<Writer>, HashMap<u64, u64>) {
    let end = Instant::now() + time;
    let mut lists = Lists::default();
    lists.add();
    let before = sizes(history);
    let mut held: HashMap<u64, Held> = HashMap::new();
    let mut fresh: Vec<u64> = Vec::new();
    let mut extra = 0;
    let mut n = 0;
    while Instant::now() < end {
        thread::sleep(PAUSE);
        n += 1;
        if n % PAUSES_PER_LIST == 0 {
            lists.add();
        }
        fresh.extend(history.more());
        for _ in 0..ASK_EACH_TIME {
            // The latest one is the most likely to be still open.
            let Some(number) = fresh.pop() else { break };
            if held.contains_key(&number) {
                continue;
            }
            let Some(one) = history.open(number).ok().and_then(|file| ask(&file)) else {
                continue;
            };
            // It counts only if whoever wrote it had not closed it before it was asked.
            fresh.extend(history.more());
            if history.open_files().contains(&number) {
                if one.users.iter().any(|pid| !lists.has(*pid)) && extra < MOST_EXTRA_LISTS {
                    lists.add();
                    extra += 1;
                }
                held.insert(number, one);
            }
        }
        fresh.clear();
    }
    history.more();
    let after = sizes(history);
    let mut grown: Vec<(u64, u64)> = after
        .iter()
        .map(|(number, size)| {
            let old = before.get(number).copied().unwrap_or(0);
            (size.saturating_sub(old), *number)
        })
        .filter(|(grew, _)| *grew > 0)
        .collect();
    grown.sort_unstable_by(|a, b| b.cmp(a));
    for (grew, number) in grown.into_iter().take(MOST_GROWN) {
        if let Some(one) = held.get_mut(&number) {
            one.grew = grew;
        } else if let Some(one) = history.open(number).ok().and_then(|file| ask(&file)) {
            held.insert(number, Held { grew, ..one });
        }
    }
    lists.add();
    (join(&lists, held.into_values().collect()), after)
}

fn ask(file: &File) -> Option<Held> {
    let users = files::users(file);
    let path = files::path(file).ok()?;
    (!users.is_empty()).then_some(Held {
        path,
        grew: 0,
        users,
    })
}

fn sizes(history: &History) -> HashMap<u64, u64> {
    let open = history.open_files().iter().take(MOST_SIZES);
    open.filter_map(|number| {
        let file = history.open(*number).ok()?;
        Some((*number, files::allocated(&file).ok()?))
    })
    .collect()
}

/// A number is used again for another process. With its start it names one for good.
type Id = (u32, u64);

#[derive(Clone, Debug, Default)]
struct Process {
    parent: u32,
    name: String,
    /// Bytes at the first list and at the last one that has it.
    first: u64,
    last: u64,
}

/// All processes that were seen in several lists.
#[derive(Default)]
struct Lists {
    seen: HashMap<Id, Process>,
    /// Who has a number now.
    now: HashMap<u32, u64>,
    buffer: Vec<u64>,
    taken: bool,
}

impl Lists {
    fn add(&mut self) {
        let all = list(&mut self.buffer);
        self.take(all);
    }

    fn take(&mut self, all: Vec<(Id, Process)>) {
        self.now = all.iter().map(|(id, _)| *id).collect();
        for (id, process) in all {
            // One that is new since the first list has written everything since.
            let first = if self.taken { 0 } else { process.last };
            let old = self.seen.entry(id).or_insert(Process {
                first,
                ..process.clone()
            });
            old.last = process.last;
        }
        self.taken = true;
    }

    fn has(&self, pid: u32) -> bool {
        self.now.contains_key(&pid)
    }

    /// The one that had this number last, or had it when `born` was started.
    fn find(&self, pid: u32, born: u64) -> Option<Id> {
        let all = self.seen.keys().filter(|id| id.0 == pid && id.1 <= born);
        all.max().copied()
    }

    /// From the nearest parent upwards. A parent that is younger than its child is another process
    /// with a number used again.
    fn parents(&self, id: Id) -> Vec<String> {
        let mut chain = Vec::new();
        let mut child = id;
        while chain.len() < MOST_PARENTS
            && let Some(parent) = self.find(self.seen[&child].parent, child.1)
            && parent != child
            && parent.0 != 0
        {
            chain.push(self.seen[&parent].name.clone());
            child = parent;
        }
        chain
    }
}

/// Joins what was written in between by name and parents, so that a hundred short helpers of one
/// program are one line. Knows nothing of the system, so that a test can feed it.
fn join(lists: &Lists, mut held: Vec<Held>) -> Vec<Writer> {
    let wrote = |id: &Id| lists.seen[id].last.saturating_sub(lists.seen[id].first);
    // The largest growth is the best evidence, so it comes first.
    held.sort_by(|a, b| b.grew.cmp(&a.grew).then_with(|| a.path.cmp(&b.path)));
    let mut files: HashMap<Id, Vec<Held>> = HashMap::new();
    for file in held {
        let mut users: Vec<Id> = file
            .users
            .iter()
            .filter_map(|pid| lists.find(*pid, u64::MAX))
            .collect();
        if users.len() > 1 {
            users.retain(|id| !READERS.contains(&lists.seen[id].name.as_str()));
        }
        // Of several, only the one that wrote can be meant.
        let writer = match users.as_slice() {
            [one] => Some(*one),
            several => (several.iter().copied())
                .filter(|id| wrote(id) > 0)
                .max_by_key(wrote),
        };
        if let Some(id) = writer {
            files.entry(id).or_default().push(file);
        }
    }

    let me = std::process::id();
    let mut groups: HashMap<(String, Vec<String>), Writer> = HashMap::new();
    for (id, process) in &lists.seen {
        let files = files.remove(id).unwrap_or_default();
        let grew: u64 = files.iter().map(|f| f.grew).sum();
        // What is written through memory is missing in the counter.
        let bytes = wrote(id).max(grew);
        if id.0 == me || id.0 == 0 || (bytes == 0 && files.is_empty()) {
            continue;
        }
        let key = (process.name.clone(), lists.parents(*id));
        let writer = groups.entry(key).or_insert(Writer {
            mixed: true,
            ..Writer::default()
        });
        writer.count += 1;
        writer.bytes += bytes;
        let mut folders: HashSet<PathBuf> = (writer.open_files.iter())
            .filter_map(|f| Some(f.parent()?.to_path_buf()))
            .collect();
        for file in files {
            let folder = file.path.parent().unwrap_or(&file.path).to_path_buf();
            if folders.len() < MOST_FOLDERS && folders.insert(folder) {
                writer.open_files.push(file.path);
            }
        }
    }
    let mut writers: Vec<Writer> = groups
        .into_iter()
        .map(|((name, parents), writer)| Writer {
            name,
            parents,
            ..writer
        })
        .collect();
    writers.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    writers
}

/// All processes, those of the system and of other users too. Empty when Windows refuses.
fn list(buffer: &mut Vec<u64>) -> Vec<(Id, Process)> {
    const ALL_PROCESSES: i32 = 5;
    const TOO_SMALL: i32 = 0xc000_0004_u32 as i32;
    const MOST: usize = 1 << 21;
    if buffer.is_empty() {
        buffer.resize(1 << 16, 0);
    }
    loop {
        let (mut need, size) = (0, buffer.len() * 8);
        let to = buffer.as_mut_ptr().cast::<c_void>();
        // SAFETY: the buffer has the size that is given.
        match unsafe { NtQuerySystemInformation(ALL_PROCESSES, to, size as u32, &mut need) } {
            0 => break,
            // More processes may start until the next try.
            TOO_SMALL if buffer.len() < MOST => {
                buffer.resize((need as usize / 8 + 8192).min(MOST), 0);
            }
            _ => return Vec::new(),
        }
    }
    let base = buffer.as_ptr() as usize;
    // Each entry and each field that is read here begins at a multiple of 8.
    let long = |at: usize| buffer.get(at / 8).copied().unwrap_or(0);
    let mut all = Vec::new();
    let mut at = 0;
    loop {
        let length = (long(at + 56) & 0xffff) as usize;
        let from = (long(at + 64) as usize).wrapping_sub(base);
        let name: Vec<u16> = (0..length / 2)
            .map(|i| from.wrapping_add(i * 2))
            .map(|b| (long(b) >> (b % 8 * 8)) as u16)
            .collect();
        let process = Process {
            parent: long(at + 88) as u32,
            name: String::from_utf16_lossy(&name),
            first: 0,
            last: long(at + 240),
        };
        all.push(((long(at + 80) as u32, long(at + 32)), process));
        match (long(at) & 0xffff_ffff) as usize {
            0 => return all,
            next => at += next,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, start: u64, parent: u32, name: &str, written: u64) -> (Id, Process) {
        let process = Process {
            parent,
            name: name.into(),
            first: 0,
            last: written,
        };
        ((pid, start), process)
    }

    fn held(path: &str, grew: u64, users: &[u32]) -> Held {
        Held {
            path: path.into(),
            grew,
            users: users.into(),
        }
    }

    fn lists(all: &[Vec<(Id, Process)>]) -> Lists {
        let mut lists = Lists::default();
        for one in all {
            lists.take(one.clone());
        }
        lists
    }

    #[test]
    fn helpers_with_the_same_parents_are_one_line() {
        let shell = |n| process(8, 10, 0, "explorer.exe", n);
        let agent = |n| process(12, 20, 8, "claude.exe", n);
        let mut second = vec![shell(500), agent(1_050)];
        for pid in 100..120 {
            second.push(process(pid, 30, 12, "node.exe", 100));
        }
        // Number 100 belonged to another process before, which had written more.
        let first = vec![
            shell(500),
            agent(1_000),
            process(100, 5, 8, "other.exe", 9_000),
        ];
        // The helpers have ended when the last list is taken.
        let all = lists(&[first, second, vec![shell(500), agent(1_050)]]);
        let writers = join(&all, Vec::new());
        let short: Vec<_> = writers
            .iter()
            .map(|w| (w.name.as_str(), w.parents.join("<"), w.count, w.bytes))
            .collect();
        assert_eq!(
            short,
            [
                ("node.exe", "claude.exe<explorer.exe".into(), 20, 2_000),
                ("claude.exe", "explorer.exe".into(), 1, 50),
            ]
        );
        assert!(writers.iter().all(|w| w.mixed));
    }

    #[test]
    fn a_file_belongs_to_the_one_that_wrote_it() {
        let at = |writes: u64| {
            vec![
                process(4, 1, 0, "System", writes * 9),
                process(20, 2, 0, "writer.exe", writes),
                process(21, 2, 0, "through-memory.exe", 0),
                process(22, 2, 0, "scanner.exe", writes / 2),
                process(23, 2, 0, "pipe.exe", writes * 5),
            ]
        };
        let all = lists(&[at(0), at(1_000)]);
        let writers = join(
            &all,
            vec![
                held(r"C:\a\one", 1_000, &[20, 22, 4]),
                held(r"C:\a\two", 10, &[20]),
                held(r"C:\b\mapped", 700, &[4, 21]),
                held(r"C:\c\nobody-wrote", 0, &[21, 99, 20_000]),
            ],
        );
        let open = |name: &str| {
            let writer = writers.iter().find(|w| w.name == name).unwrap();
            (writer.bytes, writer.open_files.clone())
        };
        assert_eq!(open("writer.exe"), (1_010, vec![r"C:\a\one".into()]));
        let mapped = [r"C:\b\mapped", r"C:\c\nobody-wrote"].map(PathBuf::from);
        assert_eq!(open("through-memory.exe"), (700, mapped.to_vec()));
        for name in ["pipe.exe", "scanner.exe", "System"] {
            assert!(open(name).1.is_empty(), "{name}");
        }
    }

    #[test]
    fn a_reused_number_is_not_a_parent() {
        let all = lists(&[vec![
            process(12, 50, 0, "young.exe", 0),
            process(30, 40, 12, "child.exe", 0),
        ]]);
        assert!(all.parents((30, 40)).is_empty());
    }

    #[test]
    fn this_process_and_its_parent_are_in_the_list() {
        let mut all = Lists::default();
        all.add();
        let me = all.find(std::process::id(), u64::MAX).unwrap();
        assert!(all.seen[&me].name.ends_with(".exe"));
        assert!(!all.parents(me).is_empty());
        // The next list is newer, and nothing is counted twice.
        all.add();
        assert!(all.seen[&me].last >= all.seen[&me].first);
    }
}
