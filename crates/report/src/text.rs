//! Numbers, times and outside text in words.

use std::fmt::{self, Write};
use std::path::Path;

/// The longest a quoted name and a quoted path can be.
const NAME: usize = 60;
const PATH: usize = 300;

/// Text that came from outside: a file or process name. It can only be written escaped,
/// quoted and shortened in the middle, so it cannot break a line, hide what it says or
/// end the data block of a prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outside {
    bytes: Vec<u8>,
    max: usize,
}

impl Outside {
    pub fn name(name: impl AsRef<std::ffi::OsStr>) -> Self {
        Self {
            bytes: name.as_ref().as_encoded_bytes().to_vec(),
            max: NAME,
        }
    }

    /// A path, with the home folder written as `~`.
    pub fn path(path: &Path, home: &Path) -> Self {
        let short = match path.strip_prefix(home) {
            Ok(rest) if !home.as_os_str().is_empty() => Path::new("~").join(rest),
            _ => path.to_path_buf(),
        };
        let mut bytes = short.into_os_string().into_encoded_bytes();
        if bytes.len() > 1 && bytes.ends_with(b"/") {
            bytes.pop();
        }
        Self { bytes, max: PATH }
    }

    /// Without quotes, for the message, and only when the text is short and harmless:
    /// letters, digits and the signs of ordinary paths.
    pub fn bare(&self, max: usize) -> Option<&str> {
        let text = std::str::from_utf8(&self.bytes).ok()?;
        let harmless = |c: char| {
            c.is_alphanumeric()
                || "._-/~+*@".contains(c)
                || (cfg!(windows) && matches!(c, '\\' | ':'))
        };
        let fits = !text.is_empty() && text.chars().count() <= max;
        (fits && text.chars().all(|c| harmless(c) && !hidden(c))).then_some(text)
    }
}

/// Characters that are not seen, or that change what is seen around them.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{3164}' | '\u{feff}'
            | '\u{ffa0}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

fn escape(c: char) -> String {
    match c {
        '"' => "\\\"".into(),
        // On Windows no name can hold one: it always stands between two folders.
        '\\' if !cfg!(windows) => "\\\\".into(),
        '\n' => "\\n".into(),
        '\r' => "\\r".into(),
        '\t' => "\\t".into(),
        // These could end a quoted block or a marked one.
        '`' | '<' | '>' => c.escape_unicode().to_string(),
        c if hidden(c) => c.escape_unicode().to_string(),
        c => c.to_string(),
    }
}

/// Makes our own sentences safe that may repeat a name, such as why something is missing.
pub(crate) fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if hidden(c) { ' ' } else { c })
        .collect()
}

impl fmt::Display for Outside {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Each part is one character as written, so that no escape is ever cut.
        let mut parts = Vec::new();
        for chunk in self.bytes.utf8_chunks() {
            parts.extend(chunk.valid().chars().map(escape));
            parts.extend(chunk.invalid().iter().map(|b| format!("\\x{b:02x}")));
        }
        let width = |p: &String| p.chars().count();
        if parts.iter().map(width).sum::<usize>() + 2 <= self.max {
            return write!(f, "\"{}\"", parts.concat());
        }
        // Two quotes, three dots, and a mark that tells long names with equal ends apart.
        let room = self.max - 2 - 3 - 9;
        let take = |parts: &mut dyn Iterator<Item = &String>, room: usize| {
            let mut used = 0;
            parts
                .take_while(|p| {
                    used += width(p);
                    used <= room
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        let head = take(&mut parts.iter(), room / 2);
        let mut tail = take(&mut parts.iter().rev(), room - room / 2);
        tail.reverse();
        let mark = self.bytes.iter().fold(0x811c_9dc5_u32, |h, b| {
            (h ^ u32::from(*b)).wrapping_mul(0x0100_0193)
        });
        f.write_char('"')?;
        write!(f, "{}...{}\"#{mark:08x}", head.concat(), tail.concat())
    }
}

/// A size in decimal units, such as "38 GB" or "1.2 TB".
pub fn size(bytes: u64) -> String {
    let units = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 999.5 && unit + 1 < units.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{} {}", rounded(value, unit > 0), units[unit])
}

/// One decimal below ten, and none when it would be ".0".
fn rounded(value: f64, decimals: bool) -> String {
    let text = if decimals && value < 9.95 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    text.strip_suffix(".0").unwrap_or(&text).to_string()
}

/// A count, such as "1,112" or "3.9 million".
pub fn count(n: u64) -> String {
    if n >= 1_000_000 {
        return format!("{} million", rounded(n as f64 / 1e6, true));
    }
    match n {
        0..1000 => n.to_string(),
        _ => format!("{},{:03}", n / 1000, n % 1000),
    }
}

/// "1 file", "2 files".
pub fn files(n: u64) -> String {
    format!("{} file{}", count(n), if n == 1 { "" } else { "s" })
}

/// How long something took, roughly, such as "40 minutes".
pub fn duration(seconds: u64) -> String {
    let (n, unit) = match seconds {
        0..60 => return "less than a minute".into(),
        60..5400 => ((seconds + 30) / 60, "minute"),
        5400..172_800 => ((seconds + 1800) / 3600, "hour"),
        _ => ((seconds + 43_200) / 86_400, "day"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// When the disk is full, such as "about 12 minutes at this rate".
pub fn full_in(minutes: u64) -> String {
    format!("about {} at this rate", duration(minutes.max(1) * 60))
}

/// Local date and time with the time zone: "2026-12-29 14:05 (UTC+01:00)".
pub fn local_time(seconds: u64, offset_minutes: i32) -> String {
    let local = seconds as i64 + i64::from(offset_minutes) * 60;
    let (days, rest) = (local.div_euclid(86_400), local.rem_euclid(86_400));
    // The usual way from a day number to a date, counting years from March.
    let z = days + 719_468;
    let (era, day_of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let zone = offset_minutes.unsigned_abs();
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02} (UTC{sign}{:02}:{:02})",
        rest / 3600,
        rest % 3600 / 60,
        zone / 60,
        zone % 60
    )
}
