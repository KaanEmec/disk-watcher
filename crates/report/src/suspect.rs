//! Says which process likely did it, by fixed rules. It never claims more than was seen.

use std::path::PathBuf;

use crate::Writer;
use crate::folders::Place;
use crate::text::Outside;

/// Below this, writing seen during the samples is just the computer being alive.
const MUCH: u64 = 1_000_000;

/// Programs that start work, by process name in lower case: the name people know them by.
/// `launchd` is left out: on a Mac it starts nearly everything.
const STARTERS: &[(&str, &str)] = &[
    // Coding agents
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("cursor-agent", "Cursor Agent"),
    ("gemini", "Gemini CLI"),
    ("grok", "Grok"),
    ("aider", "Aider"),
    ("opencode", "opencode"),
    ("copilot", "GitHub Copilot"),
    // Terminals
    ("terminal", "Terminal"),
    ("iterm2", "iTerm"),
    ("ghostty", "Ghostty"),
    ("warp", "Warp"),
    ("kitty", "kitty"),
    ("alacritty", "Alacritty"),
    ("wezterm-gui", "WezTerm"),
    ("windowsterminal", "Windows Terminal"),
    ("tabby", "Tabby"),
    // Editors
    ("code", "Visual Studio Code"),
    ("code helper", "Visual Studio Code"),
    ("code helper (plugin)", "Visual Studio Code"),
    ("cursor", "Cursor"),
    ("zed", "Zed"),
    ("xcode", "Xcode"),
    ("devenv", "Visual Studio"),
    ("idea", "IntelliJ IDEA"),
    ("idea64", "IntelliJ IDEA"),
    ("pycharm64", "PyCharm"),
    ("webstorm64", "WebStorm"),
    ("rider64", "Rider"),
    ("windsurf", "Windsurf"),
    ("notepad++", "Notepad++"),
    // Browsers
    ("google chrome", "Google Chrome"),
    ("chrome", "Google Chrome"),
    ("safari", "Safari"),
    ("firefox", "Firefox"),
    ("msedge", "Microsoft Edge"),
    ("microsoft edge", "Microsoft Edge"),
    ("arc", "Arc"),
    ("brave", "Brave"),
    // Game launchers
    ("steam", "Steam"),
    ("steam_osx", "Steam"),
    ("epicgameslauncher", "Epic Games Launcher"),
    ("battle.net", "Battle.net"),
    // Sync programs
    ("dropbox", "Dropbox"),
    ("onedrive", "OneDrive"),
    ("google drive", "Google Drive"),
    ("googledrivefs", "Google Drive"),
    ("bird", "iCloud Drive"),
    // Schedulers
    ("cron", "cron (a scheduled job)"),
    ("atrun", "at (a scheduled job)"),
    ("taskeng", "Task Scheduler"),
    ("taskhostw", "Task Scheduler"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspect {
    pub name: Outside,
    pub parents: Vec<Outside>,
    /// The nearest parent that is a program people know.
    pub starter: Option<&'static str>,
    pub count: u32,
    pub bytes: u64,
    /// A file it has open in one of the places: the only hard link between the two.
    pub open: Option<PathBuf>,
    /// As in [`Writer`].
    pub mixed: bool,
    pub confidence: Confidence,
}

fn known(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    STARTERS.iter().find(|s| s.0 == name).map(|s| s.1)
}

/// Up to three suspects, the most likely first. None at all means unknown, which is normal.
pub fn suspects(writers: &[Writer], places: &[Place], stopped: bool) -> Vec<Suspect> {
    let all: u64 = writers.iter().map(|w| w.bytes).sum();
    let mut found: Vec<Suspect> = writers
        .iter()
        .filter_map(|w| {
            let open = w
                .open_files
                .iter()
                .find(|f| places.iter().any(|p| p.holds(f)))
                .cloned();
            let most = w.bytes >= MUCH && w.bytes > all / 2;
            let confidence = match open {
                Some(_) if w.bytes > 0 && !stopped => Confidence::High,
                // Most of all that was written, but nothing ties it to the folders.
                None if most && !stopped && !w.mixed => Confidence::Medium,
                None if w.bytes < MUCH || (w.mixed && !most) => return None,
                _ => Confidence::Low,
            };
            Some(Suspect {
                name: Outside::name(&w.name),
                parents: w.parents.iter().map(Outside::name).collect(),
                starter: w.parents.iter().find_map(|p| known(p)),
                count: w.count,
                bytes: w.bytes,
                open,
                mixed: w.mixed,
                confidence,
            })
        })
        .collect();
    found.sort_by_key(|s| std::cmp::Reverse((s.confidence, s.bytes)));
    found.truncate(3);
    found
}
