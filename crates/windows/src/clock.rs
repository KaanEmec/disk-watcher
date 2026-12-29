//! Clocks and the identity of the current start of the computer.

use std::ffi::c_void;
use std::mem;
use std::ptr::null;
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
};
use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;

use crate::wide;

/// Between 1601, where Windows begins to count, and 1970.
const TO_1970: u64 = 11_644_473_600;
/// Windows counts in steps of 100 ns.
const SECOND: u64 = 10_000_000;

/// Seconds since 1970, for people. It can jump.
pub fn time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Seconds since 1970, from a time as Windows writes it.
pub(crate) fn seconds(ticks: i64) -> i64 {
    ticks / SECOND as i64 - TO_1970 as i64
}

/// Seconds since the start of the computer, with sleep. Cannot be set.
pub fn with_sleep() -> u64 {
    // SAFETY: takes nothing and cannot fail.
    unsafe { GetTickCount64() / 1000 }
}

/// Seconds since the start of the computer that it was awake.
pub fn awake() -> u64 {
    let mut time = 0;
    // SAFETY: the pointer is valid for the call.
    unsafe { QueryUnbiasedInterruptTime(&mut time) };
    time / SECOND
}

/// A number that Windows raises with every start. 0 if it is not there: then a restart is still
/// noticed, because the clock is behind.
pub fn boot() -> u64 {
    let key =
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
    let mut number = 0_u32;
    let mut size = mem::size_of_val(&number) as u32;
    // SAFETY: both names end with zero, and the buffer has `size` bytes.
    let failed = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(key).as_ptr(),
            wide("BootId").as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut number).cast::<c_void>(),
            &mut size,
        )
    } != 0;
    if failed { 0 } else { number.into() }
}

/// Seconds that local time is ahead of UTC at that moment.
pub fn offset(time: u64) -> i32 {
    let ticks = (time + TO_1970) * SECOND;
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: plain structs of numbers for which zero is valid, and pointers valid for each call.
    unsafe {
        let mut parts: SYSTEMTIME = mem::zeroed();
        let mut local: SYSTEMTIME = mem::zeroed();
        let mut there: FILETIME = mem::zeroed();
        // Without a time zone it takes the one that is set.
        let ok = FileTimeToSystemTime(&utc, &mut parts) != 0
            && SystemTimeToTzSpecificLocalTimeEx(null(), &parts, &mut local) != 0
            && SystemTimeToFileTime(&local, &mut there) != 0;
        let there = (u64::from(there.dwHighDateTime) << 32) | u64::from(there.dwLowDateTime);
        if ok {
            ((there / SECOND) as i64 - (ticks / SECOND) as i64) as i32
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clocks_make_sense() {
        assert!(time() > 1_700_000_000);
        assert!(with_sleep() + 1 >= awake() && awake() > 0);
        assert!(boot() > 0, "this PC counts its starts");
        assert_eq!(boot(), boot());
        assert!(offset(time()).abs() <= 14 * 3600 && offset(time()) % 900 == 0);
    }
}
