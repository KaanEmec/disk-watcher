//! One short line per run, so that the total of a job is known and `check` can
//! look again at what was made on the real disk. Kept in `code/.disk-guard`,
//! which git ignores.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::limits::RUN_BYTES;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub job: String,
    pub files: u64,
    pub bytes: u64,
    pub seconds: u64,
    pub result: String,
}

/// The folder `code`. Built and run on the same computer, so it is fixed at build time.
pub fn code_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap_or(Path::new("."))
        .to_owned()
}

fn file(name: &str) -> PathBuf {
    code_dir().join(".disk-guard").join(name)
}

fn append(name: &str, lines: &str) -> io::Result<()> {
    let path = file(name);
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?
        .write_all(lines.as_bytes())
}

fn read(name: &str) -> io::Result<String> {
    match fs::read_to_string(file(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    }
}

pub fn add(e: &Entry) -> io::Result<()> {
    append(
        "runs.txt",
        &format!(
            "{} {} {} {} {}\n",
            e.job, e.files, e.bytes, e.seconds, e.result
        ),
    )
}

pub fn entries() -> io::Result<Vec<Entry>> {
    Ok(parse(&read("runs.txt")?))
}

/// A line that cannot be read counts as a full run: never as nothing.
fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(5, ' ');
            let job = parts.next().filter(|j| !j.is_empty())?.to_owned();
            let mut number = || parts.next().and_then(|p| p.parse().ok());
            let (files, bytes, seconds) = (number(), number(), number());
            Some(Entry {
                job,
                files: files.unwrap_or(0),
                bytes: bytes.unwrap_or(RUN_BYTES),
                seconds: seconds.unwrap_or(0),
                result: parts.next().unwrap_or("unreadable").to_owned(),
            })
        })
        .collect()
}

pub fn note_real(paths: &[PathBuf]) -> io::Result<()> {
    let known = real()?;
    let new: String = paths
        .iter()
        .filter(|p| !known.contains(p))
        .map(|p| format!("{}\n", p.display()))
        .collect();
    if new.is_empty() {
        Ok(())
    } else {
        append("real.txt", &new)
    }
}

/// Every path that was ever on a list for the real disk.
pub fn real() -> io::Result<Vec<PathBuf>> {
    Ok(read("real.txt")?.lines().map(PathBuf::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_line_counts_as_a_full_run() {
        let all = parse("J1.2 10 500 3 ended by itself\nJ1.2 x\n\nJ1.3 1 2 3 stopped\n");
        assert_eq!(all.len(), 3);
        assert_eq!((all[0].files, all[0].bytes), (10, 500));
        assert_eq!(all[0].result, "ended by itself");
        assert_eq!(
            (all[1].bytes, all[1].result.as_str()),
            (RUN_BYTES, "unreadable")
        );
    }

    #[test]
    fn the_code_folder_is_the_workspace() {
        assert!(code_dir().join("Cargo.toml").is_file());
        assert!(code_dir().join("tools/disk-guard").is_dir());
    }
}
