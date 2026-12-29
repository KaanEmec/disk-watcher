//! What this program itself has used so far.

use std::mem;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows_sys::Win32::System::WindowsProgramming::QueryProcessCycleTime;

/// "CPU 1.2 ms, 3.4 Mcycles, 5.6 MB": times come in steps of 15.6 ms, cycles are exact.
pub fn used() -> String {
    let mut t = [FILETIME::default(); 4];
    let [a, b, c, d] = &mut t;
    let mut cycles = 0;
    // SAFETY: plain numbers, for which zero is valid.
    let mut memory: PROCESS_MEMORY_COUNTERS = unsafe { mem::zeroed() };
    let size = mem::size_of_val(&memory) as u32;
    // SAFETY: the process is this one, and every pointer is to a local value of the right type.
    unsafe {
        let me = GetCurrentProcess();
        GetProcessTimes(me, a, b, c, d);
        QueryProcessCycleTime(me, &mut cycles);
        K32GetProcessMemoryInfo(me, &mut memory, size);
    }
    let ms = |f: FILETIME| {
        ((u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)) as f64 / 10_000.0
    };
    format!(
        "CPU {:.1} ms, {:.2} Mcycles, {:.1} MB",
        ms(t[2]) + ms(t[3]),
        cycles as f64 / 1e6,
        memory.PeakWorkingSetSize as f64 / 1e6
    )
}
