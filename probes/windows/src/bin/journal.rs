//! J1.9: the USN journal without admin rights. Reads only, except for `try`.
//!   journal now                the position, and what a reading costs
//!   journal calls              which of the calls work for this user
//!   journal ages               the age of the oldest record, and records by hour
//!   journal sizes FOLDER       files whose folder shows another size than they have
//!   journal at HOURS           the position of the first record that is not older
//!   journal since POSITION N   the N folders that changed most since then
//!   journal count POSITION     files created and deleted since then, and the cost
//! Only under disk-guard, with every path on its list:
//!   journal list all|few BASE       prints the paths that `try kinds` makes
//!   journal try kinds all|few BASE  every kind of change, or three, each in its own folder
//!   journal try open SECONDS FILE    a file that stays open and grows, 1 MB in 2 s
//!   journal try rename TIMES BASE N  N empty files, renamed so many times each
//!   journal try write MB FILE        one file

#[cfg(windows)]
fn main() {
    if let Err(e) = probe::go() {
        eprintln!("journal: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod probe {
    use std::collections::HashMap;
    use std::error::Error;
    use std::fs::{self, File};
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::thread::sleep;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use probes_windows::journal::{CLOSE, CREATE, DELETE, Journal, Record, paths};
    use probes_windows::own::used;

    type Done = Result<(), Box<dyn Error>>;
    const ALL: u32 = u32::MAX;

    pub fn go() -> Done {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        if args.first() == Some(&"list") {
            let [_, which, base] = args[..] else {
                return Err("list all|few BASE".into());
            };
            all(which, Path::new(base))
                .iter()
                .for_each(|p| println!("{}", p.display()));
            return Ok(());
        }
        if args.first() == Some(&"try") && std::env::var_os("DISK_GUARD").is_none() {
            return Err("runs only under disk-guard".into());
        }
        let start = Instant::now();
        let j = Journal::open("C:")?;
        match args[..] {
            ["now"] => {
                let next = j.next()?;
                println!("{next} in {} us, {}", start.elapsed().as_micros(), used());
            }
            ["calls"] => calls(&j),
            ["ages"] => ages(&j)?,
            ["sizes", folder] => sizes(Path::new(folder)),
            ["at", hours] => println!("{}", at(&j, hours.parse()?)?),
            ["since", at, n] => since(&j, at.parse()?, n.parse()?)?,
            ["count", at] => count(&j, at.parse()?)?,
            ["try", "kinds", which, base] => kinds(&j, which, Path::new(base))?,
            ["try", "open", seconds, file] => open(&j, seconds.parse()?, Path::new(file))?,
            ["try", "rename", times, base, n] => {
                rename(&j, times.parse()?, Path::new(base), n.parse()?)?;
            }
            ["try", "write", mib, file] => write(&j, mib.parse()?, Path::new(file))?,
            _ => return Err("see the top of journal.rs".into()),
        }
        Ok(())
    }

    fn now() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    }

    fn calls(j: &Journal) {
        println!("open drive, ask for the position: works");
        for (name, privileged) in [("unprivileged read", false), ("ordinary read", true)] {
            let mut n = 0;
            match j.read(j.about.FirstUsn, ALL, false, 1000, privileged, |_| n += 1) {
                Ok(_) => println!("{name}: works, {n} records"),
                Err(e) => println!("{name}: {e}"),
            }
        }
        match j.table() {
            Ok(t) => println!(
                "size of the file table: {} bytes, {} for each file, so room for {} files",
                t.MftValidDataLength,
                t.BytesPerFileRecordSegment,
                t.MftValidDataLength / i64::from(t.BytesPerFileRecordSegment.max(1))
            ),
            Err(e) => println!("size of the file table: {e}"),
        }
    }

    fn ages(j: &Journal) -> Done {
        let start = Instant::now();
        let (now, mut n, mut nameless, mut first) = (now(), 0u64, 0u64, None);
        let mut hours: HashMap<u64, u64> = HashMap::new();
        j.read(j.about.FirstUsn, ALL, false, usize::MAX, false, |r| {
            n += 1;
            nameless += u64::from(r.name.is_empty());
            let age = ((now - r.time) / 3600.0).max(0.0);
            first.get_or_insert(age);
            *hours.entry(age as u64).or_default() += 1;
        })?;
        println!(
            "{:.1} MB, {n} records, {nameless} without a name, the oldest {:.2} hours old; {} ms, {}",
            (j.about.NextUsn - j.about.FirstUsn) as f64 / 1e6,
            first.unwrap_or(0.0),
            start.elapsed().as_millis(),
            used()
        );
        let mut hours: Vec<_> = hours.into_iter().collect();
        hours.sort_unstable();
        hours.iter().for_each(|(h, n)| println!("{h:4} h ago: {n}"));
        Ok(())
    }

    fn sizes(folder: &Path) {
        let (start, mut n, mut wrong) = (Instant::now(), 0u64, 0u64);
        let mut folders = vec![folder.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                // This is what the folder says. The file itself is asked only after it.
                let Ok(shown) = entry.metadata() else {
                    continue;
                };
                if shown.is_dir() {
                    folders.push(entry.path());
                } else if let Ok(real) = fs::symlink_metadata(entry.path()) {
                    n += 1;
                    if real.len() != shown.len() {
                        wrong += 1;
                        println!(
                            "folder {:>12}, file {:>12}: {}",
                            shown.len(),
                            real.len(),
                            entry.path().display()
                        );
                    }
                }
            }
            if start.elapsed() > Duration::from_secs(30) {
                println!("stopped after 30 s");
                break;
            }
        }
        println!(
            "{n} files, {wrong} with another size; {} ms",
            start.elapsed().as_millis()
        );
    }

    fn at(j: &Journal, hours: f64) -> Result<i64, Box<dyn Error>> {
        let (now, mut found) = (now(), None);
        j.read(j.about.FirstUsn, ALL, false, usize::MAX, false, |r| {
            if found.is_none() && now - r.time <= hours * 3600.0 {
                found = Some(r.usn);
            }
        })?;
        Ok(found.unwrap_or(j.about.NextUsn))
    }

    fn since(j: &Journal, at: i64, show: usize) -> Done {
        let start = Instant::now();
        let (mut n, mut nameless) = (0u64, 0u64);
        let mut folders: HashMap<u64, u64> = HashMap::new();
        let mut names: HashMap<u64, (u64, String)> = HashMap::new();
        j.read(at, ALL, false, usize::MAX, false, |r| {
            n += 1;
            nameless += u64::from(r.name.is_empty());
            *folders.entry(r.parent).or_default() += 1;
            names.insert(r.file, (r.parent, r.name));
        })?;
        let read = start.elapsed().as_millis();
        let found = paths(j, folders.keys().copied());
        let gone = found.values().filter(|p| p.is_err()).count();
        println!(
            "{n} records, {nameless} without a name, {} folders, {gone} of them cannot be opened; read {read} ms, all {} ms, {}",
            folders.len(),
            start.elapsed().as_millis(),
            used()
        );
        let mut why: HashMap<String, u32> = HashMap::new();
        found
            .values()
            .filter_map(|p| p.as_ref().err())
            .for_each(|e| *why.entry(e.to_string()).or_default() += 1);
        println!("{why:?}");
        let mut most: Vec<_> = folders.into_iter().collect();
        most.sort_unstable_by_key(|(_, n)| std::cmp::Reverse(*n));
        for (id, n) in most.into_iter().take(show) {
            match &found[&id] {
                Ok(path) => println!("{n:7} {path}"),
                Err(e) => println!("{n:7} ? {:?} ({e})", names.get(&id).map(|n| &n.1)),
            }
        }
        Ok(())
    }

    fn count(j: &Journal, at: i64) -> Done {
        for (what, reasons, on_close) in [
            ("every record", ALL, false),
            ("created or deleted, once closed", CREATE | DELETE, true),
        ] {
            let start = Instant::now();
            let (mut n, mut made, mut gone, mut highest) = (0u64, 0u64, 0u64, 0);
            j.read(at, reasons, on_close, usize::MAX, false, |r| {
                n += 1;
                if r.reason & CLOSE != 0 {
                    made += u64::from(r.reason & CREATE != 0);
                    gone += u64::from(r.reason & DELETE != 0);
                    highest = highest.max(r.file & 0xffff_ffff_ffff);
                }
            })?;
            println!(
                "{what}: {n} records, {made} created, {gone} deleted, highest file number {highest}; {} ms, {}",
                start.elapsed().as_millis(),
                used()
            );
        }
        Ok(())
    }

    /// What there is before the change, and the change itself, in a folder of its own.
    type Kind = (
        &'static str,
        &'static [&'static str],
        fn(&Path) -> std::io::Result<()>,
    );

    const KINDS: [Kind; 14] = [
        ("create", &["a"], |d| File::create(d.join("a")).map(drop)),
        ("append", &["a"], |d| {
            let mut f = fs::OpenOptions::new().append(true).open(d.join("a"))?;
            f.write_all(b"more")
        }),
        ("overwrite", &["a"], |d| {
            let mut f = fs::OpenOptions::new().write(true).open(d.join("a"))?;
            f.write_all(b"new")
        }),
        ("shorten", &["a"], |d| {
            fs::OpenOptions::new()
                .write(true)
                .open(d.join("a"))?
                .set_len(1)
        }),
        ("delete", &["a"], |d| fs::remove_file(d.join("a"))),
        ("rename", &["a", "b"], |d| {
            fs::rename(d.join("a"), d.join("b"))
        }),
        ("hard-link", &["a", "b"], |d| {
            fs::hard_link(d.join("a"), d.join("b"))
        }),
        ("date", &["a"], |d| {
            let f = fs::OpenOptions::new().write(true).open(d.join("a"))?;
            f.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        }),
        ("read-only", &["a"], |d| {
            let mut rights = fs::metadata(d.join("a"))?.permissions();
            rights.set_readonly(true);
            fs::set_permissions(d.join("a"), rights.clone())?;
            #[allow(clippy::permissions_set_readonly_false)]
            rights.set_readonly(false);
            fs::set_permissions(d.join("a"), rights)
        }),
        ("copy", &["a", "b"], |d| {
            fs::copy(d.join("a"), d.join("b")).map(drop)
        }),
        ("make-folder", &["a"], |d| fs::create_dir(d.join("a"))),
        ("remove-folder", &["a"], |d| fs::remove_dir(d.join("a"))),
        ("made-and-deleted", &["a"], |d| {
            File::create(d.join("a"))?;
            fs::remove_file(d.join("a"))
        }),
        // Deleted by the system when it is closed, as many programs do with temporary files.
        ("delete-on-close", &["a"], |d| {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(0x0400_0000)
                .open(d.join("a"))?;
            f.write_all(b"x")
        }),
    ];

    fn chosen(which: &str) -> impl Iterator<Item = Kind> {
        let few = which != "all";
        KINDS
            .into_iter()
            .filter(move |k| !few || ["create", "delete", "rename"].contains(&k.0))
    }

    /// Everything that `kinds` makes below one folder, folders first.
    fn all(which: &str, base: &Path) -> Vec<PathBuf> {
        let mut out = vec![base.to_owned()];
        for (name, files, _) in chosen(which) {
            out.push(base.join(name));
            out.extend(files.iter().map(|f| base.join(name).join(f)));
        }
        out
    }

    fn kinds(j: &Journal, which: &str, base: &Path) -> Done {
        println!("{}", base.display());
        fs::create_dir(base)?;
        for (name, _, change) in chosen(which) {
            let folder = base.join(name);
            fs::create_dir(&folder)?;
            let first = folder.join("a");
            match name {
                "create" | "make-folder" | "made-and-deleted" | "delete-on-close" => {}
                "remove-folder" => fs::create_dir(&first)?,
                _ => fs::write(&first, "old")?,
            }
            sleep(Duration::from_millis(50));
            let at = j.next()?;
            change(&folder)?;
            let mut seen: Vec<Record> = Vec::new();
            j.read(at, ALL, false, usize::MAX, false, |r| seen.push(r))?;
            let wanted = folder.to_string_lossy().to_string();
            let mine: Vec<&Record> = seen
                .iter()
                .filter(|r| {
                    j.path(r.parent)
                        .is_ok_and(|p| p.eq_ignore_ascii_case(&wanted))
                })
                .collect();
            let reasons: Vec<String> = mine.iter().map(|r| format!("{:x}", r.reason)).collect();
            println!(
                "  {name}: {} ({})",
                if mine.is_empty() {
                    "NOT REPORTED"
                } else {
                    "reported"
                },
                reasons.join(" ")
            );
        }
        Ok(())
    }

    /// The size that the folder shows, the size that the file itself shows, and records so far.
    fn look(j: &Journal, at: i64, file: &Path) -> Result<String, Box<dyn Error>> {
        let name = file.file_name().ok_or("no name")?;
        let folder = file.parent().ok_or("no folder")?;
        let listed = fs::read_dir(folder)?
            .flatten()
            .find(|e| e.file_name() == name)
            .and_then(|e| e.metadata().ok())
            .map(|m| m.len());
        let mut reasons = Vec::new();
        j.read(at, ALL, false, usize::MAX, false, |r| {
            // The folder has only this file in it.
            if j.path(r.parent).is_ok_and(|p| Path::new(&p) == folder) {
                reasons.push(format!("{:x}", r.reason));
            }
        })?;
        Ok(format!(
            "folder shows {listed:?}, file itself {}, records {reasons:?}",
            fs::metadata(file)?.len()
        ))
    }

    fn open(j: &Journal, seconds: u64, file: &Path) -> Done {
        fs::create_dir(file.parent().ok_or("no folder")?)?;
        let at = j.next()?;
        let block = vec![7u8; 1 << 19];
        let mut f = File::create(file)?;
        for second in 1..=seconds.min(20) {
            f.write_all(&block)?;
            sleep(Duration::from_secs(1));
            if second % 4 == 1 {
                println!("open for {second} s: {}", look(j, at, file)?);
            }
        }
        f.sync_all()?;
        println!("after a sync: {}", look(j, at, file)?);
        drop(f);
        println!("closed: {}", look(j, at, file)?);
        Ok(())
    }

    fn rename(j: &Journal, times: u64, base: &Path, n: u64) -> Done {
        if times > 100 || n > 50 {
            return Err("at most 100 times, and 50 files".into());
        }
        let name = |i: u64, end: &str| base.join(format!("{i}{end}"));
        fs::create_dir(base)?;
        let at = j.next()?;
        for i in 0..n {
            File::create(name(i, "a"))?;
        }
        let made = j.next()?;
        for t in 0..times {
            let (from, to) = if t % 2 == 0 { ("a", "b") } else { ("b", "a") };
            for i in 0..n {
                fs::rename(name(i, from), name(i, to))?;
            }
        }
        let renamed = j.next()?;
        println!(
            "creating {n} files: {} bytes of journal; {} renames: {} bytes",
            made - at,
            n * times,
            renamed - made
        );
        Ok(())
    }

    fn write(j: &Journal, mib: u64, file: &Path) -> Done {
        let at = j.next()?;
        let block = vec![7u8; 1 << 20];
        let mut f = File::create(file)?;
        for _ in 0..mib.min(20) {
            f.write_all(&block)?;
        }
        drop(f);
        println!("one file of {mib} MB: {} bytes of journal", j.next()? - at);
        Ok(())
    }
}
