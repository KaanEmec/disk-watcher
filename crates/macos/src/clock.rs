//! Clocks and the identity of the current start of the computer.

use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970, for people. It can jump.
pub fn time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Seconds since the start of the computer, with sleep. Cannot be set.
pub fn with_sleep() -> u64 {
    seconds(libc::CLOCK_MONOTONIC_RAW)
}

/// Seconds since the start of the computer that it was awake.
pub fn awake() -> u64 {
    seconds(libc::CLOCK_UPTIME_RAW)
}

fn seconds(clock: libc::clockid_t) -> u64 {
    let mut out = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the pointer is valid for the call. Both clocks always exist.
    unsafe { libc::clock_gettime(clock, &mut out) };
    out.tv_sec as u64
}

/// A number that changes with every start of the computer. The boot time itself
/// would move when the clock is set.
pub fn boot() -> u64 {
    let mut id = [0u8; 64];
    let mut size = id.len();
    // SAFETY: the name ends with zero, and the buffer has `size` bytes.
    unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            id.as_mut_ptr().cast(),
            &mut size,
            ptr::null_mut(),
            0,
        );
    }
    // FNV-1a: only has to be different, not secret.
    id.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Seconds that local time is ahead of UTC at that moment.
pub fn offset(time: u64) -> i32 {
    // SAFETY: a plain C struct for which zero is valid, and pointers valid for the call.
    unsafe {
        let mut out: libc::tm = std::mem::zeroed();
        let time = time as libc::time_t;
        if libc::localtime_r(&time, &mut out).is_null() {
            0
        } else {
            out.tm_gmtoff as i32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clocks_make_sense() {
        assert!(time() > 1_700_000_000);
        assert!(with_sleep() >= awake() && awake() > 0);
        assert_eq!(boot(), boot());
        assert!(offset(time()).abs() <= 14 * 3600);
    }
}
