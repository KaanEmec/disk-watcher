//! Numbers for people.

/// `1,234,567`
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Decimal, as macOS shows sizes: `38.2 GB`, `12.0 MB`, `4 KB`.
pub fn size(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        1_000_000_000.. => format!("{:.1} GB", b / 1e9),
        1_000_000.. => format!("{:.1} MB", b / 1e6),
        1_000.. => format!("{:.0} KB", b / 1e3),
        _ => format!("{bytes} bytes"),
    }
}

/// The change from one number to another, with its sign.
pub fn change(from: u64, to: u64, show: fn(u64) -> String) -> String {
    if to >= from {
        format!("+{}", show(to - from))
    } else {
        format!("-{}", show(from - to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_readable() {
        assert_eq!(count(7), "7");
        assert_eq!(count(1_234_567), "1,234,567");
        assert_eq!(count(100_000), "100,000");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(268_435_456), "268.4 MB");
        assert_eq!(change(10, 4, count), "-6");
        assert_eq!(change(4, 10, count), "+6");
    }
}
