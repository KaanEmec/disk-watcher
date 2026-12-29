//! Picks the few folders that tell the user where to look.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::Folder;

/// More lines than this and the user no longer knows where to start.
const PLACES: usize = 3;
/// From this many, neighbours with the same kind of name are one line.
const ALIKE: usize = 5;

/// One line of "where to look": a folder, or many similar folders inside it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    /// How many similar folders, and how their names begin.
    pub alike: Option<(usize, String)>,
    /// The name of the file, when all the growth is one file.
    pub file: Option<OsString>,
    pub new_files: u64,
    pub new_used: u64,
    pub changed_files: u64,
    pub changed_bytes: u64,
    pub examples: Vec<PathBuf>,
}

impl Place {
    /// Whether this path lies in the place.
    pub fn holds(&self, path: &Path) -> bool {
        let Ok(rest) = path.strip_prefix(&self.path) else {
            return false;
        };
        match &self.alike {
            None => true,
            Some((_, stem)) => rest
                .iter()
                .next()
                .is_some_and(|n| n.as_encoded_bytes().starts_with(stem.as_bytes())),
        }
    }
}

/// The places with the most growth, in files or in space. Older files that changed only
/// count when nothing new was found.
pub fn choose(folders: &[Folder], home: &Path, by_files: bool) -> Vec<Place> {
    let new = |f: &Folder| if by_files { f.new_files } else { f.new_used };
    let changed = |f: &Folder| f.changed_bytes;
    let weight: &dyn Fn(&Folder) -> u64 = if folders.iter().any(|f| new(f) > 0) {
        &new
    } else {
        &changed
    };
    let total: u64 = folders.iter().map(weight).sum();
    let mut left: Vec<&Folder> = folders.iter().filter(|f| weight(f) > 0).collect();
    let mut places = Vec::new();
    while places.len() < PLACES && !left.is_empty() {
        let (path, alike) = narrow(&left, home, weight);
        let mut place = Place {
            path,
            alike,
            ..Place::default()
        };
        let (inside, outside) = left.into_iter().partition(|f| place.holds(&f.path));
        let mut inside: Vec<&Folder> = inside;
        // Examples come from the largest folder first.
        inside.sort_by_key(|f| Reverse((f.new_used, f.changed_bytes)));
        left = outside;
        // What is left over is small change.
        let found: u64 = inside.iter().map(|f| weight(f)).sum();
        if !places.is_empty() && found < total / 10 {
            break;
        }
        for f in inside {
            place.new_files += f.new_files;
            place.new_used += f.new_used;
            place.changed_files += f.changed_files;
            place.changed_bytes += f.changed_bytes;
            place.examples.extend(f.examples.iter().take(2).cloned());
        }
        place.examples.truncate(3);
        if place.new_files == 1 && place.alike.is_none() {
            place.file = place
                .examples
                .first()
                .and_then(|e| e.file_name().map(Into::into));
        }
        places.push(place);
    }
    places
}

/// Goes down from the top while one subfolder holds most of what is there.
fn narrow(
    folders: &[&Folder],
    home: &Path,
    weight: &dyn Fn(&Folder) -> u64,
) -> (PathBuf, Option<(usize, String)>) {
    let mut at = PathBuf::new();
    loop {
        let mut here = 0;
        let mut below: BTreeMap<OsString, u64> = BTreeMap::new();
        for f in folders {
            let Ok(rest) = f.path.strip_prefix(&at) else {
                continue;
            };
            here += weight(f);
            if let Some(next) = rest.components().next() {
                *below.entry(next.as_os_str().into()).or_default() += weight(f);
            }
        }
        let Some((name, &most)) = below.iter().max_by_key(|(_, w)| **w) else {
            return (at, None);
        };
        if most > here / 2 {
            at.push(name);
            continue;
        }
        let mut stems: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
        for (name, w) in &below {
            if let Some(stem) = name.to_str().and_then(stem) {
                let group = stems.entry(stem).or_default();
                *group = (group.0 + 1, group.1 + w);
            }
        }
        let alike = stems
            .iter()
            .find(|(_, (n, w))| *n >= ALIKE && *w > here / 2);
        if let Some((stem, (n, _))) = alike {
            return (at, Some((*n, stem.to_string())));
        }
        // Naming the home folder or one above it helps nobody.
        let broad = if cfg!(windows) {
            // The drive counts as two parts.
            at.components().count() < 4
                || home.starts_with(&at)
                || at.parent() == Some(&home.join("AppData"))
                || at == home.join("AppData")
        } else {
            at.components().count() < 3 || home.starts_with(&at) || at == home.join("Library")
        };
        if broad && most >= here / 5 {
            at.push(name);
            continue;
        }
        return (at, None);
    }
}

/// The part of a name before its last separator: "chrome-copy-" of "chrome-copy-x81k".
fn stem(name: &str) -> Option<&str> {
    let end = name.rfind(['-', '_', '.', ' '])?;
    (end >= 2).then(|| &name[..=end])
}
