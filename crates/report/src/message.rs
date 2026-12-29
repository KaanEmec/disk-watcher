//! The one message: at most 200 characters, and no name or number is ever cut.

use crate::folders::Place;
use crate::suspect::Confidence;
use crate::text::{Outside, count, duration, files, full_in, size};
use crate::{Incident, What};

const MAX: usize = 200;

/// "~/Library/Caches/go-build grew 38 GB in 40 minutes. Likely: go, started by Claude Code.
/// 61 GB free."
pub fn message(incident: &Incident) -> String {
    let f = &incident.facts;
    let time = duration(f.detected.saturating_sub(f.since));
    let main = place_sentence(incident, &time).unwrap_or_else(|| disk_sentence(incident, &time));

    let likely = incident.suspects.first().and_then(|s| {
        let name = s
            .name
            .bare(40)
            .map_or_else(|| s.name.to_string(), String::from);
        let by = s.starter.map(|by| format!(", started by {by}"));
        let how = match s.confidence {
            Confidence::Low => "Perhaps",
            _ => "Likely",
        };
        let text = format!("{how}: {name}{}.", by.unwrap_or_default());
        // A name long enough to be shortened does not help here.
        (!text.contains("...")).then_some(text)
    });
    let full = f.minutes_left.map(|m| format!("Full in {}.", full_in(m)));
    let free = f.free_now.map(|n| format!("{} free.", size(n)));

    // Room goes to the most useful first, then the parts are put in reading order.
    let mut length = main.chars().count();
    let mut fits = |part: Option<String>| {
        let part = part?;
        let more = part.chars().count() + 1;
        (length + more <= MAX).then(|| {
            length += more;
            part
        })
    };
    let (free, full, likely) = (fits(free), fits(full), fits(likely));
    [Some(main), likely, full, free]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Names the first folder, if it is known and can be written whole.
fn place_sentence(incident: &Incident, time: &str) -> Option<String> {
    let place = incident.places.first()?;
    let grew = match incident.facts.what {
        What::Files if place.new_files > 0 => format!("gained {}", files(place.new_files)),
        _ if place.new_used > 0 => format!("grew {}", size(place.new_used)),
        _ => return None,
    };
    let folder = folder_name(place, incident)?;
    Some(match &place.alike {
        None => format!("{folder} {grew} in {time}."),
        Some((n, stem)) => {
            let stem = Outside::name(format!("{stem}*"));
            let stem = stem.bare(40)?;
            format!(
                "{} folders like {stem} in {folder} {grew} in {time}.",
                count(*n as u64)
            )
        }
    })
}

/// The whole path, or just its last folder when the path is long.
fn folder_name(place: &Place, incident: &Incident) -> Option<String> {
    let path = match &place.file {
        Some(file) => place.path.join(file),
        None => place.path.clone(),
    };
    let whole = Outside::path(&path, &incident.home);
    if let Some(text) = whole.bare(80) {
        return Some(text.into());
    }
    let quoted = whole.to_string();
    if quoted.chars().count() <= 80 && !quoted.contains("...") {
        return Some(quoted);
    }
    let last = Outside::name(path.file_name()?);
    let slash = std::path::MAIN_SEPARATOR;
    Some(format!("...{slash}{}", last.bare(60)?))
}

fn disk_sentence(incident: &Incident, time: &str) -> String {
    let f = &incident.facts;
    match (f.what, incident.lost()) {
        (What::Nothing, _) if incident.places.is_empty() => {
            format!("No new files were found in the last {time}.")
        }
        (What::Nothing, _) => format!("Some files changed in the last {time}."),
        (What::Files, _) => format!("{} were added in {time}.", files(f.amount)),
        (_, Some(lost)) if lost > 0 => {
            format!("{} of disk space was used in {time}.", size(lost))
        }
        _ => "The disk is almost full.".into(),
    }
}
