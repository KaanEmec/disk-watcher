//! The plain-text report: the answer first, the details after it.

use crate::suspect::Confidence;
use crate::text::{Outside, clean, count, duration, files, full_in, local_time, size};
use crate::{Incident, What, message, prompt};

/// Lines of our own words stay this short; only paths may be longer.
const WIDTH: usize = 100;

/// Adds a sentence, broken between words. Later lines are indented like the first.
fn say(out: &mut String, sentence: &str) {
    let indent = sentence.len() - sentence.trim_start().len();
    let mut length = 0;
    for word in clean(sentence).split_whitespace() {
        let more = word.chars().count() + 1;
        if length > 0 && length + more > WIDTH {
            out.push('\n');
            length = 0;
        }
        if length == 0 {
            out.extend(std::iter::repeat_n(' ', indent));
            length = indent + more - 1;
        } else {
            out.push(' ');
            length += more;
        }
        out.push_str(word);
    }
    out.push('\n');
}

fn title(incident: &Incident) -> &'static str {
    if incident.facts.what == What::Nothing {
        "Nothing is wrong. This is what grew in the last 24 hours."
    } else if incident.facts.urgent {
        "URGENT: your disk needs attention now."
    } else {
        "Warning: something is filling your disk unusually fast."
    }
}

fn known(value: Option<String>) -> String {
    value.unwrap_or_else(|| "unknown".into())
}

/// Everything the specification lists. What is missing says "unknown".
pub fn report(incident: &Incident) -> String {
    let mut out = String::from("disk-watcher report\n\n");
    say(&mut out, title(incident));
    say(&mut out, &message(incident));
    out.push_str("\nWHAT YOU CAN DO\n");
    say(
        &mut out,
        "Nothing was deleted or stopped: disk-watcher only tells you.",
    );
    say(
        &mut out,
        if incident.facts.what == What::Nothing {
            "You do not need to do anything."
        } else {
            "Look at the first folder below. If you do not know what is in it, do not delete it yet."
        },
    );
    say(
        &mut out,
        "If you use a coding agent, paste the text at the end of this report into it.",
    );
    facts(&mut out, incident);
    folders(&mut out, incident);
    processes(&mut out, incident);

    out.push_str("\nWHAT COULD NOT BE READ OR MEASURED\n");
    if incident.missing.is_empty() {
        out.push_str("Nothing is known to be missing.\n");
    }
    for why in &incident.missing {
        say(&mut out, &format!("  {why}"));
    }
    out.push_str("\nPROMPT FOR A CODING AGENT\n\n");
    out.push_str(&prompt(incident));
    out
}

fn facts(out: &mut String, incident: &Incident) {
    let f = &incident.facts;
    let time = |t| local_time(t, f.utc_offset_minutes);
    let amount = |n| match f.what {
        What::Files => files(n),
        _ => size(n),
    };
    out.push_str("\nDETAILS (measured)\n");
    if f.volume.as_os_str().is_empty() {
        out.push_str("Disk: unknown\n");
    } else {
        let volume = Outside::path(&f.volume, std::path::Path::new(""));
        out.push_str(&format!("Disk: {volume}\n"));
    }
    if f.what == What::Nothing {
        out.push_str(&format!("From: {}\n", time(f.since)));
        out.push_str(&format!("To:   {}\n", time(f.detected)));
    } else {
        out.push_str(&format!("Growth began: {}\n", time(f.since)));
        out.push_str(&format!(
            "Noticed:      {}, {} later\n",
            time(f.detected),
            duration(f.detected.saturating_sub(f.since))
        ));
    }
    out.push_str(&format!(
        "Free space: {} before, {} now\n",
        known(f.free_before.map(size)),
        known(f.free_now.map(size))
    ));
    out.push_str(&format!(
        "Files on the disk: {} before, {} now\n",
        known(f.files_before.map(count)),
        known(f.files_now.map(count))
    ));
    out.push_str(&format!(
        "Usual here: {}\n",
        known(f.usual.map(|n| format!("at most {} a day", amount(n))))
    ));
    out.push_str(&format!(
        "Full in: {}\n",
        known(f.minutes_left.map(full_in))
    ));
    let why = match f.what {
        What::Space => format!(
            "more than {} of space was lost ({} so far)",
            size(f.limit),
            size(f.amount)
        ),
        What::Files => format!(
            "more than {} were added ({} so far)",
            files(f.limit),
            count(f.amount)
        ),
        What::LowSpace => format!("free space is below {}", size(f.limit)),
        What::FullSoon => "the disk will soon be full".into(),
        What::Nothing => return,
    };
    say(out, &format!("Why you were told: {why}."));
    if !f.change_cap.is_empty() {
        say(out, &f.change_cap);
    }
}

fn folders(out: &mut String, incident: &Incident) {
    out.push_str("\nWHERE TO LOOK (measured)\n");
    if incident.places.is_empty() {
        out.push_str("Folders: unknown\n");
        return;
    }
    for (i, place) in incident.places.iter().enumerate() {
        let path = Outside::path(&place.path, &incident.home);
        match &place.alike {
            None => out.push_str(&format!("{}. {path}\n", i + 1)),
            Some((n, stem)) => out.push_str(&format!(
                "{}. {} folders like {} in\n   {path}\n",
                i + 1,
                count(*n as u64),
                Outside::name(format!("{stem}*"))
            )),
        }
        out.push_str(&format!(
            "   New: {}, taking {}\n",
            files(place.new_files),
            size(place.new_used)
        ));
        if place.changed_files > 0 {
            out.push_str(&format!(
                "   Older files changed: {}, {} now, growth unknown\n",
                count(place.changed_files),
                size(place.changed_bytes)
            ));
        }
        for example in &place.examples {
            let name = example.file_name().unwrap_or(example.as_os_str());
            out.push_str(&format!("   For example: {}\n", Outside::name(name)));
        }
    }
    if !incident.home.as_os_str().is_empty() {
        let home = Outside::path(&incident.home, std::path::Path::new(""));
        out.push_str(&format!("~ means {home}\n"));
    }
    let explained: u64 = incident.places.iter().map(|p| p.new_used).sum();
    match incident.lost() {
        Some(lost) if lost > 0 => {
            let share = (explained as f64 / lost as f64 * 100.0).min(100.0);
            say(
                out,
                &format!(
                    "These folders explain {} of the {} that was lost ({share:.0}%).",
                    size(explained.min(lost)),
                    size(lost)
                ),
            );
            if share < 90.0 {
                say(
                    out,
                    if cfg!(windows) {
                        "The rest may be the page file, restore points of Windows, or folders that \
                         could not be read."
                    } else {
                        "The rest may be memory swapped to disk, system snapshots, or folders that \
                         could not be read."
                    },
                );
            }
        }
        _ if incident.facts.what == What::Nothing => {}
        _ => out.push_str("Share of the lost space they explain: unknown\n"),
    }
}

fn processes(out: &mut String, incident: &Incident) {
    let nothing = incident.facts.what == What::Nothing;
    out.push_str(if nothing {
        "\nWHO WAS WRITING (suspected, not proven)\n"
    } else {
        "\nWHO PROBABLY DID IT (suspected, not proven)\n"
    });
    if incident.facts.stopped && !nothing {
        say(
            out,
            "The writing had already stopped, so this is less certain.",
        );
    }
    if incident.suspects.is_empty() {
        say(
            out,
            if nothing {
                "Process: none stands out."
            } else {
                "Process: unknown. It may have ended before disk-watcher looked. Confidence: unknown."
            },
        );
    }
    for (i, s) in incident.suspects.iter().enumerate() {
        let many = if s.count > 1 {
            format!(", {} of them", s.count)
        } else {
            String::new()
        };
        out.push_str(&format!("{}. {}{many}\n", i + 1, s.name));
        out.push_str(&format!(
            "   Started by: {}\n",
            s.starter.unwrap_or("unknown")
        ));
        if s.parents.is_empty() {
            out.push_str("   Parent programs: unknown\n");
        } else {
            out.push_str("   Parent programs, nearest first:\n");
            for parent in s.parents.iter().take(6) {
                out.push_str(&format!("     {parent}\n"));
            }
        }
        let tie = if s.open.is_some() {
            "has a file open in the folders above"
        } else {
            "no open file in the folders above was seen"
        };
        // Where the counter means more than files, only an open file ties it to them.
        let to = if s.mixed && s.open.is_none() {
            " to files or pipes"
        } else {
            ""
        };
        out.push_str(&format!(
            "   Evidence: wrote {}{to} in the seconds it was watched; {tie}\n",
            size(s.bytes)
        ));
        let confidence = match s.confidence {
            Confidence::High => "high",
            Confidence::Medium => "medium",
            Confidence::Low => "low",
        };
        out.push_str(&format!("   Confidence: {confidence}\n"));
    }
}

/// For a full disk, where every byte counts: under 1 KB for ordinary names.
pub fn short_report(incident: &Incident) -> String {
    let mut out = String::from("disk-watcher report (short)\n");
    let f = &incident.facts;
    say(&mut out, title(incident));
    say(&mut out, &message(incident));
    out.push_str(&format!(
        "Time: {}\n",
        local_time(f.detected, f.utc_offset_minutes)
    ));
    if let Some(place) = incident.places.first() {
        let path = Outside::path(&place.path, &incident.home);
        out.push_str(&format!("Look at (measured):\n{path}\n"));
    }
    match incident.suspects.first() {
        Some(s) => out.push_str(&format!("Suspected: {}\n", s.name)),
        None => out.push_str("Suspected process: unknown\n"),
    }
    out.push_str("Nothing was deleted or stopped.\n");
    out
}
